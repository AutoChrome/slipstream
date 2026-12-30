//! The window that shortens a clip, without a project and without encoding.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{
    self, Align, Button, Color32, CursorIcon, EventFilter, Key, Label, Layout, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use slipstream_core::Ticks;
use slipstream_core::output::{rename_file, write_new_file};
use slipstream_editor::{Player, Size};
use slipstream_mp4::{Cuttable, Mp4Error, set_starred, set_tags};
use slipstream_project::Project;

use crate::clips::{paint_flag, recycle};
use crate::format;
use crate::icons::{self, Icon};
use crate::theme::{DEEP_BLUE, WHITE, YELLOW, bold};
use crate::widgets::{main_button, modal};
use crate::window::{App, Go};

const WIDTH: f32 = 800.0;
const STRIP: f32 = 58.0;
const HANDLE: f32 = 12.0;
/// How close, in points, a bookmark or handle attracts.
const REACH: f32 = 6.0;
const SHORTEST: Ticks = Ticks::from_millis(100);

type Answer<T> = Receiver<Result<T, String>>;

/// What there is to work with, once the file has been read.
struct Source {
    file: Arc<Cuttable>,
    starts: Vec<Ticks>,
    length: Ticks,
    /// One image.
    frame: Ticks,
}

pub struct TrimDialog {
    path: PathBuf,
    reading: Answer<Cuttable>,
    source: Option<Source>,
    /// Of the picture, width by height.
    aspect: f32,
    from: Ticks,
    to: Ticks,
    player: Option<Player>,
    saving: Option<Answer<()>>,
    problem: Option<String>,
}

impl TrimDialog {
    pub fn new(ctx: &egui::Context, path: PathBuf) -> Self {
        let file = path.clone();
        let reading = in_background(ctx, move || {
            let read = File::open(file).map_err(Mp4Error::from);
            match read.and_then(|mut f| Cuttable::read(&mut f)) {
                Ok(Some(source)) => Ok(source),
                Ok(None) => Err("This file can only be shortened in the editor.".into()),
                Err(e) => Err(format!("The clip cannot be read: {e}")),
            }
        });
        Self {
            path,
            reading,
            source: None,
            aspect: 16.0 / 9.0,
            from: Ticks::ZERO,
            to: Ticks::ZERO,
            player: None,
            saving: None,
            problem: None,
        }
    }

    /// Returns false once the user is done with it.
    pub fn show(&mut self, ui: &Ui, app: &mut App<'_>) -> bool {
        self.prepare(ui, app);
        if let Some(saved) = self.saving.as_ref().and_then(|s| s.try_recv().ok()) {
            self.saving = None;
            app.thumbnails.forget(&self.path);
            match saved {
                Ok(()) => return false,
                Err(e) => self.problem = Some(e),
            }
        }
        let mut is_open = true;
        let modal = modal(ui, "trim").show(ui.ctx(), |ui| {
            let screen = ui.ctx().content_rect().size();
            ui.set_width(WIDTH.min(screen.x - 80.0));
            ui.heading("Trim clip");
            let name = self.path.file_stem().unwrap_or_default().to_string_lossy();
            ui.add(Label::new(RichText::new(name).weak()).truncate());
            ui.add_space(4.0);
            if self.source.is_some() {
                self.watch(ui, app, screen.y - 330.0);
                self.strip(ui, app);
                self.controls(ui);
                self.keys(ui);
            } else if self.problem.is_none() {
                ui.label("Reading the clip");
            }
            if let Some(problem) = &self.problem {
                ui.colored_label(ui.visuals().error_fg_color, problem);
            }
            ui.add_space(6.0);
            is_open = self.buttons(ui, app);
        });
        // A file being written is not left alone half done.
        self.saving.is_some() || (is_open && !modal.should_close())
    }

    /// Goes on once the file has been read.
    fn prepare(&mut self, ui: &Ui, app: &App<'_>) {
        if self.source.is_some() || self.problem.is_some() {
            return;
        }
        let media = match app.thumbnails.media(&self.path) {
            None => return,
            Some(Ok(media)) => media,
            Some(Err(e)) => return self.problem = Some(format!("The clip cannot be read: {e}")),
        };
        let file = match self.reading.try_recv() {
            Ok(Ok(file)) => file,
            Ok(Err(e)) => return self.problem = Some(e),
            Err(_) => return,
        };
        let Some(picture) = media.picture else {
            return self.problem = Some("This file has no picture.".into());
        };
        let mut project = Project::new(picture.width, picture.height, picture.fps);
        self.aspect = picture.width as f32 / picture.height.max(1) as f32;
        project.add(media, 0, Ticks::ZERO);
        let ctx = ui.ctx().clone();
        let started = Player::new(Arc::new(project), cfg!(test), move || ctx.request_repaint());
        match started {
            Ok(player) => self.player = Some(player),
            Err(e) => self.problem = Some(format!("The preview could not start: {e}")),
        }
        self.to = file.length();
        self.source = Some(Source {
            starts: file.starts().collect(),
            length: file.length(),
            frame: Ticks::from_units(1, picture.fps),
            file: Arc::new(file),
        });
    }

