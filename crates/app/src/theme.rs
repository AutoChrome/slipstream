//! Colours and type. The footage area is motorway-sign blue in both themes,
//! and the lettering is Bahnschrift, the road-sign face that comes with Windows.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    Theme, Vec2, Visuals, epaint::text::FontTweak, epaint::text::VariationCoords,
};

pub const SIGN_BLUE: Color32 = Color32::from_rgb(0x0A, 0x4F, 0xB3);
/// Pressed or hovered parts of the blue area.
pub const DEEP_BLUE: Color32 = Color32::from_rgb(0x07, 0x3C, 0x8C);
/// Secondary text and unselected footage on blue.
pub const PALE_BLUE: Color32 = Color32::from_rgb(0xB9, 0xD2, 0xF5);
pub const WHITE: Color32 = Color32::WHITE;
/// Problems on blue. Road-works yellow, as red would vibrate.
pub const YELLOW: Color32 = Color32::from_rgb(0xFF, 0xD0, 0x3B);

/// Text on yellow.
pub const INK: Color32 = Color32::from_rgb(0x17, 0x20, 0x2A);
/// Only for the recording mark, never for text.
pub const RED: Color32 = Color32::from_rgb(0xE0, 0x2B, 0x20);

const BOLD: &str = "bold";

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    for (theme, ink, paper, field, line, error) in [
        (
            Theme::Light,
            Color32::from_rgb(0x17, 0x20, 0x2A),
            Color32::from_rgb(0xF3, 0xF5, 0xF8),
            WHITE,
            Color32::from_rgb(0xC3, 0xCB, 0xD5),
            Color32::from_rgb(0xB3, 0x26, 0x1E),
        ),
        (
            Theme::Dark,
            Color32::from_rgb(0xE8, 0xED, 0xF3),
            Color32::from_rgb(0x1D, 0x25, 0x30),
            Color32::from_rgb(0x2B, 0x35, 0x43),
            Color32::from_rgb(0x4A, 0x58, 0x6A),
            Color32::from_rgb(0xFF, 0xA3, 0x9A),
        ),
    ] {
        ctx.style_mut_of(theme, |style| {
            style.text_styles = [
                (TextStyle::Heading, bold(17.0)),
                (TextStyle::Body, regular(15.0)),
                (TextStyle::Button, regular(15.0)),
                (TextStyle::Small, regular(13.0)),
                (TextStyle::Monospace, regular(15.0)),
            ]
            .into();
            style.spacing.item_spacing = Vec2::new(10.0, 10.0);
            style.spacing.button_padding = Vec2::new(12.0, 6.0);
            style.spacing.interact_size.y = 32.0;
            style.spacing.combo_width = 180.0;
            style.spacing.slider_width = 200.0;
            style.spacing.icon_width = 18.0;
            style.spacing.icon_width_inner = 11.0;

            let mut v = match theme {
                Theme::Light => Visuals::light(),
                Theme::Dark => Visuals::dark(),
            };
            v.panel_fill = paper;
            v.window_fill = field;
            v.window_stroke = Stroke::new(1.0, line);
            v.extreme_bg_color = field;
            v.override_text_color = None;
            v.weak_text_color = Some(ink.lerp_to_gamma(paper, 0.35));
            v.error_fg_color = error;
            v.selection.bg_fill = SIGN_BLUE;
            v.selection.stroke = Stroke::new(1.0, WHITE);
            let radius = CornerRadius::same(4);
            for (widget, fill, border) in [
                (&mut v.widgets.noninteractive, paper, line),
                (&mut v.widgets.inactive, field, line),
                (&mut v.widgets.hovered, field, ink),
                (&mut v.widgets.active, line, ink),
                (&mut v.widgets.open, field, ink),
            ] {
                widget.bg_fill = fill;
                widget.weak_bg_fill = fill;
                widget.bg_stroke = Stroke::new(1.0, border);
                widget.fg_stroke = Stroke::new(1.0, ink);
                widget.corner_radius = radius;
                widget.expansion = 0.0;
            }
            // The slider's rail uses this fill, and must show against paper.
            v.widgets.inactive.bg_fill = line;
            v.slider_trailing_fill = true;
            style.visuals = v;
        });
    }
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let bold_family = FontFamily::Name(BOLD.into());
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.insert(bold_family.clone(), fallback);

    let folder = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let file = std::path::Path::new(&folder).join("Fonts\\bahnschrift.ttf");
    // Every Windows 10 and 11 has this font. Without it, egui's own is used.
    if let Ok(bytes) = std::fs::read(file) {
        for (name, family, weight) in [
            ("bahnschrift", FontFamily::Proportional, 400.0),
            ("bahnschrift bold", bold_family, 650.0),
        ] {
            let mut data = FontData::from_owned(bytes.clone());
            data.tweak = FontTweak {
                coords: VariationCoords::new([(b"wght", weight)]),
                // Its capitals sit high in the line, so centre them.
                y_offset_factor: 0.07,
                ..Default::default()
            };
            fonts.font_data.insert(name.into(), Arc::new(data));
            if let Some(list) = fonts.families.get_mut(&family) {
                list.insert(0, name.into());
            }
        }
    }
    fonts
}
