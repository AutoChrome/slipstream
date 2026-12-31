//! Tiles of applications to tick, on the settings page.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, ColorImage, Key, Label, Rect, RichText, Role, Sense, Stroke, StrokeKind,
    TextEdit, TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use slipstream_core::app_name::{MAX_CHARS, Match, compare};
use slipstream_core::config::{AppMode, Apps, MAX_APPS};
use slipstream_shell::{ProgramIcon, program_icon};

use crate::controller::Controller;
use crate::games::{Store, main_program};
use crate::icons::{self, Icon};
use crate::theme::{SIGN_BLUE, WHITE, bold, regular};
use crate::widgets::shorten;

const TILE: Vec2 = vec2(136.0, 118.0);
const GAP: f32 = 10.0;
/// How often to look for applications, while the tiles are on screen.
const REFRESH: Duration = Duration::from_secs(2);

/// An application that can be ticked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub name: String,
    /// Not known if the user has typed the name. For a game, this can be its
    /// folder instead.
    pub program: Option<PathBuf>,
    pub game: Option<Store>,
    pub is_open: bool,
}

#[derive(Default)]
pub struct AppTiles {
    /// Offer installed games as well. Not for sound, which goes by the names of
    /// programs.
    with_games: bool,
    choices: Vec<Choice>,
    looked: Option<Instant>,
    /// `None` while loading, or if there is none.
    icons: HashMap<PathBuf, Option<TextureHandle>>,
    loading: Option<Receiver<(PathBuf, Option<ProgramIcon>)>>,
    /// Being typed.
    new_app: String,
}

impl AppTiles {
    pub fn with_games() -> Self {
        Self {
            with_games: true,
            ..Self::default()
        }
    }

    /// How many games were found.
    pub fn games(&mut self, controller: &Controller) -> usize {
        self.look(controller);
        self.choices.iter().filter(|c| c.game.is_some()).count()
    }

    /// For choosing when to record.
    pub fn show(&mut self, ui: &mut Ui, controller: &Controller, apps: &mut Apps) {
        let mut skipped = None;
        let (list, text) = match apps.mode {
            AppMode::Always => return,
            AppMode::Only if apps.add_games => {
                skipped = Some(&mut apps.skipped_games);
                (
                    &mut apps.only,
                    "Games are added by themselves, also those you install later. Untick a game to leave it out, and tick other apps to record them too. Recording starts when you open one, shows only its window, and pauses when you close it.",
                )
            }
            AppMode::Only => (
                &mut apps.only,
                "Tick the games and apps to record. Recording starts when you open one, shows only its window, and pauses when you close it.",
            ),
            AppMode::Except if apps.games => (
                &mut apps.except,
                "Tick the games and apps that stop recording. Otherwise, it starts when you open a game, shows only its window, and pauses when you close it.",
            ),
            AppMode::Except => (
                &mut apps.except,
                "Tick the games and apps that stop recording. It pauses while one is open, which finishes a recording, and starts afresh when you close it.",
            ),
        };
        self.tiles(ui, controller, list, skipped, text);
    }

    /// Names of the applications that have been seen.
    pub fn names(&mut self, controller: &Controller) -> Vec<String> {
        self.look(controller);
        self.choices.iter().map(|c| c.name.clone()).collect()
    }

    fn look(&mut self, controller: &Controller) {
        if self.looked.is_none_or(|t| t.elapsed() >= REFRESH) {
            self.choices = if self.with_games {
                controller.app_and_game_choices()
            } else {
                controller.app_choices()
            };
            self.looked = Some(Instant::now());
        }
    }

    /// Shows the tiles below `text`, which says what a tick means.
    pub fn tick(
        &mut self,
        ui: &mut Ui,
        controller: &Controller,
        list: &mut Vec<String>,
        text: &str,
    ) {
        self.tiles(ui, controller, list, None, text);
    }

