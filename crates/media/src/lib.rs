//! Reading video and sound files, drawing them together on the GPU, and playing
//! sound. Everything is done by what comes with Windows.

mod compositor;
mod image;
mod probe;
mod reader;
mod sound;
mod speaker;
mod text;
mod video;

pub use self::image::is_image;
pub use compositor::{Compositor, Sprite};
pub use probe::probe;
pub use sound::SoundReader;
pub use speaker::Speaker;
pub use text::text_frame;
pub use video::{PictureReader, VideoFrame, VideoReader};

/// All sound is handled as pairs of samples, left and right, at this rate.
pub const SAMPLE_RATE: u32 = 48_000;
pub type Frame = [f32; 2];

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("the file is missing or cannot be opened: {0}")]
    File(#[from] std::io::Error),
    #[error("Windows cannot read this kind of file: {0}")]
    Unsupported(slipstream_win::Error),
    #[error("the file contains neither video nor sound")]
    Empty,
    #[error("the image is damaged: {0}")]
    Image(#[from] ::image::ImageError),
    #[error("the image is too large")]
    TooLarge,
    #[error("only files on this computer can be used")]
    NotLocal,
    #[error("the graphics card reported a problem: {0}")]
    Graphics(#[from] slipstream_win::Error),
}
