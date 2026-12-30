//! The editor: a list of projects, and the one that is open.

mod captions;
mod export;
mod inspector;
mod preview;
mod shelf;
mod timeline;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{
    self, Align, Button, CentralPanel, Frame, Key, Label, Layout, Margin, Modifiers, Panel, Rect,
    RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, pos2,
    vec2,
};
use slipstream_core::Ticks;
use slipstream_core::output::{rename_file, sanitise_stem};
use slipstream_editor::{Player, Size};
use slipstream_project::{Clip, ClipId, History, Layer, Media, Project, Text};

use crate::clips::{Library, paint_covering};
use crate::format;
use crate::icons::{self, Icon};
use crate::theme::{DEEP_BLUE, SIGN_BLUE, WHITE, bold};
use crate::widgets::{main_button, modal, within};
use crate::window::App;
use captions::CaptionsDialog;
use export::ExportDialog;

/// Changes are written to disk this long after the last one.
const SAVE_AFTER: Duration = Duration::from_secs(2);
/// How long a frozen picture is shown at first.
const FREEZE: Ticks = Ticks::from_secs(2);
/// How much is played again, which takes twice as long.
const REPLAY: Ticks = Ticks::from_secs(3);
const REFRESH: Duration = Duration::from_secs(3);

struct ProjectFile {
    path: PathBuf,
    name: String,
    modified: SystemTime,
}

enum Question {
    Rename(PathBuf, String),
    Delete(PathBuf, String),
}

pub struct EditorPage {
    folder: PathBuf,
    projects: Vec<ProjectFile>,
    read: Option<Instant>,
    open: Option<Open>,
    /// A clip to be edited, until it is known what kind of file it is.
    wanted: Option<PathBuf>,
    question: Option<Question>,
    problem: Option<String>,
    /// Where the sound effects and memes are.
    shelves: PathBuf,
}

/// The project being edited.
struct Open {
    path: PathBuf,
    name: String,
    history: History,
    saved: Arc<Project>,
    changed: Option<Instant>,
    player: Option<Player>,
    /// What the player was given last, and for picking which clip's colour.
    given: Option<(Arc<Project>, Option<ClipId>)>,
    selected: Option<ClipId>,
    /// So that its words can be typed straight away.
    is_text_new: bool,
    /// Choosing the see-through colour of this clip in the preview.
    picking: Option<ClipId>,
    /// Files from outside the clips folder.
    imported: Vec<PathBuf>,
    /// Files on their way to the timeline, and where to: a layer and a time.
    adding: Vec<(PathBuf, Option<(usize, Ticks)>)>,
    shelf: shelf::Shelf,
    view: timeline::View,
    preview: preview::Preview,
    export: Option<ExportDialog>,
    captions: Option<CaptionsDialog>,
    problem: Option<String>,
}

/// Dragged from the list of clips to the timeline.
pub(super) struct Dragged(pub PathBuf);

impl EditorPage {
    pub fn new(folder: PathBuf, shelves: PathBuf) -> Self {
        Self {
            shelves,
            folder,
            projects: vec![],
            read: None,
            open: None,
            wanted: None,
            question: None,
            problem: None,
        }
    }

    /// Opens the project of a clip, making one if there is none yet.
    pub fn edit_clip(&mut self, clip: PathBuf) {
        self.close();
        let stem = clip.file_stem().unwrap_or_default().to_string_lossy();
        let path = self.folder.join(sanitise_stem(&stem) + ".toml");
        if path.exists() {
            self.open_project(&path);
        } else {
            self.wanted = Some(clip);
        }
    }

    pub fn save(&mut self) {
        if let Some(open) = &mut self.open {
            open.save();
        }
    }

    /// Lets go of the graphics card and the sound device while another page is
    /// shown.
    pub fn rest(&mut self) {
        if let Some(open) = &mut self.open {
            open.save();
            open.view.time = open.time();
            open.player = None;
            open.given = None;
            open.preview.clear();
            open.shelf.rest();
        }
    }

