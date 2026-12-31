//! The settings page.

use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{
    self, Button, Frame, Key, Label, Margin, Panel, PointerButton, RichText, ScrollArea, Slider,
    TextEdit, TextStyle, Ui,
};
use slipstream_audio::AudioSource;
use slipstream_core::config::{AppMode, Apps, Codec, Config, MAX_BUFFER_SECS, Resolution};
use slipstream_core::hotkey::{Hotkey, TalkKey};
use slipstream_shell::{StartupState, pick_folder};
use slipstream_update::Version;

use crate::app_tiles::AppTiles;
use crate::controller::Controller;
use crate::format;
use crate::sound_devices::SoundDevices;
use crate::theme::bold;
use crate::tidy::old_clips;
use crate::updater::UpdateState;
use crate::widgets::{choice, main_button, row, section, shorten};

const BUFFER_LENGTHS: [u32; 9] = [30, 60, 120, 300, 600, 900, 1200, 1500, 1800];
const RECENT_LENGTHS: [u32; 7] = [10, 15, 30, 60, 120, 300, 600];
const TIDY_DAYS: [u32; 7] = [7, 14, 30, 60, 90, 180, 365];
const FRAME_RATES: [u32; 7] = [30, 60, 90, 120, 144, 165, 240];

/// Offered first for calls.
const VOICE_APP: &str = "Discord";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shortcut {
    SaveRecent,
    SaveAll,
    Record,
    Bookmark,
}

pub struct SettingsPage {
    /// Being edited, and not yet applied.
    draft: Config,
    draft_error: Option<String>,
    /// The shortcut waiting for keys, and why the last attempt was refused.
    listening: Option<Shortcut>,
    key_error: Option<String>,
    is_choosing_talk_key: bool,
    picked_folder: Option<Receiver<Option<PathBuf>>>,
    app_tiles: AppTiles,
    /// For choosing whose sound to record.
    sound_tiles: AppTiles,
    is_opening: bool,
    shows_licences: bool,
    sound_devices: SoundDevices,
    /// Windows keeps this one, so it takes effect without applying.
    startup: Option<StartupState>,
    startup_error: Option<String>,
    old: Option<OldClips>,
}

/// The folder and age they were counted for, and their number and size.
type OldClips = ((PathBuf, u32), Receiver<(usize, u64)>, Option<(usize, u64)>);

impl SettingsPage {
    pub fn new(config: Config) -> Self {
        Self {
            draft: config,
            draft_error: None,
            listening: None,
            key_error: None,
            is_choosing_talk_key: false,
            picked_folder: None,
            app_tiles: AppTiles::with_games(),
            sound_tiles: AppTiles::default(),
            is_opening: false,
            shows_licences: false,
            sound_devices: SoundDevices::default(),
            startup: None,
            startup_error: None,
            old: None,
        }
    }

    /// Starts at the top, where updates are. `screen` may have been chosen on
    /// another page.
    pub fn open(&mut self, screen: Option<String>) {
        self.draft.capture.screen = screen;
        self.is_opening = true;
        self.shows_licences = false;
        self.old = None;
        self.startup = None;
        self.startup_error = None;
    }

    pub fn show(&mut self, ui: &mut Ui, controller: &Controller) {
        self.take_picked_folder();
        self.listen_for_keys(ui, controller);
        let config = controller.config();
        if self.draft != config {
            Panel::bottom("apply")
                .frame(Frame::new().inner_margin(Margin::symmetric(0, 14)))
                .show(ui, |ui| self.apply_bar(ui, controller, &config));
        }
        if self.shows_licences {
            return self.licences(ui);
        }
        ui.label(RichText::new("Settings").font(bold(26.0)));
        let mut area = ScrollArea::vertical().auto_shrink(false);
        if std::mem::take(&mut self.is_opening) {
            area = area.vertical_scroll_offset(0.0);
        }
        area.show(ui, |ui| self.rows(ui, controller));
    }

