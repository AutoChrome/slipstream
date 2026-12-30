//! Saved clips: the list, their cards, and the page that shows them all.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Key, Label, Pos2, Rect, RichText, Role, ScrollArea, Sense,
    Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use slipstream_core::Ticks;
use slipstream_core::output::rename_file;
use slipstream_editor::Size;
use slipstream_mp4::{Facts, read_facts, set_starred, set_tags};
use slipstream_shell::{local_time, move_to_recycle_bin, open_file, show_in_folder};

use crate::controller::Controller;
use crate::format;
use crate::icons::{self, Icon};
use crate::tags::Tags;
use crate::theme::{DEEP_BLUE, PALE_BLUE, SIGN_BLUE, WHITE, YELLOW, bold, regular};
use crate::widgets::{choice, main_button, modal, style_for_blue, within};
use crate::window::{App, Go};

const SHOWN: usize = 2_000;
/// How long the list is used before looking again.
const REFRESH: Duration = Duration::from_secs(3);
const CARD: f32 = 232.0;
const GAP: f32 = 18.0;

#[derive(Debug, Clone, PartialEq)]
pub struct SavedFile {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
    pub modified: SystemTime,
}

/// The newest videos in the folder.
pub fn list(folder: &Path) -> Vec<SavedFile> {
    let mut files = all(folder);
    files.truncate(SHOWN);
    files
}

/// Newest first. A missing folder just means none yet.
pub fn all(folder: &Path) -> Vec<SavedFile> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return vec![];
    };
    let mut files: Vec<_> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            let is_video = path.extension()?.eq_ignore_ascii_case("mp4");
            let details = entry.metadata().ok()?;
            (is_video && details.is_file()).then(|| {
                Some(SavedFile {
                    name: path.file_stem()?.to_string_lossy().into_owned(),
                    bytes: details.len(),
                    modified: details.modified().ok()?,
                    path,
                })
            })?
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.modified));
    files
}

/// The list of clips, read again now and then.
#[derive(Default)]
pub struct Library {
    pub files: Vec<SavedFile>,
    read: Option<(Instant, u64, PathBuf)>,
    /// What is known about each file, as it was when last changed.
    facts: Arc<Mutex<AllFacts>>,
    is_reading: Arc<AtomicBool>,
    worker: OnceLock<Sender<Task>>,
    problem: Arc<Mutex<Option<String>>>,
}

type AllFacts = HashMap<PathBuf, (SystemTime, Facts)>;

impl Library {
    pub fn refresh(&mut self, controller: &Controller) {
        let folder = controller.folder(&controller.config());
        let saves = controller.saves();
        let is_current = self
            .read
            .as_ref()
            .is_some_and(|(at, n, f)| at.elapsed() < REFRESH && *n == saves && *f == folder);
        if is_current {
            return;
        }
        self.files = list(&folder);
        // A recording in progress is not ready to be opened.
        if let Some(path) = controller.status().recording.and_then(|r| r.path) {
            self.files.retain(|f| f.path != path);
        }
        self.read = Some((Instant::now(), saves, folder));
    }

