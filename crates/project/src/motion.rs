//! What moves: places that change while a clip plays, and one clip that takes
//! over from another.

use serde::{Deserialize, Serialize};
use slipstream_core::Ticks;

use crate::model::ticks;
use crate::{Clip, Layer, Look};

/// Clips this close together have nothing between them.
const TOUCHING: Ticks = Ticks::from_millis(1);

/// Where the picture is at one moment. In between it glides from one to the
/// next.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Counted like [`Clip::from`], so that it stays with the same image when
    /// the clip is cut, trimmed or made faster.
    #[serde(with = "ticks")]
    pub at: Ticks,
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub opacity: f32,
}

impl Step {
    fn new(at: Ticks, look: &Look) -> Self {
        Self {
            at,
            x: look.x,
            y: look.y,
            scale: look.scale,
            opacity: look.opacity,
        }
    }

    fn apply(&self, look: &mut Look) {
        (look.x, look.y) = (self.x, self.y);
        (look.scale, look.opacity) = (self.scale, self.opacity);
    }
}

/// Movements that are often wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Movement {
    /// Closer and closer from beginning to end.
    SlowZoom,
    /// Quickly closer at one moment, and back again.
    Punch,
    FromLeft,
    FromRight,
    FromBelow,
}

impl Movement {
    pub const ALL: [Self; 5] = [
        Self::SlowZoom,
        Self::Punch,
        Self::FromLeft,
        Self::FromRight,
        Self::FromBelow,
    ];
}

/// How a clip takes over from the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    Crossfade,
    /// The first goes away before the second appears.
    Black,
    /// An edge moves across from left to right.
    Wipe,
    /// The second pushes the first out to the left.
    Push,
}

impl TransitionKind {
    pub const ALL: [Self; 4] = [Self::Crossfade, Self::Black, Self::Wipe, Self::Push];
}

/// Happens at the start of a clip, while the one before it plays on underneath.
/// So the clips stay where they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    pub kind: TransitionKind,
    #[serde(with = "ticks")]
    pub length: Ticks,
}

impl Transition {
    pub const LONGEST: Ticks = Ticks::from_secs(2);
}

impl Default for Transition {
    fn default() -> Self {
        Self {
            kind: TransitionKind::Crossfade,
            length: Ticks::from_millis(500),
        }
    }
}

/// A clip as it is seen at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shown<'a> {
    pub clip: &'a Clip,
    /// The moment in the source.
    pub source: Ticks,
    pub look: Look,
    /// On top of the look's own.
    pub opacity: f32,
    /// Only this part of the frame is drawn: left, top, right and bottom.
    pub window: [f32; 4],
}

const WHOLE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

impl Clip {
    /// The look at `time` on the timeline, on its way between two steps.
    pub fn look_at(&self, time: Ticks) -> Look {
        let mut look = self.look;
        let now = self.position(time);
        let next = self.steps.partition_point(|s| s.at <= now);
        let before = next.checked_sub(1).map(|n| self.steps[n]);
        match (before, self.steps.get(next)) {
            (None, None) => {}
            (Some(only), None) => only.apply(&mut look),
            (None, Some(only)) => only.apply(&mut look),
            (Some(a), Some(b)) => {
                let part = (now - a.at).0 as f32 / (b.at - a.at).0.max(1) as f32;
                // Starts and ends gently.
                let part = part * part * (3.0 - 2.0 * part);
                let mix = |a: f32, b: f32| a + (b - a) * part;
                let between = Step {
                    at: now,
                    x: mix(a.x, b.x),
                    y: mix(a.y, b.y),
                    scale: mix(a.scale, b.scale),
                    opacity: mix(a.opacity, b.opacity),
                };
                between.apply(&mut look);
            }
        }
        look
    }

    /// Changes how the clip looks at `time`. If it moves, this makes or changes
    /// the step there, and otherwise it holds for the whole clip. `frame` is the
    /// time that one frame takes.
    pub fn set_look(&mut self, time: Ticks, look: Look, frame: Ticks) {
        let place = Step::new(self.position(time), &look);
        if !self.steps.is_empty() && look_place(&look) != look_place(&self.look_at(time)) {
            self.put_step(place, frame);
        }
        let old = self.look;
        self.look = look;
        if !self.steps.is_empty() {
            Step::new(Ticks::ZERO, &old).apply(&mut self.look);
        }
    }

