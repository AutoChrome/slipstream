//! Safe wrappers around the Windows objects that several crates share.
//!
//! Every `unsafe` block states why it is sound. Callers get RAII types and
//! `Result`s, never raw handles.

mod clock;
mod d3d;
mod disk;
mod keys;
mod runtime;
mod scale;
mod shrink;

pub use clock::now;
pub use d3d::{Adapter, BgraTexture, Device, MonitorId, Nv12Texture, OutputInfo, adapters};
pub use disk::free_space;
pub use keys::is_key_down;
pub use runtime::{MediaRuntime, use_physical_pixels};
pub use scale::{Rect, Scaler, fit_inside};
pub use shrink::Shrinker;
pub use windows::core::{Error, Result};
