//! Makes the microphone nicer to listen to: without background noise, and
//! silent unless a key is held.

use std::collections::VecDeque;

use nnnoiseless::DenoiseState;
use slipstream_core::Ticks;

use crate::{CHANNELS, SAMPLE_RATE};

const BLOCK: usize = DenoiseState::FRAME_SIZE;
const STEREO: usize = CHANNELS as usize;
/// The key opens the microphone for this long before it is pressed, because
/// people start to speak while they press it.
const LEAD: Ticks = Ticks::from_millis(100);
/// And for this long after, as the last word is often still going on.
const TAIL: Ticks = Ticks::from_millis(250);
/// Frames for going from silent to loud, so it does not click.
const RAMP: f32 = SAMPLE_RATE as f32 / 200.0;

/// Removes what is not a voice, such as fans, hum and keys. It works on this
/// computer, with a small network that is part of the program.
///
/// Even hiss goes away between words, but not while nobody has spoken for long:
/// the network then takes it for a voice.
pub struct Cleaner {
    state: Box<DenoiseState<'static>>,
    waiting: Vec<f32>,
    /// What comes out belongs to the block before, so the first is dropped.
    has_started: bool,
}

impl Cleaner {
    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
            waiting: vec![],
            has_started: false,
        }
    }

    /// Replaces `sound` by what is ready. Less may come out than went in, but
    /// the first sample out is always the first that went in.
    pub fn run(&mut self, sound: &mut Vec<i16>) {
        let frames = sound.as_chunks::<STEREO>().0.iter();
        // A voice comes from one place.
        self.waiting
            .extend(frames.map(|f| f.iter().map(|s| f32::from(*s)).sum::<f32>() / STEREO as f32));
        sound.clear();
        let mut out = [0.0; BLOCK];
        let blocks = self.waiting.as_chunks::<BLOCK>().0;
        let used = blocks.len() * BLOCK;
        for block in blocks {
            self.state.process_frame(&mut out, block);
            if std::mem::replace(&mut self.has_started, true) {
                let samples = out.iter().map(|s| *s as i16);
                sound.extend(samples.flat_map(|s| [s; STEREO]));
            }
        }
        self.waiting.drain(..used);
    }
}

/// Lets sound through only around the times that a key is held.
pub struct Gate {
    /// The time of the next frame to come out.
    next: Ticks,
    /// Frames that came out since `start`.
    count: i64,
    start: Ticks,
    waiting: VecDeque<i16>,
    /// When the key was held, oldest first.
    held: VecDeque<(Ticks, Ticks)>,
    is_down: bool,
    volume: f32,
}

impl Gate {
    /// The first sample to go in is from `start`.
    pub fn new(start: Ticks) -> Self {
        Self {
            next: start,
            count: 0,
            start,
            waiting: VecDeque::new(),
            held: VecDeque::new(),
            is_down: false,
            volume: 0.0,
        }
    }

    /// Call often, with whether the key is down at the moment.
    pub fn note(&mut self, time: Ticks, is_down: bool) {
        if is_down {
            match self.held.back_mut() {
                Some(last) if self.is_down => last.1 = time,
                _ => self.held.push_back((time, time)),
            }
        }
        self.is_down = is_down;
    }

