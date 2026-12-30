//! Everything that can be set for the selected clip, or for the project.

use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{Button, Label, RichText, ScrollArea, Slider, TextEdit, Ui, emath::Numeric};
use slipstream_core::Ticks;
use slipstream_project::{
    Clip, ClipId, Crop, Look, Movement, SPEEDS, Text, Transition, TransitionKind, VOLUMES,
};

use super::Open;
use crate::icons::{self, Icon};
use crate::widgets::{choice, name_column};

const SPEED_STEPS: [f64; 6] = [0.25, 0.5, 1.0, 1.5, 2.0, 4.0];
/// Width of the names beside the sliders.
const NAMES: f32 = 82.0;
/// They come with Windows.
const FONTS: [&str; 8] = [
    "Impact",
    "Arial",
    "Arial Black",
    "Bahnschrift",
    "Comic Sans MS",
    "Consolas",
    "Georgia",
    "Segoe UI",
];
const LONGEST_FADE: f64 = 5.0;
const SIZES: [(u32, u32); 7] = [
    (3840, 2160),
    (2560, 1440),
    (1920, 1080),
    (1280, 720),
    (1080, 1920),
    (1080, 1350),
    (1080, 1080),
];

/// "1.5×", as short as possible.
pub fn times(speed: f64) -> String {
    let text = format!("{speed:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text}×")
}

/// A labelled slider. Double-clicking its name puts it back to `normal`.
fn slide<T: Numeric>(
    ui: &mut Ui,
    name: &str,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    normal: T,
    shown: impl Fn(f64) -> String + 'static,
) -> bool {
    let before = value.to_f64();
    ui.horizontal(|ui| {
        ui.spacing_mut().slider_width = 104.0;
        ui.spacing_mut().interact_size.x = 58.0;
        let label = Label::new(name).sense(eframe::egui::Sense::click());
        let label = name_column(ui, NAMES, label);
        if label
            .on_hover_text("Double-click to reset")
            .double_clicked()
        {
            *value = normal;
        }
        let slider = Slider::new(value, range)
            .custom_formatter(move |n, _| shown(n))
            .custom_parser(|text| {
                let end = text
                    .find(|c: char| !"0123456789.-".contains(c))
                    .unwrap_or(text.len());
                text[..end].parse().ok()
            });
        let slider = ui.add(slider);
        slider.widget_info(|| {
            eframe::egui::WidgetInfo::labeled(eframe::egui::Role::Slider, true, name)
        });
    });
    value.to_f64() != before
}

fn percent(n: f64) -> String {
    format!("{:.0}%", n * 100.0)
}

fn seconds(n: f64) -> String {
    format!("{n:.1} s")
}