    /// Looks into files that are new or have changed, in the background.
    pub fn read_facts(&self, ctx: &egui::Context) {
        let known = self.facts.lock().unwrap_or_else(PoisonError::into_inner);
        let is_known = |f: &&SavedFile| known.get(&f.path).is_some_and(|(at, _)| *at == f.modified);
        let new = self.files.iter().filter(|f| !is_known(f));
        let new: Vec<_> = new.map(|f| (f.path.clone(), f.modified)).collect();
        drop(known);
        if new.is_empty() || self.is_reading.swap(true, Relaxed) {
            return;
        }
        let (facts, is_reading) = (self.facts.clone(), self.is_reading.clone());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for (path, modified) in new {
                let read = std::fs::File::open(&path).and_then(|mut f| read_facts(&mut f));
                let mut facts = facts.lock().unwrap_or_else(PoisonError::into_inner);
                facts.insert(path, (modified, read.unwrap_or_default()));
            }
            is_reading.store(false, Relaxed);
            ctx.request_repaint();
        });
    }

    pub fn facts(&self, file: &SavedFile) -> Facts {
        let known = self.facts.lock().unwrap_or_else(PoisonError::into_inner);
        let facts = known.get(&file.path).map(|(_, facts)| facts.clone());
        facts.unwrap_or_default()
    }

    pub fn star(&self, ctx: &egui::Context, file: &SavedFile, is_starred: bool) {
        self.change(ctx, file, Change::Star(is_starred));
    }

    /// Shown at once, and stored in the background, as the file may be in use
    /// for a moment. One after the other, because two at the same time could
    /// damage a file.
    pub fn change(&self, ctx: &egui::Context, file: &SavedFile, change: Change) {
        let old = {
            let mut known = self.facts.lock().unwrap_or_else(PoisonError::into_inner);
            known.get_mut(&file.path).map(|(_, facts)| {
                let old = facts.clone();
                change.apply(facts);
                old
            })
        };
        let task = Task {
            path: file.path.clone(),
            name: file.name.clone(),
            change,
            old,
            ctx: ctx.clone(),
        };
        let worker = self.worker.get_or_init(|| {
            let (sender, tasks) = channel::<Task>();
            let (known, problem) = (self.facts.clone(), self.problem.clone());
            std::thread::spawn(move || {
                for task in tasks {
                    task.run(&known, &problem);
                }
            });
            sender
        });
        let _ = worker.send(task);
    }

    /// Why a star or tags could not be stored.
    pub fn problem(&self) -> Option<String> {
        let problem = self.problem.lock();
        problem.unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn read_again(&mut self) {
        self.read = None;
    }
}

/// Something the user says about a clip.
#[derive(Debug, Clone)]
pub enum Change {
    Star(bool),
    Tags(Vec<String>),
}

impl Change {
    fn apply(&self, facts: &mut Facts) {
        match self {
            Self::Star(on) => facts.is_starred = *on,
            Self::Tags(tags) => facts.tags.clone_from(tags),
        }
    }

    /// The file keeps its date, which is when the clip was made.
    fn store(&self, path: &Path) -> std::io::Result<(SystemTime, Facts)> {
        let mut file = std::fs::File::options().read(true).write(true).open(path)?;
        let modified = file.metadata()?.modified()?;
        // Setting it first keeps Windows from changing it on each write, so
        // nobody ever sees another date.
        file.set_modified(modified)?;
        let result = match self {
            Self::Star(on) => set_starred(&mut file, *on),
            Self::Tags(tags) => set_tags(&mut file, tags),
        };
        file.set_modified(modified)?;
        result?;
        Ok((modified, read_facts(&mut file)?))
    }
}

struct Task {
    path: PathBuf,
    name: String,
    change: Change,
    old: Option<Facts>,
    ctx: egui::Context,
}

impl Task {
    fn run(self, known: &Mutex<AllFacts>, problem: &Mutex<Option<String>>) {
        let mut result = self.change.store(&self.path);
        for _ in 0..20 {
            // Trying again does not help against a file that is not right.
            let is_final = |e: &std::io::Error| e.kind() == std::io::ErrorKind::InvalidData;
            if result.as_ref().map_or_else(is_final, |_| true) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            result = self.change.store(&self.path);
        }
        let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
        let failed = match result {
            // A look that began before the change may have ended after it.
            Ok(facts) => {
                known.insert(self.path, facts);
                None
            }
            Err(e) => {
                if let (Some((_, facts)), Some(old)) = (known.get_mut(&self.path), self.old) {
                    *facts = old;
                }
                let what = match self.change {
                    Change::Star(_) => "star",
                    Change::Tags(_) => "tags",
                };
                let name = self.name;
                Some(format!("The {what} of {name} could not be changed: {e}"))
            }
        };
        drop(known);
        *problem.lock().unwrap_or_else(PoisonError::into_inner) = failed;
        self.ctx.request_repaint();
    }
}

/// Something the user is asked about a clip.
enum Question {
    Rename(SavedFile, String),
    Delete(SavedFile),
}

/// The cards, and the questions they lead to.
#[derive(Default)]
pub struct Cards {
    pub tags: Tags,
    question: Option<Question>,
    problem: Option<String>,
}

impl Cards {
    pub fn height() -> f32 {
        CARD * 9.0 / 16.0 + 62.0
    }