    /// Keeps the place at `time`, so that it can be moved from there.
    pub fn add_step(&mut self, time: Ticks, frame: Ticks) {
        let look = self.look_at(time);
        self.put_step(Step::new(self.position(time), &look), frame);
    }

    /// The step at `time`, if there is one within half a frame.
    pub fn step_at(&self, time: Ticks, frame: Ticks) -> Option<usize> {
        let at = self.position(time);
        let reach = frame.0 as f64 * self.speed / 2.0;
        let far = |s: &Step| (s.at - at).0.abs();
        let steps = self.steps.iter().enumerate();
        let (n, step) = steps.min_by_key(|(_, s)| far(s))?;
        (far(step) as f64 <= reach).then_some(n)
    }

    /// When the steps happen on the timeline, while the clip plays.
    pub fn step_times(&self) -> impl Iterator<Item = Ticks> {
        let shown = self.steps.iter().map(|s| s.at);
        shown
            .filter(|at| (self.from..=self.to).contains(at))
            .map(|at| self.time_of(at))
    }

    pub fn remove_step(&mut self, n: usize) {
        if n < self.steps.len() {
            let step = self.steps.remove(n);
            // The last one leaves the picture where it was.
            if self.steps.is_empty() {
                step.apply(&mut self.look);
            }
        }
    }

    fn put_step(&mut self, step: Step, frame: Ticks) {
        let time = self.time_of(step.at);
        match self.step_at(time, frame) {
            Some(n) => {
                let at = self.steps[n].at;
                self.steps[n] = Step { at, ..step };
            }
            None if self.steps.len() < Self::MAX_STEPS => {
                let n = self.steps.partition_point(|s| s.at < step.at);
                self.steps.insert(n, step);
            }
            None => {}
        }
    }

    /// Replaces the steps by a movement. Only [`Movement::Punch`] depends on
    /// `time`, and is added to what is there.
    pub fn animate(&mut self, movement: Movement, time: Ticks, frame: Ticks) {
        let rest = self.look_at(time);
        let part = |seconds: f64| Ticks::from_millis((seconds * 1_000.0) as i64);
        let (start, end) = (self.start, self.end());
        let mut path: Vec<(Ticks, Look)> = vec![];
        let from = |x: f32, y: f32| {
            let arrival = (start + part(0.5)).min(end);
            vec![(start, Look { x, y, ..rest }), (arrival, rest)]
        };
        let closer = |by: f32| Look {
            scale: (rest.scale * by).min(10.0),
            ..rest
        };
        match movement {
            Movement::SlowZoom => path.extend([(start, rest), (end, closer(1.3))]),
            Movement::Punch => {
                let near = closer(1.8);
                let moments = [(0.0, rest), (0.25, near), (1.75, near), (2.25, rest)];
                path.extend(moments.map(|(after, look)| (time + part(after), look)));
            }
            Movement::FromLeft => path = from(-2.0, rest.y),
            Movement::FromRight => path = from(2.0, rest.y),
            Movement::FromBelow => path = from(rest.x, 2.0),
        }
        if movement != Movement::Punch {
            self.steps.clear();
        }
        for (time, look) in path {
            self.put_step(Step::new(self.position(time), &look), frame);
        }
    }
}

fn look_place(look: &Look) -> (f32, f32, f32, f32) {
    (look.x, look.y, look.scale, look.opacity)
}

impl Layer {
    /// The clip before the `n`th one, if that takes over from it with a
    /// transition, and how long this takes.
    pub fn transition(&self, n: usize) -> Option<(&Clip, Transition)> {
        let clip = self.clips.get(n)?;
        let transition = clip.enter?;
        let before = self.neighbour(n)?;
        let length = transition.length.min(clip.length());
        (length > Ticks::ZERO).then_some((
            before,
            Transition {
                length,
                ..transition
            },
        ))
    }

    /// The clip that ends where the `n`th one starts.
    pub fn neighbour(&self, n: usize) -> Option<&Clip> {
        let before = self.clips.get(n.checked_sub(1)?)?;
        (self.clips.get(n)?.start - before.end() <= TOUCHING).then_some(before)
    }

    /// How much longer the `n`th clip plays, under the one that follows.
    pub fn tail(&self, n: usize) -> Ticks {
        self.transition(n + 1)
            .map_or(Ticks::ZERO, |(_, t)| t.length)
    }

