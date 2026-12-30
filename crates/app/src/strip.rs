//! The strip that shows the footage in memory, oldest on the left.
//!
//! It is drawn like smoke in a wind tunnel: the lines run straight while the
//! screen is still, and are pushed apart where there was a lot of movement.
//! Dragging along it chooses how much to save.

use eframe::egui::{
    self, Align2, Key, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo, pos2,
};
use slipstream_core::Ticks;
use slipstream_engine::Status;

use crate::format;
use crate::theme::{DEEP_BLUE, PALE_BLUE, WHITE, YELLOW, regular};

const HEIGHT: f32 = 132.0;
const LABELS: f32 = 22.0;
/// Lines on each side of the middle one.
const LINES: i32 = 5;
const STEP: f32 = 4.0;
/// Below this, a save would hardly show anything.
pub const SHORTEST: u32 = 5;

/// `selected` is in seconds before now. `length` is how much the buffer can
/// hold, which is the full width.
pub fn show(ui: &mut Ui, status: &Status, length: u32, selected: &mut u32) -> Response {
    let size = Vec2::new(ui.available_width(), HEIGHT + LABELS);
    let (outer, mut response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let rect = Rect::from_min_size(outer.min, Vec2::new(outer.width(), HEIGHT));
    let full = length.max(1) as f32;
    let x_of = |ago: f32| rect.right() - ago / full * rect.width();

    let before = *selected;
    if let Some(at) = response.interact_pointer_pos() {
        response.request_focus();
        let ago = (rect.right() - at.x) / rect.width() * full;
        *selected = ago.round().max(0.0) as u32;
    }
    if response.has_focus() {
        // Otherwise the arrow keys would move on to the next control.
        ui.memory_mut(|m| {
            let filter = egui::EventFilter {
                horizontal_arrows: true,
                ..Default::default()
            };
            m.set_focus_lock_filter(response.id, filter);
        });
        let (more, less) = ui.input(|i| {
            (
                i.num_presses(Key::ArrowLeft) as u32,
                i.num_presses(Key::ArrowRight) as u32,
            )
        });
        *selected = (*selected + more * 5).saturating_sub(less * 5);
    }
    *selected = (*selected).clamp(SHORTEST.min(length), length);
    if *selected != before {
        response.mark_changed();
    }

    let held = status.held().as_secs_f64() as f32;
    let selected_ago = *selected as f32;
    let painter = ui.painter_at(outer);
    painter.rect_filled(rect, 4.0, DEEP_BLUE);

    draw_flow(&painter, rect, status, full, held.min(full), selected_ago);

    // Flags at the moments the user marked.
    for time in &status.bookmarks {
        let ago = (status.end - *time).as_secs_f64().max(0.0) as f32;
        if ago > held.min(full) {
            continue;
        }
        let (x, top) = (x_of(ago).max(rect.left() + 1.0), rect.top() + 4.0);
        painter.vline(x, top..=rect.bottom() - 4.0, Stroke::new(1.5, YELLOW));
        // It points back at the footage, so the newest ones fit too.
        let flag = [(0.0, 0.0), (-11.0, 5.0), (0.0, 10.0)];
        let flag = flag.map(|(dx, dy)| pos2(x + dx, top + dy)).to_vec();
        painter.add(Shape::convex_polygon(flag, YELLOW, Stroke::NONE));
    }

    // Where the saved part begins, with a handle to drag.
    let x = x_of(selected_ago).max(rect.left() + 2.0);
    painter.vline(x, rect.y_range(), Stroke::new(2.0, WHITE));
    let grip = Rect::from_center_size(pos2(x, rect.center().y), Vec2::new(10.0, 34.0));
    let grip = grip.translate(Vec2::new((rect.left() - grip.left()).max(0.0), 0.0));
    painter.rect_filled(grip, 3.0, WHITE);
    if response.has_focus() {
        painter.rect_stroke(
            grip.expand(3.0),
            5.0,
            Stroke::new(2.0, WHITE),
            egui::StrokeKind::Outside,
        );
    }

    let y = rect.bottom() + LABELS / 2.0 + 3.0;
    for quarter in 0..=4u32 {
        let ago = length * quarter / 4;
        let (text, align) = match quarter {
            0 => ("now".into(), Align2::RIGHT_CENTER),
            4 => (format!("{} ago", format::length(ago)), Align2::LEFT_CENTER),
            _ => (format::length(ago), Align2::CENTER_CENTER),
        };
        painter.text(
            pos2(x_of(ago as f32), y),
            align,
            text,
            regular(13.0),
            PALE_BLUE,
        );
    }

    let value = f64::from(*selected);
    response.widget_info(|| WidgetInfo::slider(true, value, "Seconds to save"));
    response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
}

fn draw_flow(
    painter: &egui::Painter,
    rect: Rect,
    status: &Status,
    full: f32,
    held: f32,
    selected: f32,
) {
    let columns = (rect.width() / STEP) as usize + 1;
    let ago_of = |column: usize| (columns - 1 - column) as f32 * STEP / rect.width() * full;
    let activity = smooth(&activity(status, (0..columns).map(ago_of)));
    let widest = (rect.height() / 2.0 - 8.0) / LINES as f32;

    for line in -LINES..=LINES {
        let strength = 1.0 - 0.13 * line.abs() as f32;
        let (mut old, mut new): (Vec<Pos2>, Vec<Pos2>) = (vec![], vec![]);
        for (column, a) in activity.iter().enumerate() {
            let ago = ago_of(column);
            if ago > held {
                continue;
            }
            let gap = 2.6 + (widest - 2.6) * a;
            let x = rect.right() - (columns - 1 - column) as f32 * STEP;
            let point = pos2(x, rect.center().y + line as f32 * gap);
            if ago >= selected {
                old.push(point);
            }
            // One point is shared, so the two parts join up.
            if ago <= selected + STEP / rect.width() * full {
                new.push(point);
            }
        }
        for (points, colour, width) in [(old, PALE_BLUE, 1.0), (new, WHITE, 1.6)] {
            let faded = if width > 1.5 {
                strength
            } else {
                strength * 0.5
            };
            painter.add(Shape::line(
                points,
                Stroke::new(width, colour.gamma_multiply(faded)),
            ));
        }
    }
}

/// How busy the picture was, from 0 to 1, at each time given in seconds before
/// the end. Busier pictures take more data to describe.
fn activity(status: &Status, ages: impl Iterator<Item = f32>) -> Vec<f32> {
    let busiest = status.gops.iter().map(|g| g.1).max().unwrap_or(0).max(1) as f32;
    ages.map(|ago| {
        let time = status.end - Ticks((f64::from(ago) * Ticks::PER_SECOND as f64) as i64);
        let next = status.gops.partition_point(|g| g.0 <= time);
        let bytes = next.checked_sub(1).map_or(0, |n| status.gops[n].1);
        bytes as f32 / busiest
    })
    .collect()
}

fn smooth(values: &[f32]) -> Vec<f32> {
    const WEIGHTS: [f32; 7] = [1.0, 3.0, 6.0, 7.0, 6.0, 3.0, 1.0];
    let last = values.len().saturating_sub(1) as isize;
    (0..values.len() as isize)
        .map(|i| {
            let total: f32 = (-3..=3)
                .zip(WEIGHTS)
                .map(|(d, w)| values[(i + d).clamp(0, last) as usize] * w)
                .sum();
            total / 27.0
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_follows_the_footage() {
        let second = Ticks::from_secs;
        let status = Status {
            gops: vec![(second(10), 100), (second(11), 400), (second(12), 200)],
            end: second(13),
            ..Default::default()
        };
        let values = activity(&status, [0.5, 1.5, 2.5, 9.0].into_iter());
        assert_eq!(values, [0.5, 1.0, 0.25, 0.0]);
        assert_eq!(activity(&Status::default(), [1.0].into_iter()), [0.0]);
    }

    #[test]
    fn smoothing_keeps_the_level() {
        for v in smooth(&[0.5; 9]) {
            assert!((v - 0.5).abs() < 1e-6);
        }
        assert!(smooth(&[]).is_empty());
    }
}
