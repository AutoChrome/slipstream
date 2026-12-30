//! The preview, and the buttons that play it.

use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, Rect, RichText, Role, Sense, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Ui, WidgetInfo, pos2, vec2,
};
use slipstream_core::Ticks;
use slipstream_editor::Image;
use slipstream_project::{ClipId, Look, Project};

use super::Open;
use crate::format;
use crate::icons::{self, Icon};
use crate::textures::to_colours;
use crate::theme::{WHITE, YELLOW, bold, regular};
use crate::widgets::within;

const CONTROLS: f32 = 52.0;
/// Larger previews cost more than they show.
const LARGEST: f32 = 1280.0;

#[derive(Default)]
pub struct Preview {
    shown: Option<(Arc<Image>, TextureHandle)>,
}

impl Preview {
    pub fn clear(&mut self) {
        self.shown = None;
    }

    fn update(&mut self, ctx: &egui::Context, image: &Arc<Image>) {
        match &mut self.shown {
            Some((old, _)) if Arc::ptr_eq(old, image) => {}
            Some((old, texture)) => {
                texture.set(to_colours(image), TextureOptions::LINEAR);
                *old = image.clone();
            }
            None => {
                let texture =
                    ctx.load_texture("preview", to_colours(image), TextureOptions::LINEAR);
                self.shown = Some((image.clone(), texture));
            }
        }
    }
}

/// The project with only one clip, unchanged by any effect.
pub fn bare(project: &Project, id: ClipId) -> Project {
    let mut project = project.clone();
    for layer in &mut project.layers {
        layer.hidden = !layer.clips.iter().any(|c| c.id == id);
        layer.clips.iter_mut().for_each(|c| c.enter = None);
    }
    if let Some(clip) = project.clip_mut(id) {
        clip.key = None;
        clip.look = Look {
            x: clip.look.x,
            y: clip.look.y,
            scale: clip.look.scale,
            crop: clip.look.crop,
            ..Look::default()
        };
        clip.fade_in = Ticks::ZERO;
        clip.fade_out = Ticks::ZERO;
        clip.steps.iter_mut().for_each(|s| s.opacity = 1.0);
    }
    project
}

/// Average of the few pixels around a point given from 0 to 1.
fn colour_at(image: &Image, x: f32, y: f32) -> [u8; 3] {
    let (w, h) = (image.width as i32, image.height as i32);
    let (cx, cy) = ((x * w as f32) as i32, (y * h as f32) as i32);
    let mut sums = [0u32; 3];
    for dy in -2..=2 {
        for dx in -2..=2 {
            let (px, py) = ((cx + dx).clamp(0, w - 1), (cy + dy).clamp(0, h - 1));
            let at = (py * w + px) as usize * 4;
            for (sum, value) in sums.iter_mut().zip(&image.pixels[at..]) {
                *sum += u32::from(*value);
            }
        }
    }
    sums.map(|s| (s / 25) as u8)
}

