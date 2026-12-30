//! Tags: the user's own labels for clips. Every tag is a collection of the
//! clips that have it.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use eframe::egui::{self, Button, Checkbox, Key, RichText, ScrollArea, TextEdit, Ui};
use slipstream_mp4::{LONGEST_TAG, clean_tag};

use crate::clips::{Change, Library, SavedFile};
use crate::widgets::{main_button, modal};

/// Every tag in use with its number of clips, in the order of the alphabet.
pub fn collections(library: &Library) -> Vec<(String, usize)> {
    let mut counts = BTreeMap::new();
    for tag in library.files.iter().flat_map(|f| library.facts(f).tags) {
        *counts.entry((tag.to_lowercase(), tag)).or_insert(0) += 1;
    }
    counts.into_iter().map(|((_, t), n)| (t, n)).collect()
}

/// What a clip's tags become. The order they were given in stays.
pub fn changed(tags: &[String], add: &[String], remove: &[String]) -> Vec<String> {
    let mut new: Vec<_> = tags.iter().filter(|t| !remove.contains(t)).collect();
    for tag in add {
        if !new.contains(&tag) {
            new.push(tag);
        }
    }
    new.into_iter().cloned().collect()
}

struct Choice {
    name: String,
    /// `None` leaves it as it is, for clips that differ.
    wanted: Option<bool>,
}

/// Chooses the tags of one or more clips.
struct Chooser {
    files: Vec<SavedFile>,
    choices: Vec<Choice>,
    new: String,
}

impl Chooser {
    fn new(library: &Library, files: Vec<SavedFile>) -> Self {
        let own: Vec<_> = files.iter().map(|f| library.facts(f).tags).collect();
        let choices = collections(library).into_iter().map(|(name, _)| {
            let with = own.iter().filter(|t| t.contains(&name)).count();
            let wanted = match with {
                0 => Some(false),
                n if n == own.len() => Some(true),
                _ => None,
            };
            Choice { name, wanted }
        });
        Self {
            choices: choices.collect(),
            files,
            new: String::new(),
        }
    }

    /// Ticks the tag that was typed, which may be one that exists.
    fn take_new(&mut self) {
        let name = clean_tag(&std::mem::take(&mut self.new));
        if name.is_empty() {
            return;
        }
        let lower = name.to_lowercase();
        let same = |c: &&mut Choice| c.name.to_lowercase() == lower;
        if let Some(choice) = self.choices.iter_mut().find(same) {
            choice.wanted = Some(true);
        } else {
            let wanted = Some(true);
            self.choices.push(Choice { name, wanted });
        }
    }

    fn store(&mut self, ctx: &egui::Context, library: &Library) {
        self.take_new();
        let with = |on: bool| -> Vec<String> {
            let chosen = self.choices.iter().filter(|c| c.wanted == Some(on));
            chosen.map(|c| c.name.clone()).collect()
        };
        let (add, remove) = (with(true), with(false));
        for file in &self.files {
            library.change_tags(ctx, file, &add, &remove);
        }
    }
}

enum Question {
    Choose(Chooser),
    Rename(String, String),
    Remove(String),
}

/// The collections above the clips, and choosing several clips at once.
#[derive(Default)]
pub struct Tags {
    /// The collection that is shown.
    pub shown: Option<String>,
    /// While clips are being chosen, those that are.
    pub selected: Option<HashSet<PathBuf>>,
    question: Option<Question>,
}

impl Tags {
    pub fn choose(&mut self, library: &Library, files: Vec<SavedFile>) {
        if !files.is_empty() {
            self.question = Some(Question::Choose(Chooser::new(library, files)));
        }
    }

    pub fn show(&mut self, ui: &mut Ui, library: &Library) {
        let collections = collections(library);
        // The last clip may have lost it.
        let exists = |shown: &String| collections.iter().any(|(t, _)| t == shown);
        if !self.shown.as_ref().is_none_or(exists) {
            self.shown = None;
        }
        ui.horizontal_wrapped(|ui| {
            if let Some(selected) = &self.selected {
                let files = library.files.iter();
                let files: Vec<_> = files
                    .filter(|f| selected.contains(&f.path))
                    .cloned()
                    .collect();
                let count = files.len();
                let s = if count == 1 { "" } else { "s" };
                ui.label(format!("{count} clip{s} selected"));
                let tag = ui.add_enabled(count > 0, Button::new("Tag selected"));
                if tag.clicked() {
                    self.choose(library, files);
                }
                if ui.button("Done").clicked() {
                    self.selected = None;
                }
                return;
            }
            if collections.is_empty() {
                let hint =
                    "Group clips by boss, friend or session: choose Tags in a clip's menu, or";
                ui.label(RichText::new(hint).weak());
            } else {
                ui.selectable_value(&mut self.shown, None, "All clips");
                for (tag, count) in &collections {
                    let is_shown = self.shown.as_ref() == Some(tag);
                    let chip = ui.selectable_label(is_shown, format!("{tag} ({count})"));
                    if chip.clicked() {
                        self.shown = (!is_shown).then(|| tag.clone());
                    }
                }
            }
            if ui.button("Select clips").clicked() {
                self.selected = Some(HashSet::new());
            }
            if let Some(tag) = &self.shown {
                if ui.button("Rename tag").clicked() {
                    self.question = Some(Question::Rename(tag.clone(), tag.clone()));
                }
                if ui.button("Remove tag").clicked() {
                    self.question = Some(Question::Remove(tag.clone()));
                }
            }
        });
    }

