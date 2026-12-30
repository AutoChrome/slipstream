//! Reading sound from Windows' default speakers and microphone.

use slipstream_core::{Ticks, TrackId};
use slipstream_win::now;
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, ERROR_NOT_FOUND, HANDLE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_E_DEVICE_IN_USE,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture, eConsole,
    eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Error, HRESULT, Result};

use crate::{CHANNELS, SAMPLE_RATE};

/// Sound Windows holds for us if this thread is late. Long, because a game may
/// be using every core.
const BUFFER: Ticks = Ticks::from_millis(500);
/// A timestamp further than this from the present is a driver error.
const PLAUSIBLE: Ticks = Ticks::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSource {
    /// Everything the speakers or headphones play.
    System,
    Microphone,
}

impl AudioSource {
    pub fn track(self) -> TrackId {
        match self {
            Self::System => TrackId::SystemAudio,
            Self::Microphone => TrackId::Microphone,
        }
    }

    /// Explains a failure to the user.
    pub(crate) fn explain(self, error: &Error) -> String {
        let device = match self {
            Self::System => "speakers or headphones",
            Self::Microphone => "microphone",
        };
        let code = error.code();
        if code == HRESULT::from(ERROR_NOT_FOUND) {
            format!("No {device} found.")
        } else if code == E_ACCESSDENIED && self == Self::Microphone {
            "Windows is blocking the microphone. Allow desktop apps to use it in Windows Settings, under Privacy & security, Microphone.".into()
        } else if code == AUDCLNT_E_DEVICE_IN_USE {
            format!("Another program has exclusive use of the {device}.")
        } else {
            format!("The {device} cannot be recorded: {error}.")
        }
    }
}

/// An open stream. It records silence-free chunks: while nothing plays, the
/// speakers deliver nothing at all.
pub(crate) struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: Event,
    device: String,
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed only once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn default_device(source: AudioSource) -> Result<IMMDevice> {
    let flow = match source {
        AudioSource::System => eRender,
        AudioSource::Microphone => eCapture,
    };
    // Not `eCommunications`, which would make Windows lower other sounds.
    // SAFETY: COM runs on this thread, and only constants are passed.
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        devices.GetDefaultAudioEndpoint(flow, eConsole)
    }
}

fn id_of(device: &IMMDevice) -> Result<String> {
    // SAFETY: Windows returns a string that the caller must free. It is copied
    // first, and freed exactly once.
    unsafe {
        let raw = device.GetId()?;
        let id = raw.to_string();
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        Ok(id?)
    }
}

impl Stream {
    /// Opens whichever device is the default now, and starts recording it.
    pub fn open(source: AudioSource) -> Result<Self> {
        let device = default_device(source)?;
        let frame_bytes = CHANNELS * 2;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: CHANNELS,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * u32::from(frame_bytes),
            nBlockAlign: frame_bytes,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if source == AudioSource::System {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        // SAFETY: `format` outlives the call that reads it. The event outlives
        // the client, because `drop` stops the client before fields go.
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER.0, 0, &format, None)?;
            let event = Event(CreateEventW(None, false, false, None)?);
            client.SetEventHandle(event.0)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self {
                client,
                capture,
                event,
                device: id_of(&device)?,
            })
        }
    }

    /// Whether the user has since chosen another default device.
    pub fn is_outdated(&self, source: AudioSource) -> bool {
        default_device(source)
            .and_then(|d| id_of(&d))
            .is_ok_and(|id| id != self.device)
    }

    /// Sleeps until there is sound, or the time is up.
    pub fn wait(&self, milliseconds: u32) {
        // SAFETY: the event is open for as long as `self` exists.
        unsafe { WaitForSingleObject(self.event.0, milliseconds) };
    }

    /// Passes on all waiting sound, with the time each chunk was heard.
    pub fn read(&self, mut sink: impl FnMut(Ticks, &[i16])) -> Result<()> {
        loop {
            // SAFETY: takes no arguments.
            if unsafe { self.capture.GetNextPacketSize()? } == 0 {
                return Ok(());
            }
            let (mut data, mut frames, mut flags, mut time) = (std::ptr::null_mut(), 0, 0, 0u64);
            // SAFETY: the outputs are writable. On success `data` points to
            // `frames` frames in the format from `open`, until `ReleaseBuffer`.
            unsafe {
                self.capture.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    None,
                    Some(&mut time),
                )?;
            }
            let count = frames as usize * CHANNELS as usize;
            let arrived = now();
            let length = Ticks::from_units(frames.into(), SAMPLE_RATE);
            let mut heard = Ticks(time as i64);
            let is_wrong = flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0;
            if is_wrong || (arrived - heard).0.abs() > PLAUSIBLE.0 {
                heard = arrived - length;
            }
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                sink(heard, &vec![0; count]);
            } else {
                // SAFETY: see above. Windows aligns the data for its format, and
                // nothing keeps the slice after `sink` returns.
                sink(heard, unsafe {
                    std::slice::from_raw_parts(data.cast(), count)
                });
            }
            // SAFETY: releases exactly what `GetBuffer` returned.
            unsafe { self.capture.ReleaseBuffer(frames)? };
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: the client is valid. Failure means the device has gone.
        let _ = unsafe { self.client.Stop() };
    }
}