    fn licences(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Licences").font(bold(26.0)));
            if ui.button("Back to settings").clicked() {
                self.shows_licences = false;
            }
        });
        static LINES: LazyLock<Vec<&str>> =
            LazyLock::new(|| include_str!("../assets/licences.txt").lines().collect());
        let height = ui.text_style_height(&TextStyle::Body);
        // Only what is in view is drawn, as there are thousands of lines.
        ScrollArea::vertical()
            .id_salt("licences")
            .auto_shrink(false)
            .show_rows(ui, height, LINES.len(), |ui, rows| {
                for line in &LINES[rows] {
                    ui.add(Label::new(*line).extend());
                }
            });
    }

    fn rows(&mut self, ui: &mut Ui, controller: &Controller) {
        update_offer(ui, controller);
        section(ui, "Updates", |ui| {
            row(ui, "This version", |ui| {
                ui.label(Version::current().to_string());
                let state = controller.update_state();
                let button = Button::new("Check now");
                if ui.add_enabled(!state.is_busy(), button).clicked()
                    && let Some(updater) = controller.updater()
                {
                    updater.check();
                }
                match state {
                    UpdateState::Checking => drop(ui.label("Checking")),
                    UpdateState::UpToDate => drop(ui.label("This is the newest version")),
                    UpdateState::Failed(reason, None) => {
                        let colour = ui.visuals().error_fg_color;
                        ui.label(RichText::new(format!("Could not check: {reason}")).color(colour));
                    }
                    _ => {}
                }
            });
            row(ui, "New versions", |ui| {
                ui.checkbox(&mut self.draft.updates.automatic, "Check once a day")
                    .on_hover_text(
                        "Asks GitHub for the newest version number. Nothing about you or \
                         your clips is sent, and nothing is installed until you say so.",
                    );
            });
        });

        section(ui, "Starting", |ui| {
            row(ui, "Start with Windows", |ui| self.startup(ui, controller));
        });

        section(ui, "Replay", |ui| {
            row(ui, "Keep the last", |ui| {
                choice(
                    ui,
                    "Keep the last",
                    &mut self.draft.buffer.seconds,
                    &BUFFER_LENGTHS,
                    |s| format::length(*s),
                );
            });
            row(ui, "Memory", |ui| {
                let plan = controller.ram_plan(&self.draft);
                let needed = format::size(plan.needed);
                if plan.fits() {
                    ui.label(format!("Uses up to {needed}"));
                } else {
                    let text = format!(
                        "Needs {needed}, but the limit is {}, so it will hold less",
                        format::size(plan.limit)
                    );
                    let colour = ui.visuals().error_fg_color;
                    ui.label(RichText::new(text).color(colour));
                }
            });
            row(ui, "Memory limit", |ui| {
                let mut is_automatic = self.draft.buffer.max_ram_mib.is_none();
                if ui.checkbox(&mut is_automatic, "Automatic").changed() {
                    let automatic = controller.ram_plan(&self.draft).limit >> 20;
                    self.draft.buffer.max_ram_mib =
                        (!is_automatic).then(|| u32::try_from(automatic).unwrap_or(1024).max(64));
                }
                if let Some(limit) = &mut self.draft.buffer.max_ram_mib {
                    let drag = egui::DragValue::new(limit).range(64..=262_144).speed(16);
                    ui.add(drag.suffix(" MB"));
                }
            });
        });

        section(ui, "When to record", |ui| {
            self.when_to_record(ui, controller)
        });
        self.app_tiles.show(ui, controller, &mut self.draft.apps);

        section(ui, "Picture", |ui| {
            row(ui, "Size", |ui| {
                let sizes = [
                    Resolution::Native,
                    Resolution::P2160,
                    Resolution::P1440,
                    Resolution::P1080,
                    Resolution::P720,
                ];
                choice(
                    ui,
                    "Size",
                    &mut self.draft.video.resolution,
                    &sizes,
                    resolution_name,
                );
            });
            row(ui, "Frames per second", |ui| {
                choice(
                    ui,
                    "Frames per second",
                    &mut self.draft.video.fps,
                    &FRAME_RATES,
                    u32::to_string,
                );
            });
            row(ui, "Quality", |ui| {
                let mut mbps = self.draft.video.bitrate_kbps / 1000;
                let slider = Slider::new(&mut mbps, 1..=150)
                    .logarithmic(true)
                    .suffix(" Mbps");
                if ui.add(slider).changed() {
                    self.draft.video.bitrate_kbps = mbps * 1000;
                }
            });
            row(ui, "Format", |ui| {
                choice(
                    ui,
                    "Format",
                    &mut self.draft.video.codec,
                    &[Codec::H264, Codec::Hevc],
                    |c| match c {
                        Codec::H264 => "H.264, plays everywhere".into(),
                        Codec::Hevc => "HEVC, looks better at the same size".into(),
                    },
                );
            });
            row(ui, "Mouse pointer", |ui| {
                ui.checkbox(&mut self.draft.capture.show_cursor, "Record it");
            });
        });

        self.sound_devices.refresh(ui);
        section(ui, "Sound", |ui| {
            row(ui, "System sound", |ui| {
                ui.checkbox(&mut self.draft.audio.system, "Record what you hear");
            });
            let audio = &mut self.draft.audio;
            if audio.system {
                row(ui, "Whose sound", |ui| {
                    let chosen = &mut audio.only_chosen_apps;
                    choice(ui, "Whose sound", chosen, &[false, true], |only| {
                        let text = if *only {
                            "Only chosen apps"
                        } else {
                            "Every app"
                        };
                        text.into()
                    });
                });
            }
            // Apps are heard whichever device they play on.
            if audio.system && !audio.only_chosen_apps && audio.voice_app.is_none() {
                row(ui, "Listen to", |ui| {
                    let chosen = &mut self.draft.audio.system_device;
                    self.sound_devices.menu(ui, AudioSource::System, chosen);
                });
            }
            row(ui, "Microphone", |ui| {
                ui.checkbox(&mut self.draft.audio.microphone, "Record your voice")
                    .on_hover_text("Kept as a separate track, so it can be turned down later");
            });
            if self.draft.audio.microphone {
                row(ui, "Listen to", |ui| {
                    let chosen = &mut self.draft.audio.microphone_device;
                    self.sound_devices.menu(ui, AudioSource::Microphone, chosen);
                });
                row(ui, "Background noise", |ui| {
                    let clean = &mut self.draft.audio.microphone_clean_up;
                    ui.checkbox(clean, "Remove it from your voice")
                        .on_hover_text("Takes out fans, keys and hum. This happens on your computer, and cannot be undone in clips you have saved.");
                });
                row(ui, "Push to talk", |ui| self.push_to_talk(ui, controller));
            }
            row(ui, "Voice chat", |ui| {
                let voice_app = &mut self.draft.audio.voice_app;
                let mut is_apart = voice_app.is_some();
                let hint = "Records the people you talk to separately from the other sounds, so that they can be turned down or left out later";
                if ui
                    .checkbox(&mut is_apart, "Keep it on its own track")
                    .on_hover_text(hint)
                    .changed()
                {
                    *voice_app = is_apart.then(|| VOICE_APP.to_owned());
                }
                if let Some(app) = voice_app {
                    let mut names = self.sound_tiles.names(controller);
                    names.retain(|n| Apps::is_name(n));
                    for name in [VOICE_APP, app.as_str()] {
                        if !names.iter().any(|n| n == name) {
                            names.push(name.to_owned());
                        }
                    }
                    names.sort_by_cached_key(|n| n.to_lowercase());
                    choice(ui, "Voice chat app", app, &names, |n| shorten(n, 30));
                }
            });
        });
        if self.draft.audio.system && self.draft.audio.only_chosen_apps {
            let list = &mut self.draft.audio.chosen_apps;
            let text = "Tick the apps to hear. Everything else, such as music and notifications, stays out of your clips.";
            ui.push_id("sound", |ui| {
                self.sound_tiles.tick(ui, controller, list, text);
            });
        }

        section(ui, "Clips", |ui| {
            row(ui, "Folder", |ui| {
                let folder = controller.folder(&self.draft);
                if ui.button("Choose").clicked() && self.picked_folder.is_none() {
                    self.picked_folder = Some(ask_for_folder(
                        ui.ctx().clone(),
                        "Choose where to save clips",
                    ));
                }
                ui.add(Label::new(folder.display().to_string()).truncate());
            });
            row(ui, "Names start with", |ui| {
                let name = &mut self.draft.output.name_prefix;
                ui.add(
                    TextEdit::singleline(name)
                        .char_limit(40)
                        .desired_width(200.0),
                );
            });
            row(ui, "Notification", |ui| {
                ui.checkbox(
                    &mut self.draft.output.notify,
                    "Tell me when a clip is saved",
                );
            });
            row(ui, "Old clips", |ui| self.old_clips(ui, controller));
            if self.draft.output.tidy_after_days.is_some() {
                row(ui, "", |ui| {
                    let text = "Clips with a star, a tag, a new name or a place in a project always stay, and so do exports.";
                    ui.label(RichText::new(text).weak());
                });
            }
        });

        self.shortcuts(ui, controller);
        section(ui, "About", |ui| {
            row(ui, "Open source parts", |ui| {
                self.shows_licences |= ui.button("Show licences").clicked();
            });
        });
    }

    fn shortcuts(&mut self, ui: &mut Ui, controller: &Controller) {
        section(ui, "Shortcuts", |ui| {
            row(ui, "Save the last", |ui| {
                let longest = self.draft.buffer.seconds.min(MAX_BUFFER_SECS);
                let lengths: Vec<_> = RECENT_LENGTHS
                    .into_iter()
                    .filter(|s| *s <= longest)
                    .collect();
                choice(
                    ui,
                    "Save the last",
                    &mut self.draft.hotkeys.save_recent_secs,
                    &lengths,
                    |s| format::length(*s),
                );
                self.shortcut_button(ui, controller, Shortcut::SaveRecent);
            });
            row(ui, "Save everything", |ui| {
                self.shortcut_button(ui, controller, Shortcut::SaveAll);
            });
            row(ui, "Start and stop recording", |ui| {
                self.shortcut_button(ui, controller, Shortcut::Record);
            });
            row(ui, "Bookmark a moment", |ui| {
                self.shortcut_button(ui, controller, Shortcut::Bookmark);
                ui.label("Marks it on the wave bar and in clips, without saving");
            });
        });
        if let Some(error) = &self.key_error {
            let colour = ui.visuals().error_fg_color;
            ui.label(RichText::new(error).color(colour));
        }
        ui.add_space(20.0);
    }

    fn push_to_talk(&mut self, ui: &mut Ui, controller: &Controller) {
        let key = &mut self.draft.audio.push_to_talk;
        let mut is_on = key.is_some();
        let hint = "The key goes on working in your game";
        let text = "Only record while you hold";
        if ui.checkbox(&mut is_on, text).on_hover_text(hint).changed() {
            *key = is_on.then(TalkKey::default);
            self.is_choosing_talk_key &= is_on;
        }
        let Some(key) = key else { return };
        let text = if self.is_choosing_talk_key {
            "Press a key or mouse button, or Esc".into()
        } else {
            key.to_string()
        };
        let button = Button::selectable(self.is_choosing_talk_key, text).frame_when_inactive(true);
        let was_choosing = self.is_choosing_talk_key;
        if ui.add(button).on_hover_text("Click to change it").clicked() {
            self.stop_listening(controller);
            self.is_choosing_talk_key = !was_choosing;
        } else if was_choosing {
            match pressed_talk_key(ui) {
                None => {}
                Some(Err(reason)) => self.key_error = Some(reason),
                Some(Ok(chosen)) => {
                    *key = chosen.unwrap_or(*key);
                    self.key_error = None;
                    self.is_choosing_talk_key = false;
                }
            }
        }
    }

    fn old_clips(&mut self, ui: &mut Ui, controller: &Controller) {
        let folder = controller.folder(&self.draft);
        let days = &mut self.draft.output.tidy_after_days;
        let mut is_on = days.is_some();
        let text = "Move to the Recycle Bin after";
        if ui.checkbox(&mut is_on, text).changed() {
            *days = is_on.then_some(30);
        }
        let Some(days) = days else { return };
        choice(ui, "Age of old clips", days, &TIDY_DAYS, |d| match d {
            365 => "a year".into(),
            d => format!("{d} days"),
        });
        // Counted in the background, as every clip has to be opened.
        let wanted = (folder, *days);
        if self.old.as_ref().is_none_or(|(for_, _, _)| *for_ != wanted) {
            let (sender, counted) = std::sync::mpsc::channel();
            let (projects, ctx) = (controller.projects_folder(), ui.ctx().clone());
            let (folder, days) = wanted.clone();
            std::thread::spawn(move || {
                let old = old_clips(&folder, &projects, days);
                let _ = sender.send((old.len(), old.iter().map(|f| f.bytes).sum()));
                ctx.request_repaint();
            });
            self.old = Some((wanted, counted, None));
        }
        if let Some((_, counted, found)) = &mut self.old {
            *found = counted.try_recv().ok().or(*found);
            let text = match found {
                None => "Counting".into(),
                Some((0, _)) => "None are that old yet".into(),
                Some((1, bytes)) => format!("1 clip is that old, {}", format::size(*bytes)),
                Some((n, bytes)) => format!("{n} clips are that old, {}", format::size(*bytes)),
            };
            ui.label(RichText::new(text).weak());
        }
    }

    fn startup(&mut self, ui: &mut Ui, controller: &Controller) {
        let state = *self
            .startup
            .get_or_insert_with(|| controller.startup_state());
        let mut starts = state == StartupState::On;
        let text = "Start in the tray when you sign in";
        if ui.checkbox(&mut starts, text).changed() {
            self.startup_error = controller.start_with_windows(starts).err();
            self.startup = None;
        }
        if let Some(error) = &self.startup_error {
            let colour = ui.visuals().error_fg_color;
            ui.label(RichText::new(error).color(colour));
        } else if state == StartupState::Blocked {
            ui.label(RichText::new("Turned off in Windows' startup apps").weak());
        }
    }

    fn when_to_record(&mut self, ui: &mut Ui, controller: &Controller) {
        row(ui, "Apps", |ui| {
            let modes = [AppMode::Always, AppMode::Only, AppMode::Except];
            choice(ui, "Apps", &mut self.draft.apps.mode, &modes, |m| match m {
                AppMode::Always => "All the time".into(),
                AppMode::Only => "Only for chosen apps".into(),
                AppMode::Except => "Except for chosen apps".into(),
            });
        });
        if self.draft.apps.mode != AppMode::Always {
            row(ui, "Detected games", |ui| {
                // What it does to the list differs.
                let apps = &mut self.draft.apps;
                let (is_on, text) = if apps.mode == AppMode::Only {
                    let text = "Add them by themselves, and record when one starts";
                    (&mut apps.add_games, text)
                } else {
                    let text = "Only record games from Steam, Epic and GOG";
                    (&mut apps.games, text)
                };
                ui.checkbox(is_on, text)
                    .on_hover_text("Finds the games from Steam, Epic and GOG on this PC, also those you install later. For games from elsewhere, tick them below.");
                let found = match self.app_tiles.games(controller) {
                    0 => "None found".into(),
                    1 => "1 found".into(),
                    n => format!("{n} found"),
                };
                ui.label(RichText::new(found).weak());
            });
        }
        if controller.power().has_battery {
            row(ui, "On battery", |ui| {
                choice(
                    ui,
                    "On battery",
                    &mut self.draft.power.only_plugged_in,
                    &[false, true],
                    |only| {
                        if *only {
                            "Pause until plugged in".into()
                        } else {
                            "Record as usual".into()
                        }
                    },
                );
            });
            if self.draft.power.only_plugged_in {
                row(ui, "", |ui| {
                    let text = "This comes before the choice of apps. Unplugging finishes a recording. Plugging in starts the replay afresh, so save what you want to keep first.";
                    ui.add(Label::new(text).wrap());
                });
            }
        }
    }

    fn shortcut_button(&mut self, ui: &mut Ui, controller: &Controller, shortcut: Shortcut) {
        let is_listening = self.listening == Some(shortcut);
        let text = if is_listening {
            "Press the new keys, or Esc".into()
        } else {
            self.shortcut(shortcut).to_string()
        };
        let button = Button::selectable(is_listening, text).frame_when_inactive(true);
        let response = ui.add(button).on_hover_text("Click to change");
        if response.clicked() {
            if is_listening {
                self.stop_listening(controller);
            } else {
                self.key_error = None;
                self.is_choosing_talk_key = false;
                self.listening = Some(shortcut);
                controller.suspend_hotkeys(true);
            }
        }
    }

    fn shortcut(&mut self, shortcut: Shortcut) -> &mut Hotkey {
        match shortcut {
            Shortcut::SaveRecent => &mut self.draft.hotkeys.save_recent,
            Shortcut::SaveAll => &mut self.draft.hotkeys.save_all,
            Shortcut::Record => &mut self.draft.hotkeys.toggle_recording,
            Shortcut::Bookmark => &mut self.draft.hotkeys.bookmark,
        }
    }

    fn listen_for_keys(&mut self, ui: &Ui, controller: &Controller) {
        let Some(shortcut) = self.listening else {
            return;
        };
        let pressed = ui.input_mut(|i| {
            let at = i.events.iter().position(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })?;
            match i.events.remove(at) {
                egui::Event::Key { key, modifiers, .. } => Some((key, modifiers)),
                _ => None,
            }
        });
        let Some((key, modifiers)) = pressed else {
            return;
        };
        if key == Key::Escape {
            return self.stop_listening(controller);
        }
        match hotkey_from(key, modifiers) {
            Ok(hotkey) => {
                *self.shortcut(shortcut) = hotkey;
                self.stop_listening(controller);
            }
            Err(reason) => self.key_error = Some(reason),
        }
    }

    pub fn stop_listening(&mut self, controller: &Controller) {
        self.is_choosing_talk_key = false;
        if self.listening.take().is_some() {
            self.key_error = None;
            controller.suspend_hotkeys(false);
        }
    }

    fn take_picked_folder(&mut self) {
        if let Some(answer) = self.picked_folder.as_ref().map(Receiver::try_recv) {
            match answer {
                Ok(folder) => {
                    if folder.is_some() {
                        self.draft.output.directory = folder;
                    }
                    self.picked_folder = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.picked_folder = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn apply_bar(&mut self, ui: &mut Ui, controller: &Controller, config: &Config) {
        ui.horizontal(|ui| {
            if main_button(ui, "Apply changes").clicked() {
                self.stop_listening(controller);
                self.draft_error = match controller.apply(self.draft.clone()) {
                    Ok(()) => None,
                    Err(e) => Some(e.to_string()),
                };
            }
            if ui.button("Undo changes").clicked() {
                self.stop_listening(controller);
                self.draft = config.clone();
                self.draft_error = None;
            }
            let restarts = self.draft.video != config.video || self.draft.capture != config.capture;
            if let Some(error) = &self.draft_error {
                let colour = ui.visuals().error_fg_color;
                ui.add(Label::new(RichText::new(error).color(colour)).wrap());
            } else if restarts {
                let text = "Clears what is in memory, because the picture changes.";
                ui.add(Label::new(text).wrap());
            }
        });
    }
}

/// Offers a new version, if there is one.
fn update_offer(ui: &mut Ui, controller: &Controller) {
    let state = controller.update_state();
    let (release, part) = match &state {
        UpdateState::Downloading(release, part) => (release, Some(*part)),
        state => match state.release() {
            Some(release) => (release, None),
            None => return,
        },
    };
    ui.add_space(6.0);
    let frame = Frame::group(ui.style()).inner_margin(Margin::same(16));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width().min(640.0));
        ui.heading(format!("Slipstream {} is available", release.version));
        if !release.notes.is_empty() {
            ui.add(Label::new(&release.notes).wrap());
        }
        ui.add_space(6.0);
        if let Some(part) = part {
            ui.add(egui::ProgressBar::new(part).text("Downloading"));
            return;
        }
        ui.horizontal(|ui| {
            if main_button(ui, "Update and restart").clicked()
                && let Some(updater) = controller.updater()
            {
                updater.install();
            }
            ui.label("Clears the replay, so save what you need first.");
        });
        if let UpdateState::Failed(reason, _) = &state {
            let colour = ui.visuals().error_fg_color;
            ui.add(
                Label::new(RichText::new(format!("Not updated: {reason}")).color(colour)).wrap(),
            );
        }
    });
    ui.add_space(10.0);
}