    fn close(&mut self) {
        self.save();
        self.open = None;
        self.wanted = None;
        self.read = None;
    }

    fn open_project(&mut self, path: &Path) {
        self.problem = None;
        match Project::load(path) {
            Ok(project) => {
                self.open = Some(Open::new(path.into(), project, self.shelves.clone()));
            }
            Err(e) => self.problem = Some(format!("The project could not be opened: {e}")),
        }
    }

    fn create(&mut self, name: &str, project: Project) {
        let stem = sanitise_stem(name);
        let free = (1..10_000)
            .map(|n| match n {
                1 => self.folder.join(format!("{stem}.toml")),
                n => self.folder.join(format!("{stem} ({n}).toml")),
            })
            .find(|p| !p.exists());
        let Some(path) = free else { return };
        match project.save(&path) {
            Ok(()) => self.open = Some(Open::new(path, project, self.shelves.clone())),
            Err(e) => self.problem = Some(format!("The project could not be saved: {e}")),
        }
    }

    pub fn show(&mut self, ui: &mut Ui, app: &mut App<'_>, library: &Library) {
        if let Some(clip) = &self.wanted {
            match app.thumbnails.media(clip) {
                None => {
                    ui.centered_and_justified(|ui| ui.spinner());
                    return;
                }
                Some(Ok(media)) => {
                    let name = clip.file_stem().unwrap_or_default();
                    let name = name.to_string_lossy().into_owned();
                    self.wanted = None;
                    let mut project = Project::new(1920, 1080, 60);
                    adopt(&mut project, &media);
                    project.add(media, 0, Ticks::ZERO);
                    self.create(&name, project);
                }
                Some(Err(e)) => {
                    self.wanted = None;
                    self.problem = Some(format!("The clip could not be opened: {e}"));
                }
            }
        }
        if let Some(open) = &mut self.open {
            if open.show(ui, app, library) {
                self.close();
            }
            return;
        }
        Frame::new()
            .inner_margin(Margin {
                left: 28,
                right: 20,
                top: 22,
                bottom: 0,
            })
            .show(ui, |ui| self.list(ui));
        self.ask(ui);
    }

