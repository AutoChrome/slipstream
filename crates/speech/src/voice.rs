//! Finds where somebody speaks. The model gets only those parts, because in
//! silence it makes words up, and loses track of the time.

use std::ops::Range;

use nnnoiseless::DenoiseState;
use slipstream_core::Ticks;

use crate::RATE;
use crate::sound::Thinner;

/// The voice detector looks at a hundredth of a second at a time.
const FRAME: usize = DenoiseState::FRAME_SIZE;
const FRAMES_PER_SECOND: usize = 100;
const SAMPLES: usize = RATE as usize / FRAMES_PER_SECOND;
/// Kept before and after speech, as words start and end softly.
const MARGIN: usize = 25;
/// Shorter sounds are clicks and knocks. All within one part count together.
const LEAST: usize = 12;
/// The detector misses soft sounds within a word, for up to this long.
const BREATH: usize = 15;
/// How much later than it starts a word may be found.
const LATE: usize = 50;
/// Quieter is not meant to be heard.
const QUIET: f32 = 0.002;

/// Sound that may contain speech.
pub struct Sound {
    thinner: Thinner,
    detector: Box<DenoiseState<'static>>,
    waiting: Vec<f32>,
    samples: Vec<f32>,
    /// Whether there is a voice, for every hundredth of a second.
    voice: Vec<bool>,
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            thinner: Thinner::default(),
            detector: DenoiseState::new(),
            waiting: vec![],
            samples: vec![],
            voice: vec![],
        }
    }
}

impl Sound {
    /// Adds sound of 48,000 samples per second.
    pub fn add(&mut self, sound: &[[f32; 2]]) {
        self.thinner.add(sound, &mut self.samples);
        self.waiting
            .extend(sound.iter().map(|[l, r]| (l + r) / 2.0));
        let mut out = [0.0; FRAME];
        let (frames, rest) = self.waiting.as_chunks::<FRAME>();
        for frame in frames {
            let power = frame.iter().map(|s| s * s).sum::<f32>() / FRAME as f32;
            // It expects the range of 16-bit samples.
            let loud = frame.map(|s| s * 32_768.0);
            let chance = self.detector.process_frame(&mut out, &loud);
            self.voice.push(chance > 0.6 && power.sqrt() > QUIET);
        }
        self.waiting = rest.to_vec();
    }

    pub(crate) fn speech(&self) -> Speech {
        let mut parts: Vec<Range<usize>> = vec![];
        for (n, _) in self.voice.iter().enumerate().filter(|(_, v)| **v) {
            let part = n.saturating_sub(MARGIN)..(n + 1 + MARGIN).min(self.voice.len());
            match parts.last_mut() {
                Some(last) if part.start <= last.end => last.end = part.end,
                _ => parts.push(part),
            }
        }
        let spoken = |p: &Range<usize>| self.voice[p.clone()].iter().filter(|v| **v).count();
        parts.retain(|p| spoken(p) >= LEAST);
        let mut samples = vec![];
        for part in &parts {
            let end = (part.end * SAMPLES).min(self.samples.len());
            samples.extend_from_slice(&self.samples[(part.start * SAMPLES).min(end)..end]);
        }
        Speech {
            samples,
            parts,
            voice: self.voice.clone(),
        }
    }
}

/// The parts with speech, one right after the other.
pub(crate) struct Speech {
    pub samples: Vec<f32>,
    parts: Vec<Range<usize>>,
    voice: Vec<bool>,
}

impl Speech {
    #[cfg(test)]
    pub fn of(spoken: &[Range<usize>], length: usize) -> Self {
        let mut sound = Sound {
            samples: vec![0.1; length * SAMPLES],
            voice: vec![false; length],
            ..Sound::default()
        };
        for part in spoken {
            sound.voice[part.clone()].fill(true);
        }
        sound.speech()
    }

