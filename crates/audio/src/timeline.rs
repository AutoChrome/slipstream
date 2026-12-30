//! Turns chunks of sound, each stamped with the time it was heard, into one
//! unbroken stream in which position alone gives the time.
//!
//! This is what keeps sound in step with the picture. A sound card's clock runs
//! slightly fast or slow, Windows sends nothing at all while nothing plays, and
//! devices come and go.

use slipstream_core::Ticks;

use crate::SAMPLE_RATE;

const CHANNELS: usize = crate::CHANNELS as usize;
/// Beyond this (40 ms), sound was lost or repeated, so the stream is patched.
const JUMP: i64 = SAMPLE_RATE as i64 / 25;
/// Beyond this (1 ms), the stream is gently steered back.
const DRIFT: f64 = SAMPLE_RATE as f64 / 1000.0;
/// Chunks over which the error is averaged, as single timestamps are uneven.
const SMOOTHING: f64 = 32.0;
/// Changing the length of fewer frames than this could be audible.
const SHORTEST_ADJUSTED: usize = 200;

/// All counts are of frames, meaning one sample for each channel.
#[derive(Debug)]
pub struct Timeline {
    start: Ticks,
    written: i64,
    error: f64,
    /// So whatever comes next can begin exactly where it should.
    ends_silent: bool,
}

impl Timeline {
    /// `start` is the time of the stream's first frame.
    pub fn new(start: Ticks) -> Self {
        Self {
            start,
            written: 0,
            error: 0.0,
            ends_silent: true,
        }
    }

    /// The time at which the stream currently ends.
    pub fn end(&self) -> Ticks {
        self.start + Ticks::from_units(self.written, SAMPLE_RATE)
    }

    /// Counts samples that were added elsewhere.
    pub(crate) fn advance(&mut self, samples: usize) {
        self.written += (samples / CHANNELS) as i64;
    }

    /// Adds sound first heard at `time`. Appends to `out`.
    pub fn push(&mut self, time: Ticks, mut samples: &[i16], out: &mut Vec<i16>) {
        let ahead = (time - self.start).to_units(SAMPLE_RATE) - self.written;
        // Steering is for sound that is already playing. It takes seconds, and
        // dulls the highest notes a little.
        let jump = if self.ends_silent { 0 } else { JUMP };
        if ahead > jump {
            self.silence(ahead, out);
        } else if ahead < -jump {
            let repeated = usize::try_from(-ahead).unwrap_or(0) * CHANNELS;
            samples = samples.get(repeated..).unwrap_or(&[]);
            self.error = 0.0;
        } else {
            self.error += (ahead as f64 - self.error) / SMOOTHING;
        }

        let frames = samples.len() / CHANNELS;
        self.ends_silent &= frames == 0;
        if self.error.abs() > DRIFT && frames >= SHORTEST_ADJUSTED {
            // One frame in several hundred is a change of pitch far too small
            // to hear, and corrects any real sound card many times over.
            let change = self.error.signum();
            let new_frames = (frames as i64 + change as i64) as usize;
            stretch(samples, new_frames, out);
            self.written += new_frames as i64;
            self.error -= change;
        } else {
            out.extend_from_slice(&samples[..frames * CHANNELS]);
            self.written += frames as i64;
        }
    }

    /// Adds silence until the stream reaches `time`, if it has not yet.
    pub fn fill_until(&mut self, time: Ticks, out: &mut Vec<i16>) {
        let missing = (time - self.start).to_units(SAMPLE_RATE) - self.written;
        if missing > 0 {
            self.silence(missing, out);
        }
    }

    fn silence(&mut self, frames: i64, out: &mut Vec<i16>) {
        out.resize(out.len() + frames as usize * CHANNELS, 0);
        self.written += frames;
        self.error = 0.0;
        self.ends_silent = true;
    }
}