fn resolution_name(resolution: &Resolution) -> String {
    match resolution {
        Resolution::Native => "Same as the screen".into(),
        Resolution::P2160 => "4K (2160p)".into(),
        Resolution::P1440 => "2K (1440p)".into(),
        Resolution::P1080 => "1080p".into(),
        Resolution::P720 => "720p".into(),
        Resolution::Custom { width, height } => format!("{width} × {height}"),
    }
}

fn hotkey_from(key: Key, modifiers: egui::Modifiers) -> Result<Hotkey, String> {
    let mut text = String::new();
    for (on, name) in [
        (modifiers.ctrl, "Ctrl+"),
        (modifiers.alt, "Alt+"),
        (modifiers.shift, "Shift+"),
    ] {
        if on {
            text += name;
        }
    }
    text += key.name();
    text.parse().map_err(|e| format!("{text}: {e}"))
}

/// The key or mouse button that was just pressed. `Ok(None)` is Esc, which
/// changes nothing.
fn pressed_talk_key(ui: &Ui) -> Option<Result<Option<TalkKey>, String>> {
    let name = ui.input(|i| {
        let held = [
            (i.modifiers.ctrl, "Ctrl"),
            (i.modifiers.alt, "Alt"),
            (i.modifiers.shift, "Shift"),
        ];
        let pressed = i.events.iter().find_map(|e| match e {
            egui::Event::Key {
                key, pressed: true, ..
            } => Some(match key {
                Key::CapsLock => "Caps Lock",
                key => key.name(),
            }),
            egui::Event::PointerButton {
                button,
                pressed: true,
                ..
            } => match button {
                PointerButton::Middle => Some("Middle mouse button"),
                PointerButton::Extra1 => Some("Mouse button 4"),
                PointerButton::Extra2 => Some("Mouse button 5"),
                _ => None,
            },
            _ => None,
        });
        pressed.or_else(|| {
            held.iter()
                .find(|(is_held, _)| *is_held)
                .map(|(_, name)| *name)
        })
    })?;
    if name == Key::Escape.name() {
        return Some(Ok(None));
    }
    let unusable = |_| {
        format!(
            "{name} cannot be used. Choose a letter, a digit, F1 to F24, Ctrl, Alt, Shift, Caps Lock, Space or an extra mouse button."
        )
    };
    Some(name.parse().map(Some).map_err(unusable))
}

/// Asks on a separate thread, so the window keeps working meanwhile.
pub fn ask_for_folder(ctx: egui::Context, title: &'static str) -> Receiver<Option<PathBuf>> {
    let (answer, receiver) = channel();
    std::thread::spawn(move || {
        let _ = answer.send(pick_folder(title).ok().flatten());
        ctx.request_repaint();
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_hotkeys() {
        let ctrl_alt = egui::Modifiers {
            ctrl: true,
            alt: true,
            ..Default::default()
        };
        let text = |k, m| hotkey_from(k, m).map(|h| h.to_string());
        assert_eq!(text(Key::F9, ctrl_alt), Ok("Ctrl+Alt+F9".into()));
        assert_eq!(text(Key::Num5, ctrl_alt), Ok("Ctrl+Alt+5".into()));
        assert_eq!(text(Key::S, ctrl_alt), Ok("Ctrl+Alt+S".into()));
        assert!(text(Key::S, egui::Modifiers::NONE).is_err());
        assert!(text(Key::Space, ctrl_alt).is_err());
    }
}
