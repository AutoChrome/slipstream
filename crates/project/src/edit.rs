//! Changes that keep the timeline in order: clips on a layer never overlap, and
//! never use more of a source than there is.

use slipstream_core::Ticks;

use crate::{Clip, ClipId, Layer, Look, MAX_LAYERS, Media, Project, SHORTEST, SPEEDS, Sound};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Start,
    End,
}

impl Project {
    /// Places a whole source at `start`, or as near as there is room.
    pub fn add(&mut self, media: Media, layer: usize, start: Ticks) -> ClipId {
        let id = self.new_id();
        let clip = Clip {
            id,
            start,
            from: Ticks::ZERO,
            to: media.length.max(SHORTEST),
            speed: 1.0,
            sounds: vec![Sound::default(); media.sounds.len()],
            look: Look::default(),
            key: None,
            fade_in: Ticks::ZERO,
            fade_out: Ticks::ZERO,
            media,
        };
        self.place(clip, layer);
        id
    }

    /// Adds a layer on top.
    pub fn add_layer(&mut self) -> bool {
        let has_room = self.layers.len() < MAX_LAYERS;
        if has_room {
            self.layers.push(Layer::default());
        }
        has_room
    }

    /// Removes a layer and its clips. The last one is only emptied.
    pub fn remove_layer(&mut self, layer: usize) {
        if layer < self.layers.len() {
            self.layers.remove(layer);
        }
        if self.layers.is_empty() {
            self.layers.push(Layer::default());
        }
    }

    fn place(&mut self, mut clip: Clip, layer: usize) {
        while self.layers.len() <= layer.min(MAX_LAYERS - 1) {
            self.layers.push(Layer::default());
        }
        let layer = layer.min(MAX_LAYERS - 1);
        let clips = &mut self.layers[layer].clips;
        clip.start = nearest_room(clips, clip.start.max(Ticks::ZERO), clip.length());
        let at = clips.partition_point(|c| c.start < clip.start);
        clips.insert(at, clip);
    }

    pub fn remove(&mut self, id: ClipId) -> Option<Clip> {
        let layer = self.layer_of(id)?;
        let clips = &mut self.layers[layer].clips;
        let at = clips.iter().position(|c| c.id == id)?;
        Some(clips.remove(at))
    }

    /// Removes a clip and moves the rest of its layer up to close the gap.
    pub fn remove_and_close(&mut self, id: ClipId) {
        let Some(layer) = self.layer_of(id) else {
            return;
        };
        if let Some(clip) = self.remove(id) {
            self.shift(layer, clip.start, Ticks::ZERO - clip.length());
        }
    }

    fn shift(&mut self, layer: usize, from: Ticks, by: Ticks) {
        for clip in &mut self.layers[layer].clips {
            if clip.start >= from {
                clip.start = (clip.start + by).max(Ticks::ZERO);
            }
        }
    }

    /// Moves a clip to `start` on `layer`, or as near as there is room.
    pub fn move_to(&mut self, id: ClipId, layer: usize, start: Ticks) {
        if let Some(mut clip) = self.remove(id) {
            clip.start = start;
            self.place(clip, layer);
        }
    }

    /// Cuts a clip in two at `time`. Gives the id of the second part.
    pub fn split(&mut self, id: ClipId, time: Ticks) -> Option<ClipId> {
        let clip = self.clip(id)?;
        if time - clip.start < SHORTEST || clip.end() - time < SHORTEST {
            return None;
        }
        let cut = clip.source_time(time);
        let mut second = clip.clone();
        second.id = self.new_id();
        second.from = cut;
        second.fade_in = Ticks::ZERO;
        let new_id = second.id;
        let layer = self.layer_of(id)?;
        let first = self.clip_mut(id)?;
        first.to = cut;
        first.fade_out = Ticks::ZERO;
        // Rounding must neither leave a gap nor cause an overlap.
        second.start = first.end();
        let clips = &mut self.layers[layer].clips;
        let at = clips.iter().position(|c| c.id == id)? + 1;
        clips.insert(at, second);
        self.settle(layer);
        Some(new_id)
    }