/// Resamples to `new_frames`, by drawing straight lines between samples.
fn stretch(samples: &[i16], new_frames: usize, out: &mut Vec<i16>) {
    let last = samples.len() / CHANNELS - 1;
    let step = last as f64 / (new_frames - 1) as f64;
    for n in 0..new_frames {
        let at = n as f64 * step;
        let (index, part) = ((at as usize).min(last), at.fract());
        for channel in 0..CHANNELS {
            let a = f64::from(samples[index * CHANNELS + channel]);
            let b = f64::from(samples[(index + 1).min(last) * CHANNELS + channel]);
            out.push((a + (b - a) * part).round() as i16);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const START: Ticks = Ticks::from_secs(100);

    fn sound(frames: usize) -> Vec<i16> {
        vec![1000; frames * CHANNELS]
    }

    fn at(frame: i64) -> Ticks {
        START + Ticks::from_units(frame, SAMPLE_RATE)
    }

    #[test]
    fn steady_sound_passes_through_unchanged() {
        let mut line = Timeline::new(START);
        let mut out = vec![];
        let chunk: Vec<i16> = (0..960).collect();
        for n in 0..500 {
            line.push(at(n * 480), &chunk, &mut out);
        }
        assert_eq!(out, chunk.repeat(500));
    }

    #[test]
    fn a_pause_becomes_silence_of_the_right_length() {
        let mut line = Timeline::new(START);
        let mut out = vec![];
        line.push(at(0), &sound(480), &mut out);
        line.fill_until(at(20_000), &mut out);
        line.push(at(30_000), &sound(480), &mut out);
        assert_eq!(out.len(), 30_480 * CHANNELS);
        assert!(out[960..60_000].iter().all(|s| *s == 0));
        assert!(out[60_000..].iter().all(|s| *s == 1000));
    }

    #[test]
    fn sound_that_was_already_covered_is_dropped() {
        let mut line = Timeline::new(START);
        let mut out = vec![];
        line.fill_until(at(10_000), &mut out);
        line.push(at(5_000), &sound(480), &mut out);
        assert_eq!(out.len(), 10_000 * CHANNELS);
        line.push(at(7_900), &sound(4_800), &mut out);
        assert_eq!(out.len(), 12_700 * CHANNELS);
    }

    #[test]
    fn sound_starts_exactly_in_place() {
        for late in [-300, 300] {
            let mut line = Timeline::new(START);
            let mut out = vec![];
            for n in 0..50 {
                line.push(at(late + n * 480), &sound(480), &mut out);
            }
            assert_eq!(line.end(), at(late + 50 * 480));
            let silent = out.iter().filter(|s| **s == 0).count();
            assert_eq!(silent as i64, late.max(0) * CHANNELS as i64);
        }
    }

    /// Half an hour on a sound card with a bad clock and uneven timestamps.
    #[test]
    fn drift_never_builds_up() {
        for parts_per_million in [-300.0, -40.0, 0.0, 40.0, 300.0] {
            let mut line = Timeline::new(START);
            let mut out = vec![];
            let chunk = sound(480);
            let real = 0.01 * (1.0 + parts_per_million / 1e6);
            for n in 0..180_000 {
                let jitter = f64::from(n * 7919 % 1000) / 1e6 - 0.0005;
                let heard = f64::from(n) * real;
                let time = START + Ticks(((heard + jitter) * 1e7) as i64);
                line.push(time, &chunk, &mut out);
                out.clear();
                let error = (line.end() - START).as_secs_f64() - (heard + real);
                assert!(
                    error.abs() < 0.002,
                    "{parts_per_million} ppm: {error} s out at {n}"
                );
            }
        }
    }

    proptest! {
        /// Whatever a device claims, the stream's length must match its times.
        #[test]
        fn length_always_matches_the_clock(
            chunks in prop::collection::vec((-5_000i64..50_000, 0usize..2_000, any::<bool>()), 0..60)
        ) {
            let mut line = Timeline::new(START);
            let mut out = vec![];
            for (time, frames, fill) in chunks {
                if fill {
                    line.fill_until(at(time), &mut out);
                } else {
                    line.push(at(time), &sound(frames), &mut out);
                }
                prop_assert_eq!(out.len() % CHANNELS, 0);
                prop_assert_eq!(line.end(), at((out.len() / CHANNELS) as i64));
            }
        }
    }
}