    fn list(&mut self, ui: &mut Ui) {
        if self.read.is_none_or(|at| at.elapsed() > REFRESH) {
            self.projects = projects(&self.folder);
            self.read = Some(Instant::now());
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Editor").font(bold(26.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if main_button(ui, "New project").clicked() {
                    self.create("New project", Project::new(1920, 1080, 60));
                }
            });
        });
        if let Some(problem) = &self.problem {
            ui.colored_label(ui.visuals().error_fg_color, problem);
        }
        ui.add_space(8.0);
        if self.projects.is_empty() {
            ui.heading("No projects yet");
            ui.label("Start a new one, or press the edit button on a clip.");
            return;
        }
        let mut chosen = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for project in &self.projects {
                let size = vec2(ui.available_width() - 12.0, 54.0);
                let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &project.name));
                let visuals = ui.visuals();
                let field = visuals.extreme_bg_color;
                let stroke = if response.hovered() || response.has_focus() {
                    Stroke::new(2.0, visuals.selection.bg_fill)
                } else {
                    Stroke::new(1.0, visuals.window_stroke.color)
                };
                let painter = ui.painter();
                painter.rect(rect, 6.0, field, stroke, StrokeKind::Inside);
                let icon = icons::beside(rect, 16.0, 22.0);
                icons::paint(painter, icon, Icon::Editor, visuals.text_color());
                if response.clicked() {
                    chosen = Some(project.path.clone());
                }
                let inside = Rect::from_min_max(
                    pos2(rect.left() + 54.0, rect.top() + 8.0),
                    pos2(rect.right() - 10.0, rect.bottom() - 6.0),
                );
                within(ui, inside, &project.path, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width((ui.available_width() - 60.0).max(80.0));
                            ui.spacing_mut().item_spacing.y = 1.0;
                            let name = Label::new(&project.name).truncate().selectable(false);
                            ui.add(name);
                            let age = SystemTime::now()
                                .duration_since(project.modified)
                                .unwrap_or_default();
                            let text = format!("Changed {}", format::age(age).to_lowercase());
                            let text = RichText::new(text).small().weak();
                            ui.add(Label::new(text).selectable(false));
                        });
                        let more = icons::button(ui, Icon::More, "More", 34.0);
                        egui::Popup::menu(&more).show(|ui| {
                            let (path, name) = (project.path.clone(), project.name.clone());
                            if ui.button("Rename").clicked() {
                                self.question = Some(Question::Rename(path, name));
                            } else if ui.button("Delete").clicked() {
                                self.question = Some(Question::Delete(path, name));
                            }
                        });
                    });
                });
            }
        });
        if let Some(path) = chosen {
            self.open_project(&path);
        }
    }

    fn ask(&mut self, ui: &Ui) {
        let Some(mut question) = self.question.take() else {
            return;
        };
        let mut is_open = true;
        let modal = modal(ui, "project question").show(ui.ctx(), |ui| {
            ui.set_width(400.0);
            let (does, result) = match &mut question {
                Question::Rename(path, name) => {
                    ui.heading("Rename project");
                    let edit = ui.add(TextEdit::singleline(name).desired_width(f32::INFINITY));
                    let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let does = self.answer(ui, "Rename", &mut is_open) || entered;
                    (does, does.then(|| rename_file(path, name).map(drop)))
                }
                Question::Delete(path, name) => {
                    ui.heading("Delete project?");
                    ui.label(format!(
                        "{name} is deleted for good. The clips it uses are kept."
                    ));
                    let does = self.answer(ui, "Delete", &mut is_open);
                    (does, does.then(|| std::fs::remove_file(path)))
                }
            };
            if does {
                is_open = false;
                self.read = None;
                self.problem = result
                    .and_then(Result::err)
                    .map(|e| format!("That did not work: {e}"));
            }
        });
        if is_open && !modal.should_close() {
            self.question = Some(question);
        }
    }

    fn answer(&self, ui: &mut Ui, text: &str, is_open: &mut bool) -> bool {
        ui.horizontal(|ui| {
            let does = main_button(ui, text).clicked();
            *is_open = !ui.button("Cancel").clicked();
            does
        })
        .inner
    }
}

fn projects(folder: &Path) -> Vec<ProjectFile> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut all: Vec<_> = entries
        .filter_map(|entry| {
            let path = entry.path();
            let is_project = path.extension()?.eq_ignore_ascii_case("toml");
            is_project.then_some(())?;
            Some(ProjectFile {
                name: path.file_stem()?.to_string_lossy().into_owned(),
                modified: entry.metadata().ok()?.modified().ok()?,
                path,
            })
        })
        .collect();
    all.sort_by_key(|p| std::cmp::Reverse(p.modified));
    all
}

/// Takes on the size and frame rate of the first clip.
fn adopt(project: &mut Project, media: &Media) {
    let has_footage = project.clips().any(|c| c.picture().is_some());
    let Some(picture) = media.picture.filter(|_| !has_footage && !media.is_image()) else {
        return;
    };
    let before = (project.width, project.height, project.fps);
    project.width = (picture.width / 2 * 2).clamp(128, 7680);
    project.height = (picture.height / 2 * 2).clamp(128, 7680);
    project.fps = picture.fps.clamp(10, 240);
    if project.validate().is_err() {
        (project.width, project.height, project.fps) = before;
    }
}

/// Images that are not meant to cover the whole picture start out smaller.
fn sticker_size(project: &Project, id: ClipId) -> Option<f32> {
    let media = &project.clip(id)?.media;
    let picture = media.picture.filter(|_| media.is_image())?;
    let own = picture.width as f32 / picture.height as f32;
    let whole = project.width as f32 / project.height as f32;
    let covers = (own / whole - 1.0).abs() < 0.05;
    (!covers).then_some(0.4)
}

