//! Controls that several pages share.

use eframe::egui::{
    self, Button, Color32, ComboBox, Frame, Grid, Margin, Rect, Response, RichText, Role, Sense,
    Stroke, StrokeKind, TextWrapMode, Ui, Vec2, WidgetInfo, vec2,
};

use crate::icons::{self, Icon};
use crate::theme::{DEEP_BLUE, PALE_BLUE, SIGN_BLUE, WHITE, bold, regular};

/// A blue panel with a white line just inside its edge, like a motorway sign.
pub fn sign<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let shown = Frame::new()
        .fill(SIGN_BLUE)
        .corner_radius(12)
        .inner_margin(Margin::symmetric(24, 20))
        .show(ui, contents);
    sign_line(ui, shown.response.rect);
    shown.inner
}

pub fn sign_line(ui: &Ui, rect: Rect) {
    let stroke = Stroke::new(2.0, WHITE);
    ui.painter()
        .rect_stroke(rect.shrink(6.0), 8.0, stroke, StrokeKind::Inside);
}

/// A button for blue areas. The main one is filled.
pub fn on_blue(ui: &mut Ui, text: &str, size: f32, is_main: bool) -> Response {
    ui.scope(|ui| {
        let widgets = &mut ui.style_mut().visuals.widgets;
        for widget in [&mut widgets.hovered, &mut widgets.active] {
            widget.bg_stroke = Stroke::new(2.0, WHITE);
        }
        let (fill, colour) = if is_main {
            (WHITE, DEEP_BLUE)
        } else {
            (SIGN_BLUE, WHITE)
        };
        let font = if is_main { bold(size) } else { regular(size) };
        let height = if size > 16.0 { 44.0 } else { 30.0 };
        ui.add(
            Button::new(RichText::new(text).font(font).color(colour))
                .fill(fill)
                .stroke(Stroke::new(1.0, if is_main { WHITE } else { PALE_BLUE }))
                .wrap_mode(TextWrapMode::Extend)
                .min_size(Vec2::new(0.0, height)),
        )
    })
    .inner
}

pub fn style_for_blue(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    ui.scope(|ui| {
        let widgets = &mut ui.style_mut().visuals.widgets;
        for widget in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
        ] {
            widget.weak_bg_fill = SIGN_BLUE;
            widget.bg_fill = SIGN_BLUE;
            widget.fg_stroke.color = WHITE;
            widget.bg_stroke = Stroke::new(1.0, PALE_BLUE);
        }
        contents(ui);
    });
}

/// Lays out `contents` in a place that has already been set aside.
pub fn within<R>(
    ui: &mut Ui,
    rect: Rect,
    name: impl egui::AsIdSalt,
    contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let builder = egui::UiBuilder::new()
        .id_salt(name)
        .max_rect(rect)
        .layout(egui::Layout::top_down(egui::Align::Min));
    contents(&mut ui.new_child(builder))
}

/// A name in a column of its own, beside what it names.
pub fn name_column(ui: &mut Ui, width: f32, label: egui::Label) -> Response {
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    ui.allocate_ui_with_layout(vec2(width, 24.0), layout, |ui| {
        ui.set_min_width(width);
        ui.add(label)
    })
    .inner
}

/// A question that has to be answered before anything else.
pub fn modal(ui: &Ui, name: &str) -> egui::Modal {
    let frame = Frame::popup(ui.style())
        .corner_radius(10)
        .inner_margin(Margin::same(20));
    egui::Modal::new(egui::Id::unique(name)).frame(frame)
}

/// The one button on a page that matters most.
pub fn main_button(ui: &mut Ui, text: &str) -> Response {
    let text = RichText::new(text).font(bold(15.0)).color(WHITE);
    ui.add(Button::new(text).fill(SIGN_BLUE))
}

/// A button across the whole width, with an icon.
pub fn wide_button(
    ui: &mut Ui,
    icon: Icon,
    text: &str,
    (fill, ink, icon_ink): (Color32, Color32, Color32),
) -> Response {
    let size = vec2(ui.available_width(), 40.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, text));
    ui.painter().rect_filled(rect, 6.0, fill);
    if response.hovered() || response.has_focus() {
        let stroke = Stroke::new(2.0, WHITE);
        ui.painter()
            .rect_stroke(rect.expand(1.0), 7.0, stroke, StrokeKind::Outside);
    }
    icons::paint(
        ui.painter(),
        icons::beside(rect, 12.0, 18.0),
        icon,
        icon_ink,
    );
    let at = egui::pos2(rect.left() + 40.0, rect.center().y);
    let align = egui::Align2::LEFT_CENTER;
    ui.painter().text(at, align, text, bold(15.0), ink);
    response
}

pub fn section(ui: &mut Ui, title: &str, rows: impl FnOnce(&mut Ui)) {
    ui.add_space(6.0);
    ui.heading(title);
    Grid::new(title)
        .num_columns(2)
        .spacing([24.0, 8.0])
        .min_col_width(150.0)
        .show(ui, rows);
    ui.add_space(12.0);
}

pub fn row(ui: &mut Ui, name: &str, control: impl FnOnce(&mut Ui)) {
    ui.label(name);
    ui.horizontal(control);
    ui.end_row();
}

/// A menu of fixed values. A value set by hand in the file is shown as it is.
pub fn choice<T: PartialEq + Clone>(
    ui: &mut Ui,
    label: &str,
    value: &mut T,
    options: &[T],
    name: impl Fn(&T) -> String,
) {
    let menu = ComboBox::from_id_salt(label)
        .selected_text(name(value))
        .height(400.0)
        .show_ui(ui, |ui| {
            for option in options {
                ui.selectable_value(value, option.clone(), name(option));
            }
        });
    describe_menu(&menu.response, label);
}

/// Names a menu for screen readers.
pub fn describe_menu(response: &Response, label: &str) {
    response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label));
}

pub fn shorten(text: &str, longest: usize) -> String {
    if text.chars().count() <= longest {
        return text.into();
    }
    let start: String = text.chars().take(longest - 1).collect();
    format!("{}…", start.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_titles_are_shortened_by_character() {
        assert_eq!(shorten("abc", 3), "abc");
        assert_eq!(shorten("äöüß", 3), "äö…");
    }
}
