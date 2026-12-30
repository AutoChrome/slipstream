//! Screen and window capture with Windows Graphics Capture.
//!
//! Frames stay on the GPU. Windows only sends one when something on screen has
//! changed, so a static screen costs almost nothing.

mod app;
mod processes;
mod wgc;
mod windows_list;

use std::any::Any;

use slipstream_core::Ticks;
use slipstream_win::{BgraTexture, MonitorId};

pub use app::{AppNames, OpenApp, open_apps};
pub use processes::AppProcesses;
pub use wgc::{CaptureOptions, ScreenCapture, find_window, monitor_of};
pub use windows_list::{WindowInfo, open_windows};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Monitor(MonitorId),
    Window(WindowId),
}

/// Identifies a window (an `HWND`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId(pub isize);

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("this version of Windows does not support screen capture")]
    Unsupported,
    #[error("the chosen screen or window is not available")]
    TargetGone,
    #[error("the window is minimised")]
    Minimised,
    #[error("screen capture failed: {0}")]
    Failed(#[from] slipstream_win::Error),
}

/// One captured image. Drop it promptly: capture has only a few buffers, and
/// stops when all are in use.
pub struct Frame {
    pub texture: BgraTexture,
    /// The part of the texture that holds the image, from the top left.
    pub content: (u32, u32),
    /// When the image was shown.
    pub time: Ticks,
    /// Returns the buffer to its owner when dropped.
    pub hold: Option<Box<dyn Any>>,
}

/// Where the video pipeline gets its frames.
pub trait FrameSource {
    /// Returns the next waiting frame, oldest first, without blocking.
    fn next_frame(&mut self) -> Result<Option<Frame>, CaptureError>;

    /// True once no more frames can arrive, such as after a window closes.
    fn has_ended(&self) -> bool;
}