    /// Asks what is still open. Call once per frame.
    pub fn questions(&mut self, ui: &Ui, library: &Library) {
        let Some(mut question) = self.question.take() else {
            return;
        };
        let ctx = ui.ctx();
        let mut is_open = true;
        let modal = modal(ui, "tags").show(ctx, |ui| {
            ui.set_width(360.0);
            match &mut question {
                Question::Choose(chooser) => {
                    match &chooser.files[..] {
                        [file] => ui.heading(format!("Tags of {}", file.name)),
                        files => ui.heading(format!("Tags of {} clips", files.len())),
                    };
                    ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        for choice in &mut chooser.choices {
                            let mut on = choice.wanted == Some(true);
                            let is_mixed = choice.wanted.is_none();
                            let tick = Checkbox::new(&mut on, &choice.name);
                            let tick = ui.add(tick.indeterminate(is_mixed));
                            if tick.clicked() {
                                choice.wanted = Some(on);
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        let edit = TextEdit::singleline(&mut chooser.new)
                            .hint_text("New tag")
                            .char_limit(LONGEST_TAG)
                            .desired_width(240.0);
                        let edit = ui.add(edit);
                        let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if ui.button("Add tag").clicked() || entered {
                            chooser.take_new();
                            edit.request_focus();
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if main_button(ui, "Save tags").clicked() {
                            chooser.store(ctx, library);
                            is_open = false;
                        }
                        is_open &= !ui.button("Cancel").clicked();
                    });
                }
                Question::Rename(old, new) => {
                    ui.heading("Rename tag");
                    let edit = TextEdit::singleline(new).char_limit(LONGEST_TAG);
                    let edit = ui.add(edit.desired_width(f32::INFINITY));
                    if ui.memory(|m| m.focused().is_none()) {
                        edit.request_focus();
                    }
                    let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.horizontal(|ui| {
                        if main_button(ui, "Rename").clicked() || entered {
                            self.shown = rename(ctx, library, old, new);
                            is_open = false;
                        }
                        is_open &= !ui.button("Cancel").clicked();
                    });
                }
                Question::Remove(tag) => {
                    ui.heading("Remove tag?");
                    ui.label(format!("No clip will have the tag {tag}. The clips stay."));
                    ui.horizontal(|ui| {
                        if main_button(ui, "Remove").clicked() {
                            replace(ctx, library, tag, &[]);
                            self.shown = None;
                            is_open = false;
                        }
                        is_open &= !ui.button("Cancel").clicked();
                    });
                }
            }
        });
        if is_open && !modal.should_close() {
            self.question = Some(question);
        }
    }
}

/// Gives the name that it has now.
fn rename(ctx: &egui::Context, library: &Library, old: &str, new: &str) -> Option<String> {
    let new = clean_tag(new);
    if new.is_empty() || new == old {
        return Some(old.to_owned());
    }
    // Two of the same name become one.
    let lower = new.to_lowercase();
    let mut others = collections(library).into_iter().map(|(t, _)| t);
    let same = others.find(|t| t != old && t.to_lowercase() == lower);
    let new = same.unwrap_or(new);
    replace(ctx, library, old, std::slice::from_ref(&new));
    Some(new)
}

fn replace(ctx: &egui::Context, library: &Library, old: &str, new: &[String]) {
    let old = [old.to_owned()];
    for file in &library.files {
        if library.facts(file).tags.contains(&old[0]) {
            library.change_tags(ctx, file, new, &old);
        }
    }
}

impl Library {
    fn change_tags(
        &self,
        ctx: &egui::Context,
        file: &SavedFile,
        add: &[String],
        remove: &[String],
    ) {
        let own = self.facts(file).tags;
        let new = changed(&own, add, remove);
        if new != own {
            self.change(ctx, file, Change::Tags(new));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_added_and_removed() {
        let names = |names: &[&str]| -> Vec<String> { names.iter().map(|&n| n.into()).collect() };
        let new = changed(
            &names(&["Zulrah", "Sam", "Funny"]),
            &names(&["Sam", "Trip"]),
            &names(&["Funny", "Other"]),
        );
        assert_eq!(new, names(&["Zulrah", "Sam", "Trip"]));
    }
}