    fn time(&self) -> Ticks {
        let player = self.player.as_ref();
        player.map_or(self.from, |p| p.status().time)
    }

    fn seek(&self, time: Ticks) {
        if let Some(player) = &self.player {
            player.pause();
            player.seek(time);
        }
    }

    fn toggle_playing(&self) {
        let Some(player) = &self.player else { return };
        let status = player.status();
        if status.is_playing {
            return player.pause();
        }
        // Only the part that is kept.
        if !(self.from..self.to - SHORTEST).contains(&status.time) {
            player.seek(self.from);
        }
        player.play();
    }

    fn set_start(&mut self, wanted: Ticks) {
        let Some(source) = &self.source else { return };
        let latest = self.to - SHORTEST;
        let possible = source.starts.iter().filter(|t| **t <= latest);
        let nearest = possible.min_by_key(|t| (**t - wanted).0.abs());
        self.from = nearest.copied().unwrap_or(Ticks::ZERO);
        self.seek(self.from);
    }

    /// One possible start earlier or later.
    fn step_start(&mut self, later: bool) {
        let Some(source) = &self.source else { return };
        let next = if later {
            source.starts.iter().find(|t| **t > self.from)
        } else {
            source.starts.iter().rfind(|t| **t < self.from)
        };
        if let Some(next) = next {
            self.set_start(*next);
        }
    }

    fn set_end(&mut self, wanted: Ticks) {
        let Some(source) = &self.source else { return };
        self.to = wanted.min(source.length).max(self.from + SHORTEST);
        // The last image that is kept.
        self.seek((self.to - source.frame).max(self.from));
    }

    fn watch(&mut self, ui: &mut Ui, app: &mut App<'_>, most: f32) {
        let Some(player) = &self.player else { return };
        let status = player.status();
        if status.is_playing && status.time >= self.to {
            self.seek(self.from);
        }
        let width = ui.available_width();
        let size = vec2(width, (width * 9.0 / 16.0).min(most).max(120.0));
        let (area, _) = ui.allocate_exact_size(size, Sense::hover());
        ui.painter().rect_filled(area, 6.0, Color32::BLACK);
        let aspect = self.aspect;
        let size = if area.aspect_ratio() > aspect {
            vec2(area.height() * aspect, area.height())
        } else {
            vec2(area.width(), area.width() / aspect)
        };
        let pixels = size * ui.ctx().pixels_per_point();
        let even = |n: f32| ((n / 2.0).round() as u32 * 2).max(2);
        player.set_size(even(pixels.x), even(pixels.y));
        if let Some(image) = &status.image {
            let texture = app.textures.get(ui.ctx(), image);
            let rect = Rect::from_center_size(area.center(), size);
            let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().image(texture, rect, all, Color32::WHITE);
        }
        self.problem = status.problem.or(self.problem.take());
    }

