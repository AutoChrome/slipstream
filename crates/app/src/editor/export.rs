//! The window that asks how to export, and then shows how far it is.

use eframe::egui::{Grid, Label, ProgressBar, RichText, Slider, TextEdit, Ui};
use slipstream_core::Ticks;
use slipstream_core::config::Codec;
use slipstream_editor::{ExportSettings, Progress, copy_start};
use slipstream_project::Project;
use slipstream_shell::{open_file, show_in_folder};

use super::Open;
use crate::controller::Controller;
use crate::widgets::{choice, main_button, modal, row};
use crate::window::{App, Go};

pub struct ExportDialog {
    name: String,
    size: (u32, u32),
    sizes: Vec<(u32, u32)>,
    fps: u32,
    mbps: u32,
    codec: Codec,
    /// If the picture can be copied: how much earlier it would start.
    copy: Option<Ticks>,
    copies: bool,
}

impl ExportDialog {
    pub fn new(project: &Project, name: &str) -> Self {
        let full = (project.width, project.height);
        let short = full.0.min(full.1);
        let smaller = [2160, 1440, 1080, 720]
            .into_iter()
            .filter(|s| *s < short)
            .map(|s| {
                let scaled = |n: u32| (n * s / short).div_ceil(2) * 2;
                (scaled(full.0), scaled(full.1))
            });
        let first = project.clips().find(|c| c.picture().is_some());
        let copy = copy_start(project)
            .zip(first)
            .map(|(start, c)| c.from - start);
        Self {
            name: name.into(),
            size: full,
            sizes: std::iter::once(full).chain(smaller).collect(),
            fps: project.fps,
            mbps: suggested_mbps(full, project.fps),
            codec: Codec::H264,
            copy,
            copies: copy.is_some(),
        }
    }
}

/// Enough that fast games still look good.
fn suggested_mbps((width, height): (u32, u32), fps: u32) -> u32 {
    let pixels = f64::from(width) * f64::from(height);
    // Twice the frames do not need twice the data.
    let rate = (f64::from(fps) / 60.0).powf(0.7);
    ((pixels * rate * 9.0 / 1e6).round() as u32).clamp(4, 120)
}

impl Open {
    pub(super) fn export_dialog(&mut self, ui: &Ui, app: &mut App<'_>) {
        let Some(mut dialog) = self.export.take() else {
            return;
        };
        let mut is_open = true;
        let modal = modal(ui, "export").show(ui.ctx(), |ui| {
            ui.set_width(460.0);
            match app.controller.export_progress() {
                Some(progress) => is_open = show_progress(ui, app, &progress),
                None => is_open = self.ask_how(ui, app.controller, &mut dialog),
            }
        });
        if is_open && !modal.should_close() {
            self.export = Some(dialog);
        } else {
            // One still running goes on, and shows in the bar above.
            app.controller.dismiss_export();
        }
    }

