//! The first page: what is in memory, saving it, and the latest clips.

use std::time::{Duration, Instant};

use eframe::egui::{Align, ComboBox, Label, Layout, RichText, ScrollArea, Ui};
use slipstream_capture::{WindowInfo, open_windows};
use slipstream_core::config::{AppMode, Config};
use slipstream_engine::{Source, State, Status};
use slipstream_shell::{open_file, show_in_folder};
use slipstream_win::adapters;

use crate::clips::{Cards, Library, none_yet};
use crate::controller::{Controller, Notice};
use crate::preview::Preview;
use crate::theme::{PALE_BLUE, WHITE, YELLOW, bold, regular};
use crate::widgets::{describe_menu, on_blue, shorten, sign, style_for_blue};
use crate::window::{App, Go, Page};
use crate::{format, strip};

/// How long lists of screens and windows are used before looking again.
const REFRESH: Duration = Duration::from_secs(3);

struct Screen {
    name: String,
    label: String,
}

pub struct ReplayPage {
    /// Seconds chosen on the strip.
    selected: u32,
    screens: Vec<Screen>,
    windows: Vec<WindowInfo>,
    sources_read: Instant,
    preview: Preview,
}

impl ReplayPage {
    pub fn new(config: &Config) -> Self {
        Self {
            selected: config.hotkeys.save_recent_secs.min(config.buffer.seconds),
            screens: screens(),
            windows: vec![],
            sources_read: Instant::now(),
            preview: Preview::default(),
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        app: &mut App<'_>,
        library: &mut Library,
        cards: &mut Cards,
    ) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            sign(ui, |ui| self.footage(ui, app.controller));
            ui.add_space(14.0);
            if library.files.is_empty() {
                none_yet(ui, app);
                return;
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new("Latest clips").font(bold(20.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("All clips").clicked() {
                        app.go = Some(Go::Page(Page::Clips));
                    }
                });
            });
            ui.add_space(4.0);
            library.read_facts(ui.ctx());
            ui.spacing_mut().item_spacing.y = 18.0;
            let columns = Cards::columns(ui);
            let latest: Vec<_> = library.files.iter().take(columns * 2).cloned().collect();
            for files in latest.chunks(columns) {
                // Choosing several belongs to the page with all of them.
                cards.tags.selected = None;
                cards.row(ui, app, library, files);
            }
        });
    }

    fn footage(&mut self, ui: &mut Ui, controller: &Controller) {
        let status = controller.status();
        let config = controller.config();
        let is_active = matches!(
            status.state,
            State::Starting | State::Recording | State::Retrying(_)
        );
        ui.horizontal(|ui| {
            let word = match status.state {
                State::Starting => "Replay is starting",
                State::Recording => "Replay is on",
                State::Paused => "Replay is paused",
                State::Retrying(_) | State::WindowClosed => "Replay is off",
            };
            ui.label(RichText::new(word).font(bold(26.0)).color(WHITE));
            ui.add_space(8.0);
            if config.apps.mode == AppMode::Only {
                if let Some(app) = controller.followed_app() {
                    let name = RichText::new(shorten(&app, 44)).font(regular(17.0));
                    ui.label(name.color(WHITE));
                }
            } else {
                self.source_menu(ui, controller);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // It resumes by itself later.
                if controller.hold().is_some() {
                    return;
                }
                let (text, hint) = if is_active {
                    ("Pause", "What is in memory stays until you resume")
                } else {
                    ("Resume", "Clears what is in memory and starts afresh")
                };
                if on_blue(ui, text, 15.0, false).on_hover_text(hint).clicked() {
                    controller.toggle_pause();
                }
            });
        });
        ui.add_space(6.0);
        self.preview.show(ui, controller, &status);
        ui.add_space(8.0);
        strip::show(ui, &status, config.buffer.seconds, &mut self.selected);
        ui.add_space(8.0);

        let held = status.held().as_secs_f64() as u32;
        ui.horizontal(|ui| {
            ui.add_enabled_ui(held > 0, |ui| {
                let length = format::length(self.selected.min(held.max(1)));
                if on_blue(ui, &format!("Save last {length}"), 19.0, true).clicked() {
                    controller.save_now(Some(self.selected));
                }
                let all = format!("Save all {}", format::length(held));
                if on_blue(ui, &all, 19.0, false).clicked() {
                    controller.save_now(None);
                }
            });
            ui.add_enabled_ui(is_active, |ui| {
                let hint = "Marks this moment, so you can find it again";
                let button = on_blue(ui, "Bookmark", 19.0, false);
                if button.on_hover_text(hint).clicked() {
                    controller.bookmark_now();
                }
            });
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let keys = &config.hotkeys;
                let recent = format::length(keys.save_recent_secs);
                for text in [
                    format!("{} saves the last {recent}", keys.save_recent),
                    format!("{} saves everything", keys.save_all),
                    format!("{} marks a moment", keys.bookmark),
                ] {
                    ui.label(RichText::new(text).font(regular(13.0)).color(PALE_BLUE));
                }
            });
        });
        Self::messages(ui, controller, &status, &config);
    }

    fn source_menu(&mut self, ui: &mut Ui, controller: &Controller) {
        let source = controller.source();
        let current = match &source {
            Source::Screen(name) => self
                .screens
                .iter()
                .find(|s| Some(&s.name) == name.as_ref())
                .or(self.screens.first())
                .map_or("Screen".into(), |s| s.label.clone()),
            Source::Window(id) => {
                if !self.windows.iter().any(|w| w.id == *id) && self.sources_are_old() {
                    self.read_sources();
                }
                let window = self.windows.iter().find(|w| w.id == *id);
                window.map_or("a window".into(), |w| shorten(&w.title, 44))
            }
        };
        let mut chosen = None;
        style_for_blue(ui, |ui| {
            let menu = ComboBox::from_id_salt("source")
                .selected_text(RichText::new(current).font(regular(17.0)).color(WHITE))
                .width(280.0)
                .height(420.0)
                .show_ui(ui, |ui| {
                    // The list opens on the page's own colours, not on blue.
                    let own_style = ui.ctx().global_style();
                    ui.set_style(own_style);
                    if self.sources_are_old() || self.windows.is_empty() {
                        self.read_sources();
                    }
                    for screen in &self.screens {
                        let this = Source::Screen(Some(screen.name.clone()));
                        if ui.selectable_label(source == this, &screen.label).clicked() {
                            chosen = Some(this);
                        }
                    }
                    ui.separator();
                    for window in &self.windows {
                        let this = Source::Window(window.id);
                        let title = shorten(&window.title, 60);
                        if ui.selectable_label(source == this, title).clicked() {
                            chosen = Some(this);
                        }
                    }
                });
            describe_menu(&menu.response, "What to record");
        });
        if let Some(chosen) = chosen.filter(|c| *c != source) {
            controller.set_source(chosen);
            // Choosing something is a clear wish to record it.
            if matches!(
                controller.status().state,
                State::Paused | State::WindowClosed
            ) {
                controller.resume_replay();
            }
        }
    }

    fn sources_are_old(&self) -> bool {
        self.sources_read.elapsed() > REFRESH
    }

    fn read_sources(&mut self) {
        self.screens = screens();
        self.windows = open_windows();
        self.windows.retain(|w| w.title != "Slipstream");
        self.sources_read = Instant::now();
    }

    fn messages(ui: &mut Ui, controller: &Controller, status: &Status, config: &Config) {
        let mut problems = vec![];
        match &status.state {
            State::Retrying(reason) => {
                problems.push(format!(
                    "The screen cannot be captured: {reason}. Trying again every few seconds."
                ));
            }
            State::WindowClosed if config.apps.mode != AppMode::Only => problems.push(
                "The window has closed. You can still save what was recorded before resuming."
                    .into(),
            ),
            _ => {}
        }
        problems.extend(controller.hold().map(|h| h.explanation()));
        problems.extend(status.audio_problems.iter().cloned());
        if status.is_byte_limited {
            problems.push(format!(
                "The memory limit is keeping this shorter than {}. Lower the quality or raise the limit in Settings.",
                format::length(config.buffer.seconds)
            ));
        }
        if status.recently_dropped > 0 {
            problems.push(format!(
                "The graphics card could not keep up, and {} frames were lost in the last minute. Try a lower size or frame rate.",
                status.recently_dropped
            ));
        }
        if let Some(lost) = status
            .recording
            .as_ref()
            .map(|r| r.lost_seconds)
            .filter(|n| *n > 0)
        {
            problems.push(format!(
                "The disk could not keep up, and {} of the recording were lost. Try a lower quality.",
                format::length(u32::try_from(lost).unwrap_or(u32::MAX))
            ));
        }
        for key in controller.unavailable_hotkeys() {
            problems.push(format!(
                "{key} does not work, because another program uses it. Choose another in Settings."
            ));
        }
        for problem in problems {
            ui.add_space(4.0);
            ui.add(Label::new(RichText::new(problem).color(YELLOW)).wrap());
        }

        if status.saving > 0 {
            ui.add_space(4.0);
            ui.label(RichText::new("Saving").color(WHITE));
            return;
        }
        let Some(notice) = controller.notice() else {
            return;
        };
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| match notice {
            Notice::Saved(clip) => {
                let length = format::length(clip.length.as_secs_f64().round() as u32);
                ui.label(RichText::new(format!("Saved {length}")).color(WHITE));
                if on_blue(ui, "Play", 14.0, false).clicked() {
                    let _ = open_file(&clip.path);
                }
                if on_blue(ui, "Show in folder", 14.0, false).clicked() {
                    let _ = show_in_folder(&clip.path);
                }
            }
            Notice::Problem(text) => {
                ui.label(RichText::new(text).color(YELLOW));
                if on_blue(ui, "Dismiss", 14.0, false).clicked() {
                    controller.dismiss_notice();
                }
            }
        });
    }
}

fn screens() -> Vec<Screen> {
    let outputs = adapters().into_iter().flatten().flat_map(|a| a.outputs);
    outputs
        .enumerate()
        .map(|(n, o)| Screen {
            label: format!("Screen {} ({} × {})", n + 1, o.width, o.height),
            name: o.device_name,
        })
        .collect()
}
