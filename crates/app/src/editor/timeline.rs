//! The timeline: a ruler, the layers with their clips, and the marker.

use std::path::PathBuf;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, Painter, Rect, Role, Sense, Shape, Stroke, StrokeKind, Ui,
    WidgetInfo, pos2, vec2,
};
use slipstream_core::Ticks;
use slipstream_editor::{Size, WAVE_RATE};
use slipstream_project::{Clip, ClipId, Edge, History, Project, VOLUMES, snap};

use super::inspector::times;
use super::{CLIP_BLUE, Dragged};
use crate::clips::paint_flag;
use crate::format;
use crate::icons::{self, Icon};
use crate::theme::{DEEP_BLUE, PALE_BLUE, WHITE, YELLOW, bold, regular};
use crate::widgets::{name_column, within};
use crate::window::App;

/// Width of the buttons beside each layer.
const HEADS: f32 = 132.0;
const RULER: f32 = 26.0;
const ROW: f32 = 74.0;
/// Height of a track for sound only.
const AUDIO_ROW: f32 = 60.0;
const GAP: f32 = 4.0;
const TITLE: f32 = 18.0;
const WAVE: f32 = 20.0;
const BAR: f32 = 10.0;
/// Width of the ends of a clip that trim it.
const HANDLE: f32 = 8.0;
/// Clips stick to things this many points away.
const REACH: f32 = 8.0;
const ZOOMS: std::ops::RangeInclusive<f64> = 0.05..=600.0;

#[derive(Clone, Copy)]
enum Drag {
    /// Held this long after the clip's start. The last is the number of layers
    /// before, as one dragged above them gets a new one.
    Move(ClipId, Ticks, usize),
    Trim(ClipId, Edge),
}

pub struct View {
    /// Where the marker was, for when the player is not running.
    pub time: Ticks,
    /// Cleared to zoom so that everything shows.
    pub is_fitted: bool,
    /// Seconds at the left edge, and points per second.
    start: f64,
    scale: f64,
    /// Points scrolled down.
    down: f32,
    width: f32,
    drag: Option<Drag>,
    /// Where a dragged clip sticks.
    stuck: Option<Ticks>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            time: Ticks::ZERO,
            is_fitted: false,
            start: 0.0,
            scale: 50.0,
            down: 0.0,
            width: 600.0,
            drag: None,
            stuck: None,
        }
    }
}

/// A layer and where it is drawn, below the top of the first one.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Row {
    layer: usize,
    top: f32,
    height: f32,
}

/// Pictures with the front one on top, and then the sound.
fn rows(project: &Project) -> Vec<Row> {
    let layers = || project.layers.iter().enumerate();
    let pictures = layers().rev().filter(|(_, l)| !l.is_audio);
    let sounds = layers().filter(|(_, l)| l.is_audio);
    let mut top = 0.0;
    pictures
        .chain(sounds)
        .map(|(layer, l)| {
            let height = if l.is_audio { AUDIO_ROW } else { ROW };
            top += height;
            Row {
                layer,
                top: top - height,
                height,
            }
        })
        .collect()
}

fn ticks(seconds: f64) -> Ticks {
    Ticks((seconds * Ticks::PER_SECOND as f64).round() as i64)
}

/// The space between marks on the ruler, in seconds.
fn ruler_step(scale: f64) -> f64 {
    let steps = [
        0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0,
    ];
    let fits = steps.into_iter().find(|s| s * scale >= 72.0);
    fits.unwrap_or(3600.0)
}

impl View {
    /// Keeps the second at `around` in place, or the marker.
    pub fn zoom(&mut self, by: f64, around: Option<f64>) {
        let around = around.unwrap_or(self.time.as_secs_f64());
        let offset = (around - self.start) * self.scale;
        self.scale = (self.scale * by).clamp(*ZOOMS.start(), *ZOOMS.end());
        self.start = (around - offset / self.scale).max(0.0);
    }

