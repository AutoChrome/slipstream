//! Saved clips: the list, their cards, and the page that shows them all.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Key, Label, Rect, RichText, Role, ScrollArea, Sense,
    Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use slipstream_core::Ticks;
use slipstream_core::output::rename_file;
use slipstream_editor::Size;
use slipstream_shell::{move_to_recycle_bin, open_file, show_in_folder};

use crate::controller::Controller;
use crate::format;
use crate::icons::{self, Icon};
use crate::theme::{DEEP_BLUE, PALE_BLUE, SIGN_BLUE, WHITE, bold, regular};
use crate::widgets::{main_button, modal, within};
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

/// The newest videos in the folder. A missing folder just means none yet.
pub fn list(folder: &Path) -> Vec<SavedFile> {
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
    files.truncate(SHOWN);
    files
}

/// The list of clips, read again now and then.
#[derive(Default)]
pub struct Library {
    pub files: Vec<SavedFile>,
    read: Option<(Instant, u64, PathBuf)>,
}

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

    pub fn read_again(&mut self) {
        self.read = None;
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

    pub fn row(&mut self, ui: &mut Ui, app: &mut App<'_>, files: &[SavedFile]) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for file in files {
                let size = vec2(CARD, Self::height());
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                within(ui, rect, &file.path, |ui| self.card(ui, app, file, rect));
            }
        });
    }

    fn card(&mut self, ui: &mut Ui, app: &mut App<'_>, file: &SavedFile, rect: Rect) {
        let picture = Rect::from_min_size(rect.min, vec2(CARD, CARD * 9.0 / 16.0));
        let play = ui.interact(picture, ui.scope_id().with("play"), Sense::click());
        play.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Play {}", file.name)));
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
        } else if let Some(Err(_)) = media {
            let text = "Cannot be read";
            let centre = Align2::CENTER_CENTER;
            painter.text(picture.center(), centre, text, regular(14.0), PALE_BLUE);
        }
        if play.hovered() || play.has_focus() {
            let ink = ui.visuals().strong_text_color();
            let stroke = Stroke::new(2.0, ink);
            painter.rect_stroke(picture.expand(2.0), 7.0, stroke, StrokeKind::Middle);
            painter.circle_filled(picture.center(), 24.0, SIGN_BLUE);
            let mark = Rect::from_center_size(picture.center(), Vec2::splat(24.0));
            icons::paint(&painter, mark, Icon::Play, WHITE);
        }
        if play.clicked() {
            let _ = open_file(&file.path);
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
            let details = format!("{}, {}", format::age(age), format::size(file.bytes));
            ui.add(Label::new(RichText::new(details).small().weak()).truncate());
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
fn recycle(path: &Path) -> Result<(), String> {
    let path = path.to_owned();
    let done = std::thread::spawn(move || move_to_recycle_bin(&path)).join();
    match done {
        Ok(result) => result.map_err(|e| e.message()),
        Err(_) => Err("something went wrong".into()),
    }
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

#[derive(Default)]
pub struct ClipsPage {
    search: String,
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
            let bytes = library.files.iter().map(|f| f.bytes).sum();
            if count > 0 {
                let files = if count == 1 { "clip" } else { "clips" };
                let text = format!("{count} {files}, {}", format::size(bytes));
                ui.label(RichText::new(text).weak());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Open folder").clicked() {
                    let folder = app.controller.folder(&config);
                    let _ = std::fs::create_dir_all(&folder);
                    let _ = open_file(&folder);
                }
                let search = TextEdit::singleline(&mut self.search)
                    .hint_text("Search")
                    .desired_width(180.0);
                ui.add(search);
            });
        });
        ui.add_space(8.0);
        if library.files.is_empty() {
            none_yet(ui, app);
            return;
        }
        let wanted = self.search.trim().to_lowercase();
        let found: Vec<SavedFile> = library
            .files
            .iter()
            .filter(|f| f.name.to_lowercase().contains(&wanted))
            .cloned()
            .collect();
        if found.is_empty() {
            ui.label(format!("No clip is called \"{}\".", self.search.trim()));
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
                    cards.row(ui, app, files);
                }
            },
        );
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
