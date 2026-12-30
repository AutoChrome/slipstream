use slipstream_core::Ticks;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient,
    IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Result;

use crate::{Frame, SAMPLE_RATE};

const BUFFER: Ticks = Ticks::from_millis(120);
const FLOAT: u16 = 3;

/// Plays sound on the default device, until dropped.
pub struct Speaker {
    client: IAudioClient,
    render: IAudioRenderClient,
    event: HANDLE,
    size: u32,
    is_started: bool,
}

impl Speaker {
    pub fn open() -> Result<Self> {
        let frame_bytes = size_of::<Frame>() as u16;
        let format = WAVEFORMATEX {
            wFormatTag: FLOAT,
            nChannels: 2,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * u32::from(frame_bytes),
            nBlockAlign: frame_bytes,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        // SAFETY: COM runs on this thread, and `format` outlives the call that
        // reads it. The event is closed in `drop`, after the client stopped.
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER.0, 0, &format, None)?;
            let render = client.GetService()?;
            let size = client.GetBufferSize()?;
            let event = CreateEventW(None, false, false, None)?;
            let speaker = Self {
                client,
                render,
                event,
                size,
                is_started: false,
            };
            speaker.client.SetEventHandle(event)?;
            Ok(speaker)
        }
    }

    /// Frames handed over but not heard yet.
    pub fn waiting(&self) -> Result<u32> {
        // SAFETY: takes no pointer.
        unsafe { self.client.GetCurrentPadding() }
    }

    /// How many frames [`Self::write`] can take now.
    pub fn room(&self) -> Result<usize> {
        Ok((self.size - self.waiting()?.min(self.size)) as usize)
    }

    /// Hands over sound, at most as much as there is room for.
    pub fn write(&mut self, sound: &[Frame]) -> Result<()> {
        if !sound.is_empty() {
            // SAFETY: on success the buffer has room for exactly the number of
            // frames asked for, in the format given to `Initialize`, which is
            // that of `Frame`.
            unsafe {
                let target = self.render.GetBuffer(sound.len() as u32)?;
                target
                    .cast::<Frame>()
                    .copy_from_nonoverlapping(sound.as_ptr(), sound.len());
                self.render.ReleaseBuffer(sound.len() as u32, 0)?;
            }
        }
        if !self.is_started {
            // SAFETY: takes no pointer.
            unsafe { self.client.Start()? };
            self.is_started = true;
        }
        Ok(())
    }

    /// Stops, and forgets what has not been heard yet.
    pub fn clear(&mut self) -> Result<()> {
        // SAFETY: takes no pointer. Resetting is allowed once stopped.
        unsafe {
            self.client.Stop()?;
            self.client.Reset()?;
        }
        self.is_started = false;
        Ok(())
    }

    /// Sleeps until there is room, or the time is up.
    pub fn wait(&self, milliseconds: u32) {
        // SAFETY: the event is open for as long as `self` exists.
        unsafe { WaitForSingleObject(self.event, milliseconds) };
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        // SAFETY: the client is valid, and the event is closed only once. A
        // failure means the device has gone.
        unsafe {
            let _ = self.client.Stop();
            let _ = CloseHandle(self.event);
        }
    }
}