    /// With `skipped`, all games are ticked except for those.
    fn tiles(
        &mut self,
        ui: &mut Ui,
        controller: &Controller,
        list: &mut Vec<String>,
        skipped: Option<&mut Vec<String>>,
        text: &str,
    ) {
        self.look(controller);
        self.load_icons(ui.ctx());
        ui.add(Label::new(text).wrap());
        ui.add_space(8.0);

        let choices = with_ticked(&self.choices, list);
        let mut toggled = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(GAP);
            ui.horizontal_wrapped(|ui| {
                for choice in &choices {
                    let has = |names: &[String]| names.iter().any(|n| is_same(n, &choice.name));
                    let is_ticked = match &skipped {
                        Some(skipped) if choice.game.is_some() => !has(skipped),
                        _ => has(list),
                    };
                    let by = list.iter().find(|n| covers(n, choice)).map(String::as_str);
                    let icon = choice.program.as_ref().and_then(|p| self.icons.get(p));
                    let icon = icon.and_then(Option::as_ref);
                    let response = tile(ui, choice, icon, is_ticked, by);
                    if response.clicked() {
                        toggled = Some((choice.clone(), is_ticked));
                    }
                    // An open one would come straight back.
                    if !choice.is_open && !is_ticked && choice.game.is_none() {
                        response.context_menu(|ui| {
                            if ui.button("Remove from this list").clicked() {
                                controller.forget_app(&choice.name);
                                self.looked = None;
                            }
                        });
                    }
                }
            });
        });
        if choices.is_empty() {
            ui.label("Open an app and it appears here, or add it by name.");
        }
        if let Some((choice, was_ticked)) = toggled {
            let name = &choice.name;
            let skipped = skipped.filter(|_| choice.game.is_some());
            if was_ticked {
                list.retain(|n| !is_same(n, name));
            }
            match skipped {
                Some(skipped) if was_ticked => add(skipped, name),
                Some(skipped) => skipped.retain(|n| !is_same(n, name)),
                None if was_ticked => {}
                None => add(list, name),
            }
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let field = TextEdit::singleline(&mut self.new_app).char_limit(MAX_CHARS);
            let field = ui.add(field.hint_text("Name of an app").desired_width(200.0));
            let is_entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.button("Add by name").clicked() || is_entered {
                add(list, &std::mem::take(&mut self.new_app));
            }
        });
        let text = "Apps you have had open stay here after you close them. Names only have to be close, so \"rune lite\" also finds \"RuneLite\".";
        ui.add(Label::new(RichText::new(text).weak()).wrap());
        ui.add_space(14.0);
    }

    /// Reads those that are missing, on another thread.
    fn load_icons(&mut self, ctx: &egui::Context) {
        if let Some(loading) = &self.loading {
            loop {
                match loading.try_recv() {
                    Ok((path, icon)) => {
                        let texture = icon.map(|icon| {
                            let size = [icon.size, icon.size];
                            let image = ColorImage::from_rgba_unmultiplied(size, &icon.pixels);
                            ctx.load_texture("app", image, TextureOptions::LINEAR)
                        });
                        self.icons.insert(path, texture);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => return,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                }
            }
            self.loading = None;
        }
        let paths = self.choices.iter().filter_map(|c| c.program.clone());
        let new: Vec<_> = paths.filter(|p| !self.icons.contains_key(p)).collect();
        if new.is_empty() {
            return;
        }
        self.icons.extend(new.iter().map(|p| (p.clone(), None)));
        let (sender, receiver) = channel();
        self.loading = Some(receiver);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for path in new {
                let program = if path.is_dir() {
                    main_program(&path)
                } else {
                    Some(path.clone())
                };
                let icon = program.and_then(|p| program_icon(&p));
                if sender.send((path, icon)).is_err() {
                    return;
                }
            }
            drop(sender);
            ctx.request_repaint();
        });
    }
}

fn is_same(a: &str, b: &str) -> bool {
    compare(a, b) == Some(Match::Same)
}

/// Whether a ticked name also counts for this application.
fn covers(ticked: &str, choice: &Choice) -> bool {
    let program = choice.program.as_ref().filter(|_| choice.game.is_none());
    let file = program.and_then(|p| p.file_stem());
    compare(ticked, &choice.name).is_some()
        || file.is_some_and(|f| compare(ticked, &f.to_string_lossy()).is_some())
}

fn add(list: &mut Vec<String>, name: &str) {
    let name = name.trim();
    if Apps::is_name(name) && list.len() < MAX_APPS && !list.iter().any(|n| is_same(n, name)) {
        list.push(name.to_owned());
    }
}