    fn ask_how(&self, ui: &mut Ui, controller: &Controller, dialog: &mut ExportDialog) -> bool {
        ui.heading("Export video");
        let copies = dialog.copies && dialog.copy.is_some();
        Grid::new("export").num_columns(2).spacing([20.0, 8.0]).show(ui, |ui| {
            row(ui, "Name", |ui| {
                let name = TextEdit::singleline(&mut dialog.name).char_limit(60);
                ui.add(name.desired_width(280.0));
            });
            if let Some(extra) = dialog.copy {
                row(ui, "Picture", |ui| {
                    ui.vertical(|ui| {
                        ui.checkbox(&mut dialog.copies, "Keep the original quality");
                        let text = if extra > Ticks::from_millis(20) {
                            format!(
                                "Takes a moment, and loses nothing. Starts {:.1} s earlier than you cut it.",
                                extra.as_secs_f64()
                            )
                        } else {
                            "Takes a moment, and loses nothing.".into()
                        };
                        ui.add(Label::new(RichText::new(text).small().weak()).wrap());
                    });
                });
            }
            if copies {
                return;
            }
            row(ui, "Size", |ui| {
                let before = dialog.size;
                choice(ui, "Size", &mut dialog.size, &dialog.sizes, |(w, h)| {
                    format!("{w} × {h}")
                });
                if dialog.size != before {
                    dialog.mbps = suggested_mbps(dialog.size, dialog.fps);
                }
            });
            row(ui, "Frames per second", |ui| {
                let before = dialog.fps;
                let rates: Vec<u32> = [24, 30, 60, 120]
                    .into_iter()
                    .filter(|f| *f < self.history.project().fps)
                    .chain([self.history.project().fps])
                    .collect();
                choice(ui, "Export frames", &mut dialog.fps, &rates, u32::to_string);
                if dialog.fps != before {
                    dialog.mbps = suggested_mbps(dialog.size, dialog.fps);
                }
            });
            row(ui, "Quality", |ui| {
                let slider = Slider::new(&mut dialog.mbps, 1..=150).logarithmic(true);
                ui.add(slider.suffix(" Mbps"));
            });
            row(ui, "Format", |ui| {
                let codecs = [Codec::H264, Codec::Hevc];
                choice(ui, "Export format", &mut dialog.codec, &codecs, |c| match c {
                    Codec::H264 => "H.264, plays everywhere".into(),
                    Codec::Hevc => "HEVC, smaller files".into(),
                });
            });
        });
        let folder = controller.folder(&controller.config());
        let text = format!("Goes to {}", folder.display());
        ui.add(Label::new(RichText::new(text).small().weak()).truncate());
        ui.horizontal(|ui| {
            let has_name = !dialog.name.trim().is_empty();
            let exports = ui.add_enabled_ui(has_name, |ui| main_button(ui, "Export"));
            if exports.inner.clicked() {
                let settings = ExportSettings {
                    dir: folder,
                    name: dialog.name.trim().into(),
                    codec: dialog.codec,
                    width: dialog.size.0,
                    height: dialog.size.1,
                    fps: dialog.fps,
                    bitrate_kbps: dialog.mbps * 1000,
                    copy_video: copies,
                };
                controller.start_export(self.history.project().clone(), settings);
            }
            !ui.button("Cancel").clicked()
        })
        .inner
    }
}

/// Returns false once the user is done with it.
fn show_progress(ui: &mut Ui, app: &mut App<'_>, progress: &Progress) -> bool {
    let controller = app.controller;
    match &progress.result {
        None => {
            ui.heading("Exporting");
            ui.add(ProgressBar::new(progress.done).show_percentage());
            ui.label("You can close this, and even the window. The export goes on.");
            ui.horizontal(|ui| {
                if ui.button("Stop export").clicked() {
                    controller.cancel_export();
                }
                !ui.button("Close").clicked()
            })
            .inner
        }
        Some(Ok(path)) => {
            ui.heading("Export finished");
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            ui.add(Label::new(name).truncate());
            ui.horizontal(|ui| {
                if main_button(ui, "Play").clicked() {
                    let _ = open_file(path);
                }
                if ui.button("Show in folder").clicked() {
                    let _ = show_in_folder(path);
                }
                if ui.button("Share").clicked() {
                    app.go = Some(Go::Share(path.clone()));
                    return false;
                }
                !ui.button("Done").clicked()
            })
            .inner
        }
        Some(Err(_)) if progress.is_cancelled => false,
        Some(Err(reason)) => {
            ui.heading("Export failed");
            ui.colored_label(ui.visuals().error_fg_color, reason);
            !ui.button("Close").clicked()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_are_sensible() {
        assert_eq!(suggested_mbps((1920, 1080), 60), 19);
        assert_eq!(suggested_mbps((640, 360), 30), 4);
        assert_eq!(suggested_mbps((3840, 2160), 240), 120);
        let dialog = ExportDialog::new(&Project::new(2560, 1440, 60), "x");
        assert_eq!(dialog.sizes, [(2560, 1440), (1920, 1080), (1280, 720)]);
        assert_eq!(dialog.copy, None);
    }
}