    /// When a word was really said, and in which part. `from` and `to` are the
    /// first and last sound that were found, and `next` is where the next word
    /// starts. All are in hundredths of a second.
    pub fn place(&self, from: i64, to: i64, next: Option<i64>) -> Option<(usize, Range<usize>)> {
        let from = usize::try_from(from).ok()?;
        let to = usize::try_from(to).ok()?.max(from);
        let mut before = 0;
        for (n, part) in self.parts.iter().enumerate() {
            let after = before + part.len();
            if from < after {
                let real = |t: usize| (part.start + t.saturating_sub(before)).min(part.end);
                let next = next.and_then(|t| usize::try_from(t).ok());
                let limit = next
                    .filter(|t| (to..after).contains(t))
                    .map_or(part.end, real);
                let end = self.end_of_voice(real(to), limit);
                return Some((n, real(from)..end));
            }
            before = after;
        }
        None
    }

    /// Goes back from `at` for as long as there is a voice, as the first word is
    /// found a little late. `limit` is where the line before ended.
    pub fn start_of_voice(&self, at: usize, limit: usize) -> usize {
        let earliest = at.saturating_sub(LATE).max(limit).min(at);
        let silent = (earliest..at).rfind(|t| !self.voice[*t]);
        silent.map_or(earliest, |t| t + 1)
    }

    /// Goes on from `at` for as long as there is a voice, but not past `limit`.
    fn end_of_voice(&self, at: usize, limit: usize) -> usize {
        let mut end = at;
        let voice = self.voice[..limit].iter().enumerate().skip(at);
        for (t, is_voice) in voice {
            if *is_voice {
                end = t + 1;
            } else if t - end > BREATH {
                break;
            }
        }
        end
    }
}

pub(crate) fn time(frame: usize) -> Ticks {
    Ticks::from_units(frame as i64, FRAMES_PER_SECOND as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_those_of_the_whole_sound() {
        let mut voice = vec![false; 1_000];
        voice[200..300].fill(true);
        voice[330..400].fill(true);
        // Too short to be a word.
        voice[600..605].fill(true);
        voice[800..900].fill(true);
        let sound = Sound {
            samples: (0..1_000 * SAMPLES).map(|n| n as f32).collect(),
            voice,
            ..Sound::default()
        };
        let speech = sound.speech();
        assert_eq!(speech.parts, [175..425, 775..925]);
        assert_eq!(speech.samples.len(), 400 * SAMPLES);
        assert_eq!(speech.samples[250 * SAMPLES], (775 * SAMPLES) as f32);
        // The first part starts at 1.75 s, and the voice at 2 s.
        assert_eq!(speech.place(30, 40, Some(70)), Some((0, 205..245)));
        // The voice goes on until 3 s, whatever comes later.
        assert_eq!(speech.place(100, 100, Some(160)), Some((0, 275..300)));
        assert_eq!(speech.place(240, 240, Some(280)), Some((0, 415..415)));
        assert_eq!(speech.place(280, 300, None), Some((1, 805..900)));
        assert_eq!(speech.place(500, 600, None), None);
        assert_eq!(speech.place(-1, -1, None), None);
        assert_eq!(speech.start_of_voice(230, 0), 200);
        assert_eq!(speech.start_of_voice(230, 210), 210);
        assert_eq!(speech.start_of_voice(290, 0), 240);
        assert_eq!(speech.start_of_voice(190, 0), 190);
    }

    #[test]
    fn silence_is_no_speech() {
        let mut sound = Sound::default();
        sound.add(&vec![[0.0; 2]; 96_000]);
        let tone = |n: usize| (n as f32 * 0.05).sin() * 0.002;
        // A hum that nobody would hear.
        let tones: Vec<_> = (0..96_000).map(|n| [tone(n); 2]).collect();
        sound.add(&tones);
        assert!(sound.speech().samples.is_empty());
        assert_eq!(sound.voice.len(), 400);
    }
}