    /// How many fit side by side.
    pub fn columns(ui: &Ui) -> usize {
        (((ui.available_width() + GAP) / (CARD + GAP)) as usize).max(1)
    }

    pub fn row(&mut self, ui: &mut Ui, app: &mut App<'_>, library: &Library, files: &[SavedFile]) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for file in files {
                let size = vec2(CARD, Self::height());
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                within(ui, rect, &file.path, |ui| {
                    self.card(ui, app, library, file, rect);
                });
            }
        });
    }

    fn card(
        &mut self,
        ui: &mut Ui,
        app: &mut App<'_>,
        library: &Library,
        file: &SavedFile,
        rect: Rect,
    ) {
        let picture = Rect::from_min_size(rect.min, vec2(CARD, CARD * 9.0 / 16.0));
        let play = ui.interact(picture, ui.scope_id().with("play"), Sense::click());
        let is_selecting = self.tags.selected.is_some();
        play.widget_info(|| {
            WidgetInfo::labeled(Role::Button, true, {
                let verb = if is_selecting { "Select" } else { "Play" };
                format!("{verb} {}", file.name)
            })
        });
        let painter = ui.painter().clone();
        painter.rect_filled(picture, 6.0, DEEP_BLUE);
        let media = app.thumbnails.media(&file.path);
        let length = match &media {
            Some(Ok(media)) => Some(media.length),
            _ => None,
        };
        if let Some(length) = length {
            // The middle says more than the start, which is often a menu.
            let middle = Ticks(length.0 / 2);
            if let Some(image) = app.thumbnails.frame(&file.path, middle, Size::Card) {
                let texture = app.textures.get(ui.ctx(), &image);
                paint_covering(ui, picture, texture, (image.width, image.height));
            }
            let seconds = length.as_secs_f64().round() as u32;
            let text = painter.layout_no_wrap(format::clock(seconds), bold(13.0), WHITE);
            let size = text.size() + vec2(12.0, 6.0);
            let badge = Rect::from_min_size(picture.max - size - Vec2::splat(6.0), size);
            painter.rect_filled(badge, 4.0, SIGN_BLUE);
            painter.galley(badge.min + vec2(6.0, 3.0), text, WHITE);
            let marks = media.as_ref().and_then(|m| m.as_ref().ok());
            let marks = marks.map_or(0, |m| m.bookmarks.len());
            if marks > 0 {
                let text = painter.layout_no_wrap(marks.to_string(), bold(13.0), WHITE);
                let size = text.size() + vec2(28.0, 6.0);
                let corner = picture.left_bottom() + vec2(6.0, -6.0 - size.y);
                let badge = Rect::from_min_size(corner, size);
                painter.rect_filled(badge, 4.0, SIGN_BLUE);
                painter.galley(badge.min + vec2(22.0, 3.0), text, WHITE);
                let mark = pos2(badge.left() + 8.0, badge.top() + 5.0);
                paint_flag(&painter, mark, badge.height() - 10.0);
                let s = if marks == 1 { "" } else { "s" };
                let id = ui.scope_id().with("bookmarks");
                ui.interact(badge, id, Sense::hover())
                    .on_hover_text(format!("{marks} bookmark{s}"));
            }
        } else if let Some(Err(_)) = media {
            let text = "Cannot be read";
            let centre = Align2::CENTER_CENTER;
            painter.text(picture.center(), centre, text, regular(14.0), PALE_BLUE);
        }
        let is_pointed_at = play.hovered() || play.has_focus();
        if is_pointed_at {
            let ink = ui.visuals().strong_text_color();
            let stroke = Stroke::new(2.0, ink);
            painter.rect_stroke(picture.expand(2.0), 7.0, stroke, StrokeKind::Middle);
        }
        if is_pointed_at && !is_selecting {
            painter.circle_filled(picture.center(), 24.0, SIGN_BLUE);
            let mark = Rect::from_center_size(picture.center(), Vec2::splat(24.0));
            icons::paint(&painter, mark, Icon::Play, WHITE);
        }
        if let Some(selected) = &mut self.tags.selected {
            let is_selected = selected.contains(&file.path);
            if play.clicked() {
                if is_selected {
                    selected.remove(&file.path);
                } else {
                    selected.insert(file.path.clone());
                }
            }
            let mark = Rect::from_center_size(picture.center(), Vec2::splat(40.0));
            painter.rect_filled(mark, 8.0, SIGN_BLUE);
            painter.rect_stroke(mark, 8.0, Stroke::new(2.0, WHITE), StrokeKind::Inside);
            if is_selected {
                let tick = [(-9.0, 0.0), (-3.0, 7.0), (10.0, -8.0)];
                let tick = tick.map(|(dx, dy)| mark.center() + vec2(dx, dy));
                painter.line(tick.to_vec(), Stroke::new(4.0, WHITE));
                let stroke = Stroke::new(3.0, YELLOW);
                painter.rect_stroke(picture, 6.0, stroke, StrokeKind::Outside);
            }
        } else if play.clicked() {
            let _ = open_file(&file.path);
        }

        let is_starred = library.facts(file).is_starred;
        let corner = Rect::from_min_size(picture.min + Vec2::splat(6.0), Vec2::splat(32.0));
        painter.rect_filled(corner, 5.0, SIGN_BLUE);
        within(ui, corner, "star", |ui| {
            style_for_blue(ui, |ui| {
                let (icon, label) = if is_starred {
                    (Icon::Starred, "Remove star")
                } else {
                    (Icon::Star, "Star")
                };
                if icons::button(ui, icon, label, 32.0).clicked() {
                    library.star(ui.ctx(), file, !is_starred);
                }
            });
        });

        // On the picture, where there is room.
        for (n, icon, label) in [(0.0, Icon::Share, "Share"), (1.0, Icon::Trim, "Trim")] {
            let left = picture.right() - 38.0 - n * 36.0;
            let place = pos2(left, picture.top() + 6.0);
            let corner = Rect::from_min_size(place, Vec2::splat(32.0));
            painter.rect_filled(corner, 5.0, SIGN_BLUE);
            within(ui, corner, label, |ui| {
                style_for_blue(ui, |ui| {
                    if icons::button(ui, icon, label, 32.0).clicked() {
                        app.go = Some(match icon {
                            Icon::Trim => Go::Trim(file.path.clone()),
                            _ => Go::Share(file.path.clone()),
                        });
                    }
                });
            });
        }

        let text = Rect::from_min_max(
            pos2(rect.left(), picture.bottom() + 7.0),
            pos2(rect.right() - 76.0, rect.bottom()),
        );
        within(ui, text, "text", |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add(Label::new(&file.name).truncate())
                .on_hover_text(&file.name);
            let age = SystemTime::now()
                .duration_since(file.modified)
                .unwrap_or_default();
            let mut details = format!("{}, {}", format::age(age), format::size(file.bytes));
            let tags = library.facts(file).tags.join(", ");
            if !tags.is_empty() {
                details = format!("{tags}. {details}");
            }
            ui.add(Label::new(RichText::new(&details).small().weak()).truncate())
                .on_hover_text(details);
        });
        let buttons = Rect::from_min_max(
            pos2(rect.right() - 74.0, picture.bottom() + 6.0),
            pos2(rect.right(), picture.bottom() + 42.0),
        );
        within(ui, buttons, "buttons", |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if icons::button(ui, Icon::Editor, "Edit", 34.0).clicked() {
                    app.go = Some(Go::Edit(file.path.clone()));
                }
                let more = icons::button(ui, Icon::More, "More", 34.0);
                egui::Popup::menu(&more).show(|ui| {
                    if ui.button("Share").clicked() {
                        app.go = Some(Go::Share(file.path.clone()));
                    }
                    if ui.button("Trim").clicked() {
                        app.go = Some(Go::Trim(file.path.clone()));
                    }
                    if ui.button("Tags").clicked() {
                        self.tags.choose(library, vec![file.clone()]);
                    }
                    if ui.button("Show in folder").clicked() {
                        let _ = show_in_folder(&file.path);
                    }
                    if ui.button("Rename").clicked() {
                        self.question = Some(Question::Rename(file.clone(), file.name.clone()));
                    }
                    if ui.button("Delete").clicked() {
                        self.question = Some(Question::Delete(file.clone()));
                    }
                });
            });
        });
    }

    /// Asks what is still open. Call once per frame.
    pub fn questions(&mut self, ui: &Ui, app: &mut App<'_>, library: &mut Library) {
        self.tags.questions(ui, library);
        let Some(mut question) = self.question.take() else {
            return;
        };
        let mut is_open = true;
        let modal = modal(ui, "clip question").show(ui.ctx(), |ui| {
            ui.set_width(400.0);
            let result = match &mut question {
                Question::Rename(file, name) => {
                    ui.heading("Rename clip");
                    let edit = ui.add(TextEdit::singleline(name).desired_width(f32::INFINITY));
                    if ui.memory(|m| m.focused().is_none()) && self.problem.is_none() {
                        edit.request_focus();
                    }
                    let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.horizontal(|ui| {
                        let renames = main_button(ui, "Rename").clicked() || entered;
                        is_open = !ui.button("Cancel").clicked();
                        renames.then(|| {
                            rename_file(&file.path, name).map(drop).map_err(|e| {
                                if e.kind() == std::io::ErrorKind::AlreadyExists {
                                    "Another clip has that name.".into()
                                } else {
                                    format!("The clip could not be renamed: {e}")
                                }
                            })
                        })
                    })
                    .inner
                }
                Question::Delete(file) => {
                    ui.heading("Delete clip?");
                    ui.label(format!("{} goes to the Recycle Bin.", file.name));
                    ui.horizontal(|ui| {
                        let deletes = main_button(ui, "Delete").clicked();
                        is_open = !ui.button("Cancel").clicked();
                        deletes.then(|| {
                            recycle(&file.path)
                                .map_err(|e| format!("The clip could not be deleted: {e}"))
                        })
                    })
                    .inner
                }
            };
            if let Some(result) = result {
                let (Question::Rename(file, _) | Question::Delete(file)) = &question;
                app.thumbnails.forget(&file.path);
                library.read_again();
                self.problem = result.err();
                is_open = self.problem.is_some();
            }
            if let Some(problem) = &self.problem {
                ui.colored_label(ui.visuals().error_fg_color, problem);
            }
        });
        if is_open && !modal.should_close() {
            self.question = Some(question);
        } else {
            self.problem = None;
        }
    }
}

