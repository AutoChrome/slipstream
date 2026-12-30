//! Connects capture, scaling and encoding, and runs them on their own thread.
#![forbid(unsafe_code)]

mod app_log;
pub mod pacer;
mod pipeline;
mod preview;
mod recording;
mod replay;
mod video;

pub use pipeline::{Pipeline, PipelineSettings, Stats, StreamInfo, VideoEvent, Waker};
pub use preview::{Picture, PreviewFeed};
pub use replay::{
    Event, RecordingStatus, Replay, ReplaySettings, SavedClip, Source, State, Status,
    clip_from_snapshot,
};
pub use video::{VideoRecorder, VideoRequest};

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Capture(#[from] slipstream_capture::CaptureError),
    #[error(transparent)]
    Encode(#[from] slipstream_encode::EncodeError),
    #[error("the encoder produced an invalid stream: {0}")]
    Stream(#[from] slipstream_mp4::Mp4Error),
    #[error("the graphics device failed: {0}")]
    Graphics(#[from] slipstream_win::Error),
    #[error("could not start a thread: {0}")]
    Thread(#[from] std::io::Error),
    #[error("the video thread stopped unexpectedly")]
    Crashed,
}