    fn strip(&mut self, ui: &mut Ui, app: &mut App<'_>) {
        let Some(length) = self.source.as_ref().map(|s| s.length) else {
            return;
        };
        let size = vec2(ui.available_width(), STRIP);
        let (whole, _) = ui.allocate_exact_size(size, Sense::hover());
        // The handles are beside the images, so they never cover them.
        let strip = whole.shrink2(vec2(HANDLE, 0.0));
        let per_point = length.as_secs_f64() / f64::from(strip.width());
        let x_of = |t: Ticks| strip.left() + (t.as_secs_f64() / per_point) as f32;
        let time_at = |x: f32| {
            let seconds = f64::from(x - strip.left()) * per_point;
            Ticks((seconds.max(0.0) * Ticks::PER_SECOND as f64) as i64).min(length)
        };

        let painter = ui.painter().with_clip_rect(whole);
        painter.rect_filled(whole, 6.0, DEEP_BLUE);
        let tile = STRIP * 16.0 / 9.0;
        for n in 0..(strip.width() / tile).ceil() as usize {
            let min = pos2(strip.left() + n as f32 * tile, strip.top());
            let place = Rect::from_min_size(min, vec2(tile, STRIP));
            let time = time_at(place.center().x);
            if let Some(image) = app.thumbnails.frame(&self.path, time, Size::Strip) {
                let texture = app.textures.get(ui.ctx(), &image);
                let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                painter
                    .with_clip_rect(strip)
                    .image(texture, place, all, Color32::WHITE);
            }
        }

        let marks = match app.thumbnails.media(&self.path) {
            Some(Ok(media)) => media.bookmarks,
            _ => vec![],
        };
        let attract = |time: Ticks| {
            let near = marks.iter().min_by_key(|m| (**m - time).0.abs());
            let near = near.filter(|m| (x_of(**m) - x_of(time)).abs() <= REACH);
            near.copied().unwrap_or(time)
        };
        let id = ui.scope_id().with("strip");
        let ground = ui.interact(strip, id, Sense::click_and_drag());
        let is_held = ground.is_pointer_button_down_on() || ground.clicked();
        if let Some(at) = ground.interact_pointer_pos().filter(|_| is_held) {
            self.seek(attract(time_at(at.x)));
        }

        let (left, right) = (x_of(self.from), x_of(self.to));
        let shade = Color32::from_black_alpha(170);
        for (from, to) in [(whole.left(), left), (right, whole.right())] {
            let cut = Rect::from_min_max(pos2(from, whole.top()), pos2(to, whole.bottom()));
            painter.rect_filled(cut, 0.0, shade);
        }
        for mark in &marks {
            paint_flag(&painter, pos2(x_of(*mark), strip.top() + 3.0), STRIP - 6.0);
        }
        let kept = Rect::from_min_max(
            pos2(left - HANDLE, whole.top()),
            pos2(right + HANDLE, whole.bottom()),
        );
        painter.rect_stroke(kept, 6.0, Stroke::new(3.0, YELLOW), StrokeKind::Inside);
        let time = x_of(self.time());
        painter.vline(time, strip.y_range(), Stroke::new(4.0, Color32::BLACK));
        painter.vline(time, strip.y_range(), Stroke::new(2.0, WHITE));

        for (name, x, value) in [
            ("Start", left - HANDLE / 2.0, self.from),
            ("End", right + HANDLE / 2.0, self.to),
        ] {
            let centre = pos2(x, whole.center().y);
            let handle = Rect::from_center_size(centre, vec2(HANDLE, STRIP));
            // A little more room to grab it than can be seen.
            let grip = handle.expand2(vec2(3.0, 0.0));
            let response = ui.interact(grip, id.with(name), Sense::click_and_drag());
            let seconds = value.as_secs_f64();
            response.widget_info(|| WidgetInfo::slider(true, seconds, name));
            painter.rect_filled(handle, 4.0, YELLOW);
            let groove = Rect::from_center_size(centre, vec2(2.0, 18.0));
            painter.rect_filled(groove, 1.0, Color32::BLACK);
            if response.has_focus() {
                let ring = Stroke::new(2.0, WHITE);
                painter.rect_stroke(handle, 4.0, ring, StrokeKind::Inside);
            }
            if response.is_pointer_button_down_on() {
                response.request_focus();
            }
            if response.dragged()
                && let Some(at) = response.interact_pointer_pos()
            {
                let wanted = attract(time_at(at.x + if name == "Start" { 6.0 } else { -6.0 }));
                match name {
                    "Start" => self.set_start(wanted),
                    _ => self.set_end(wanted),
                }
            }
            let (earlier, later) = arrows(ui, &response);
            if earlier || later {
                match name {
                    "Start" => self.step_start(later),
                    _ => {
                        let frame = self.source.as_ref().map_or(SHORTEST, |s| s.frame);
                        self.set_end(if later {
                            self.to + frame
                        } else {
                            self.to - frame
                        });
                    }
                }
            }
            response.on_hover_cursor(CursorIcon::ResizeHorizontal);
        }
    }

