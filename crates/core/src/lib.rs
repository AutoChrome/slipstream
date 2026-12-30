//! Types shared by every Slipstream crate: the clock, packets, configuration
//! and safe file output. Nothing here talks to Windows directly.
#![forbid(unsafe_code)]

pub mod app_name;
pub mod config;
pub mod hotkey;
pub mod output;
pub mod packet;
pub mod time;

pub use packet::{Packet, TrackId};
pub use time::Ticks;
