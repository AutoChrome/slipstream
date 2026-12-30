//! Icons, drawn rather than loaded, so they are sharp at every size.

use std::f32::consts::TAU;

use eframe::egui::{
    Color32, CornerRadius, Painter, Pos2, Rect, Response, Role, Sense, Shape, Stroke, StrokeKind,
    Ui, Vec2, WidgetInfo, pos2, vec2,
};

use crate::theme::YELLOW;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Replay,
    Clips,
    Editor,
    Socials,
    Settings,
    Record,
    Stop,
    Play,
    Pause,
    ToStart,
    ToEnd,
    Undo,
    Freeze,
    Again,
    Redo,
    Split,
    Trim,
    Delete,
    CloseGap,
    Duplicate,
    Shown,
    Hidden,
    Sound,
    Muted,
    Add,
    Remove,
    Fit,
    More,
    Back,
    Pick,
    Share,
    Tick,
    Star,
    Starred,
}

/// Paints into a square. Coordinates below run from 0 to 24.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, colour: Color32) {
    let unit = rect.width().min(rect.height()) / 24.0;
    let origin = rect.center() - Vec2::splat(12.0 * unit);
    let at = |x: f32, y: f32| origin + vec2(x, y) * unit;
    let stroke = Stroke::new((1.9 * unit).max(1.2), colour);
    let line = |points: &[(f32, f32)]| {
        painter.line(points.iter().map(|p| at(p.0, p.1)).collect(), stroke);
    };
    let solid = |points: &[(f32, f32)]| {
        let points = points.iter().map(|p| at(p.0, p.1)).collect();
        painter.add(Shape::convex_polygon(points, colour, Stroke::NONE));
    };
    let frame = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let rect = Rect::from_min_max(at(x0, y0), at(x1, y1));
        let radius = CornerRadius::same((1.6 * unit) as u8);
        painter.rect_stroke(rect, radius, stroke, StrokeKind::Middle);
    };
    let block = |x0: f32, y0: f32, x1: f32, y1: f32| {
        painter.rect_filled(Rect::from_min_max(at(x0, y0), at(x1, y1)), unit, colour);
    };
    let arc = |x: f32, y: f32, radius: f32, from: f32, to: f32| {
        let points = (0..=24).map(|n| {
            let angle = (from + (to - from) * n as f32 / 24.0) * TAU;
            at(x, y) + Vec2::angled(angle) * radius * unit
        });
        painter.line(points.collect::<Vec<Pos2>>(), stroke);
    };
    match icon {
        Icon::Replay => {
            arc(12.0, 12.0, 8.5, -0.42, 0.42);
            line(&[(4.3, 3.6), (4.3, 8.4), (9.0, 8.4)]);
            line(&[(12.0, 7.5), (12.0, 12.4), (15.3, 14.4)]);
        }
        Icon::Clips => {
            for (x, y) in [(3.5, 4.5), (13.5, 4.5), (3.5, 13.5), (13.5, 13.5)] {
                frame(x, y, x + 7.0, y + 6.0);
            }
        }
        Icon::Editor => {
            frame(3.0, 4.5, 14.0, 10.0);
            frame(8.0, 14.0, 21.0, 19.5);
            line(&[(18.0, 2.5), (18.0, 11.0)]);
        }
        Icon::Socials => {
            // Lines between the circles, not into them.
            line(&[(8.7, 10.5), (15.0, 7.2)]);
            line(&[(8.7, 13.5), (15.0, 16.8)]);
            for (x, y) in [(6.0, 12.0), (17.7, 5.8), (17.7, 18.2)] {
                painter.circle_stroke(at(x, y), 2.8 * unit, stroke);
            }
        }
        Icon::Settings => {
            for (y, x) in [(6.0, 15.5), (12.0, 8.0), (18.0, 13.0)] {
                line(&[(3.0, y), (x - 2.6, y)]);
                line(&[(x + 2.6, y), (21.0, y)]);
                painter.circle_stroke(at(x, y), 2.5 * unit, stroke);
            }
        }
        Icon::Record => {
            painter.circle_filled(at(12.0, 12.0), 6.5 * unit, colour);
        }
        Icon::Stop => block(6.5, 6.5, 17.5, 17.5),
        Icon::Play => solid(&[(7.5, 4.5), (19.5, 12.0), (7.5, 19.5)]),
        Icon::Pause => {
            block(6.5, 5.0, 10.0, 19.0);
            block(14.0, 5.0, 17.5, 19.0);
        }
        Icon::ToStart => {
            block(5.0, 5.5, 7.5, 18.5);
            solid(&[(19.0, 5.5), (19.0, 18.5), (9.0, 12.0)]);
        }
        Icon::ToEnd => {
            block(16.5, 5.5, 19.0, 18.5);
            solid(&[(5.0, 5.5), (15.0, 12.0), (5.0, 18.5)]);
        }
        Icon::Undo | Icon::Redo => {
            let flip = |x: f32| if icon == Icon::Undo { x } else { 24.0 - x };
            line(&[(flip(8.5), 4.5), (flip(4.0), 9.0), (flip(8.5), 13.5)]);
            line(&[(flip(4.0), 9.0), (flip(14.5), 9.0)]);
            let (from, to) = if icon == Icon::Undo {
                (-0.25, 0.25)
            } else {
                (-0.25, -0.75)
            };
            arc(flip(14.5), 13.8, 4.8, from, to);
            line(&[(flip(14.5), 18.6), (flip(9.0), 18.6)]);
        }
        Icon::Freeze => {
            // A snowflake.
            for n in 0..6 {
                let (dy, dx) = (TAU * n as f32 / 6.0).sin_cos();
                let along = |far: f32, aside: f32| {
                    (12.0 + dx * far - dy * aside, 12.0 + dy * far + dx * aside)
                };
                line(&[(12.0, 12.0), along(9.5, 0.0)]);
                line(&[along(9.0, 2.6), along(6.0, 0.0), along(9.0, -2.6)]);
            }
        }
        Icon::Again => {
            arc(12.0, 12.5, 8.0, -0.17, 0.62);
            line(&[(5.2, 3.8), (5.2, 8.6), (10.0, 8.6)]);
            solid(&[(10.0, 8.8), (16.0, 12.5), (10.0, 16.2)]);
        }
        Icon::Split => {
            line(&[(12.0, 3.0), (12.0, 21.0)]);
            line(&[(8.0, 6.5), (3.0, 6.5), (3.0, 17.5), (8.0, 17.5)]);
            line(&[(16.0, 6.5), (21.0, 6.5), (21.0, 17.5), (16.0, 17.5)]);
        }
        Icon::Trim => {
            // Scissors.
            painter.circle_stroke(at(6.5, 6.5), 3.0 * unit, stroke);
            painter.circle_stroke(at(6.5, 17.5), 3.0 * unit, stroke);
            line(&[(9.0, 8.2), (20.5, 17.0)]);
            line(&[(9.0, 15.8), (20.5, 7.0)]);
        }
        Icon::Delete => {
            line(&[(4.0, 6.5), (20.0, 6.5)]);
            line(&[(9.0, 6.0), (9.0, 3.5), (15.0, 3.5), (15.0, 6.0)]);
            line(&[(6.0, 6.5), (7.0, 20.5), (17.0, 20.5), (18.0, 6.5)]);
            line(&[(12.0, 10.5), (12.0, 16.5)]);
        }
        Icon::CloseGap => {
            line(&[(3.0, 5.0), (3.0, 19.0)]);
            line(&[(21.0, 5.0), (21.0, 19.0)]);
            line(&[(5.5, 12.0), (10.5, 12.0)]);
            line(&[(7.8, 9.0), (10.8, 12.0), (7.8, 15.0)]);
            line(&[(18.5, 12.0), (13.5, 12.0)]);
            line(&[(16.2, 9.0), (13.2, 12.0), (16.2, 15.0)]);
        }
        Icon::Duplicate => {
            frame(8.5, 8.5, 20.5, 20.5);
            line(&[
                (5.5, 15.5),
                (3.5, 15.5),
                (3.5, 3.5),
                (15.5, 3.5),
                (15.5, 5.5),
            ]);
        }
        Icon::Shown | Icon::Hidden => {
            let lid = |down: f32| {
                let points = (0..=16).map(|n| {
                    let t = n as f32 / 16.0;
                    let bulge = (t * TAU / 2.0).sin() * 6.0 * down;
                    at(2.5 + 19.0 * t, 12.0 + bulge)
                });
                painter.line(points.collect::<Vec<_>>(), stroke);
            };
            lid(1.0);
            if icon == Icon::Shown {
                lid(-1.0);
                painter.circle_filled(at(12.0, 12.0), 2.9 * unit, colour);
            }
        }
        Icon::Sound | Icon::Muted => {
            solid(&[(3.0, 9.0), (7.0, 9.0), (7.0, 15.0), (3.0, 15.0)]);
            solid(&[(6.5, 9.0), (12.0, 4.5), (12.0, 19.5), (6.5, 15.0)]);
            if icon == Icon::Sound {
                arc(12.0, 12.0, 4.0, -0.15, 0.15);
                arc(12.0, 12.0, 8.0, -0.15, 0.15);
            } else {
                line(&[(15.5, 9.0), (21.0, 15.0)]);
                line(&[(21.0, 9.0), (15.5, 15.0)]);
            }
        }
        Icon::Add => {
            line(&[(12.0, 5.0), (12.0, 19.0)]);
            line(&[(5.0, 12.0), (19.0, 12.0)]);
        }
        Icon::Remove => line(&[(5.0, 12.0), (19.0, 12.0)]),
        Icon::Fit => {
            line(&[(3.5, 5.0), (3.5, 19.0)]);
            line(&[(20.5, 5.0), (20.5, 19.0)]);
            line(&[(6.5, 12.0), (17.5, 12.0)]);
            line(&[(9.5, 9.0), (6.5, 12.0), (9.5, 15.0)]);
            line(&[(14.5, 9.0), (17.5, 12.0), (14.5, 15.0)]);
        }
        Icon::More => {
            for x in [5.5, 12.0, 18.5] {
                painter.circle_filled(at(x, 12.0), 1.7 * unit, colour);
            }
        }
        Icon::Tick => line(&[(5.0, 12.5), (10.0, 17.5), (19.0, 7.0)]),
        Icon::Share => {
            line(&[(12.0, 15.0), (12.0, 3.5)]);
            line(&[(7.5, 8.0), (12.0, 3.5), (16.5, 8.0)]);
            line(&[
                (8.0, 11.0),
                (5.0, 11.0),
                (5.0, 20.5),
                (19.0, 20.5),
                (19.0, 11.0),
                (16.0, 11.0),
            ]);
        }
        Icon::Star | Icon::Starred => {
            let point = |n: usize| {
                let angle = std::f32::consts::PI * (n as f32 / 5.0 - 0.5);
                let far = if n.is_multiple_of(2) { 9.5 } else { 4.2 };
                (12.0 + far * angle.cos(), 12.8 + far * angle.sin())
            };
            if icon == Icon::Starred {
                let gold = |points: Vec<(f32, f32)>| {
                    let points = points.iter().map(|p| at(p.0, p.1)).collect();
                    painter.add(Shape::convex_polygon(points, YELLOW, Stroke::NONE));
                };
                gold((0..5).map(|n| point(n * 2 + 1)).collect());
                for n in 0..5 {
                    gold(vec![point(n * 2), point(n * 2 + 1), point(n * 2 + 9)]);
                }
            } else {
                line(&(0..=10).map(point).collect::<Vec<_>>());
            }
        }
        Icon::Back => line(&[(14.5, 5.0), (7.5, 12.0), (14.5, 19.0)]),
        Icon::Pick => {
            line(&[
                (4.0, 20.0),
                (4.5, 16.5),
                (13.0, 8.0),
                (16.0, 11.0),
                (7.5, 19.5),
                (4.0, 20.0),
            ]);
            line(&[(11.5, 6.5), (17.5, 12.5)]);
            solid(&[(14.5, 8.0), (18.5, 3.5), (20.5, 5.5), (16.0, 9.5)]);
        }
    }
}