    fn controls(&mut self, ui: &mut Ui) {
        let is_playing = self.player.as_ref().is_some_and(|p| p.status().is_playing);
        ui.horizontal(|ui| {
            let (icon, label) = if is_playing {
                (Icon::Pause, "Pause (Space)")
            } else {
                (Icon::Play, "Play (Space)")
            };
            if icons::toggle(ui, icon, label, 38.0, true).clicked() {
                self.toggle_playing();
            }
            let now = format::exact_clock(self.time().as_secs_f64());
            ui.label(RichText::new(now).font(bold(16.0)));
            ui.add_space(6.0);
            if ui.button("Start here").clicked() {
                self.set_start(self.time());
            }
            if ui.button("End here").clicked() {
                self.set_end(self.time());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let length = format::exact_clock((self.to - self.from).as_secs_f64());
                ui.label(format!("New length {length}"));
            });
        });
        let hint = "Nothing is encoded again, so it loses no quality. That is why the start moves in steps of about a second.";
        ui.label(RichText::new(hint).small().weak());
    }

    fn keys(&mut self, ui: &Ui) {
        // A button chosen with Tab wants the key for itself.
        if ui.memory(|m| m.focused().is_none())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Space))
        {
            self.toggle_playing();
        }
    }

    fn buttons(&mut self, ui: &mut Ui, app: &mut App<'_>) -> bool {
        let mut is_open = true;
        ui.horizontal(|ui| {
            if self.saving.is_some() {
                ui.spinner();
                ui.label("Saving");
                return;
            }
            let is_shorter = self
                .source
                .as_ref()
                .is_some_and(|s| self.from > Ticks::ZERO || self.to < s.length);
            ui.add_enabled_ui(is_shorter, |ui| {
                if main_button(ui, "Save as new clip").clicked() {
                    self.save(ui.ctx(), false);
                }
                let replace = Button::new("Replace the original");
                let hint = "The original goes to the Recycle Bin";
                if ui.add(replace).on_hover_text(hint).clicked() {
                    self.save(ui.ctx(), true);
                }
            });
            if ui.button("Open in the editor").clicked() {
                app.go = Some(Go::Edit(self.path.clone()));
                is_open = false;
            }
            if ui.button("Cancel").clicked() {
                is_open = false;
            }
        });
        is_open
    }

    fn save(&mut self, ctx: &egui::Context, replaces: bool) {
        let Some(source) = self.source.as_ref().map(|s| s.file.clone()) else {
            return;
        };
        self.seek(self.from);
        self.problem = None;
        if replaces {
            // It keeps the file open.
            self.player = None;
        }
        let (path, from, to) = (self.path.clone(), self.from, self.to);
        self.saving = Some(in_background(ctx, move || {
            write(&source, &path, from, to, replaces.then_some(recycle))
        }));
    }
}

fn arrows(ui: &Ui, response: &Response) -> (bool, bool) {
    if !response.has_focus() {
        return (false, false);
    }
    // Otherwise the arrow keys would move on to the next control.
    ui.memory_mut(|m| {
        let filter = EventFilter {
            horizontal_arrows: true,
            ..Default::default()
        };
        m.set_focus_lock_filter(response.id, filter);
    });
    ui.input(|i| {
        (
            i.key_pressed(Key::ArrowLeft),
            i.key_pressed(Key::ArrowRight),
        )
    })
}

fn in_background<T: Send + 'static>(
    ctx: &egui::Context,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Answer<T> {
    let (sender, answer) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = sender.send(work());
        ctx.request_repaint();
    });
    answer
}

type Remove = fn(&Path) -> Result<(), String>;

/// With `remove`, the new file takes the place of the original, but only once
/// it is complete.
pub fn write(
    source: &Cuttable,
    path: &Path,
    from: Ticks,
    to: Ticks,
    remove: Option<Remove>,
) -> Result<(), String> {
    let failed = |e: Mp4Error| format!("The clip was not saved: {e}");
    let mut file = File::open(path).map_err(|e| failed(e.into()))?;
    let modified = file.metadata().and_then(|m| m.modified());
    let folder = path.parent().unwrap_or(path);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    // Names are cut to a length, and this part should survive.
    let short: String = stem.chars().take(50).collect();
    let name = format!("{} trimmed", short.trim_end());
    let new = write_new_file::<Mp4Error>(folder, &name, "mp4", |out| {
        source.write(&mut file, out, from, to)?;
        // Both are about what is seen, so a short copy belongs there too.
        if !source.facts().tags.is_empty() {
            set_tags(out, &source.facts().tags)?;
        }
        if let Ok(time) = modified
            && remove.is_some()
        {
            if source.facts().is_starred {
                set_starred(out, true)?;
            }
            out.set_modified(time)?;
        }
        Ok(())
    })
    .map_err(failed)?;
    drop(file);
    let Some(remove) = remove else { return Ok(()) };
    let kept = |e: String| {
        let new = new.file_name().unwrap_or_default().to_string_lossy();
        format!("The original could not be replaced: {e}. The short one is saved as {new}.")
    };
    remove(path).map_err(kept)?;
    rename_file(&new, &stem)
        .map(drop)
        .map_err(|e| kept(e.to_string()))
}
