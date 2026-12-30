//! Shows live what is being recorded, above the strip.

use std::sync::Arc;

use eframe::egui::{
    Align2, Color32, ColorImage, Rect, Role, Sense, TextureHandle, TextureOptions, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};
use slipstream_engine::{Picture, State, Status};

use crate::controller::Controller;
use crate::theme::{DEEP_BLUE, PALE_BLUE, regular};

/// Pictures per second. Fewer while another program is in use, as that may be
/// a game that wants the graphics card for itself.
const IN_FRONT: u32 = 30;
const BEHIND: u32 = 10;

#[derive(Default)]
pub struct Preview {
    /// The picture that is on the graphics card, and its texture.
    shown: Option<(Arc<Picture>, TextureHandle)>,
}

impl Preview {
    pub fn show(&mut self, ui: &mut Ui, controller: &Controller, status: &Status) {
        let height = (ui.ctx().content_rect().height() * 0.34).clamp(150.0, 380.0);
        let size = vec2(ui.available_width(), height);
        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Live preview"));
        ui.painter().rect_filled(rect, 6.0, DEEP_BLUE);

        let rate = if ui.input(|i| i.focused) {
            IN_FRONT
        } else {
            BEHIND
        };
        let picture = match status.state {
            State::Recording => controller.preview(rate),
            _ => None,
        };
        let Some(picture) = picture else {
            self.shown = None;
            let text = match status.state {
                State::Starting | State::Recording => "Waiting for a picture",
                State::Paused => "No preview while paused",
                State::Retrying(_) | State::WindowClosed => "Nothing to show",
            };
            let centre = Align2::CENTER_CENTER;
            ui.painter()
                .text(rect.center(), centre, text, regular(15.0), PALE_BLUE);
            return;
        };
        let texture = self.texture(ui, &picture);
        let own = vec2(picture.width as f32, picture.height as f32);
        let scale = (rect.width() / own.x).min(rect.height() / own.y);
        let place = Rect::from_center_size(rect.center(), own * scale);
        let whole = Rect::from_min_max(pos2(0.0, 0.0), Vec2::splat(1.0).to_pos2());
        ui.painter().image(texture, place, whole, Color32::WHITE);
    }

    fn texture(&mut self, ui: &Ui, picture: &Arc<Picture>) -> eframe::egui::TextureId {
        let is_same = |(old, _): &(Arc<Picture>, _)| Arc::ptr_eq(old, picture);
        if !self.shown.as_ref().is_some_and(is_same) {
            let size = [picture.width as usize, picture.height as usize];
            // Opaque, so there is nothing to multiply.
            let image = ColorImage::from_rgba_premultiplied(size, &picture.pixels);
            let texture = match self.shown.take() {
                Some((_, mut texture)) => {
                    texture.set(image, TextureOptions::LINEAR);
                    texture
                }
                None => ui
                    .ctx()
                    .load_texture("preview", image, TextureOptions::LINEAR),
            };
            self.shown = Some((picture.clone(), texture));
        }
        self.shown
            .as_ref()
            .map(|(_, texture)| texture.id())
            .unwrap_or_default()
    }
}