impl Open {
    pub(super) fn watch(&mut self, ui: &mut Ui) {
        let whole = ui.max_rect();
        let area = Rect::from_min_max(whole.min, pos2(whole.right(), whole.bottom() - CONTROLS))
            .shrink(12.0);
        let project = self.history.project().clone();
        let aspect = project.width as f32 / project.height as f32;
        let size = if area.aspect_ratio() > aspect {
            vec2(area.height() * aspect, area.height())
        } else {
            vec2(area.width(), area.width() / aspect)
        };
        let rect = Rect::from_center_size(area.center(), size.max(vec2(2.0, 2.0)));

        let response = ui.interact(rect, ui.scope_id().with("preview"), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Preview"));
        ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
        let status = self.player.as_ref().map(|player| {
            let pixels = rect.size() * ui.ctx().pixels_per_point();
            let scale = (LARGEST / pixels.max_elem()).min(1.0);
            let even = |n: f32| ((n * scale / 2.0).round() as u32 * 2).max(2);
            player.set_size(even(pixels.x), even(pixels.y));
            player.status()
        });
        if let Some(image) = status.as_ref().and_then(|s| s.image.as_ref()) {
            self.preview.update(ui.ctx(), image);
        }
        if let Some((_, texture)) = &self.preview.shown {
            let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().image(texture.id(), rect, all, Color32::WHITE);
        }
        if project.is_empty() {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Add a clip from the list on the left",
                regular(16.0),
                WHITE,
            );
        }

        if let Some(id) = self.picking {
            self.pick(ui, id, rect, &response);
        } else if let Some(id) = self.selected {
            let clip = project.clip(id);
            let time = status.as_ref().map_or(Ticks::ZERO, |s| s.time);
            if clip.is_some_and(|c| c.picture().is_some() && c.contains(time)) {
                let frame = Ticks::from_units(1, project.fps);
                let moved = response.drag_delta() / rect.size() * 2.0;
                if response.dragged() && moved != egui::Vec2::ZERO {
                    self.history.adjust("place", |p| {
                        if let Some(clip) = p.clip_mut(id) {
                            let mut look = clip.look_at(time);
                            look.x = (look.x + moved.x).clamp(-1.0, 1.0);
                            look.y = (look.y + moved.y).clamp(-1.0, 1.0);
                            clip.set_look(time, look, frame);
                        }
                    });
                }
                response.on_hover_cursor(CursorIcon::Move);
            }
        }
        if let Some(problem) = status.as_ref().and_then(|s| s.problem.as_ref()) {
            let at = area.left_top() + vec2(8.0, 6.0);
            let painter = ui.painter();
            let text = painter.layout(problem.clone(), regular(14.0), YELLOW, area.width() - 16.0);
            let back = Rect::from_min_size(at, text.size()).expand(5.0);
            painter.rect_filled(back, 4.0, Color32::from_black_alpha(200));
            painter.galley(at, text, YELLOW);
        }

        let controls = Rect::from_min_max(pos2(whole.left(), whole.bottom() - CONTROLS), whole.max);
        within(ui, controls, "controls", |ui| {
            let (time, is_playing) =
                status.map_or((Ticks::ZERO, false), |s| (s.time, s.is_playing));
            self.controls(ui, time, is_playing, project.length());
        });
    }

    fn pick(&mut self, ui: &Ui, id: ClipId, rect: Rect, response: &egui::Response) {
        ui.painter()
            .rect_stroke(rect, 0.0, Stroke::new(3.0, YELLOW), StrokeKind::Inside);
        let Some(at) = response.hover_pos() else {
            return;
        };
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        let Some((image, _)) = &self.preview.shown else {
            return;
        };
        let place = (at - rect.min) / rect.size();
        let colour = colour_at(image, place.x, place.y);
        let [r, g, b] = colour;
        let sample = at + vec2(22.0, -22.0);
        let ring = Stroke::new(2.0, WHITE);
        ui.painter()
            .circle(sample, 14.0, Color32::from_rgb(r, g, b), ring);
        if response.clicked() {
            self.history.edit(|p| {
                if let Some(clip) = p.clip_mut(id) {
                    clip.key.get_or_insert_default().colour = colour;
                }
            });
            self.picking = None;
        }
    }

    fn controls(&mut self, ui: &mut Ui, time: Ticks, is_playing: bool, length: Ticks) {
        // Centred by hand, as the widths are known.
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add_space(((ui.available_width() - 330.0) / 2.0).max(4.0));
            if icons::button(ui, Icon::ToStart, "To the start (Home)", 34.0).clicked() {
                self.seek(Ticks::ZERO);
            }
            let (icon, label) = if is_playing {
                (Icon::Pause, "Pause (Space)")
            } else {
                (Icon::Play, "Play (Space)")
            };
            if icons::toggle(ui, icon, label, 42.0, true).clicked() {
                self.toggle_playing();
            }
            if icons::button(ui, Icon::ToEnd, "To the end (End)", 34.0).clicked() {
                self.seek(length);
            }
            ui.add_space(8.0);
            let now = format::exact_clock(time.as_secs_f64());
            ui.label(RichText::new(now).font(bold(17.0)));
            let whole = format!("of {}", format::exact_clock(length.as_secs_f64()));
            ui.label(RichText::new(whole).weak());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_read_where_clicked() {
        let mut image = Image {
            width: 40,
            height: 20,
            pixels: vec![0; 40 * 20 * 4],
        };
        for y in 0..20 {
            for x in 20..40 {
                let at = (y * 40 + x) * 4;
                image.pixels[at..at + 4].copy_from_slice(&[10, 200, 30, 255]);
            }
        }
        assert_eq!(colour_at(&image, 0.75, 0.5), [10, 200, 30]);
        assert_eq!(colour_at(&image, 0.25, 0.5), [0, 0, 0]);
        assert_eq!(colour_at(&image, 1.0, 1.0), [10, 200, 30]);
    }
}
