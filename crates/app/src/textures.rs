//! Puts images on the graphics card for the window, while they are shown.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions};
use slipstream_editor::Image;

/// An image not shown for this many frames is let go.
const KEPT: u64 = 120;

struct Shown {
    /// Keeps the address, which is the key, from being used again.
    _image: Arc<Image>,
    texture: TextureHandle,
    last_used: u64,
}

#[derive(Default)]
pub struct Textures {
    shown: HashMap<usize, Shown>,
    frame: u64,
}

impl Textures {
    /// Call once per frame.
    pub fn tidy(&mut self) {
        self.frame += 1;
        let oldest = self.frame.saturating_sub(KEPT);
        self.shown.retain(|_, s| s.last_used >= oldest);
    }

    pub fn get(&mut self, ctx: &Context, image: &Arc<Image>) -> TextureId {
        let frame = self.frame;
        let shown = self
            .shown
            .entry(Arc::as_ptr(image) as usize)
            .or_insert_with(|| Shown {
                texture: ctx.load_texture("image", to_colours(image), TextureOptions::LINEAR),
                _image: image.clone(),
                last_used: frame,
            });
        shown.last_used = frame;
        shown.texture.id()
    }
}

pub fn to_colours(image: &Image) -> ColorImage {
    let size = [image.width as usize, image.height as usize];
    ColorImage::from_rgba_unmultiplied(size, &image.pixels)
}
