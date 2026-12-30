//! Beside the preview: the clips, sound effects and memes that can be put on
//! the timeline.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, Label, Layout, Rect, RichText, Role, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use slipstream_core::Ticks;
use slipstream_editor::{Player, Size};
use slipstream_library::{Item, Kind, folder, import, list, unpack};
use slipstream_project::{Media, Project};
use slipstream_shell::{move_to_recycle_bin, open_file, pick_media};

use super::{Dragged, Open};
use crate::clips::{Library, paint_covering};
use crate::format;
use crate::icons::{self, Icon};
use crate::theme::{DEEP_BLUE, SIGN_BLUE, WHITE};
use crate::widgets::within;
use crate::window::App;

const REFRESH: Duration = Duration::from_secs(3);
const SOUND_ROW: f32 = 34.0;
const MEMES_PER_ROW: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Clips,
    Items(Kind),
}

pub struct Shelf {
    root: PathBuf,
    tab: Tab,
    search: String,
    items: Vec<Item>,
    /// When and for which tab the items were listed.
    read: Option<(Instant, Kind)>,
    is_unpacked: bool,
    picking: Option<(Tab, Receiver<Vec<PathBuf>>)>,
    /// Plays a sound effect on its own.
    listening: Option<(PathBuf, Player)>,
}

impl Shelf {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            tab: Tab::Clips,
            search: String::new(),
            items: vec![],
            read: None,
            is_unpacked: false,
            picking: None,
            listening: None,
        }
    }

    pub fn rest(&mut self) {
        self.listening = None;
    }

    /// Files that the user has chosen for the list of clips.
    pub fn chosen_clips(&mut self) -> Vec<PathBuf> {
        match &self.picking {
            Some((Tab::Clips, chosen)) => match chosen.try_recv() {
                Ok(files) => {
                    self.picking = None;
                    files
                }
                Err(TryRecvError::Disconnected) => {
                    self.picking = None;
                    vec![]
                }
                Err(TryRecvError::Empty) => vec![],
            },
            _ => vec![],
        }
    }

    fn pick(&mut self, ctx: &egui::Context) {
        if self.picking.is_some() {
            return;
        }
        let (answer, chosen) = channel();
        let ctx = ctx.clone();
        // On its own thread, so the window keeps working meanwhile.
        std::thread::spawn(move || {
            let _ = answer.send(pick_media().unwrap_or_default());
            ctx.request_repaint();
        });
        self.picking = Some((self.tab, chosen));
    }

    /// Copies chosen files into the library.
    fn import_chosen(&mut self) -> Result<(), String> {
        let Some((Tab::Items(kind), chosen)) = &self.picking else {
            return Ok(());
        };
        let (kind, files) = match chosen.try_recv() {
            Ok(files) => (*kind, files),
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => (*kind, vec![]),
        };
        self.picking = None;
        self.read = None;
        for file in files {
            import(&self.root, kind, &file).map_err(|e| {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                format!("{name} was not added: {e}")
            })?;
        }
        Ok(())
    }

    fn refresh(&mut self, kind: Kind) -> Result<(), String> {
        if !self.is_unpacked {
            self.is_unpacked = true;
            unpack(&self.root).map_err(|e| format!("The library could not be set up: {e}"))?;
        }
        let is_current = |(at, k): (Instant, Kind)| k == kind && at.elapsed() < REFRESH;
        if !self.read.is_some_and(is_current) {
            self.items = list(&self.root, kind);
            self.read = Some((Instant::now(), kind));
        }
        Ok(())
    }

    fn is_playing(&self, path: &Path) -> bool {
        let playing = self.listening.as_ref().filter(|(p, _)| p == path);
        playing.is_some_and(|(_, player)| player.status().is_playing)
    }

    fn listen(&mut self, ctx: &egui::Context, media: &Media) -> std::io::Result<()> {
        if self.is_playing(&media.path) {
            self.listening = None;
            return Ok(());
        }
        let mut project = Project::new(128, 128, 30);
        project.add(media.clone(), 1, Ticks::ZERO);
        let ctx = ctx.clone();
        let player = Player::new(Arc::new(project), cfg!(test), move || ctx.request_repaint())?;
        player.play();
        self.listening = Some((media.path.clone(), player));
        Ok(())
    }
}