    fn fit(&mut self, length: Ticks) {
        self.is_fitted = true;
        self.start = 0.0;
        let length = length.as_secs_f64().max(5.0);
        let scale = f64::from(self.width - 40.0).max(50.0) / length;
        self.scale = scale.clamp(*ZOOMS.start(), 200.0);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "each is used once, by one caller"
    )]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        app: &mut App<'_>,
        history: &mut History,
        selected: &mut Option<ClipId>,
        is_playing: bool,
        seek: &mut Option<Ticks>,
        dropped: &mut Option<(PathBuf, usize, Ticks)>,
    ) {
        let project = history.project().clone();
        let whole = ui.available_rect_before_wrap();
        let lanes = Rect::from_min_max(
            pos2(whole.left() + HEADS, whole.top() + RULER),
            pos2(whole.right(), whole.bottom() - BAR),
        );
        self.width = lanes.width();
        if !self.is_fitted {
            self.fit(project.length());
        }
        let ruler = Rect::from_min_max(
            pos2(lanes.left(), whole.top()),
            pos2(lanes.right(), lanes.top()),
        );
        let rows = rows(&project);
        let content = rows.last().map_or(0.0, |r| r.top + r.height) + 24.0;
        self.scroll(ui, whole, lanes, content);
        if is_playing {
            let x = self.x(lanes, self.time);
            if x > lanes.right() - 10.0 || x < lanes.left() {
                self.start = self.time.as_secs_f64();
            }
        }

        let paper = ui.visuals().panel_fill;
        let field = ui.visuals().extreme_bg_color;
        ui.painter().rect_filled(whole, 0.0, paper);
        // Behind the clips, so they get the pointer first.
        let ground = ui.interact(
            lanes,
            ui.scope_id().with("timeline"),
            Sense::click_and_drag(),
        );
        ground.widget_info(|| WidgetInfo::labeled(Role::Group, true, "Timeline"));
        if ground.clicked() {
            *selected = None;
        }
        let on_ruler = ui.interact(ruler, ui.scope_id().with("ruler"), Sense::click_and_drag());
        on_ruler.widget_info(|| WidgetInfo::labeled(Role::Slider, true, "Ruler"));
        for response in [&on_ruler, &ground] {
            let is_held = response.is_pointer_button_down_on() || response.clicked();
            if let Some(at) = response.interact_pointer_pos().filter(|_| is_held) {
                *seek = Some(self.time_at(lanes, at.x).max(Ticks::ZERO));
            }
        }

        let top = lanes.top() + GAP - self.down;
        let clip_to = ui.painter().with_clip_rect(lanes);
        self.stuck = None;
        for place in &rows {
            let layer = &project.layers[place.layer];
            let row = Rect::from_min_size(
                pos2(lanes.left(), top + place.top),
                vec2(lanes.width(), place.height - GAP),
            );
            if row.bottom() < lanes.top() || row.top() > lanes.bottom() {
                continue;
            }
            clip_to.rect_filled(row, 0.0, field);
            for (n, clip) in layer.clips.iter().enumerate() {
                let shape = Rect::from_min_max(
                    pos2(self.x(lanes, clip.start), row.top()),
                    pos2(self.x(lanes, clip.end()), row.bottom()),
                );
                if shape.right() < lanes.left() || shape.left() > lanes.right() {
                    continue;
                }
                let is_selected = *selected == Some(clip.id);
                let is_off = layer.hidden && layer.muted;
                self.paint(ui, app, &clip_to, lanes, shape, clip, is_off);
                if let Some((_, transition)) = layer.transition(n) {
                    let width = (transition.length.as_secs_f64() * self.scale) as f32;
                    paint_transition(&clip_to, shape, width);
                }
                if is_selected {
                    let stroke = Stroke::new(3.0, YELLOW);
                    clip_to.rect_stroke(shape, 4.0, stroke, StrokeKind::Inside);
                }
                self.handle(ui, lanes, shape, clip, history, selected);
            }
        }
        self.receive(ui, app, lanes, &rows, dropped, &clip_to);

        // The marker, over everything.
        self.paint_ruler(ui, ruler);
        let ink = ui.visuals().strong_text_color();
        let x = self.x(lanes, self.time);
        if (lanes.left() - 1.0..=lanes.right()).contains(&x) {
            let painter = ui.painter();
            painter.vline(x, ruler.top() + 8.0..=lanes.bottom(), Stroke::new(2.0, ink));
            let top = ruler.top() + 4.0;
            let head = [
                (-6.0, 0.0),
                (6.0, 0.0),
                (6.0, 7.0),
                (0.0, 13.0),
                (-6.0, 7.0),
            ];
            let head = head.map(|(dx, dy)| pos2(x + dx, top + dy)).to_vec();
            painter.add(Shape::convex_polygon(head, ink, Stroke::NONE));
        }
        if let Some(stuck) = self.stuck {
            let x = self.x(lanes, stuck);
            clip_to.vline(x, lanes.y_range(), Stroke::new(1.5, YELLOW));
        }

        self.heads(ui, whole, lanes, history, &project, &rows, top);
        self.overview(ui, whole, lanes, &project);
        ui.advance_cursor_after_rect(whole);
    }

    fn x(&self, lanes: Rect, time: Ticks) -> f32 {
        lanes.left() + ((time.as_secs_f64() - self.start) * self.scale) as f32
    }

    fn time_at(&self, lanes: Rect, x: f32) -> Ticks {
        ticks(self.start + f64::from(x - lanes.left()) / self.scale)
    }

    fn scroll(&mut self, ui: &Ui, whole: Rect, lanes: Rect, content: f32) {
        if ui.rect_contains_pointer(whole) {
            let (zoom, scroll, at) = ui.input(|i| {
                (
                    f64::from(i.zoom_delta()),
                    i.smooth_scroll_delta(),
                    i.pointer.hover_pos(),
                )
            });
            if zoom != 1.0 {
                let around = at.map(|p| self.time_at(lanes, p.x).as_secs_f64());
                self.zoom(zoom, around);
            } else {
                let has_more = content > lanes.height();
                let along = if has_more {
                    scroll.x
                } else {
                    scroll.x + scroll.y
                };
                self.start = (self.start - f64::from(along) / self.scale).max(0.0);
                if has_more {
                    self.down -= scroll.y;
                }
            }
        }
        self.down = self.down.clamp(0.0, (content - lanes.height()).max(0.0));
    }

    /// Dragging a clip or one of its ends.
    fn handle(
        &mut self,
        ui: &Ui,
        lanes: Rect,
        shape: Rect,
        clip: &Clip,
        history: &mut History,
        selected: &mut Option<ClipId>,
    ) {
        let id = ui.scope_id().with(clip.id);
        let visible = shape.intersect(lanes);
        let name = clip.name();
        let body = ui.interact(visible, id, Sense::click_and_drag());
        body.widget_info(|| {
            let text = format!("{name} on the timeline");
            WidgetInfo::labeled(Role::Button, true, text)
        });
        if body.clicked() || body.drag_started() {
            *selected = Some(clip.id);
        }
        let pointer = body.interact_pointer_pos();
        if body.drag_started()
            && let Some(at) = ui.input(|i| i.pointer.press_origin())
        {
            let held = self.time_at(lanes, at.x) - clip.start;
            let layers = history.project().layers.len();
            self.drag = Some(Drag::Move(clip.id, held, layers));
        }
        if body.dragged()
            && let (Some(at), Some(Drag::Move(moved, held, layers))) = (pointer, self.drag)
            && moved == clip.id
        {
            let start = self.time_at(lanes, at.x) - held;
            let start = self.stick(ui, history.project(), clip, start, clip.length());
            let rows = rows(history.project());
            // One added since the drag began is used again.
            let layer = self
                .layer_at(lanes, at.y, &rows, clip.picture().is_some())
                .min(layers);
            history.adjust("move", |p| {
                p.move_to(moved, layer, start);
                while p.layers.len() > layers && p.layers.last().is_some_and(|l| l.clips.is_empty())
                {
                    p.layers.pop();
                }
            });
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }

        // Narrow clips keep room in the middle for moving them.
        let handle = HANDLE.min(shape.width() / 4.0);
        for (edge, x, name) in [
            (Edge::Start, shape.left() + handle / 2.0, "start"),
            (Edge::End, shape.right() - handle / 2.0, "end"),
        ] {
            let grip =
                Rect::from_center_size(pos2(x, shape.center().y), vec2(handle, shape.height()));
            if !lanes.intersects(grip) {
                continue;
            }
            let response = ui.interact(grip.intersect(lanes), id.with(name), Sense::drag());
            if response.hovered() || response.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                let painter = ui.painter().with_clip_rect(lanes);
                painter.rect_filled(grip, 3.0, WHITE);
            }
            if response.drag_started() {
                *selected = Some(clip.id);
                self.drag = Some(Drag::Trim(clip.id, edge));
            }
            if response.dragged()
                && let (Some(at), Some(Drag::Trim(trimmed, edge))) =
                    (response.interact_pointer_pos(), self.drag)
                && trimmed == clip.id
            {
                let time = self.time_at(lanes, at.x);
                let time = self.stick(ui, history.project(), clip, time, Ticks::ZERO);
                history.adjust("trim", |p| p.trim(trimmed, edge, time));
            }
        }
        if ui.input(|i| !i.pointer.any_down()) {
            self.drag = None;
        }
    }

    /// Moves `start` so that it, or the end `length` later, meets the start,
    /// the end or the marker nearby.
    fn stick(
        &mut self,
        ui: &Ui,
        project: &Project,
        clip: &Clip,
        start: Ticks,
        length: Ticks,
    ) -> Ticks {
        if ui.input(|i| i.modifiers.alt) {
            return start;
        }
        let reach = ticks(f64::from(REACH) / self.scale);
        let others = project.clips().filter(|c| c.id != clip.id);
        let points: Vec<Ticks> = others
            .flat_map(|c| [c.start, c.end()].into_iter().chain(c.bookmarks()))
            .chain([Ticks::ZERO, self.time])
            .collect();
        let near = |time: Ticks| snap(time, points.iter().copied(), reach).map(|p| (p, p - time));
        let best = [near(start), near(start + length)]
            .into_iter()
            .flatten()
            .min_by_key(|(_, by)| by.0.abs());
        self.stuck = best.map(|(point, _)| point);
        best.map_or(start, |(_, by)| start + by)
    }

    /// The layer at a height. Pictures get a new one above the others, and
    /// sound gets one below them.
    fn layer_at(&self, lanes: Rect, y: f32, rows: &[Row], has_picture: bool) -> usize {
        let y = y - lanes.top() - GAP + self.down;
        let new = rows.len();
        if y < 0.0 {
            return if has_picture {
                new
            } else {
                rows.first().map_or(new, |r| r.layer)
            };
        }
        let found = rows.iter().find(|r| y < r.top + r.height);
        match (found, rows.last()) {
            (Some(row), _) => row.layer,
            (None, Some(last)) if has_picture => last.layer,
            _ => new,
        }
    }

    /// Takes a clip dragged from the list.
    fn receive(
        &self,
        ui: &Ui,
        app: &App<'_>,
        lanes: Rect,
        rows: &[Row],
        dropped: &mut Option<(PathBuf, usize, Ticks)>,
        painter: &Painter,
    ) {
        let Some(at) = ui
            .input(|i| i.pointer.latest_pos())
            .filter(|p| lanes.contains(*p))
        else {
            return;
        };
        let Some(dragged) = egui::DragAndDrop::payload::<Dragged>(ui.ctx()) else {
            return;
        };
        let media = app.thumbnails.media(&dragged.0);
        let has_picture = !matches!(media, Some(Ok(m)) if m.picture.is_none());
        let layer = self.layer_at(lanes, at.y, rows, has_picture);
        let time = self.time_at(lanes, at.x).max(Ticks::ZERO);
        let (top, height) = match rows.iter().find(|r| r.layer == layer) {
            Some(row) => (row.top, row.height),
            None if has_picture => (-ROW, ROW),
            None => (rows.last().map_or(0.0, |r| r.top + r.height), AUDIO_ROW),
        };
        let top = lanes.top() + GAP + top - self.down;
        let mark = Rect::from_min_size(pos2(at.x, top), vec2(4.0, height - GAP));
        painter.rect_filled(mark, 2.0, YELLOW);
        if ui.input(|i| i.pointer.any_released())
            && let Some(dragged) = egui::DragAndDrop::take_payload::<Dragged>(ui.ctx())
        {
            *dropped = Some((dragged.0.clone(), layer, time));
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "each is used once, by one caller"
    )]
    fn paint(
        &self,
        ui: &Ui,
        app: &mut App<'_>,
        painter: &Painter,
        lanes: Rect,
        shape: Rect,
        clip: &Clip,
        is_off: bool,
    ) {
        let inner = shape.intersect(lanes);
        let painter = painter.with_clip_rect(inner);
        painter.rect_filled(shape, 4.0, DEEP_BLUE);
        let title = Rect::from_min_size(shape.min, vec2(shape.width(), TITLE));
        painter.rect_filled(title, 4.0, CLIP_BLUE);
        let is_missing =
            clip.text.is_none() && matches!(app.thumbnails.media(&clip.media.path), Some(Err(_)));

        let has_sound = clip.used_sounds().next().is_some();
        let wave_height = match (has_sound, clip.picture()) {
            (false, _) => 0.0,
            (true, None) => shape.height() - TITLE,
            (true, Some(_)) => WAVE,
        };
        let wave = Rect::from_min_max(pos2(shape.left(), shape.bottom() - wave_height), shape.max);
        if let Some(picture) = clip.picture()
            && !is_missing
            && clip.text.is_none()
        {
            let strip = Rect::from_min_max(
                pos2(shape.left(), title.bottom()),
                pos2(shape.right(), wave.top()),
            );
            let aspect = picture.width as f32 / picture.height.max(1) as f32;
            self.paint_strip(ui, app, &painter, strip, inner, clip, aspect);
        }
        if has_sound && !is_missing {
            self.paint_wave(app, &painter, wave, inner, clip);
        }

        // Fades, as a slope over the picture.
        let shade = Color32::from_black_alpha(130);
        let height = title.bottom()..=shape.bottom();
        for (length, x, outwards) in [
            (clip.fade_in, shape.left(), 1.0),
            (clip.fade_out, shape.right(), -1.0),
        ] {
            let width = (length.as_secs_f64() * self.scale) as f32;
            if width > 0.0 {
                let points = vec![
                    pos2(x, *height.start()),
                    pos2(x + width * outwards, *height.start()),
                    pos2(x, *height.end()),
                ];
                painter.add(Shape::convex_polygon(points, shade, Stroke::NONE));
            }
        }
        if is_off {
            painter.rect_filled(shape, 4.0, Color32::from_black_alpha(120));
        }

        for time in clip.bookmarks() {
            let x = self.x(lanes, time);
            let top = pos2(x, title.bottom());
            paint_flag(&painter, top, shape.bottom() - top.y);
        }

        for time in clip.step_times() {
            // Diamonds, whole also at the very ends.
            let x = self
                .x(lanes, time)
                .clamp(shape.left() + 5.0, shape.right() - 5.0);
            let y = title.bottom() + 9.0;
            let corners = [(0.0, -5.0), (5.0, 0.0), (0.0, 5.0), (-5.0, 0.0)];
            let corners = corners.map(|(dx, dy)| pos2(x + dx, y + dy)).to_vec();
            let edge = Stroke::new(1.0, DEEP_BLUE);
            painter.add(Shape::convex_polygon(corners, WHITE, edge));
        }

        let mut text = clip.name();
        if clip.frozen.is_some() {
            text = format!("Frozen  {text}");
        }
        if let Some(track) = clip.track.and_then(|n| clip.media.sounds.get(n)) {
            text = format!("{track}, {text}");
        }
        if is_missing {
            text = format!("File missing: {text}");
        }
        if clip.speed != 1.0 {
            text = format!("{}  {text}", times(clip.speed));
        }
        // Stays in view while part of the clip does.
        let at = pos2(inner.left() + 7.0, title.center().y);
        let ink = if is_missing { YELLOW } else { WHITE };
        painter.text(at, Align2::LEFT_CENTER, text, bold(12.0), ink);
        let edge = Stroke::new(1.0, ui.visuals().panel_fill);
        painter.rect_stroke(shape, 4.0, edge, StrokeKind::Inside);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "each is used once, by one caller"
    )]
    fn paint_strip(
        &self,
        ui: &Ui,
        app: &mut App<'_>,
        painter: &Painter,
        strip: Rect,
        visible: Rect,
        clip: &Clip,
        aspect: f32,
    ) {
        let width = (strip.height() * aspect).max(8.0);
        // Rounding the times means that a small change of zoom or trim shows
        // the same images, rather than asking for new ones.
        let covered = f64::from(width) / self.scale * clip.speed;
        let grid = 2f64.powf((covered.max(0.25) * 2.0).log2().floor()) / 2.0;
        let first = ((visible.left() - strip.left()) / width).floor().max(0.0) as usize;
        let last = ((visible.right() - strip.left()) / width).ceil().max(0.0) as usize;
        for n in first..last {
            let tile = Rect::from_min_size(
                pos2(strip.left() + n as f32 * width, strip.top()),
                vec2(width, strip.height()),
            );
            let time = clip.from.as_secs_f64() + n as f64 * covered;
            let time = if clip.media.is_image() {
                Ticks::ZERO
            } else if let Some(moment) = clip.frozen {
                moment
            } else {
                ticks((time / grid).floor() * grid)
            };
            if let Some(image) = app.thumbnails.frame(&clip.media.path, time, Size::Strip) {
                let texture = app.textures.get(ui.ctx(), &image);
                let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                painter.image(texture, tile, all, Color32::WHITE);
            }
        }
    }

    fn paint_wave(&self, app: &App<'_>, painter: &Painter, area: Rect, visible: Rect, clip: &Clip) {
        const STEP: f32 = 2.0;
        let heard: Vec<_> = clip
            .used_sounds()
            .filter(|(_, s)| !s.muted && s.volume > 0.0)
            .map(|(n, s)| (app.thumbnails.wave(&clip.media.path, n), s.volume))
            .collect();
        let per_step = f64::from(STEP) / self.scale * clip.speed * f64::from(WAVE_RATE);
        let first = ((visible.left() - area.left()) / STEP).floor().max(0.0) as usize;
        let last = ((visible.right() - area.left()) / STEP).ceil().max(0.0) as usize;
        let from = clip.from.as_secs_f64() * f64::from(WAVE_RATE);
        let most = area.height() / 2.0 - 1.0;
        for n in first..last {
            let begin = (from + n as f64 * per_step) as usize;
            let end = ((from + (n + 1) as f64 * per_step) as usize).max(begin + 1);
            let level = heard.iter().map(|(wave, volume)| {
                let part = wave.get(begin..end.min(wave.len())).unwrap_or_default();
                f32::from(part.iter().copied().max().unwrap_or(0)) / 255.0 * volume
            });
            // The root makes quiet sound visible too.
            let height = level.fold(0.0, f32::max).min(1.0).sqrt() * most;
            let x = area.left() + (n as f32 + 0.5) * STEP;
            let middle = area.center().y;
            painter.vline(
                x,
                middle - height.max(0.5)..=middle + height.max(0.5),
                Stroke::new(1.2, PALE_BLUE),
            );
        }
    }

    fn paint_ruler(&self, ui: &Ui, ruler: Rect) {
        let painter = ui.painter().with_clip_rect(ruler);
        let ink = ui.visuals().weak_text_color();
        let step = ruler_step(self.scale);
        let first = (self.start / step).floor() as i64;
        let count = (f64::from(ruler.width()) / self.scale / step) as i64 + 2;
        for n in first..first + count {
            let seconds = n as f64 * step;
            let x = ruler.left() + ((seconds - self.start) * self.scale) as f32;
            painter.vline(
                x,
                ruler.bottom() - 9.0..=ruler.bottom(),
                Stroke::new(1.0, ink),
            );
            let text = if step < 1.0 {
                let text = format::exact_clock(seconds);
                text[..text.len() - 1].into()
            } else {
                format::clock(seconds.round() as u32)
            };
            let at = pos2(x + 5.0, ruler.bottom() - 9.0);
            painter.text(at, Align2::LEFT_CENTER, text, regular(12.0), ink);
        }
    }

    /// The buttons and the volume beside each layer.
    #[expect(
        clippy::too_many_arguments,
        reason = "each is used once, by one caller"
    )]
    fn heads(
        &self,
        ui: &mut Ui,
        whole: Rect,
        lanes: Rect,
        history: &mut History,
        project: &Project,
        rows: &[Row],
        top: f32,
    ) {
        let column = Rect::from_min_max(
            pos2(whole.left(), lanes.top()),
            pos2(lanes.left(), lanes.bottom()),
        );
        for row in rows {
            let n = row.layer;
            let layer = &project.layers[n];
            let number = project.layers[..=n]
                .iter()
                .filter(|l| l.is_audio == layer.is_audio)
                .count();
            let name = if layer.is_audio {
                format!("audio track {number}")
            } else {
                format!("layer {number}")
            };
            let rect = Rect::from_min_size(
                pos2(whole.left() + 8.0, top + row.top),
                vec2(HEADS - 14.0, row.height - GAP),
            );
            within(ui, rect, ("head", n), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(column));
                ui.spacing_mut().item_spacing = vec2(4.0, 2.0);
                ui.horizontal(|ui| {
                    if layer.is_audio {
                        let text = egui::RichText::new(format!("Audio {number}")).size(14.0);
                        let text = egui::Label::new(text).selectable(false);
                        name_column(ui, 56.0, text);
                    } else {
                        let (icon, label) = if layer.hidden {
                            (Icon::Hidden, format!("Show {name}"))
                        } else {
                            (Icon::Shown, format!("Hide {name}"))
                        };
                        if icons::button(ui, icon, &label, 28.0).clicked() {
                            history.edit(|p| p.layers[n].hidden = !layer.hidden);
                        }
                    }
                    let (icon, label) = if layer.muted {
                        (Icon::Muted, format!("Turn on the sound of {name}"))
                    } else {
                        (Icon::Sound, format!("Mute {name}"))
                    };
                    if icons::button(ui, icon, &label, 28.0).clicked() {
                        history.edit(|p| p.layers[n].muted = !layer.muted);
                    }
                    if layer.clips.is_empty() && project.layers.len() > 1 {
                        let label = format!("Remove {name}");
                        if icons::button(ui, Icon::Delete, &label, 28.0).clicked() {
                            history.edit(|p| p.remove_layer(n));
                        }
                    }
                });
                let mut volume = layer.volume;
                ui.spacing_mut().slider_width = HEADS - 22.0;
                let slider = egui::Slider::new(&mut volume, VOLUMES).show_value(false);
                let label = format!("Volume of {name}");
                let slider = ui.add_enabled(!layer.muted, slider);
                slider.widget_info(|| WidgetInfo::labeled(Role::Slider, true, &label));
                let hint = format!("Volume {:.0}%. Double-click to reset.", volume * 100.0);
                if slider.on_hover_text(hint).double_clicked() {
                    volume = 1.0;
                }
                if volume != layer.volume {
                    history.adjust("track volume", |p| p.layers[n].volume = volume);
                }
            });
        }
    }

    /// The bar at the bottom, which shows and moves the visible part.
    fn overview(&mut self, ui: &Ui, whole: Rect, lanes: Rect, project: &Project) {
        let bar = Rect::from_min_max(
            pos2(lanes.left(), lanes.bottom() + 1.0),
            pos2(whole.right() - 6.0, whole.bottom()),
        );
        let seen = f64::from(lanes.width()) / self.scale;
        let all = (project.length().as_secs_f64() + 5.0).max(self.start + seen);
        if seen >= all {
            return;
        }
        let x = |s: f64| bar.left() + (s / all * f64::from(bar.width())) as f32;
        let part = Rect::from_min_max(
            pos2(x(self.start), bar.top() + 2.0),
            pos2(
                x(self.start + seen).max(x(self.start) + 24.0),
                bar.bottom() - 2.0,
            ),
        );
        let response = ui.interact(bar, ui.scope_id().with("overview"), Sense::drag());
        let ink = ui.visuals().weak_text_color();
        let is_used = response.hovered() || response.dragged();
        let ink = ink.gamma_multiply(if is_used { 0.9 } else { 0.5 });
        ui.painter().rect_filled(part, 3.0, ink);
        let moved = f64::from(response.drag_delta().x) / f64::from(bar.width()) * all;
        self.start = (self.start + moved).clamp(0.0, (all - seen).max(0.0));
    }
}