/// The first above the footage with nothing from `start` to `end`, or a new one.
fn free_layer(project: &Project, start: Ticks, end: Ticks) -> usize {
    let layers = project.layers.iter().enumerate();
    let mut above = layers.filter(|(_, l)| !l.is_audio).skip(1);
    let is_free = |l: &Layer| l.clips.iter().all(|c| c.end() <= start || c.start >= end);
    let free = above.find(|(_, l)| is_free(l)).map(|(n, _)| n);
    free.unwrap_or(project.layers.len())
}

impl Open {
    fn new(path: PathBuf, project: Project, shelves: PathBuf) -> Self {
        let name = path.file_stem().unwrap_or_default();
        let history = History::new(project);
        Self {
            name: name.to_string_lossy().into_owned(),
            saved: history.project().clone(),
            path,
            history,
            changed: None,
            player: None,
            given: None,
            selected: None,
            is_text_new: false,
            picking: None,
            imported: vec![],
            adding: vec![],
            shelf: shelf::Shelf::new(shelves),
            view: timeline::View::default(),
            preview: preview::Preview::default(),
            export: None,
            captions: None,
            problem: None,
        }
    }

    fn time(&self) -> Ticks {
        let player = self.player.as_ref();
        player.map_or(self.view.time, |p| p.status().time)
    }

    fn save(&mut self) {
        self.changed = None;
        if Arc::ptr_eq(&self.saved, self.history.project()) {
            return;
        }
        match self.history.project().save(&self.path) {
            Ok(()) => self.saved = self.history.project().clone(),
            Err(e) => self.problem = Some(format!("The project could not be saved: {e}")),
        }
    }

    fn save_when_quiet(&mut self, ctx: &egui::Context) {
        if Arc::ptr_eq(&self.saved, self.history.project()) {
            return;
        }
        let is_busy = ctx.input(|i| i.pointer.any_down());
        let changed = *self.changed.get_or_insert_with(Instant::now);
        if changed.elapsed() >= SAVE_AFTER && !is_busy {
            self.save();
        } else {
            ctx.request_repaint_after(SAVE_AFTER);
        }
    }

    /// Returns true to go back to the list.
    fn show(&mut self, ui: &mut Ui, app: &mut App<'_>, library: &Library) -> bool {
        self.take_files(ui.ctx(), app);
        self.start_player(ui.ctx());
        if self.export.is_none() && self.captions.is_none() {
            self.keys(ui);
        }
        let line = ui.visuals().window_stroke.color;
        let bar = Frame::new()
            .fill(ui.visuals().panel_fill)
            .inner_margin(Margin::symmetric(12, 8));
        let goes_back = Panel::top("editor bar")
            .frame(bar)
            .show(ui, |ui| self.bar(ui, app))
            .inner;
        Panel::bottom("editor timeline")
            .resizable(true)
            .default_size(310.0)
            .size_range(170.0..=520.0)
            .frame(bar.inner_margin(Margin::symmetric(0, 6)))
            .show(ui, |ui| self.timeline(ui, app));
        Panel::left("editor clips")
            .resizable(true)
            .default_size(254.0)
            .size_range(244.0..=400.0)
            .frame(bar)
            .show(ui, |ui| self.sources(ui, app, library));
        Panel::right("editor inspector")
            .resizable(false)
            .exact_size(286.0)
            .frame(bar.inner_margin(Margin {
                left: 14,
                right: 4,
                top: 8,
                bottom: 0,
            }))
            .show(ui, |ui| self.inspect(ui));
        CentralPanel::default()
            .frame(Frame::new().fill(line.gamma_multiply(0.25)))
            .show(ui, |ui| self.watch(ui));
        self.export_dialog(ui, app);
        self.captions_dialog(ui);

        if ui.input(|i| !i.pointer.any_down()) {
            self.history.settle();
        }
        if self
            .selected
            .is_some_and(|id| self.history.project().clip(id).is_none())
        {
            self.selected = None;
        }
        if self.picking != self.selected {
            self.picking = None;
        }
        self.update_player();
        self.save_when_quiet(ui.ctx());
        goes_back
    }

