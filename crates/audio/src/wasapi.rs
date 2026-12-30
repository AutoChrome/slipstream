//! Reading sound from speakers and microphones.

use slipstream_core::config::AudioDevice;
use slipstream_core::{Ticks, TrackId};
use slipstream_win::now;
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, ERROR_NOT_FOUND, HANDLE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_E_DEVICE_IN_USE,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient, WAVE_FORMAT_PCM,
    WAVEFORMATEX,
};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::{CreateEventW, WaitForMultipleObjects};
use windows::core::{Error, HRESULT, Result};

use crate::devices::{chosen_device, default_device, id_of};
use crate::process::listen_to;
use crate::{CHANNELS, SAMPLE_RATE};

/// Sound Windows holds for us if this thread is late. Long, because a game may
/// be using every core.
const BUFFER: Ticks = Ticks::from_millis(500);
/// Applications heard at once. Windows can wait for 64.
pub(crate) const MAX_PARTS: usize = 32;
/// A timestamp further than this from the present is a driver error.
const PLAUSIBLE: Ticks = Ticks::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSource {
    /// Everything the speakers or headphones play.
    System,
    Microphone,
    /// The application used for calls.
    VoiceChat,
}

/// One thing to hear. A source can consist of several.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// The chosen or default device.
    Device,
    /// A process and those it has started.
    Process(u32),
    /// Everything but those.
    AllExcept(u32),
}

impl AudioSource {
    pub fn track(self) -> TrackId {
        match self {
            Self::System => TrackId::SystemAudio,
            Self::Microphone => TrackId::Microphone,
            Self::VoiceChat => TrackId::VoiceChat,
        }
    }

    /// Explains why applications cannot be heard on their own.
    pub(crate) fn explain_app(self, error: &Error) -> String {
        let what = match self {
            Self::VoiceChat => "Voice chat",
            _ => "The sound of single apps",
        };
        format!("{what} cannot be recorded. {error}.")
    }

    /// Explains a failure to the user.
    pub(crate) fn explain(self, wanted: Option<&AudioDevice>, error: &Error) -> String {
        let device = match (self, wanted) {
            (_, Some(wanted)) => &wanted.name,
            (Self::System | Self::VoiceChat, None) => "speakers or headphones",
            (Self::Microphone, None) => "microphone",
        };
        let code = error.code();
        if code == HRESULT::from(ERROR_NOT_FOUND) {
            match wanted {
                Some(_) => format!("{device} is not connected, so it is not recorded."),
                None => format!("No {device} found."),
            }
        } else if code == E_ACCESSDENIED && self == Self::Microphone {
            "Windows is blocking the microphone. Allow desktop apps to use it in Windows Settings, under Privacy & security, Microphone.".into()
        } else if code == AUDCLNT_E_DEVICE_IN_USE {
            format!("Another program has exclusive use of this device: {device}.")
        } else {
            format!("This device cannot be recorded: {device}. {error}.")
        }
    }
}

/// An open stream. It records silence-free chunks: while nothing plays, the
/// speakers deliver nothing at all.
pub(crate) struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: Event,
    /// `None` if it hears applications.
    device: Option<String>,
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed only once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Stream {
    /// Opens the wanted device, or whichever is the default now, and starts
    /// recording it. Applications are heard whichever device they use.
    pub fn open(source: AudioSource, part: Part, wanted: Option<&AudioDevice>) -> Result<Self> {
        let (client, device): (IAudioClient, _) = match part {
            Part::Process(id) => (listen_to(id, true)?, None),
            Part::AllExcept(id) => (listen_to(id, false)?, None),
            Part::Device => {
                let device = match wanted {
                    Some(wanted) => chosen_device(source, wanted)?,
                    None => default_device(source)?,
                };
                // SAFETY: only constants are passed.
                let client = unsafe { device.Activate(CLSCTX_ALL, None)? };
                (client, Some(id_of(&device)?))
            }
        };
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
        if source != AudioSource::Microphone {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        // SAFETY: `format` outlives the call that reads it. The event outlives
        // the client, because `drop` stops the client before fields go.
        unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER.0, 0, &format, None)?;
            let event = Event(CreateEventW(None, false, false, None)?);
            client.SetEventHandle(event.0)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self {
                client,
                capture,
                event,
                device,
            })
        }
    }

    /// Whether the user has since chosen another default device. Only matters
    /// while following the default.
    pub fn is_outdated(&self, source: AudioSource) -> bool {
        self.device.as_ref().is_some_and(|device| {
            let default = default_device(source).and_then(|d| id_of(&d));
            default.is_ok_and(|id| id != *device)
        })
    }

    /// Sleeps until there is sound in one of them, or the time is up. There may
    /// be [`MAX_PARTS`] at most, and not none.
    pub fn wait<'a>(streams: impl Iterator<Item = &'a Self>, milliseconds: u32) {
        let events: Vec<_> = streams.map(|s| s.event.0).collect();
        // SAFETY: the events are open for as long as the streams, which are
        // borrowed until this returns.
        unsafe { WaitForMultipleObjects(&events, false, milliseconds) };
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