/// Two crossing lines over the part where one clip takes over from another.
fn paint_transition(painter: &Painter, shape: Rect, width: f32) {
    let area = Rect::from_min_max(
        pos2(shape.left(), shape.top() + TITLE),
        pos2(shape.left() + width, shape.bottom()),
    );
    painter.rect_filled(area, 0.0, Color32::from_black_alpha(110));
    let line = Stroke::new(1.5, WHITE);
    painter.line_segment([area.left_top(), area.right_bottom()], line);
    painter.line_segment([area.left_bottom(), area.right_top()], line);
    painter.rect_stroke(area, 0.0, line, StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zooming_keeps_the_place_under_the_pointer() {
        let mut view = View {
            start: 10.0,
            scale: 20.0,
            ..Default::default()
        };
        let before = (15.0 - view.start) * view.scale;
        view.zoom(2.0, Some(15.0));
        assert!(((15.0 - view.start) * view.scale - before).abs() < 1e-9);
        assert_eq!(view.scale, 40.0);
        view.zoom(1e9, None);
        assert_eq!(view.scale, *ZOOMS.end());
    }

    #[test]
    fn marks_are_never_crowded() {
        for scale in [0.05, 1.0, 50.0, 600.0] {
            let gap = ruler_step(scale) * scale;
            assert!(gap >= 72.0, "{scale}: {gap}");
        }
        assert_eq!(ruler_step(100.0), 1.0);
    }

    #[test]
    fn rows_are_counted_from_the_top() {
        let view = View::default();
        let lanes = Rect::from_min_size(pos2(0.0, 100.0), vec2(500.0, 300.0));
        let mut project = Project::new(1920, 1080, 60);
        project.add_audio_track();
        project.add_layer();
        let rows = rows(&project);
        let order: Vec<_> = rows.iter().map(|r| r.layer).collect();
        assert_eq!(order, [2, 0, 1]);
        let at = |y, has_picture| view.layer_at(lanes, y, &rows, has_picture);
        assert_eq!([at(110.0, true), at(110.0 + ROW, true)], [2, 0]);
        assert_eq!(at(110.0 + 2.0 * ROW, false), 1);
        // New ones go on top for pictures, and to the bottom for sound.
        assert_eq!([at(90.0, true), at(90.0, false)], [3, 2]);
        assert_eq!([at(390.0, true), at(390.0, false)], [1, 3]);
    }
}
