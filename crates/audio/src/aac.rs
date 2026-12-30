//! Windows' own AAC encoder. It runs on the CPU and needs very little of it.

use std::mem::ManuallyDrop;

use slipstream_core::Ticks;
use windows::Win32::Media::MediaFoundation::{
    AACMFTEncoder, IMFMediaType, IMFSample, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Audio, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_OUTPUT_DATA_BUFFER,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::Result;

use crate::{CHANNELS, SAMPLE_RATE};

/// Frames of sound in one AAC packet.
pub(crate) const PACKET: usize = 1024;
/// The only bitrates the encoder accepts, in kbit/s.
const BITRATES: [u32; 4] = [96, 128, 160, 192];
const SAMPLES: usize = PACKET * CHANNELS as usize;

/// Create it on a thread with a running `MediaRuntime`.
pub struct AacEncoder {
    transform: IMFTransform,
    output_size: u32,
    start: Ticks,
    waiting: Vec<i16>,
    sent: i64,
    received: i64,
}

impl AacEncoder {
    /// `start` is the time of the first frame of sound. The bitrate is rounded
    /// to the nearest one supported.
    pub fn new(start: Ticks, kbps: u32) -> Result<Self> {
        let kbps = BITRATES
            .into_iter()
            .min_by_key(|b| b.abs_diff(kbps))
            .unwrap_or(BITRATES[2]);
        // SAFETY: every interface is created here and valid, stream 0 exists,
        // and the messages take no pointer.
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER)?;
            transform.SetInputType(0, &media_type(None)?, 0)?;
            transform.SetOutputType(0, &media_type(Some(kbps))?, 0)?;
            let output_size = transform.GetOutputStreamInfo(0)?.cbSize;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self {
                transform,
                output_size,
                start,
                waiting: vec![],
                sent: 0,
                received: 0,
            })
        }
    }

    /// Takes sound that directly follows the last, and passes on each finished
    /// packet with the time and length of the sound in it.
    pub fn push(
        &mut self,
        samples: &[i16],
        mut sink: impl FnMut(Ticks, Ticks, Box<[u8]>),
    ) -> Result<()> {
        self.waiting.extend_from_slice(samples);
        let whole = self.waiting.len() / SAMPLES * SAMPLES;
        for start in (0..whole).step_by(SAMPLES) {
            let input = self.input(&self.waiting[start..start + SAMPLES])?;
            // SAFETY: `input` is a complete sample, and the encoder has room
            // because all output is collected each time.
            unsafe { self.transform.ProcessInput(0, &input, 0)? };
            self.sent += PACKET as i64;
            while let Some(data) = self.output()? {
                let time = |frame| self.start + Ticks::from_units(frame, SAMPLE_RATE);
                // Unlike most AAC encoders, this one leaves out its lead-in, so
                // packets line up with the input. `tests/aac.rs` checks that.
                let pts = time(self.received);
                sink(pts, time(self.received + PACKET as i64) - pts, data);
                self.received += PACKET as i64;
            }
        }
        self.waiting.drain(..whole);
        Ok(())
    }

    fn input(&self, samples: &[i16]) -> Result<IMFSample> {
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let time = Ticks::from_units(self.sent, SAMPLE_RATE);
        let duration = Ticks::from_units(self.sent + PACKET as i64, SAMPLE_RATE) - time;
        // SAFETY: after a successful `Lock`, `target` points to at least
        // `bytes.len()` writable bytes until `Unlock`.
        unsafe {
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
            let mut target = std::ptr::null_mut();
            buffer.Lock(&mut target, None, None)?;
            target.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time.0)?;
            sample.SetSampleDuration(duration.0)?;
            Ok(sample)
        }
    }

    fn output(&self) -> Result<Option<Box<[u8]>>> {
        // SAFETY: the encoder writes into the buffer supplied here, which has
        // the size it asked for. `ManuallyDrop` fields are released below. After
        // `Lock`, `data` points to `length` initialised bytes until `Unlock`.
        unsafe {
            let sample = MFCreateSample()?;
            sample.AddBuffer(&MFCreateMemoryBuffer(self.output_size)?)?;
            let mut output = [MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(Some(sample.clone())),
                ..Default::default()
            }];
            let mut status = 0;
            let result = self.transform.ProcessOutput(0, &mut output, &mut status);
            let [output] = output;
            drop(ManuallyDrop::into_inner(output.pSample));
            drop(ManuallyDrop::into_inner(output.pEvents));
            match result {
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                other => other?,
            }
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut length) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let copy = if data.is_null() {
                Box::default()
            } else {
                std::slice::from_raw_parts(data, length as usize).into()
            };
            buffer.Unlock()?;
            Ok(Some(copy))
        }
    }
}

/// Describes the sound going in, or with a bitrate, the AAC coming out.
fn media_type(kbps: Option<u32>) -> Result<IMFMediaType> {
    let frame_bytes = u32::from(CHANNELS) * 2;
    let (subtype, bytes_per_second) = match kbps {
        Some(kbps) => (MFAudioFormat_AAC, kbps * 1000 / 8),
        None => (MFAudioFormat_PCM, SAMPLE_RATE * frame_bytes),
    };
    // SAFETY: the type is created here, and all keys and values are constants
    // or numbers.
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS.into())?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_second)?;
        if kbps.is_none() {
            t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, frame_bytes)?;
        }
        Ok(t)
    }
}