    /// Cuts every clip under `time`, on all layers.
    pub fn split_all(&mut self, time: Ticks) -> usize {
        let ids: Vec<_> = self
            .clips()
            .filter(|c| c.contains(time))
            .map(|c| c.id)
            .collect();
        ids.into_iter()
            .filter(|id| self.split(*id, time).is_some())
            .count()
    }

    /// Drags one end of a clip to `time`. The other end stays where it is.
    pub fn trim(&mut self, id: ClipId, edge: Edge, time: Ticks) {
        let Some(layer) = self.layer_of(id) else {
            return;
        };
        let clips = &mut self.layers[layer].clips;
        let Some(at) = clips.iter().position(|c| c.id == id) else {
            return;
        };
        let previous_end = at.checked_sub(1).map_or(Ticks::ZERO, |n| clips[n].end());
        let next_start = clips.get(at + 1).map(|c| c.start);
        let clip = &mut clips[at];
        let to_source = |t: Ticks, speed: f64| Ticks((t.0 as f64 * speed).round() as i64);
        let shortest = to_source(SHORTEST, clip.speed).max(Ticks(1));
        match edge {
            Edge::Start => {
                let end = clip.end();
                let time = time.max(previous_end);
                let from = clip.to - to_source(end - time, clip.speed);
                clip.from = from.max(Ticks::ZERO).min(clip.to - shortest);
                clip.start = (end - clip.length()).max(previous_end);
            }
            Edge::End => {
                let time = next_start.map_or(time, |n| time.min(n));
                let to = clip.from + to_source(time - clip.start, clip.speed);
                clip.to = to
                    .min(clip.media.length.max(shortest))
                    .max(clip.from + shortest);
            }
        }
        self.settle(layer);
    }

    /// Changes the speed. Whatever follows directly moves along, so that no gap
    /// opens and nothing overlaps.
    pub fn set_speed(&mut self, id: ClipId, speed: f64) {
        if !speed.is_finite() {
            return;
        }
        let Some(layer) = self.layer_of(id) else {
            return;
        };
        let Some(clip) = self.clip_mut(id) else {
            return;
        };
        let old_end = clip.end();
        // Never so fast that hardly anything is left.
        let fastest = (clip.to - clip.from).0 as f64 / SHORTEST.0 as f64;
        clip.speed = speed.clamp(
            *SPEEDS.start(),
            SPEEDS.end().min(fastest).max(*SPEEDS.start()),
        );
        let (new_end, start) = (clip.end(), clip.start);
        let mut end = old_end;
        for other in &mut self.layers[layer].clips {
            if other.id == id || other.start < start {
                continue;
            }
            let is_attached = other.start <= end + Ticks::from_millis(1);
            if !is_attached {
                break;
            }
            end = other.end();
            other.start = other.start + (new_end - old_end);
        }
        self.settle(layer);
    }

    /// Adds a copy straight after a clip, making room if needed.
    pub fn duplicate(&mut self, id: ClipId) -> Option<ClipId> {
        let layer = self.layer_of(id)?;
        let mut copy = self.clip(id)?.clone();
        copy.id = self.new_id();
        copy.start = self.clip(id)?.end();
        let new_id = copy.id;
        let next = self.layers[layer]
            .clips
            .iter()
            .map(|c| c.start)
            .find(|s| *s >= copy.start);
        if let Some(next) = next {
            let missing = copy.end() - next;
            if missing > Ticks::ZERO {
                self.shift(layer, copy.start, missing);
            }
        }
        self.place(copy, layer);
        Some(new_id)
    }

    /// Pushes clips later until none overlaps.
    fn settle(&mut self, layer: usize) {
        let mut end = Ticks::ZERO;
        for clip in &mut self.layers[layer].clips {
            clip.start = clip.start.max(end);
            end = clip.end();
        }
    }
}