/// On a thread of its own, because it uses COM differently from the window.
pub fn recycle(path: &Path) -> Result<(), String> {
    let path = path.to_owned();
    let done = std::thread::spawn(move || move_to_recycle_bin(&path)).join();
    match done {
        Ok(result) => result.map_err(|e| e.message()),
        Err(_) => Err("something went wrong".into()),
    }
}

/// The sign for a bookmark, with the top of its pole at `top`.
pub fn paint_flag(painter: &egui::Painter, top: Pos2, height: f32) {
    painter.vline(top.x, top.y..=top.y + height, Stroke::new(1.5, YELLOW));
    let flag = [(0.0, 0.0), (9.0, 4.5), (0.0, 9.0)];
    let flag = flag.map(|(dx, dy)| top + vec2(dx, dy)).to_vec();
    painter.add(egui::Shape::convex_polygon(flag, YELLOW, Stroke::NONE));
}

/// Fills `rect` with an image, cutting off what sticks out.
pub fn paint_covering(ui: &Ui, rect: Rect, texture: egui::TextureId, (w, h): (u32, u32)) {
    let (wanted, own) = (rect.aspect_ratio(), w as f32 / h.max(1) as f32);
    let used = if own > wanted {
        vec2(wanted / own, 1.0)
    } else {
        vec2(1.0, own / wanted)
    };
    let part = Rect::from_center_size(pos2(0.5, 0.5), used);
    let mut shape = egui::epaint::RectShape::filled(rect, CornerRadius::same(6), Color32::WHITE);
    shape.brush = Some(std::sync::Arc::new(egui::epaint::Brush {
        fill_texture_id: texture,
        uv: part,
    }));
    ui.painter().add(shape);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Length {
    #[default]
    Any,
    Short,
    Medium,
    Long,
    VeryLong,
}

impl Length {
    const ALL: [Self; 5] = [
        Self::Any,
        Self::Short,
        Self::Medium,
        Self::Long,
        Self::VeryLong,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Any => "Any length",
            Self::Short => "Under 30 s",
            Self::Medium => "30 s to 2 min",
            Self::Long => "2 to 10 min",
            Self::VeryLong => "Over 10 min",
        }
    }

    fn has(self, length: Option<Ticks>) -> bool {
        let range = match self {
            Self::Any => return true,
            Self::Short => 0.0..30.0,
            Self::Medium => 30.0..120.0,
            Self::Long => 120.0..600.0,
            Self::VeryLong => 600.0..f64::INFINITY,
        };
        length.is_some_and(|l| range.contains(&l.as_secs_f64()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Date {
    #[default]
    Any,
    Today,
    Yesterday,
    Week,
    Month,
    Older,
}

impl Date {
    const ALL: [Self; 6] = [
        Self::Any,
        Self::Today,
        Self::Yesterday,
        Self::Week,
        Self::Month,
        Self::Older,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Any => "Any date",
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::Week => "Last 7 days",
            Self::Month => "Last 30 days",
            Self::Older => "Older",
        }
    }

    /// `today` is when the day began.
    fn has(self, time: SystemTime, today: SystemTime) -> bool {
        let days = |n: u32| today - Duration::from_secs(86_400) * n;
        match self {
            Self::Any => true,
            Self::Today => time >= today,
            Self::Yesterday => (days(1)..today).contains(&time),
            Self::Week => time >= days(6),
            Self::Month => time >= days(29),
            Self::Older => time < days(29),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Application {
    #[default]
    Any,
    Named(String),
    Unknown,
}

impl Application {
    fn has(&self, app: Option<&str>) -> bool {
        match self {
            Self::Any => true,
            Self::Named(name) => app == Some(name),
            Self::Unknown => app.is_none(),
        }
    }
}

#[derive(Default)]
pub struct ClipsPage {
    search: String,
    length: Length,
    date: Date,
    application: Application,
    only_starred: bool,
}

impl ClipsPage {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        app: &mut App<'_>,
        library: &mut Library,
        cards: &mut Cards,
    ) {
        let config = app.controller.config();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Clips").font(bold(26.0)));
            let count = library.files.len();
            let bytes: u64 = library.files.iter().map(|f| f.bytes).sum();
            if count > 0 {
                let files = if count == 1 { "clip" } else { "clips" };
                let mut text = format!("{count} {files}, {}", format::size(bytes));
                let starred = library.files.iter().filter(|f| library.facts(f).is_starred);
                let starred: u64 = starred.map(|f| f.bytes).sum();
                if starred > 0 {
                    let rest = format::size(bytes - starred);
                    text = format!("{text}, of which {rest} without a star");
                }
                ui.label(RichText::new(text).weak());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Open folder").clicked() {
                    let folder = app.controller.folder(&config);
                    let _ = std::fs::create_dir_all(&folder);
                    let _ = open_file(&folder);
                }
            });
        });
        ui.add_space(4.0);
        if library.files.is_empty() {
            none_yet(ui, app);
            return;
        }
        library.read_facts(ui.ctx());
        self.filters(ui, library);
        cards.tags.show(ui, library);
        if let Some(problem) = library.problem() {
            ui.colored_label(ui.visuals().error_fg_color, problem);
        }
        ui.add_space(6.0);
        let wanted = self.search.trim().to_lowercase();
        let t = local_time();
        let passed = [(t.hour, 3600), (t.minute, 60), (t.second, 1)];
        let passed = passed.map(|(n, unit)| u64::from(n) * unit).iter().sum();
        let today = SystemTime::now() - Duration::from_secs(passed);
        let found: Vec<SavedFile> = library
            .files
            .iter()
            .filter(|f| {
                let facts = library.facts(f);
                f.name.to_lowercase().contains(&wanted)
                    && self.length.has(facts.length)
                    && self.date.has(f.modified, today)
                    && self.application.has(facts.app.as_deref())
                    && (facts.is_starred || !self.only_starred)
                    && cards
                        .tags
                        .shown
                        .as_ref()
                        .is_none_or(|t| facts.tags.contains(t))
            })
            .cloned()
            .collect();
        if found.is_empty() {
            ui.label("No clip matches. Change or clear the filters above.");
            return;
        }
        ui.spacing_mut().item_spacing.y = GAP;
        let columns = Cards::columns(ui);
        let rows = found.len().div_ceil(columns);
        ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            Cards::height(),
            rows,
            |ui, range| {
                ui.add_space(3.0);
                for files in found.chunks(columns).skip(range.start).take(range.len()) {
                    cards.row(ui, app, library, files);
                }
            },
        );
    }
}

