//! The parts of the Windows desktop that Slipstream uses: tray icon, global
//! hotkeys, notifications, single instance, installation, folder picker and system facts.

mod icon;
mod installed;
mod instance;
mod secret;
mod system;
mod tray;

pub use icon::{ProgramIcon, program_icon};
pub use installed::{
    APP_KEY, create_shortcut, installed_folder, register, start_menu_folder, unregister,
};
pub use instance::Instance;
pub use secret::{decrypt, encrypt};
pub use system::{
    Clock, PowerSource, local_time, move_to_recycle_bin, open_file, open_web_page, pick_folder,
    pick_media, power_source, show_in_folder, total_ram, videos_folder,
};
pub use tray::{Action, Bindings, Shell, TrayState};
pub use windows::core::{Error, Result};