/// A square button that shows only an icon. `label` is its tooltip, and what
/// screen readers say.
pub fn button(ui: &mut Ui, icon: Icon, label: &str, size: f32) -> Response {
    toggle(ui, icon, label, size, false)
}

pub fn toggle(ui: &mut Ui, icon: Icon, label: &str, size: f32, is_on: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let is_enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, is_enabled, label));
    let visuals = ui.visuals();
    let mut ink = visuals.widgets.inactive.fg_stroke.color;
    if is_on {
        painter_fill(ui, rect, visuals.selection.bg_fill);
        ink = visuals.selection.stroke.color;
    } else if response.is_pointer_button_down_on() || response.hovered() {
        painter_fill(ui, rect, visuals.widgets.active.weak_bg_fill);
    }
    if response.has_focus() {
        let stroke = Stroke::new(2.0, ink);
        ui.painter()
            .rect_stroke(rect, 4.0, stroke, StrokeKind::Inside);
    }
    if !is_enabled {
        ink = ink.gamma_multiply(0.35);
    }
    let inside = Rect::from_center_size(rect.center(), Vec2::splat((size * 0.62).round()));
    paint(ui.painter(), inside, icon, ink);
    response.on_hover_text(label)
}

fn painter_fill(ui: &Ui, rect: Rect, fill: Color32) {
    ui.painter().rect_filled(rect, 4.0, fill);
}

/// A place for a small icon beside text.
pub fn beside(rect: Rect, inset: f32, size: f32) -> Rect {
    let centre = pos2(rect.left() + inset + size / 2.0, rect.center().y);
    Rect::from_center_size(centre, Vec2::splat(size))
}