/// The start nearest to `wanted` where `length` fits between `clips`.
fn nearest_room(clips: &[Clip], wanted: Ticks, length: Ticks) -> Ticks {
    let mut best: Option<Ticks> = None;
    let mut gap_start = Ticks::ZERO;
    let ends = clips
        .iter()
        .map(|c| (Some(c.start), c.end()))
        .chain([(None, Ticks::ZERO)]);
    for (gap_end, next_start) in ends {
        let latest = gap_end.map(|end| end - length);
        if latest.is_none_or(|l| l >= gap_start) {
            let start = wanted.max(gap_start);
            let start = latest.map_or(start, |l| start.min(l));
            let distance = |t: Ticks| (t - wanted).0.abs();
            if best.is_none_or(|b| distance(start) < distance(b)) {
                best = Some(start);
            }
        }
        gap_start = next_start;
    }
    best.unwrap_or(gap_start)
}

/// Moves `time` to the nearest of `points`, if one is within `reach`.
pub fn snap(time: Ticks, points: impl IntoIterator<Item = Ticks>, reach: Ticks) -> Option<Ticks> {
    points
        .into_iter()
        .filter(|p| (*p - time).0.abs() <= reach.0)
        .min_by_key(|p| (*p - time).0.abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Picture;
    use proptest::prelude::*;

    fn media(seconds: i64) -> Media {
        Media {
            path: "C:\\clip.mp4".into(),
            length: Ticks::from_secs(seconds),
            picture: Some(Picture {
                width: 1920,
                height: 1080,
                fps: 60,
            }),
            sounds: vec!["System audio".into(), "Microphone".into()],
        }
    }

    fn s(seconds: f64) -> Ticks {
        Ticks((seconds * 1e7) as i64)
    }

    /// Start and end of every clip on a layer.
    fn times(p: &Project, layer: usize) -> Vec<(f64, f64)> {
        let clips = p.layers[layer].clips.iter();
        clips
            .map(|c| (c.start.as_secs_f64(), c.end().as_secs_f64()))
            .collect()
    }

    fn check(p: &Project) {
        for layer in &p.layers {
            let mut end = Ticks::ZERO;
            for c in &layer.clips {
                assert!(c.start >= end, "overlap in {:?}", layer.clips);
                assert!(c.from >= Ticks::ZERO && c.from < c.to, "{c:?}");
                assert!(c.to <= c.media.length.max(SHORTEST), "{c:?}");
                assert!(c.length() > Ticks::ZERO);
                end = c.end();
            }
        }
        let mut ids: Vec<_> = p.clips().map(|c| c.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), p.clips().count());
    }

    #[test]
    fn splitting_keeps_every_moment_in_place() {
        let mut p = Project::new(1920, 1080, 60);
        let a = p.add(media(10), 0, s(1.0));
        p.clip_mut(a).unwrap().fade_in = s(1.0);
        p.clip_mut(a).unwrap().fade_out = s(1.0);
        let b = p.split(a, s(4.0)).unwrap();
        assert_eq!(times(&p, 0), [(1.0, 4.0), (4.0, 11.0)]);
        let (a, b) = (p.clip(a).unwrap(), p.clip(b).unwrap());
        assert_eq!(
            (a.from, a.to, b.from, b.to),
            (s(0.0), s(3.0), s(3.0), s(10.0))
        );
        assert_eq!((a.fade_out, b.fade_in), (s(0.0), s(0.0)));
        assert_eq!((a.fade_in, b.fade_out), (s(1.0), s(1.0)));
        let id = a.id;
        assert_eq!(p.split(id, s(1.01)), None, "too close to the edge");
    }

    #[test]
    fn clips_go_to_the_nearest_gap() {
        let mut p = Project::new(1920, 1080, 60);
        p.add(media(4), 0, s(2.0));
        p.add(media(4), 0, s(10.0));
        let c = p.add(media(3), 0, s(5.0));
        assert_eq!(times(&p, 0), [(2.0, 6.0), (6.0, 9.0), (10.0, 14.0)]);
        // Nowhere to fit but after the end.
        p.move_to(c, 0, s(3.0));
        p.add(media(5), 0, s(0.0));
        assert_eq!(times(&p, 0).last(), Some(&(14.0, 19.0)));
        p.move_to(c, 2, s(1.0));
        assert_eq!(times(&p, 2), [(1.0, 4.0)]);
        check(&p);
    }

    #[test]
    fn trimming_stops_at_neighbours_and_at_the_ends_of_the_source() {
        let mut p = Project::new(1920, 1080, 60);
        let a = p.add(media(10), 0, s(0.0));
        let b = p.split(a, s(5.0)).unwrap();
        p.trim(a, Edge::End, s(3.0));
        assert_eq!(times(&p, 0), [(0.0, 3.0), (5.0, 10.0)]);
        p.trim(b, Edge::Start, s(1.0));
        assert_eq!(times(&p, 0), [(0.0, 3.0), (3.0, 10.0)]);
        assert_eq!(p.clip(b).unwrap().from, s(3.0));
        p.trim(b, Edge::End, s(60.0));
        assert_eq!(times(&p, 0)[1], (3.0, 10.0));
        p.trim(b, Edge::End, s(0.0));
        assert_eq!(p.clip(b).unwrap().length(), SHORTEST);
        check(&p);
    }

    #[test]
    fn speed_moves_what_follows() {
        let mut p = Project::new(1920, 1080, 60);
        let a = p.add(media(4), 0, s(0.0));
        p.add(media(4), 0, s(4.0));
        p.add(media(4), 0, s(20.0));
        p.set_speed(a, 0.5);
        assert_eq!(times(&p, 0), [(0.0, 8.0), (8.0, 12.0), (20.0, 24.0)]);
        p.set_speed(a, 4.0);
        assert_eq!(times(&p, 0), [(0.0, 1.0), (1.0, 5.0), (20.0, 24.0)]);
        assert_eq!(p.clip(a).unwrap().source_time(s(0.5)), s(2.0));
        p.remove_and_close(a);
        assert_eq!(times(&p, 0), [(0.0, 4.0), (19.0, 23.0)]);
        p.set_speed(a, f64::NAN);
        check(&p);
    }

    #[test]
    fn a_copy_makes_room_for_itself() {
        let mut p = Project::new(1920, 1080, 60);
        let a = p.add(media(4), 0, s(0.0));
        p.add(media(4), 0, s(5.0));
        p.duplicate(a).unwrap();
        assert_eq!(times(&p, 0), [(0.0, 4.0), (4.0, 8.0), (8.0, 12.0)]);
        check(&p);
    }

    #[test]
    fn fades_rise_and_fall() {
        let mut p = Project::new(1920, 1080, 60);
        let a = p.add(media(10), 0, s(0.0));
        let c = p.clip_mut(a).unwrap();
        (c.fade_in, c.fade_out) = (s(2.0), s(4.0));
        let at: Vec<f32> = [0.0, 1.0, 5.0, 8.0].map(|t| c.fade(s(t))).into();
        assert_eq!(at, [0.0, 0.5, 1.0, 0.5]);
    }

    proptest! {
        /// No order of edits may ever break the timeline.
        #[test]
        fn any_edits_leave_a_valid_timeline(
            steps in prop::collection::vec((0u8..9, 0usize..12, 0.0f64..40.0, 0usize..3), 1..60)
        ) {
            let mut p = Project::new(1920, 1080, 60);
            for (kind, which, time, layer) in steps {
                let id = p.clips().nth(which).map_or(ClipId(0), |c| c.id);
                let t = s(time);
                match kind {
                    0 | 1 => { p.add(media(1 + which as i64), layer, t); }
                    2 => p.move_to(id, layer, t),
                    3 => { p.split(id, t); }
                    4 => p.trim(id, Edge::Start, t),
                    5 => p.trim(id, Edge::End, t),
                    6 => p.set_speed(id, time / 3.0),
                    7 => { p.duplicate(id); }
                    _ => p.remove_and_close(id),
                }
                check(&p);
                p.validate().unwrap();
            }
        }
    }
}