/// Adds those that are ticked but have not been seen, so they can be unticked.
fn with_ticked(choices: &[Choice], ticked: &[String]) -> Vec<Choice> {
    let mut all = choices.to_vec();
    for name in ticked {
        if !choices.iter().any(|c| is_same(name, &c.name)) {
            all.push(Choice {
                name: name.clone(),
                program: None,
                game: None,
                is_open: false,
            });
        }
    }
    // Not by whether they are ticked, or they would jump away from the mouse.
    all.sort_by_cached_key(|c| c.name.to_lowercase());
    all
}

/// `by` is the ticked name that counts for it, which may be that of another.
fn tile(
    ui: &mut Ui,
    choice: &Choice,
    icon: Option<&TextureHandle>,
    is_ticked: bool,
    by: Option<&str>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(TILE, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, is_ticked, &choice.name));
    let painter = ui.painter().clone();
    let visuals = ui.visuals();
    let (mut fill, mut ink) = (
        visuals.widgets.inactive.weak_bg_fill,
        visuals.strong_text_color(),
    );
    if is_ticked {
        (fill, ink) = (SIGN_BLUE, WHITE);
    } else if response.hovered() {
        fill = visuals.widgets.hovered.weak_bg_fill;
    }
    painter.rect_filled(rect, 6.0, fill);
    if response.has_focus() || (is_ticked && response.hovered()) {
        painter.rect_stroke(rect, 6.0, Stroke::new(2.0, ink), StrokeKind::Inside);
    }

    let picture =
        Rect::from_center_size(pos2(rect.center().x, rect.top() + 36.0), vec2(40.0, 40.0));
    if let Some(icon) = icon {
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(icon.id(), picture, whole, Color32::WHITE);
    } else {
        painter.rect_filled(picture, 6.0, ink.gamma_multiply(0.18));
        let first = choice.name.chars().find(|c| c.is_alphanumeric());
        let first: String = first.into_iter().flat_map(char::to_uppercase).collect();
        painter.text(
            picture.center(),
            Align2::CENTER_CENTER,
            first,
            bold(20.0),
            ink,
        );
    }

    let tick = Rect::from_min_size(rect.right_top() + vec2(-26.0, 8.0), Vec2::splat(18.0));
    if is_ticked {
        painter.rect_filled(tick, 4.0, WHITE);
        icons::paint(&painter, tick.shrink(1.0), Icon::Tick, SIGN_BLUE);
    } else {
        let line = Stroke::new(1.5, ink.gamma_multiply(0.6));
        painter.rect_stroke(tick, 4.0, line, StrokeKind::Inside);
    }

    let centre = rect.center().x;
    let name = shorten(&choice.name, 16);
    let at = pos2(centre, rect.top() + 76.0);
    painter.text(at, Align2::CENTER_CENTER, name, bold(14.0), ink);
    let state = match by {
        Some(_) if !is_ticked => "Also included",
        _ if choice.is_open => "Open now",
        _ => choice.game.map_or("", Store::name),
    };
    let at = pos2(centre, rect.top() + 98.0);
    painter.text(
        at,
        Align2::CENTER_CENTER,
        state,
        regular(12.5),
        ink.gamma_multiply(0.8),
    );
    let hint = match by {
        Some(by) if !is_ticked => format!("{}, as the name is close to {by}", choice.name),
        _ => choice.name.clone(),
    };
    response.on_hover_text(hint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticked_names_have_a_tile() {
        let seen = [Choice {
            name: "RuneLite".into(),
            program: Some(r"C:\Games\RuneLite.exe".into()),
            game: None,
            is_open: true,
        }];
        let mut list = vec!["rune lite".to_owned()];
        assert_eq!(with_ticked(&seen, &list), seen);
        add(&mut list, "RuneLite");
        add(&mut list, " ");
        assert_eq!(list.len(), 1);
        add(&mut list, "Another");
        let all = with_ticked(&seen, &list);
        assert_eq!((all.len(), all[0].name.as_str()), (2, "Another"));
        assert!(covers("RuneLite Launcher", &seen[0]));
        assert!(!covers("Another", &seen[0]));
    }
}