impl ClipsPage {
    fn filters(&mut self, ui: &mut Ui, library: &Library) {
        let mut names: Vec<String> = library
            .files
            .iter()
            .filter_map(|f| library.facts(f).app)
            .collect();
        names.sort_by_cached_key(|n| n.to_lowercase());
        names.dedup();
        let mut applications = vec![Application::Any];
        applications.extend(names.into_iter().map(Application::Named));
        applications.push(Application::Unknown);

        ui.horizontal(|ui| {
            let search = TextEdit::singleline(&mut self.search)
                .hint_text("Search by name")
                .desired_width(200.0);
            ui.add(search);
            choice(ui, "Length", &mut self.length, &Length::ALL, |l| {
                l.name().into()
            });
            choice(ui, "Date", &mut self.date, &Date::ALL, |d| d.name().into());
            choice(
                ui,
                "Application",
                &mut self.application,
                &applications,
                |a| match a {
                    Application::Any => "Any application".into(),
                    Application::Named(name) => name.clone(),
                    Application::Unknown => "Unknown application".into(),
                },
            );
            ui.checkbox(&mut self.only_starred, "Starred");
            let is_filtered = !self.search.is_empty()
                || self.length != Length::Any
                || self.date != Date::Any
                || self.application != Application::Any
                || self.only_starred;
            if is_filtered && ui.button("Clear").clicked() {
                *self = Self::default();
            }
        });
    }
}