    /// What is seen at `time`, the lowest first.
    pub fn shown(&self, time: Ticks) -> Vec<Shown<'_>> {
        let Some(n) = self.clips.iter().position(|c| c.contains(time)) else {
            return vec![];
        };
        let plain = |clip: &'_ Clip| {
            // The end of the range belongs to what comes next.
            let last = if time < clip.end() {
                clip.to
            } else {
                clip.media.length
            };
            let source = clip.source_time(time);
            (
                source.min(last - Ticks(1)).max(Ticks::ZERO),
                clip.look_at(time),
                clip.fade(time),
            )
        };
        let clip = &self.clips[n];
        let (source, look, opacity) = plain(clip);
        let mut new = Shown {
            clip,
            source,
            look,
            opacity,
            window: WHOLE,
        };
        let running = self
            .transition(n)
            .filter(|(_, t)| time - clip.start < t.length);
        let Some((before, transition)) = running else {
            return vec![new];
        };
        let (source, look, opacity) = plain(before);
        let mut old = Shown {
            clip: before,
            source,
            look,
            opacity,
            window: WHOLE,
        };
        let part = (time - clip.start).0 as f32 / transition.length.0 as f32;
        match transition.kind {
            TransitionKind::Crossfade => {
                new.opacity *= part;
                // Where the new one covers the old, that has to stay solid, or
                // what is behind would show through halfway.
                let covers = clip.picture() == before.picture()
                    && clip.text.is_none()
                    && before.text.is_none()
                    && look_place(&new.look) == look_place(&old.look)
                    && new.look.crop == old.look.crop;
                if !covers {
                    old.opacity *= 1.0 - part;
                }
            }
            TransitionKind::Black => {
                old.opacity *= (1.0 - part * 2.0).max(0.0);
                new.opacity *= (part * 2.0 - 1.0).max(0.0);
            }
            TransitionKind::Wipe => {
                new.window[2] = part;
                old.window[0] = part;
            }
            TransitionKind::Push => {
                let part = part * part * (3.0 - 2.0 * part);
                new.look.x += 2.0 * (1.0 - part);
                old.look.x -= 2.0 * part;
            }
        }
        vec![old, new]
    }

    /// The part of its volume that the `n`th clip has at `time` because of
    /// transitions.
    pub fn handover(&self, n: usize, time: Ticks) -> f32 {
        let part = |done: Ticks, whole: Ticks| (done.0 as f32 / whole.0 as f32).clamp(0.0, 1.0);
        let start = self.clips[n].start;
        let rises = self
            .transition(n)
            .map_or(1.0, |(_, t)| part(time - start, t.length));
        let falls = self
            .transition(n + 1)
            .map_or(1.0, |(before, t)| 1.0 - part(time - before.end(), t.length));
        rises * falls
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClipId, Media, Picture, Project, Text};

    const FRAME: Ticks = Ticks(166_667);

    fn s(seconds: f64) -> Ticks {
        Ticks((seconds * 1e7) as i64)
    }

    fn project() -> (Project, ClipId, ClipId) {
        let media = Media {
            path: "C:\\clip.mp4".into(),
            length: s(10.0),
            picture: Some(Picture {
                width: 1920,
                height: 1080,
                fps: 60,
            }),
            sounds: vec!["Sound".into()],
            shown_for: None,
            bookmarks: vec![],
        };
        let mut p = Project::new(1920, 1080, 60);
        let a = p.add(media, 0, s(0.0));
        let b = p.split(a, s(4.0)).unwrap();
        (p, a, b)
    }

    #[test]
    fn pictures_glide_between_steps() {
        let (mut p, a, _) = project();
        let clip = p.clip_mut(a).unwrap();
        clip.add_step(s(1.0), FRAME);
        let big = Look {
            scale: 3.0,
            brightness: 0.2,
            ..clip.look
        };
        clip.set_look(s(3.0), big, FRAME);
        let scale = |c: &Clip, t| c.look_at(s(t)).scale;
        assert_eq!(
            [0.0, 1.0, 2.0, 3.0, 3.9].map(|t| scale(clip, t)),
            [1.0, 1.0, 2.0, 3.0, 3.0]
        );
        assert!(scale(clip, 1.2) < 1.2, "starts gently");
        // Colours are for the whole clip.
        assert_eq!(clip.look_at(s(0.0)).brightness, 0.2);
        // The same step is changed, rather than another one made beside it.
        clip.set_look(s(3.001), Look { x: 0.5, ..big }, FRAME);
        assert_eq!(clip.steps.len(), 2);
        assert_eq!(clip.step_at(s(3.0), FRAME), Some(1));
        assert_eq!(clip.step_at(s(2.0), FRAME), None);

        // Cutting and changing the speed keep every image in its place.
        let before = clip.look_at(s(2.5));
        let half = p.split(a, s(2.0)).unwrap();
        assert_eq!(p.clip(half).unwrap().look_at(s(2.5)), before);
        p.set_speed(half, 2.0);
        assert_eq!(p.clip(half).unwrap().look_at(s(2.25)), before);

        let clip = p.clip_mut(half).unwrap();
        clip.remove_step(0);
        clip.remove_step(0);
        assert_eq!((clip.look.scale, clip.look.x), (3.0, 0.5));
        p.validate().unwrap();
    }

    #[test]
    fn ready_made_movements_end_where_the_picture_was() {
        let (mut p, a, _) = project();
        for movement in Movement::ALL {
            let clip = p.clip_mut(a).unwrap();
            clip.steps.clear();
            clip.look.scale = 0.5;
            clip.animate(movement, s(1.0), FRAME);
            let look = clip.look_at(s(3.5));
            assert_eq!((look.x, look.y), (0.0, 0.0), "{movement:?}");
            let grows = movement == Movement::SlowZoom;
            assert_eq!(look.scale > 0.55, grows, "{movement:?}");
            p.validate().unwrap();
        }
    }

    #[test]
    fn clips_take_over_from_each_other() {
        let (mut p, a, b) = project();
        p.clip_mut(b).unwrap().enter = Some(Transition {
            kind: TransitionKind::Crossfade,
            length: s(1.0),
        });
        let layer = &p.layers[0];
        assert_eq!(layer.shown(s(3.9)).len(), 1);
        let both = layer.shown(s(4.25));
        assert_eq!((both[0].clip.id, both[1].clip.id), (a, b));
        // The first plays on, and stays solid behind the other.
        assert_eq!((both[0].source, both[0].opacity), (s(4.25), 1.0));
        assert_eq!(both[1].opacity, 0.25);
        assert_eq!(layer.shown(s(5.0)).len(), 1);
        assert_eq!(layer.tail(0), s(1.0));
        assert_eq!(layer.handover(0, s(4.25)), 0.75);
        assert_eq!(layer.handover(1, s(4.25)), 0.25);
        assert_eq!(
            (layer.handover(0, s(1.0)), layer.handover(1, s(6.0))),
            (1.0, 1.0)
        );

        let mut set = |kind| p.clip_mut(b).unwrap().enter.as_mut().unwrap().kind = kind;
        set(TransitionKind::Black);
        let strength = |p: &Project, t: f64| {
            let shown = p.layers[0].shown(s(t));
            (shown[0].opacity, shown[1].opacity)
        };
        assert_eq!(strength(&p, 4.25), (0.5, 0.0));
        assert_eq!(strength(&p, 4.75), (0.0, 0.5));
        let mut set = |kind| p.clip_mut(b).unwrap().enter.as_mut().unwrap().kind = kind;
        set(TransitionKind::Wipe);
        let shown = p.layers[0].shown(s(4.25));
        assert_eq!(shown[0].window, [0.25, 0.0, 1.0, 1.0]);
        assert_eq!(shown[1].window, [0.0, 0.0, 0.25, 1.0]);
        let mut set = |kind| p.clip_mut(b).unwrap().enter.as_mut().unwrap().kind = kind;
        set(TransitionKind::Push);
        let shown = p.layers[0].shown(s(4.5));
        assert_eq!((shown[0].look.x, shown[1].look.x), (-1.0, 1.0));

        // Not across a gap.
        p.move_to(b, 0, s(4.5));
        assert_eq!(p.layers[0].shown(s(4.6)).len(), 1);
        p.validate().unwrap();
    }

    #[test]
    fn text_that_does_not_cover_the_old_one_lets_it_fade() {
        let mut p = Project::new(1920, 1080, 60);
        p.add_text(Text::default(), 0, s(0.0));
        let b = p.add_text(Text::default(), 0, s(3.0));
        p.clip_mut(b).unwrap().enter = Some(Transition::default());
        let shown = p.layers[0].shown(s(3.25));
        assert_eq!((shown[0].opacity, shown[1].opacity), (0.5, 0.5));
    }
}