    fn start_player(&mut self, ctx: &egui::Context) {
        if self.player.is_some() {
            return;
        }
        let repaint = ctx.clone();
        let project = self.history.project().clone();
        let is_silent = cfg!(test);
        match Player::new(project.clone(), is_silent, move || {
            repaint.request_repaint();
        }) {
            Ok(player) => {
                player.seek(self.view.time);
                self.given = Some((project, None));
                self.player = Some(player);
            }
            Err(e) => self.problem = Some(format!("The preview could not start: {e}")),
        }
    }

    fn update_player(&mut self) {
        let Some(player) = &self.player else { return };
        let project = self.history.project();
        let is_current = self
            .given
            .as_ref()
            .is_some_and(|(p, picking)| Arc::ptr_eq(p, project) && *picking == self.picking);
        if is_current {
            return;
        }
        self.given = Some((project.clone(), self.picking));
        player.set_project(match self.picking {
            // Only the clip itself, as it was filmed.
            Some(id) => Arc::new(preview::bare(project, id)),
            None => project.clone(),
        });
    }

    fn bar(&mut self, ui: &mut Ui, app: &App<'_>) -> bool {
        ui.horizontal(|ui| {
            let goes_back = icons::button(ui, Icon::Back, "All projects", 32.0).clicked();
            ui.label(RichText::new(&self.name).font(bold(17.0)));
            ui.add_space(8.0);
            ui.add_enabled_ui(self.history.can_undo(), |ui| {
                if icons::button(ui, Icon::Undo, "Undo (Ctrl+Z)", 32.0).clicked() {
                    self.history.undo();
                }
            });
            ui.add_enabled_ui(self.history.can_redo(), |ui| {
                if icons::button(ui, Icon::Redo, "Redo (Ctrl+Y)", 32.0).clicked() {
                    self.history.redo();
                }
            });
            if let Some(problem) = &self.problem {
                let text = RichText::new(problem).color(ui.visuals().error_fg_color);
                let is_seen = ui
                    .add(Label::new(text).truncate().sense(Sense::click()))
                    .on_hover_text("Click to dismiss")
                    .clicked();
                if is_seen {
                    self.problem = None;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let has_clips = !self.history.project().is_empty();
                let progress = app.controller.export_progress();
                let text = match progress {
                    Some(p) if p.result.is_none() => {
                        format!("Exporting, {:.0}%", p.done * 100.0)
                    }
                    _ => "Export".into(),
                };
                ui.add_enabled_ui(has_clips, |ui| {
                    if main_button(ui, &text).clicked() {
                        self.export = Some(ExportDialog::new(self.history.project(), &self.name));
                        if let Some(player) = &self.player {
                            player.pause();
                        }
                    }
                });
            });
            goes_back
        })
        .inner
    }

