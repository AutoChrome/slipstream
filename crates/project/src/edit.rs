//! Changes that keep the timeline in order: clips on a layer never overlap, and
//! never use more of a source than there is.

use slipstream_core::Ticks;

use crate::{Clip, ClipId, Layer, Look, MAX_LAYERS, Media, Project, SHORTEST, SPEEDS, Sound, Text};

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
            to: media.natural_length().max(SHORTEST),
            speed: 1.0,
            sounds: vec![Sound::default(); media.sounds.len()],
            track: None,
            look: Look::default(),
            key: None,
            text: None,
            fade_in: Ticks::ZERO,
            fade_out: Ticks::ZERO,
            frozen: None,
            steps: vec![],
            enter: None,
            media,
        };
        self.place(clip, layer);
        id
    }

    /// Places text for a few seconds, like [`Self::add`].
    pub fn add_text(&mut self, text: Text, layer: usize, start: Ticks) -> ClipId {
        let media = Media::of_text(self.width, self.height);
        let id = self.add(media, layer, start);
        if let Some(clip) = self.clip_mut(id) {
            clip.text = Some(text);
        }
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

    /// Adds a track for sound below the others.
    pub fn add_audio_track(&mut self) -> bool {
        let has_room = self.layers.len() < MAX_LAYERS;
        if has_room {
            self.layers.push(Layer::audio());
        }
        has_room
    }

    /// An audio track with nothing on it from `start` to `end`. Makes one if
    /// there is none.
    pub fn free_audio_track(&mut self, start: Ticks, end: Ticks) -> usize {
        let is_free = |l: &Layer| l.clips.iter().all(|c| c.end() <= start || c.start >= end);
        let free = |l: &Layer| l.is_audio && is_free(l);
        match self.layers.iter().position(free) {
            Some(layer) => layer,
            None => {
                self.add_audio_track();
                // If there is no room for more, the clip goes to the nearest gap.
                self.layers
                    .iter()
                    .rposition(|l| l.is_audio)
                    .unwrap_or(self.layers.len() - 1)
            }
        }
    }

    /// Puts each sound track of a clip on an audio track, where it can be moved,
    /// cut and turned down by itself. Gives the new clips.
    pub fn separate_sound(&mut self, id: ClipId) -> Vec<ClipId> {
        let Some(clip) = self
            .clip(id)
            .cloned()
            .filter(|c| c.track.is_none() && c.frozen.is_none())
        else {
            return vec![];
        };
        let heard = clip.sounds.iter().enumerate().filter(|(_, s)| !s.muted);
        let mut made = vec![];
        for (n, _) in heard {
            let layer = self.free_audio_track(clip.start, clip.end());
            if !self.layers[layer].is_audio {
                break;
            }
            let mut copy = clip.clone();
            copy.id = self.new_id();
            copy.track = Some(n);
            copy.steps.clear();
            made.push(copy.id);
            self.place(copy, layer);
            if let Some(original) = self.clip_mut(id) {
                original.sounds[n].muted = true;
            }
        }
        made
    }

    /// Removes a layer and its clips. The last one is only emptied.
    pub fn remove_layer(&mut self, layer: usize) {
        if layer < self.layers.len() {
            self.layers.remove(layer);
        }
        if self.layers.iter().all(|l| l.is_audio) {
            self.layers.insert(0, Layer::default());
        }
    }

    fn place(&mut self, mut clip: Clip, layer: usize) {
        let has_picture = clip.picture().is_some();
        while self.layers.len() <= layer.min(MAX_LAYERS - 1) {
            self.layers.push(if has_picture {
                Layer::default()
            } else {
                Layer::audio()
            });
        }
        let mut layer = layer.min(MAX_LAYERS - 1);
        if has_picture && self.layers[layer].is_audio {
            // The first one is what is nearest to the audio tracks.
            layer = self.layers.iter().position(|l| !l.is_audio).unwrap_or(0);
        }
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
        let cut = clip.position(time);
        let mut second = clip.clone();
        second.id = self.new_id();
        second.from = cut;
        second.fade_in = Ticks::ZERO;
        second.enter = None;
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
                    .min(clip.longest().max(shortest))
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
        if clip.frozen.is_some() {
            return;
        }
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
        copy.enter = None;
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

    /// Shows the image at `time` for `length`, after which the clip goes on.
    pub fn freeze(&mut self, id: ClipId, time: Ticks, length: Ticks) -> Option<ClipId> {
        let clip = self.clip(id).filter(|c| c.is_footage())?;
        let mut still = clip.clone();
        still.look = clip.look_at(time);
        still.frozen = Some(
            clip.source_time(time)
                .min(clip.to - Ticks(1))
                .max(clip.from),
        );
        (still.from, still.to) = (Ticks::ZERO, length.max(SHORTEST));
        still.speed = 1.0;
        still.steps.clear();
        self.insert_at(id, time, still)
    }

    /// Plays up to `length` of the source before `time` once more, at half the
    /// speed, after which the clip goes on.
    pub fn replay(&mut self, id: ClipId, time: Ticks, length: Ticks) -> Option<ClipId> {
        let clip = self.clip(id).filter(|c| c.is_footage())?;
        let mut again = clip.clone();
        again.to = clip.position(time).min(clip.to);
        again.from = (again.to - length).max(clip.from);
        again.speed = (clip.speed / 2.0).max(*SPEEDS.start());
        if again.length() < SHORTEST {
            return None;
        }
        self.insert_at(id, time, again)
    }

    /// Cuts a clip at `time` and puts another in between. Everything later on
    /// the layer moves along.
    fn insert_at(&mut self, id: ClipId, time: Ticks, mut new: Clip) -> Option<ClipId> {
        let layer = self.layer_of(id)?;
        let clip = self.clip(id)?;
        let (start, end) = (clip.start, clip.end());
        if !(start..=end).contains(&time) {
            return None;
        }
        // Too near to an end to cut there.
        new.start = if time - start < SHORTEST {
            start
        } else if end - time < SHORTEST {
            end
        } else {
            self.split(id, time)?;
            self.clip(id)?.end()
        };
        new.id = self.new_id();
        (new.fade_in, new.fade_out) = (Ticks::ZERO, Ticks::ZERO);
        new.enter = None;
        let new_id = new.id;
        self.shift(layer, new.start, new.length());
        self.place(new, layer);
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
            shown_for: None,
            bookmarks: vec![],
        }
    }

    #[test]
    fn bookmarks_follow_the_clip() {
        let mut project = Project::new(1920, 1080, 60);
        let mut media = media(10);
        media.bookmarks = vec![s(1.0), s(4.0), s(8.0)];
        let id = project.add(media, 0, s(5.0));
        let clip = project.clip_mut(id).unwrap();
        (clip.from, clip.to, clip.speed) = (s(2.0), s(8.0), 2.0);
        // The first is cut off, and the last is just past the end.
        assert_eq!(clip.bookmarks().collect::<Vec<_>>(), [s(6.0)]);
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
        assert!(p.layers.iter().any(|l| !l.is_audio));
        for layer in &p.layers {
            let has_picture = layer.clips.iter().any(|c| c.picture().is_some());
            assert!(
                !(layer.is_audio && has_picture),
                "a picture on an audio track"
            );
            let mut end = Ticks::ZERO;
            for c in &layer.clips {
                assert!(c.start >= end, "overlap in {:?}", layer.clips);
                assert!(c.from >= Ticks::ZERO && c.from < c.to, "{c:?}");
                assert!(c.to <= c.longest().max(SHORTEST), "{c:?}");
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
    fn time_can_stand_still_or_repeat() {
        let mut p = Project::new(1920, 1080, 60);
        let a = p.add(media(10), 0, s(0.0));
        p.add(media(4), 0, s(12.0));
        let still = p.freeze(a, s(4.0), s(2.0)).unwrap();
        assert_eq!(
            times(&p, 0),
            [(0.0, 4.0), (4.0, 6.0), (6.0, 12.0), (14.0, 18.0)]
        );
        let clip = p.clip(still).unwrap();
        assert_eq!(clip.source_time(s(5.0)), s(4.0));
        assert_eq!(clip.used_sounds().count(), 0);
        // It can be made longer, but not faster, and not frozen again.
        p.trim(still, Edge::End, s(5.0));
        p.set_speed(still, 2.0);
        assert_eq!(times(&p, 0)[1], (4.0, 5.0));
        assert_eq!(p.freeze(still, s(4.5), s(2.0)), None);
        let half = p.split(still, s(4.5)).unwrap();
        assert_eq!(p.clip(half).unwrap().source_time(s(4.8)), s(4.0));
        check(&p);

        let mut p = Project::new(1920, 1080, 60);
        let a = p.add(media(10), 0, s(0.0));
        let again = p.replay(a, s(5.0), s(3.0)).unwrap();
        assert_eq!(times(&p, 0), [(0.0, 5.0), (5.0, 11.0), (11.0, 16.0)]);
        let clip = p.clip(again).unwrap();
        assert_eq!((clip.from, clip.to), (s(2.0), s(5.0)));
        // There is less than that before it, and nothing at the very start.
        let mut p = Project::new(1920, 1080, 60);
        let a = p.add(media(10), 0, s(0.0));
        assert_eq!(p.replay(a, s(0.0), s(3.0)), None);
        p.replay(a, s(1.0), s(3.0)).unwrap();
        assert_eq!(times(&p, 0)[1], (1.0, 3.0));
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
    fn sound_gets_tracks_of_its_own() {
        let mut p = Project::new(1920, 1080, 60);
        let a = p.add(media(4), 0, s(1.0));
        p.clip_mut(a).unwrap().sounds[1].volume = 0.5;
        let made = p.separate_sound(a);
        assert_eq!(p.layers.len(), 3);
        assert!(p.clip(a).unwrap().sounds.iter().all(|s| s.muted));
        for (n, id) in made.iter().enumerate() {
            let clip = p.clip(*id).unwrap();
            assert_eq!((clip.track, clip.picture()), (Some(n), None));
            assert_eq!(times(&p, n + 1), [(1.0, 5.0)]);
            let used: Vec<_> = clip.used_sounds().collect();
            assert_eq!(used[0].1.volume, [1.0, 0.5][n]);
            assert!(used.len() == 1 && !used[0].1.muted);
        }
        assert!(p.separate_sound(a).is_empty());
        // Tracks are used again where they are free, and pictures stay off them.
        let b = p.add(media(4), 1, s(10.0));
        assert_eq!(p.layer_of(b), Some(0));
        p.separate_sound(b);
        assert_eq!(p.layers.len(), 3);
        p.remove_layer(0);
        assert!(!p.layers[0].is_audio);
        check(&p);
    }

    #[test]
    fn images_can_be_shown_for_longer() {
        let mut p = Project::new(1920, 1080, 60);
        let mut image = media(3600);
        image.shown_for = Some(s(3.0));
        let a = p.add(image, 0, s(0.0));
        assert_eq!(times(&p, 0), [(0.0, 3.0)]);
        p.trim(a, Edge::End, s(20.0));
        assert_eq!(times(&p, 0), [(0.0, 20.0)]);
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
            steps in prop::collection::vec((0u8..15, 0usize..12, 0.0f64..40.0, 0usize..3), 1..60)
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
                    8 => { p.separate_sound(id); }
                    9 => { p.add_audio_track(); }
                    10 => p.remove_layer(layer),
                    11 => { p.freeze(id, t, s(2.0)); }
                    12 => { p.replay(id, t, s(3.0)); }
                    13 => if let Some(clip) = p.clip_mut(id) {
                        clip.enter = Some(crate::Transition::default());
                        clip.animate(crate::Movement::ALL[which % 5], t, s(0.02));
                    },
                    _ => p.remove_and_close(id),
                }
                check(&p);
                for layer in &p.layers {
                    prop_assert!(layer.shown(t).iter().all(|c| c.source >= Ticks::ZERO));
                }
                p.validate().unwrap();
            }
        }
    }
}