impl Open {
    pub(super) fn sources(&mut self, ui: &mut Ui, app: &mut App<'_>, library: &Library) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (tab, name) in [
                (Tab::Clips, "Clips"),
                (Tab::Items(Kind::Sounds), "Sounds"),
                (Tab::Items(Kind::Memes), "Memes"),
            ] {
                let text = RichText::new(name).font(crate::theme::bold(15.0));
                ui.selectable_value(&mut self.shelf.tab, tab, text);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let hint = match self.shelf.tab {
                    Tab::Clips => {
                        "Import other videos, images or sound. You can also drop files here."
                    }
                    Tab::Items(Kind::Sounds) => "Add your own sounds",
                    Tab::Items(Kind::Memes) => "Add your own images and videos",
                };
                if icons::button(ui, Icon::Add, hint, 28.0).clicked() {
                    self.shelf.pick(ui.ctx());
                }
            });
        });
        ui.add_space(2.0);
        match self.shelf.tab {
            Tab::Clips => self.clip_list(ui, app, library),
            Tab::Items(kind) => self.items(ui, app, kind),
        }
    }

    fn clip_list(&mut self, ui: &mut Ui, app: &mut App<'_>, library: &Library) {
        let imported = self.imported.iter();
        let own = library.files.iter().map(|f| &f.path);
        let files: Vec<PathBuf> = imported.chain(own).cloned().collect();
        if files.is_empty() {
            ui.label("Clips you save appear here. The plus button adds other files.");
            return;
        }
        ui.spacing_mut().item_spacing.y = 6.0;
        ScrollArea::vertical()
            .auto_shrink(false)
            .show_rows(ui, 46.0, files.len(), |ui, range| {
                for path in &files[range] {
                    self.source(ui, app, path);
                }
            });
    }

    fn items(&mut self, ui: &mut Ui, app: &mut App<'_>, kind: Kind) {
        let imported = self.shelf.import_chosen();
        if let Err(problem) = imported.and_then(|()| self.shelf.refresh(kind)) {
            self.problem = Some(problem);
        }
        ui.horizontal(|ui| {
            let width = ui.available_width() - 44.0;
            let search = TextEdit::singleline(&mut self.shelf.search).hint_text("Search");
            ui.add(search.desired_width(width));
            let more = icons::button(ui, Icon::More, "Library options", 28.0);
            egui::Popup::menu(&more).show(|ui| {
                if ui.button("Open folder").clicked() {
                    let _ = open_file(&folder(&self.shelf.root, kind));
                }
            });
        });
        let wanted = self.shelf.search.trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&wanted);
        let items = self.shelf.items.iter();
        let found: Vec<Item> = items
            .filter(|i| has(&i.name) || has(&i.group))
            .cloned()
            .collect();
        if found.is_empty() {
            ui.label("Nothing in the library has that name.");
        }
        ScrollArea::vertical()
            .id_salt(("shelf", kind.own_group()))
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                for group in found.chunk_by(|a, b| a.group == b.group) {
                    ui.add_space(4.0);
                    ui.label(RichText::new(&group[0].group).small().strong());
                    match kind {
                        Kind::Sounds => {
                            for item in group {
                                self.sound(ui, app, item);
                            }
                        }
                        Kind::Memes => {
                            for row in group.chunks(MEMES_PER_ROW) {
                                ui.horizontal(|ui| {
                                    for item in row {
                                        self.meme(ui, app, item);
                                    }
                                });
                            }
                        }
                    }
                }
                ui.add_space(12.0);
            });
    }

    /// What both kinds have in common: click to add, drag to a place.
    fn offer(&mut self, ui: &Ui, rect: Rect, item: &Item) -> egui::Response {
        let id = ui.scope_id().with(&item.path);
        let response = ui.interact(rect, id, Sense::click_and_drag());
        response.widget_info(|| {
            let text = format!("Add {} to the timeline", item.name);
            WidgetInfo::labeled(Role::Button, true, text)
        });
        response.dnd_set_drag_payload(Dragged(item.path.clone()));
        if response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if response.clicked() {
            self.adding.push((item.path.clone(), None));
        }
        if item.is_own {
            response.context_menu(|ui| {
                if ui.button("Delete from library").clicked() {
                    self.delete(item);
                }
            });
        }
        response
    }

    fn delete(&mut self, item: &Item) {
        self.shelf.listening = None;
        let path = item.path.clone();
        // On a thread of its own, because it uses COM differently.
        let done = std::thread::spawn(move || move_to_recycle_bin(&path)).join();
        if !matches!(done, Ok(Ok(()))) {
            self.problem = Some(format!("{} could not be deleted", item.name));
        }
        self.shelf.read = None;
    }

    fn sound(&mut self, ui: &mut Ui, app: &App<'_>, item: &Item) {
        let size = vec2(ui.available_width() - 10.0, SOUND_ROW);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let response = self.offer(ui, rect, item);
        if response.hovered() || response.has_focus() {
            let fill = ui.visuals().widgets.active.weak_bg_fill;
            ui.painter().rect_filled(rect, 4.0, fill);
        }
        let media = app.thumbnails.media(&item.path);
        let details = match &media {
            Some(Ok(media)) => format!("{:.1} s", media.length.as_secs_f64()),
            Some(Err(_)) => "Cannot be read".into(),
            None => String::new(),
        };
        response.on_hover_text("Click to add it at the marker, or drag it to a track");
        within(ui, rect.shrink2(vec2(2.0, 2.0)), &item.path, |ui| {
            ui.horizontal(|ui| {
                let is_playing = self.shelf.is_playing(&item.path);
                let (icon, label) = if is_playing {
                    (Icon::Stop, format!("Stop {}", item.name))
                } else {
                    (Icon::Play, format!("Listen to {}", item.name))
                };
                let listen = icons::toggle(ui, icon, &label, 28.0, is_playing);
                if listen.clicked()
                    && let Some(Ok(media)) = &media
                    && let Err(e) = self.shelf.listen(ui.ctx(), media)
                {
                    self.problem = Some(format!("It could not be played: {e}"));
                }
                let name = RichText::new(&item.name).size(14.0);
                ui.add(Label::new(name).truncate().selectable(false));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let details = RichText::new(details).small().weak();
                    ui.add(Label::new(details).selectable(false));
                });
            });
        });
    }

    fn meme(&mut self, ui: &mut Ui, app: &mut App<'_>, item: &Item) {
        let columns = MEMES_PER_ROW as f32;
        let width = ((ui.max_rect().width() - 10.0 + 6.0) / columns - 6.0).max(60.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, width * 0.62 + 20.0), Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let response = self.offer(ui, rect, item);
        let picture = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - 20.0));
        ui.painter().rect_filled(picture, 6.0, DEEP_BLUE);
        if let Some(Ok(media)) = app.thumbnails.media(&item.path) {
            // Many begin with nothing, or build up.
            let middle = Ticks(media.natural_length().0 * 2 / 5);
            if let Some(image) = app.thumbnails.frame(&item.path, middle, Size::Item) {
                let texture = app.textures.get(ui.ctx(), &image);
                let own = vec2(image.width as f32, image.height as f32);
                if media.is_image() {
                    let room = picture.shrink(5.0);
                    let scale = (room.width() / own.x).min(room.height() / own.y);
                    let place = Rect::from_center_size(room.center(), own * scale);
                    let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    ui.painter().image(texture, place, all, Color32::WHITE);
                } else {
                    paint_covering(ui, picture, texture, (image.width, image.height));
                }
            }
            if !media.is_image() {
                let text = format::clock(media.length.as_secs_f64().round() as u32);
                let font = crate::theme::bold(12.0);
                let text = ui.painter().layout_no_wrap(text, font, WHITE);
                let size = text.size() + vec2(8.0, 4.0);
                let badge = Rect::from_min_size(picture.max - size - Vec2::splat(4.0), size);
                ui.painter().rect_filled(badge, 3.0, SIGN_BLUE);
                ui.painter().galley(badge.min + vec2(4.0, 2.0), text, WHITE);
            }
        }
        if response.hovered() || response.has_focus() {
            let stroke = Stroke::new(2.0, ui.visuals().strong_text_color());
            ui.painter()
                .rect_stroke(picture, 6.0, stroke, StrokeKind::Inside);
        }
        let name = Rect::from_min_max(pos2(rect.left(), picture.bottom() + 1.0), rect.max);
        within(ui, name, &item.path, |ui| {
            let name = RichText::new(&item.name).size(13.0);
            ui.add(Label::new(name).truncate().selectable(false));
        });
        response.on_hover_text("Click to add it at the marker, or drag it to a layer");
    }
}
