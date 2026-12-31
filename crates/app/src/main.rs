//! Slipstream: keeps the last few minutes of the screen in memory, and saves
//! them when asked.
//!
//! Recording, the tray icon and the hotkeys run on their own threads for as
//! long as the program does. The window exists only while it is open, so a
//! dismissed window costs nothing.
// Not for tests: without a console, every program they start would open one.
#![cfg_attr(not(test), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod accounts;
mod app_tiles;
mod clips;
mod controller;
mod editor;
mod format;
mod games;
mod icons;
mod install;
mod known_apps;
mod preview;
mod replay;
mod settings;
mod setup;
mod share;
mod sharing;
mod socials;
mod sound_devices;
mod strip;
mod tags;
mod textures;
mod theme;
mod tidy;
mod trim;
#[cfg(test)]
mod ui_tests;
mod updater;
mod watch;
mod widgets;
mod window;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use slipstream_shell::Instance;
use slipstream_win::use_physical_pixels;

use controller::{Controller, UiMessage};

/// Tell a copy that was just started how the update went.
const UPDATED: &str = "--updated";
const UPDATE_FAILED: &str = "--update-failed";

type AnyError = Box<dyn std::error::Error>;

struct Options {
    config: PathBuf,
    /// Start in the tray, without opening the window.
    hidden: bool,
    uninstall: bool,
    /// Whether an update that just took place went well.
    updated: Option<bool>,
}

fn options(program: &Path) -> Result<Options, AnyError> {
    let mut config = None;
    let mut hidden = false;
    let mut uninstall = false;
    let mut updated = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--hidden") => hidden = true,
            Some("--uninstall") => uninstall = true,
            Some(UPDATED) => updated = Some(true),
            Some(UPDATE_FAILED) => updated = Some(false),
            Some("--config") => config = args.next().map(PathBuf::from),
            _ => {}
        }
    }
    let config = match config {
        Some(path) => std::path::absolute(path)?,
        None => match install::portable_settings(program) {
            Some(folder) => folder,
            None => install::settings_folder()?,
        }
        .join("config.toml"),
    };
    Ok(Options {
        config,
        hidden,
        uninstall,
        updated,
    })
}

fn main() -> Result<(), AnyError> {
    // Asked first, as the answer changes when the file is renamed.
    let program = std::env::current_exe()?;
    let options = options(&program)?;
    // Fails only if already set, for example by a compatibility setting.
    let _ = use_physical_pixels();
    if options.uninstall {
        return setup::run_uninstall(&program);
    }
    if install::is_setup(&program) {
        return setup::run(&program);
    }
    let Some(instance) = Instance::acquire()? else {
        Instance::show_other();
        return Ok(());
    };

    let (ui, messages) = mpsc::channel();
    let controller = Controller::start(options.config.clone(), ui)?;
    if let Some(is_well) = options.updated {
        controller.updated(is_well);
        if let Ok(places) = install::Places::of_this_user() {
            install::refresh(&places, &program);
        }
    }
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
    if controller.wants_restart() {
        // Only one copy can run at a time.
        drop(instance);
        restart(&program, &options.config)?;
    }
    Ok(())
}

/// Starts the new version, or the old one again if that fails.
fn restart(program: &Path, config: &Path) -> Result<(), AnyError> {
    let args = |outcome: &str| [OsString::from(outcome), "--config".into(), config.into()];
    if matches!(slipstream_update::start(program, &args(UPDATED)), Ok(true)) {
        return Ok(());
    }
    slipstream_update::go_back(program)?;
    std::process::Command::new(program)
        .args(args(UPDATE_FAILED))
        .spawn()?;
    Ok(())
}
