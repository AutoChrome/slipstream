//! Turns a project into picture and sound: for the preview, for export, and for
//! thumbnails. Playback and export share the same code, so an exported video
//! looks and sounds like the preview.
#![forbid(unsafe_code)]

mod export;
mod listen;
mod loader;
mod mixer;
mod player;
mod prepare;
mod renderer;
mod stretch;
mod thumbnails;

pub use export::{Export, ExportSettings, Progress, copy_start};
pub use listen::{listen, sound_names};
pub use mixer::Mixer;
pub use player::{Player, PlayerStatus};
pub use prepare::{Plan, plan};
pub use renderer::{Image, Renderer};
pub use slipstream_media::{MediaError, is_image, probe};
pub use thumbnails::{Size, Thumbnails, WAVE_RATE, Wave};

use slipstream_win::{Device, adapters};

#[derive(Debug, thiserror::Error)]
pub enum EditorError {
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error("the graphics card reported a problem: {0}")]
    Graphics(#[from] slipstream_win::Error),
    #[error("the video could not be encoded: {0}")]
    Encode(#[from] slipstream_encode::EncodeError),
    #[error("{0}")]
    File(#[from] slipstream_mp4::Mp4Error),
    #[error("could not read or write a file: {0}")]
    Io(#[from] std::io::Error),
    #[error("a file on the timeline cannot be used: {0}")]
    Unreadable(String),
    #[error("there is nothing on the timeline")]
    Empty,
    #[error("cancelled")]
    Cancelled,
}

/// A device of its own on the GPU that drives the screen, which is also the one
/// that records.
fn open_device() -> Result<Device, EditorError> {
    let adapters = adapters()?;
    let adapter = adapters
        .iter()
        .find(|a| !a.outputs.is_empty())
        .or(adapters.first())
        .ok_or_else(slipstream_win::Error::empty)?;
    Ok(Device::new(adapter)?)
}
