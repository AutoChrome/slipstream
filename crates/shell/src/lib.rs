//! The parts of the Windows desktop that Slipstream uses: tray icon, global
//! hotkeys, notifications, single instance, folder picker and system facts.

mod instance;
mod system;
mod tray;

pub use instance::Instance;
pub use system::{
    Clock, local_time, move_to_recycle_bin, open_file, pick_folder, pick_media, show_in_folder,
    total_ram, videos_folder,
};
pub use tray::{Action, Bindings, Shell, TrayState};
pub use windows::core::{Error, Result};
