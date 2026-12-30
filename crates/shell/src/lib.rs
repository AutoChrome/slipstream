//! The parts of the Windows desktop that Slipstream uses: tray icon, global
//! hotkeys, notifications, single instance, installation, folder picker and system facts.

mod installed;
mod instance;
mod system;
mod tray;

pub use installed::{
    APP_KEY, create_shortcut, installed_folder, register, start_menu_folder, unregister,
};
pub use instance::Instance;
pub use system::{
    Clock, local_time, move_to_recycle_bin, open_file, pick_folder, pick_media, show_in_folder,
    total_ram, videos_folder,
};
pub use tray::{Action, Bindings, Shell, TrayState};
pub use windows::core::{Error, Result};
