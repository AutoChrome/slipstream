use std::path::PathBuf;

use slipstream_core::Ticks;
use slipstream_media::{Frame, SAMPLE_RATE, SoundReader};
use slipstream_project::{Clip, ClipId, Layer, Project, Transition};

use crate::loader::Loader;
use crate::stretch::Stretcher;

const AHEAD: Ticks = Ticks::from_millis(1_500);
/// Length over which a clip's sound begins and ends, so that cuts do not click.
const SOFT_EDGE: i64 = 144;
/// Frames a stretched sound may be off before it is started afresh.
const DRIFT: f64 = 2_400.0;

/// One sound track of one clip.
type Key = (ClipId, PathBuf, usize);

struct Voice {
    reader: SoundReader,
    stretcher: Option<Stretcher>,
}

/// Mixes the sound of a project.
pub struct Mixer {
    voices: Loader<Key, Voice>,
    /// Whether to wait for files to open. Otherwise they start late.
    waits: bool,
    piece: Vec<Frame>,
}

impl Mixer {
    /// The calling thread needs a running `MediaRuntime`.
    pub fn new(waits: bool) -> Self {
        Self {
            voices: Loader::new(),
            waits,
            piece: vec![],
        }
    }

    pub fn problem(&self) -> Option<&str> {
        self.voices.problem()
    }

    /// Fills `out` with the sound from frame `from` of the timeline on.
    pub fn mix(&mut self, project: &Project, from: i64, out: &mut [Frame]) {
        out.fill([0.0; 2]);
        self.manage(project, from);
        let to = from + out.len() as i64;
        for layer in project.layers.iter().filter(|l| !l.muted) {
            for (n, clip) in layer.clips.iter().enumerate() {
                let start = clip.start.to_units(SAMPLE_RATE);
                let end = (clip.end() + layer.tail(n)).to_units(SAMPLE_RATE);
                let (first, last) = (from.max(start), to.min(end));
                if first >= last {
                    continue;
                }
                let part = &mut out[(first - from) as usize..(last - from) as usize];
                for (track, sound) in clip.used_sounds() {
                    let volume = sound.volume * layer.volume;
                    if !sound.muted && volume > 0.0 {
                        self.add((layer, n), track, volume, first, (start, end), part);
                    }
                }
            }
        }
        for sample in out.iter_mut().flatten() {
            *sample = limit(*sample);
        }
    }

    fn add(
        &mut self,
        (layer, index): (&Layer, usize),
        track: usize,
        volume: f32,
        first: i64,
        (start, end): (i64, i64),
        out: &mut [Frame],
    ) {
        let clip = &layer.clips[index];
        let key = (clip.id, clip.media.path.clone(), track);
        let voice = if self.waits {
            self.voices.get(&key)
        } else {
            self.voices.get_ready(&key)
        };
        let Some(voice) = voice else { return };
        self.piece.clear();
        self.piece.resize(out.len(), [0.0; 2]);

        let begins = clip.from.to_units(SAMPLE_RATE);
        let position = begins as f64 + (first - start) as f64 * clip.speed;
        let result = if clip.speed == 1.0 {
            voice.stretcher = None;
            voice.reader.read(position as i64, &mut self.piece)
        } else {
            let is_right = |s: &Stretcher| (s.position(clip.speed) - position).abs() < DRIFT;
            if !voice.stretcher.as_ref().is_some_and(is_right) {
                voice.stretcher = Some(Stretcher::new(position));
            }
            let reader = &mut voice.reader;
            match &mut voice.stretcher {
                Some(s) => s.fill(clip.speed, &mut self.piece, |at, out| reader.read(at, out)),
                None => Ok(()),
            }
        };
        if let Err(e) = result {
            self.voices.fail(&key, e.to_string());
            return;
        }

        let has_fade = clip.fade_in > Ticks::ZERO || clip.fade_out > Ticks::ZERO;
        let hands_over = layer.transition(index).is_some() || layer.tail(index) > Ticks::ZERO;
        for ((n, out), sound) in (first..).zip(out).zip(&self.piece) {
            let edge = (n - start + 1).min(end - n).min(SOFT_EDGE);
            let mut level = volume * edge as f32 / SOFT_EDGE as f32;
            if has_fade {
                level *= clip.fade(Ticks::from_units(n, SAMPLE_RATE));
            }
            if hands_over {
                level *= layer.handover(index, Ticks::from_units(n, SAMPLE_RATE));
            }
            out[0] += sound[0] * level;
            out[1] += sound[1] * level;
        }
    }

    fn manage(&mut self, project: &Project, from: i64) {
        let time = Ticks::from_units(from, SAMPLE_RATE);
        let is_near =
            |c: &Clip| c.start - AHEAD <= time && time < c.end() + Transition::LONGEST.max(AHEAD);
        for clip in project.clips().filter(|c| is_near(c)) {
            for (track, _) in clip.used_sounds().filter(|(_, s)| !s.muted) {
                let path = clip.media.path.clone();
                self.voices
                    .prepare(&(clip.id, path.clone(), track), move || {
                        Ok(Voice {
                            reader: SoundReader::open(&path, track)?,
                            stretcher: None,
                        })
                    });
            }
        }
        self.voices.retain(|(id, path, _)| {
            let mut clips = project.clips();
            clips.any(|c| c.id == *id && c.media.path == *path && is_near(c))
        });
    }
}

/// Leaves normal levels alone and bends peaks smoothly below the maximum.
fn limit(sample: f32) -> f32 {
    const KNEE: f32 = 0.9;
    let level = sample.abs();
    if level <= KNEE {
        return sample;
    }
    let over = (level - KNEE) / (1.0 - KNEE);
    (KNEE + (1.0 - KNEE) * over.tanh()).copysign(sample)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loud_sound_is_bent_not_cut() {
        assert_eq!(limit(0.5), 0.5);
        assert_eq!(limit(-0.9), -0.9);
        assert!(limit(1.0) > 0.95 && limit(9.0) <= 1.0);
        assert_eq!(limit(-3.0), -limit(3.0));
        let steps: Vec<f32> = (0..300).map(|n| limit(n as f32 / 100.0)).collect();
        assert!(steps.windows(2).all(|w| w[0] <= w[1]));
    }
}
