//! Slipstream: keeps the last few minutes of the screen in memory, and saves
//! them when asked.
//!
//! Recording, the tray icon and the hotkeys run on their own threads for as
//! long as the program does. The window exists only while it is open, so a
//! dismissed window costs nothing.
#![windows_subsystem = "windows"]
#![forbid(unsafe_code)]

mod clips;
mod controller;
mod editor;
mod format;
mod icons;
mod replay;
mod settings;
mod strip;
mod textures;
mod theme;
#[cfg(test)]
mod ui_tests;
mod widgets;
mod window;

use std::path::PathBuf;
use std::sync::mpsc;

use slipstream_shell::Instance;
use slipstream_win::use_physical_pixels;

use controller::{Controller, UiMessage};

type AnyError = Box<dyn std::error::Error>;

struct Options {
    config: PathBuf,
    /// Start in the tray, without opening the window.
    hidden: bool,
}

fn options() -> Result<Options, AnyError> {
    let mut config = None;
    let mut hidden = false;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--hidden") => hidden = true,
            Some("--config") => config = args.next().map(PathBuf::from),
            _ => {}
        }
    }
    let config = match config {
        Some(path) => std::path::absolute(path)?,
        None => PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA is not set")?)
            .join("Slipstream")
            .join("config.toml"),
    };
    Ok(Options { config, hidden })
}

fn main() -> Result<(), AnyError> {
    let options = options()?;
    // Fails only if already set, for example by a compatibility setting.
    let _ = use_physical_pixels();
    let Some(_instance) = Instance::acquire()? else {
        Instance::show_other();
        return Ok(());
    };

    let (ui, messages) = mpsc::channel();
    let controller = Controller::start(options.config, ui)?;
    let mut open = !options.hidden;
    loop {
        if !open {
            match messages.recv() {
                Ok(UiMessage::Show) => {}
                Ok(UiMessage::Quit) | Err(_) => break,
            }
        }
        open = false;
        match window::run(&controller, &messages) {
            Ok(window::Closed::Dismissed) => controller.window_dismissed(),
            Ok(window::Closed::Quit) => break,
            Err(e) => controller.window_failed(&e.to_string()),
        }
    }
    controller.stop();
    Ok(())
}