    /// Replaces `sound` by what can be decided on at `time`.
    pub fn run(&mut self, time: Ticks, sound: &mut Vec<i16>) {
        self.waiting.extend(sound.drain(..));
        while self.waiting.len() >= STEREO && self.next + LEAD <= time {
            while self.held.len() > 1 && self.held[0].1 + TAIL < self.next {
                self.held.pop_front();
            }
            let is_open = self
                .held
                .iter()
                .any(|(from, to)| (*from - LEAD..=*to + TAIL).contains(&self.next));
            let change = if is_open { 1.0 / RAMP } else { -1.0 / RAMP };
            self.volume = (self.volume + change).clamp(0.0, 1.0);
            let frame = self.waiting.drain(..STEREO);
            sound.extend(frame.map(|s| (f32::from(s) * self.volume) as i16));
            self.count += 1;
            self.next = self.start + Ticks::from_units(self.count, SAMPLE_RATE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stereo(samples: impl Iterator<Item = f64>) -> Vec<i16> {
        samples.flat_map(|s| [s as i16; 2]).collect()
    }

    fn loudness(sound: &[i16]) -> f64 {
        let sum: f64 = sound.iter().map(|s| f64::from(*s).powi(2)).sum();
        (sum / sound.len().max(1) as f64).sqrt()
    }

    /// The same every time, so the test is too.
    fn noise() -> impl Iterator<Item = f64> {
        let mut seed = 0x1234_5678u32;
        std::iter::repeat_with(move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (f64::from(seed) / f64::from(u32::MAX) - 0.5) * 2_000.0
        })
    }

    /// The low rumble of a fan.
    fn fan() -> impl Iterator<Item = f64> {
        noise().scan(0.0, |level, n| {
            *level += 0.05 * (n * 3.0 - *level);
            Some(*level)
        })
    }

    #[test]
    fn a_fan_goes_away() {
        let whole = stereo(fan().take(SAMPLE_RATE as usize * 3));
        let mut cleaner = Cleaner::new();
        let mut out = vec![];
        // In uneven pieces, as devices give them.
        for piece in whole.chunks(2 * 441) {
            let mut piece = piece.to_vec();
            cleaner.run(&mut piece);
            out.extend(piece);
        }
        let missing = whole.len() - out.len();
        assert!(missing <= 2 * 2 * BLOCK, "{missing}");
        let (before, after) = (loudness(&whole), loudness(&out[out.len() / 2..]));
        println!("{before:.0} became {after:.1}");
        assert!(after < before / 20.0);
    }

    /// `SLIPSTREAM_VOICE` is a file of 16-bit samples of a voice, at 48 kHz in
    /// one channel.
    #[test]
    #[ignore = "needs a recording of a voice"]
    fn a_voice_stays_where_it_is() {
        let file = std::fs::read(std::env::var_os("SLIPSTREAM_VOICE").unwrap()).unwrap();
        let samples = file.as_chunks::<2>().0.iter();
        let voice: Vec<f64> = samples.map(|b| i16::from_le_bytes(*b).into()).collect();
        let mixed = voice.iter().zip(noise()).map(|(v, n)| v + n * 0.6);
        let mut sound = stereo(mixed);
        let noisy: Vec<f64> = sound.iter().step_by(2).map(|s| f64::from(*s)).collect();
        let started = std::time::Instant::now();
        Cleaner::new().run(&mut sound);
        let took = started.elapsed().as_secs_f64();
        let clean: Vec<f64> = sound.iter().step_by(2).map(|s| f64::from(*s)).collect();

        // Like the voice itself, and most of all without any shift.
        let likeness = |sound: &[f64], shift: i64| {
            let from = 2_000usize;
            let count = clean.len() - 4_000;
            let a = &voice[from..from + count];
            let b = &sound[(from as i64 + shift) as usize..][..count];
            let dot = |x: &[f64], y: &[f64]| x.iter().zip(y).map(|(x, y)| x * y).sum::<f64>();
            dot(a, b) / (dot(a, a) * dot(b, b)).sqrt()
        };
        let best = (-1_000..=1_000)
            .step_by(8)
            .max_by(|a, b| likeness(&clean, *a).total_cmp(&likeness(&clean, *b)));
        let (before, after) = (likeness(&noisy, 0), likeness(&clean, 0));
        let seconds = voice.len() as f64 / f64::from(SAMPLE_RATE);
        println!("likeness {before:.3} to {after:.3}, best at {best:?} samples");
        println!("{seconds:.1} s took {took:.3} s");
        assert_eq!(best, Some(0));
        assert!(after > 0.9);
        assert!(took < seconds / 5.0);

        // Where nobody speaks, little of the noise is left.
        let quiet = |sound: &[f64]| {
            let blocks = voice[..clean.len()]
                .as_chunks::<960>()
                .0
                .iter()
                .enumerate()
                .skip(50);
            let silent = blocks.filter(|(_, v)| v.iter().all(|s| s.abs() < 3.0));
            let heard: Vec<f64> = silent
                .flat_map(|(n, _)| sound[n * 960..][..960].to_vec())
                .collect();
            assert!(heard.len() > 4_800);
            (heard.iter().map(|s| s * s).sum::<f64>() / heard.len() as f64).sqrt()
        };
        let (before, after) = (quiet(&noisy), quiet(&clean));
        println!("between words {before:.0} became {after:.1}");
        assert!(after < before / 5.0);
    }

    #[test]
    fn only_what_is_said_with_the_key_is_heard() {
        let start = Ticks(123_456_789);
        let ms = Ticks::from_millis;
        let mut gate = Gate::new(start);
        let mut out = vec![];
        for n in 0..200 {
            // The key is held from 500 to 800 ms.
            let time = start + ms(n * 10);
            gate.note(time, (50..=80).contains(&n));
            let mut sound = vec![1_000; 480 * 2];
            gate.run(time, &mut sound);
            out.extend(sound);
        }
        let at = |t: i64| out[(t * 48) as usize * 2];
        for (time, heard) in [
            (0, 0),
            (390, 0),
            (410, 1_000),
            (500, 1_000),
            (1_040, 1_000),
            (1_060, 0),
            (1_800, 0),
        ] {
            assert_eq!(at(time), heard, "at {time} ms");
        }
        // Everything older than the lead has come out, and nothing is lost.
        let waited = Ticks::from_units(gate.waiting.len() as i64 / 2, SAMPLE_RATE);
        assert!((waited - LEAD).0.abs() <= ms(11).0, "{waited:?}");
        assert_eq!(out.len() + gate.waiting.len(), 200 * 480 * 2);
    }
}