impl Open {
    pub(super) fn inspect(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 6.0;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let selected = self.selected;
            match selected.and_then(|id| self.history.project().clip(id).cloned()) {
                Some(clip) => self.clip_settings(ui, &clip),
                None => self.project_settings(ui),
            }
            ui.add_space(12.0);
        });
    }

    fn adjust(&mut self, name: &'static str, id: ClipId, change: impl FnOnce(&mut Clip)) {
        self.history.adjust(name, |p| {
            if let Some(clip) = p.clip_mut(id) {
                change(clip);
            }
        });
    }

    fn clip_settings(&mut self, ui: &mut Ui, clip: &Clip) {
        let id = clip.id;
        if let Some(text) = &clip.text {
            ui.label(RichText::new("Text").heading());
            ui.add_space(4.0);
            self.text_settings(ui, id, text);
            self.enter_settings(ui, clip);
            self.fade_settings(ui, clip);
            self.movement_settings(ui, clip);
            self.place_settings(ui, clip);
            return;
        }
        let name = clip.media.path.file_name().unwrap_or_default();
        ui.add(Label::new(RichText::new(name.to_string_lossy()).heading()).truncate());

        if clip.frozen.is_some() {
            ui.label("A frozen picture. Drag its end on the timeline to show it for longer.");
        } else {
            self.speed_settings(ui, clip);
        }
        self.sound_settings(ui, clip);
        self.enter_settings(ui, clip);
        self.fade_settings(ui, clip);
        if clip.picture().is_some() {
            self.key_settings(ui, clip);
            self.movement_settings(ui, clip);
            self.look_settings(ui, clip);
        }
    }

    fn speed_settings(&mut self, ui: &mut Ui, clip: &Clip) {
        let id = clip.id;
        ui.add_space(4.0);
        let mut speed = clip.speed;
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = 104.0;
            name_column(ui, NAMES, Label::new("Speed"));
            let slider = Slider::new(&mut speed, SPEEDS)
                .logarithmic(true)
                .smart_aim(false)
                .custom_formatter(|n, _| times(n))
                .custom_parser(|t| t.trim_end_matches(['×', 'x']).trim().parse().ok());
            let slider = ui.add(slider);
            slider.widget_info(|| {
                eframe::egui::WidgetInfo::labeled(eframe::egui::Role::Slider, true, "Speed")
            });
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().button_padding.x = 6.0;
            for step in SPEED_STEPS {
                let button = Button::selectable(clip.speed == step, times(step));
                if ui.add(button.frame_when_inactive(true)).clicked() {
                    speed = step;
                }
            }
        });
        if speed != clip.speed {
            self.history.adjust("speed", |p| p.set_speed(id, speed));
        }
    }

    fn sound_settings(&mut self, ui: &mut Ui, clip: &Clip) {
        let id = clip.id;
        if clip.used_sounds().next().is_some() {
            heading(ui, "Sound");
        }
        for (n, sound) in clip.used_sounds() {
            let mut sound = *sound;
            let name = clip.media.sounds.get(n).map_or("Sound", String::as_str);
            ui.horizontal(|ui| {
                let (icon, label) = if sound.muted {
                    (Icon::Muted, format!("Turn on {name}"))
                } else {
                    (Icon::Sound, format!("Mute {name}"))
                };
                if icons::button(ui, icon, &label, 26.0).clicked() {
                    sound.muted = !sound.muted;
                }
                ui.add(Label::new(name).truncate());
            });
            ui.push_id(n, |ui| {
                slide(ui, "Volume", &mut sound.volume, VOLUMES, 1.0, percent);
            });
            if sound != clip.sounds[n] {
                self.adjust("sound", id, |c| c.sounds[n] = sound);
            }
        }

        let can_separate = clip.picture().is_some() && clip.used_sounds().any(|(_, s)| !s.muted);
        if can_separate {
            let button = ui.button("Move sound to audio tracks").on_hover_text(
                "Puts each sound on a track of its own, to cut, move and turn down separately",
            );
            if button.clicked() {
                self.history.edit(|p| drop(p.separate_sound(id)));
            }
        }
    }

    /// How it takes over from the clip before it.
    fn enter_settings(&mut self, ui: &mut Ui, clip: &Clip) {
        let project = self.history.project();
        let has_neighbour = project.layers.iter().any(|l| {
            let place = l.clips.iter().position(|c| c.id == clip.id);
            place.is_some_and(|n| l.neighbour(n).is_some())
        });
        if !has_neighbour {
            return;
        }
        heading(ui, "Transition from the clip before");
        let mut kind = clip.enter.map(|t| t.kind);
        let kinds: Vec<_> = [None]
            .into_iter()
            .chain(TransitionKind::ALL.map(Some))
            .collect();
        let has_picture = clip.picture().is_some();
        ui.horizontal(|ui| {
            name_column(ui, NAMES, Label::new("Kind"));
            choice(ui, "Transition", &mut kind, &kinds, move |kind| {
                let name = match kind {
                    None => "None",
                    Some(TransitionKind::Crossfade) => "Crossfade",
                    Some(TransitionKind::Black) if has_picture => "Through black",
                    Some(TransitionKind::Black) => "Through silence",
                    Some(TransitionKind::Wipe) => "Wipe",
                    Some(TransitionKind::Push) => "Push",
                };
                name.into()
            });
        });
        let mut length = clip.enter.unwrap_or_default().length.as_secs_f64();
        if kind.is_some() {
            let longest = Transition::LONGEST.as_secs_f64();
            slide(ui, "Length", &mut length, 0.1..=longest, 0.5, seconds);
        }
        let enter = kind.map(|kind| Transition {
            kind,
            length: Ticks((length * Ticks::PER_SECOND as f64).round() as i64),
        });
        if enter != clip.enter {
            self.adjust("transition", clip.id, |c| c.enter = enter);
        }
    }

    /// The marker's time, or the nearest to it that belongs to the clip.
    fn time_in(&self, clip: &Clip) -> Ticks {
        self.time().clamp(clip.start, clip.end())
    }

    fn frame(&self) -> Ticks {
        Ticks::from_units(1, self.history.project().fps)
    }

    /// Places the picture at the marker, or throughout if it does not move.
    fn set_look(&mut self, clip: &Clip, look: Look) {
        let (time, frame) = (self.time_in(clip), self.frame());
        self.adjust("look", clip.id, |c| c.set_look(time, look, frame));
    }

    fn movement_settings(&mut self, ui: &mut Ui, clip: &Clip) {
        let (time, frame) = (self.time_in(clip), self.frame());
        let id = clip.id;
        heading(ui, "Movement");
        ui.horizontal(|ui| {
            ui.menu_button("Ready-made", |ui| {
                for movement in Movement::ALL {
                    let name = match movement {
                        Movement::SlowZoom => "Slow zoom in",
                        Movement::Punch => "Zoom in at the marker, and back",
                        Movement::FromLeft => "Slide in from the left",
                        Movement::FromRight => "Slide in from the right",
                        Movement::FromBelow => "Slide in from below",
                    };
                    if ui.button(name).clicked() {
                        self.history.edit(|p| {
                            if let Some(c) = p.clip_mut(id) {
                                c.animate(movement, time, frame);
                            }
                        });
                    }
                }
            });
            let here = clip.step_at(time, frame);
            let (text, hint) = match here {
                None => (
                    "Add step",
                    "Keeps the place and size at the marker. Then move the marker, and change them.",
                ),
                Some(_) => ("Remove step", "Forgets the place and size at the marker"),
            };
            if ui.button(text).on_hover_text(hint).clicked() {
                self.history.edit(|p| {
                    if let Some(c) = p.clip_mut(id) {
                        match here {
                            None => c.add_step(time, frame),
                            Some(n) => c.remove_step(n),
                        }
                    }
                });
            }
        });
        if clip.steps.is_empty() {
            return;
        }
        ui.horizontal(|ui| {
            let far = Ticks(frame.0 / 2);
            let before = clip.step_times().filter(|t| *t < time - far).max();
            let after = clip.step_times().find(|t| *t > time + far);
            for (text, to) in [("Previous", before), ("Next", after)] {
                if ui.add_enabled(to.is_some(), Button::new(text)).clicked()
                    && let Some(to) = to
                {
                    self.seek(to);
                }
            }
            if ui.button("Remove all").clicked() {
                self.history.edit(|p| {
                    if let Some(c) = p.clip_mut(id) {
                        c.look = c.look_at(time);
                        c.steps.clear();
                    }
                });
            }
        });
        let hint = "Changes to place, size and opacity now count from the marker.";
        ui.label(RichText::new(hint).small().weak());
    }

    fn text_settings(&mut self, ui: &mut Ui, id: ClipId, old: &Text) {
        let mut text = old.clone();
        let edit = TextEdit::multiline(&mut text.content)
            .char_limit(Text::MAX_CHARS)
            .desired_rows(3)
            .desired_width(258.0);
        let edit = ui.add(edit);
        if std::mem::take(&mut self.is_text_new) {
            edit.request_focus();
            // All of it, so that typing replaces the example.
            if let Some(mut state) = TextEdit::load_state(ui.ctx(), edit.id) {
                let all =
                    CCursorRange::two(CCursor::new(0), CCursor::new(text.content.chars().count()));
                state.cursor.set_char_range(Some(all));
                state.store(ui.ctx(), edit.id);
            }
        }
        // Pasted text can hold others.
        text.content.retain(|c| c == '\n' || !c.is_control());
        ui.horizontal(|ui| {
            name_column(ui, NAMES, Label::new("Font"));
            let mut fonts: Vec<String> = FONTS.map(String::from).into();
            if !fonts.contains(&text.font) {
                fonts.push(text.font.clone());
            }
            ui.spacing_mut().combo_width = 104.0;
            choice(ui, "Font", &mut text.font, &fonts, String::clone);
        });
        slide(ui, "Size", &mut text.size, Text::SIZES, 0.12, percent);
        ui.horizontal(|ui| {
            name_column(ui, NAMES, Label::new("Colour"));
            ui.color_edit_button_srgb(&mut text.colour);
            ui.checkbox(&mut text.is_bold, "Bold");
        });
        slide(ui, "Outline", &mut text.outline, 0.0..=1.0, 0.5, percent);
        if text.outline > 0.0 {
            ui.horizontal(|ui| {
                name_column(ui, NAMES, Label::new(""));
                ui.color_edit_button_srgb(&mut text.outline_colour);
                ui.label("Outline colour");
            });
        }
        if text != *old {
            self.adjust("text", id, |c| c.text = Some(text));
        }
    }

    /// Text has no other settings of a picture.
    fn place_settings(&mut self, ui: &mut Ui, clip: &Clip) {
        let old = clip.look_at(self.time_in(clip));
        let mut look = old;
        heading(ui, "Place");
        if !clip.steps.is_empty() {
            slide(ui, "Zoom", &mut look.scale, 0.05..=4.0, 1.0, percent);
        }
        slide(ui, "Across", &mut look.x, -1.0..=1.0, 0.0, percent);
        slide(ui, "Down", &mut look.y, -1.0..=1.0, 0.0, percent);
        slide(ui, "Opacity", &mut look.opacity, 0.0..=1.0, 1.0, percent);
        ui.label(
            RichText::new("You can also drag it in the preview.")
                .small()
                .weak(),
        );
        if look != old {
            self.set_look(clip, look);
        }
    }

    fn fade_settings(&mut self, ui: &mut Ui, clip: &Clip) {
        let id = clip.id;
        heading(ui, "Fades");
        let most = (clip.length().as_secs_f64() / 2.0).min(LONGEST_FADE);
        let (mut fade_in, mut fade_out) = (clip.fade_in.as_secs_f64(), clip.fade_out.as_secs_f64());
        let ticks = |s: f64| Ticks((s * Ticks::PER_SECOND as f64) as i64);
        if slide(ui, "Fade in", &mut fade_in, 0.0..=most, 0.0, seconds) {
            self.adjust("fade in", id, |c| c.fade_in = ticks(fade_in));
        }
        if slide(ui, "Fade out", &mut fade_out, 0.0..=most, 0.0, seconds) {
            self.adjust("fade out", id, |c| c.fade_out = ticks(fade_out));
        }
    }

    fn key_settings(&mut self, ui: &mut Ui, clip: &Clip) {
        let id = clip.id;
        heading(ui, "Green screen");
        let mut is_on = clip.key.is_some();
        if ui
            .checkbox(&mut is_on, "Make a colour see-through")
            .changed()
        {
            self.history.edit(|p| {
                if let Some(clip) = p.clip_mut(id) {
                    clip.key = is_on.then(Default::default);
                }
            });
            if !is_on {
                self.picking = None;
            }
            return;
        }
        let Some(mut key) = clip.key else { return };
        ui.horizontal(|ui| {
            name_column(ui, NAMES, Label::new("Colour"));
            ui.color_edit_button_srgb(&mut key.colour);
            let is_picking = self.picking == Some(id);
            let label = "Pick the colour in the preview";
            if icons::toggle(ui, Icon::Pick, label, 30.0, is_picking).clicked() {
                self.picking = (!is_picking).then_some(id);
            }
            if is_picking {
                ui.label(RichText::new("Click it").small());
            }
        });
        slide(
            ui,
            "Tolerance",
            &mut key.tolerance,
            0.0..=1.0,
            0.35,
            percent,
        );
        slide(ui, "Soft edge", &mut key.softness, 0.0..=1.0, 0.1, percent);
        slide(ui, "Remove tint", &mut key.spill, 0.0..=1.0, 0.5, percent);
        if Some(key) != clip.key {
            self.adjust("key", id, |c| c.key = Some(key));
        }
    }

    fn look_settings(&mut self, ui: &mut Ui, clip: &Clip) {
        let old = clip.look_at(self.time_in(clip));
        let mut look = old;
        heading(ui, "Picture");
        slide(ui, "Size", &mut look.scale, 0.05..=4.0, 1.0, percent);
        slide(ui, "Across", &mut look.x, -1.0..=1.0, 0.0, percent);
        slide(ui, "Down", &mut look.y, -1.0..=1.0, 0.0, percent);
        slide(ui, "Opacity", &mut look.opacity, 0.0..=1.0, 1.0, percent);
        heading(ui, "Colour");
        slide(
            ui,
            "Brightness",
            &mut look.brightness,
            -1.0..=1.0,
            0.0,
            percent,
        );
        slide(ui, "Contrast", &mut look.contrast, -1.0..=1.0, 0.0, percent);
        slide(
            ui,
            "Saturation",
            &mut look.saturation,
            -1.0..=1.0,
            0.0,
            percent,
        );
        heading(ui, "Crop");
        let Crop {
            left,
            top,
            right,
            bottom,
        } = &mut look.crop;
        // At least a tenth of the picture stays.
        for (name, side, other) in [("Left", &mut *left, *right), ("Top", &mut *top, *bottom)] {
            slide(ui, name, side, 0.0..=(0.9 - other).max(0.0), 0.0, percent);
        }
        for (name, side, other) in [("Right", right, *left), ("Bottom", bottom, *top)] {
            slide(ui, name, side, 0.0..=(0.9 - other).max(0.0), 0.0, percent);
        }
        ui.add_space(4.0);
        if old != Look::default() && ui.button("Reset picture").clicked() {
            look = Look::default();
        }
        if look != old {
            self.set_look(clip, look);
        }
    }

    fn project_settings(&mut self, ui: &mut Ui) {
        ui.heading("Project");
        let project = self.history.project();
        let mut size = (project.width, project.height);
        let mut fps = project.fps;
        ui.label("Picture size");
        choice(ui, "Picture size", &mut size, &SIZES, |(w, h)| {
            format!("{w} × {h}")
        });
        ui.label("Frames per second");
        choice(
            ui,
            "Frames",
            &mut fps,
            &[24, 25, 30, 50, 60, 120],
            u32::to_string,
        );
        if (size, fps) != ((project.width, project.height), project.fps) {
            self.history
                .edit(|p| (p.width, p.height, p.fps) = (size.0, size.1, fps));
        }
        ui.add_space(10.0);
        ui.heading("Selected clip");
        ui.label("Click a clip on the timeline to change its speed, sound, colours or position.");
        ui.add_space(10.0);
        ui.heading("Keys");
        for (key, does) in [
            ("Space", "Play or pause"),
            ("S", "Split at the marker"),
            ("T", "Add text"),
            ("F", "Freeze the picture"),
            ("R", "Slow-motion replay"),
            ("B", "Go to the next bookmark"),
            ("Del", "Delete the clip"),
            ("Shift+Del", "Delete and close the gap"),
            ("Ctrl+D", "Duplicate the clip"),
            ("Left, Right", "One frame back or on"),
            ("Ctrl+scroll", "Zoom the timeline"),
            ("Alt", "Hold to drag without snapping"),
        ] {
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = 18.0;
                name_column(ui, 72.0, Label::new(RichText::new(key).small().strong()));
                ui.add(Label::new(RichText::new(does).small().weak()).wrap());
            });
        }
    }
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).font(crate::theme::bold(15.0)));
}

#[cfg(test)]
mod tests {
    use super::times;

    #[test]
    fn speeds_are_short() {
        assert_eq!(times(1.0), "1×");
        assert_eq!(times(0.25), "0.25×");
        assert_eq!(times(10.0), "10×");
        assert_eq!(times(1.504), "1.5×");
    }
}