pub fn none_yet(ui: &mut Ui, app: &App<'_>) {
    let config = app.controller.config();
    ui.heading("No clips yet");
    ui.label(format!(
        "Press {} after something worth keeping. Clips go to {}.",
        config.hotkeys.save_recent,
        app.controller.folder(&config).display()
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_sort_clips_into_the_right_group() {
        let secs = |s| Some(Ticks::from_secs(s));
        for (seconds, length) in [
            (5, Length::Short),
            (30, Length::Medium),
            (120, Length::Long),
            (4000, Length::VeryLong),
        ] {
            let fits = Length::ALL.into_iter().filter(|l| l.has(secs(seconds)));
            assert_eq!(fits.collect::<Vec<_>>(), [Length::Any, length]);
        }
        assert!(Length::Any.has(None) && !Length::Short.has(None));
        let today = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000 * 86_400);
        let fits = |hours: i64| {
            let time = if hours < 0 {
                today - Duration::from_secs(hours.unsigned_abs() * 3600)
            } else {
                today + Duration::from_secs(hours as u64 * 3600)
            };
            let fits = Date::ALL.into_iter().filter(|d| d.has(time, today));
            fits.skip(1).collect::<Vec<_>>()
        };
        assert_eq!(fits(3), [Date::Today, Date::Week, Date::Month]);
        assert_eq!(fits(-3), [Date::Yesterday, Date::Week, Date::Month]);
        assert_eq!(fits(-24 * 10), [Date::Month]);
        assert_eq!(fits(-24 * 40), [Date::Older]);
        let game = Application::Named("Game".into());
        assert!(game.has(Some("Game")) && !game.has(None) && !game.has(Some("Other")));
        assert!(Application::Unknown.has(None));
    }

    #[test]
    fn lists_only_finished_videos() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.mp4", "B.MP4", "notes.txt", ".slipstream-x.tmp"] {
            std::fs::write(dir.path().join(name), "12345").unwrap();
        }
        std::fs::create_dir(dir.path().join("folder.mp4")).unwrap();
        let mut names: Vec<_> = list(dir.path()).into_iter().map(|f| f.name).collect();
        names.sort();
        assert_eq!(names, ["B", "a"]);
        assert!(list(&dir.path().join("missing")).is_empty());
    }
}