    fn source(&mut self, ui: &mut Ui, app: &mut App<'_>, path: &Path) {
        let size = vec2(ui.available_width() - 10.0, 46.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let id = ui.scope_id().with(path);
        let response = ui.interact(rect, id, Sense::click_and_drag());
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        response.widget_info(|| {
            WidgetInfo::labeled(Role::Button, true, format!("Add {name} to the timeline"))
        });
        response.dnd_set_drag_payload(Dragged(path.into()));
        if response.hovered() || response.has_focus() {
            let fill = ui.visuals().widgets.active.weak_bg_fill;
            ui.painter().rect_filled(rect, 4.0, fill);
        }
        if response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }

        let picture = Rect::from_min_size(rect.min + vec2(2.0, 2.0), vec2(74.0, 42.0));
        ui.painter().rect_filled(picture, 6.0, DEEP_BLUE);
        let media = app.thumbnails.media(path);
        let details = match &media {
            None => String::new(),
            Some(Err(_)) => "Cannot be read".into(),
            Some(Ok(media)) => {
                if media.picture.is_some() {
                    let middle = Ticks(media.length.0 / 2);
                    if let Some(image) = app.thumbnails.frame(path, middle, Size::Strip) {
                        let texture = app.textures.get(ui.ctx(), &image);
                        paint_covering(ui, picture, texture, (image.width, image.height));
                    }
                } else {
                    let mark = Rect::from_center_size(picture.center(), Vec2::splat(22.0));
                    icons::paint(ui.painter(), mark, Icon::Sound, WHITE);
                }
                format::clock(media.length.as_secs_f64().round() as u32)
            }
        };
        let text = Rect::from_min_max(
            pos2(picture.right() + 8.0, rect.top() + 4.0),
            pos2(rect.right() - 30.0, rect.bottom()),
        );
        within(ui, text, path, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let name = RichText::new(name.as_ref()).size(14.0);
            ui.add(Label::new(name).truncate().selectable(false));
            let details = RichText::new(details).small().weak();
            ui.add(Label::new(details).selectable(false));
        });
        if response.hovered() {
            let mark = Rect::from_center_size(
                pos2(rect.right() - 16.0, rect.center().y),
                Vec2::splat(18.0),
            );
            icons::paint(ui.painter(), mark, Icon::Add, ui.visuals().text_color());
        }
        let hint = "Click to add it at the end, or drag it to the timeline";
        if response.on_hover_text(hint).clicked() {
            self.adding.push((path.into(), None));
        }
    }

    /// Collects files that were chosen or dropped, and adds those that have
    /// been looked into.
    fn take_files(&mut self, ctx: &egui::Context, app: &App<'_>) {
        let mut new = self.shelf.chosen_clips();
        new.extend(ctx.input(|i| {
            let dropped = i.raw.dropped_files.iter();
            dropped.map(|f| f.path().to_owned()).collect::<Vec<_>>()
        }));
        for path in new {
            self.adding.push((path.clone(), None));
            if !self.imported.contains(&path) {
                self.imported.push(path);
            }
        }

        let adding = std::mem::take(&mut self.adding);
        for (path, place) in adding {
            match app.thumbnails.media(&path) {
                None => self.adding.push((path, place)),
                Some(Ok(media)) => self.add(media, place),
                Some(Err(e)) => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.problem = Some(format!("{name} could not be added: {e}"));
                    self.imported.retain(|p| *p != path);
                }
            }
        }
    }

    /// On top of what is there, at the marker.
    fn add_text(&mut self) {
        let time = self.time();
        self.history.edit(|project| {
            let end = time + Media::of_text(project.width, project.height).natural_length();
            let layer = free_layer(project, time, end);
            self.selected = Some(project.add_text(Text::default(), layer, time));
        });
        self.is_text_new = true;
        self.view.is_fitted = false;
    }

    fn add(&mut self, media: Media, place: Option<(usize, Ticks)>) {
        let time = self.time();
        let mut added = None;
        self.history.edit(|project| {
            adopt(project, &media);
            let (layer, start) = place.unwrap_or_else(|| {
                let end = time + media.natural_length();
                if media.picture.is_none() {
                    return (project.free_audio_track(time, end), time);
                }
                let layers = project.layers.iter().enumerate();
                let mut pictures = layers.filter(|(_, l)| !l.is_audio);
                let (first, footage) = pictures.next().unwrap_or((0, &project.layers[0]));
                if !media.is_image() {
                    let end = footage.clips.last().map(|c| c.end());
                    return (first, end.unwrap_or_default());
                }
                // Images go on top of what is there, at the current time.
                (free_layer(project, time, end), time)
            });
            let id = project.add(media, layer, start);
            if let Some(size) = sticker_size(project, id) {
                project
                    .clip_mut(id)
                    .into_iter()
                    .for_each(|c| c.look.scale = size);
            }
            added = Some(id);
        });
        self.selected = added;
        self.view.is_fitted = false;
    }

    fn split(&mut self) {
        let time = self.time();
        let selected = self.selected.filter(|id| {
            let clip = self.history.project().clip(*id);
            clip.is_some_and(|c| c.contains(time))
        });
        self.history.edit(|p| {
            match selected {
                Some(id) => drop(p.split(id, time)),
                None => drop(p.split_all(time)),
            };
        });
    }

    /// The footage at the marker: the selected clip, or else what is in front.
    fn footage(&self, time: Ticks) -> Option<ClipId> {
        let project = self.history.project();
        let is_here = |c: &&Clip| c.is_footage() && c.start <= time && time <= c.end();
        let selected = self.selected.and_then(|id| project.clip(id));
        let layers = project.layers.iter().rev().filter(|l| !l.hidden);
        let mut in_front = layers.filter_map(|l| l.clips.iter().find(is_here));
        let found = selected.filter(is_here).or_else(|| in_front.next());
        found.map(|c| c.id)
    }

    fn freeze(&mut self) {
        let time = self.time();
        self.insert(time, |p, id| p.freeze(id, time, FREEZE));
    }

    fn replay(&mut self) {
        let time = self.time();
        self.insert(time, |p, id| p.replay(id, time, REPLAY));
    }

    fn insert(&mut self, time: Ticks, make: impl FnOnce(&mut Project, ClipId) -> Option<ClipId>) {
        let Some(id) = self.footage(time) else {
            self.problem = Some("Put the marker on a video first".into());
            return;
        };
        let mut made = None;
        self.history.edit(|p| made = make(p, id));
        self.selected = made.or(self.selected);
    }

    fn change_selected(&mut self, change: impl FnOnce(&mut Project, ClipId)) {
        if let Some(id) = self.selected {
            self.history.edit(|p| change(p, id));
        }
    }

    fn toggle_playing(&self) {
        if let Some(player) = &self.player {
            if player.status().is_playing {
                player.pause();
            } else {
                player.play();
            }
        }
    }

    fn seek(&self, time: Ticks) {
        if let Some(player) = &self.player {
            player.seek(time);
        }
    }

    fn keys(&mut self, ui: &Ui) {
        // Not while typing, nor while a button chosen with Tab wants the keys.
        if ui.memory(|m| m.focused().is_some()) {
            return;
        }
        let (none, ctrl, shift) = (Modifiers::NONE, Modifiers::CTRL, Modifiers::SHIFT);
        let pressed = |modifiers, key| ui.input_mut(|i| i.consume_key(modifiers, key));
        if pressed(ctrl | shift, Key::Z) || pressed(ctrl, Key::Y) {
            self.history.redo();
        }
        if pressed(ctrl, Key::Z) {
            self.history.undo();
        }
        if pressed(ctrl, Key::D) {
            self.duplicate();
        }
        if pressed(shift, Key::Delete) {
            self.change_selected(Project::remove_and_close);
        }
        if pressed(none, Key::Delete) || pressed(none, Key::Backspace) {
            self.change_selected(|p, id| drop(p.remove(id)));
        }
        if pressed(none, Key::S) {
            self.split();
        }
        if pressed(none, Key::F) {
            self.freeze();
        }
        if pressed(none, Key::R) {
            self.replay();
        }
        if pressed(none, Key::T) {
            // The letter itself must not end up in the text.
            ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(_))));
            self.add_text();
        }
        if pressed(none, Key::B) {
            let time = self.time();
            let all = || self.history.project().clips().flat_map(Clip::bookmarks);
            // Playing goes on from the start after the last one, like a song.
            let next = all().filter(|t| *t > time).min().or_else(|| all().min());
            if let Some(next) = next {
                self.seek(next);
            }
        }
        if pressed(none, Key::Space) {
            self.toggle_playing();
        }
        if pressed(none, Key::Escape) {
            self.picking = None;
            self.selected = None;
        }
        let project = self.history.project();
        let frame = Ticks::from_units(1, project.fps);
        for (modifiers, step) in [(shift, Ticks::from_secs(1)), (none, frame)] {
            if pressed(modifiers, Key::ArrowLeft) {
                self.seek(self.time() - step);
            }
            if pressed(modifiers, Key::ArrowRight) {
                self.seek(self.time() + step);
            }
        }
        if pressed(none, Key::Home) {
            self.seek(Ticks::ZERO);
        }
        if pressed(none, Key::End) {
            self.seek(project.length());
        }
    }

    fn duplicate(&mut self) {
        if let Some(id) = self.selected {
            let mut copy = None;
            self.history.edit(|p| copy = p.duplicate(id));
            self.selected = copy.or(self.selected);
        }
    }

    fn timeline(&mut self, ui: &mut Ui, app: &mut App<'_>) {
        Frame::new()
            .inner_margin(Margin::symmetric(12, 0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let has_clips = !self.history.project().is_empty();
                    ui.add_enabled_ui(has_clips, |ui| {
                        if icons::button(ui, Icon::Split, "Split at the marker (S)", 32.0).clicked()
                        {
                            self.split();
                        }
                        let label = "Freeze the picture at the marker (F)";
                        if icons::button(ui, Icon::Freeze, label, 32.0).clicked() {
                            self.freeze();
                        }
                        let label = "Show the last 3 seconds again in slow motion (R)";
                        if icons::button(ui, Icon::Again, label, 32.0).clicked() {
                            self.replay();
                        }
                    });
                    ui.add_enabled_ui(self.selected.is_some(), |ui| {
                        if icons::button(ui, Icon::Duplicate, "Duplicate (Ctrl+D)", 32.0).clicked()
                        {
                            self.duplicate();
                        }
                        if icons::button(ui, Icon::Delete, "Delete (Del)", 32.0).clicked() {
                            self.change_selected(|p, id| drop(p.remove(id)));
                        }
                        let label = "Delete and close the gap (Shift+Del)";
                        if icons::button(ui, Icon::CloseGap, label, 32.0).clicked() {
                            self.change_selected(Project::remove_and_close);
                        }
                    });
                    ui.add_space(6.0);
                    let text = Button::new("Add text");
                    if ui.add(text).on_hover_text("At the marker (T)").clicked() {
                        self.add_text();
                    }
                    let captions = Button::new("Captions");
                    let hint = "Writes what is said on the video";
                    let has_clips = !self.history.project().is_empty();
                    let captions = ui.add_enabled(has_clips, captions);
                    if captions.on_hover_text(hint).clicked() {
                        self.ask_captions(app.controller.speech_folder());
                    }
                    let layer = Button::new("Add layer");
                    if ui.add(layer).clicked() {
                        self.history.edit(|p| {
                            let _ = p.add_layer();
                        });
                    }
                    let track = Button::new("Add audio track");
                    if ui.add(track).clicked() {
                        self.history.edit(|p| {
                            let _ = p.add_audio_track();
                        });
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icons::button(ui, Icon::Add, "Zoom in", 32.0).clicked() {
                            self.view.zoom(1.5, None);
                        }
                        if icons::button(ui, Icon::Fit, "Show everything", 32.0).clicked() {
                            self.view.is_fitted = false;
                        }
                        if icons::button(ui, Icon::Remove, "Zoom out", 32.0).clicked() {
                            self.view.zoom(1.0 / 1.5, None);
                        }
                    });
                });
            });
        let status = self.player.as_ref().map(Player::status);
        let (time, is_playing) = status.map_or((self.view.time, false), |s| (s.time, s.is_playing));
        let mut seek = None;
        let mut dropped = None;
        self.view.time = time;
        self.view.show(
            ui,
            app,
            &mut self.history,
            &mut self.selected,
            is_playing,
            &mut seek,
            &mut dropped,
        );
        if let Some(time) = seek {
            self.seek(time);
        }
        if let Some((path, layer, time)) = dropped {
            self.adding.push((path, Some((layer, time))));
        }
    }
}

/// Paints a clip's colour bar in lists and on the timeline.
pub(super) const CLIP_BLUE: egui::Color32 = SIGN_BLUE;
