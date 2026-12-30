//! Sound from the speakers and the microphone, as AAC packets on the same clock
//! as the video.

mod aac;
mod devices;
mod polish;
mod process;
mod recorder;
mod timeline;
mod wasapi;

pub use aac::AacEncoder;
pub use devices::{devices, pick};
pub use recorder::{AudioEvent, AudioRecorder, Listen, Polish, Processes};
pub use timeline::Timeline;
pub use wasapi::AudioSource;

/// Everything is recorded in this one format. Windows converts to it.
pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;
/// The `AudioSpecificConfig` for AAC-LC at 48 kHz in stereo.
pub const AAC_CONFIG: [u8; 2] = [0x11, 0x90];

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("could not start a thread: {0}")]
    Thread(#[from] std::io::Error),
    #[error("sound could not be encoded: {0}")]
    Encoder(slipstream_win::Error),
}
