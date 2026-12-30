use std::collections::VecDeque;
use std::path::Path;

use slipstream_core::Ticks;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Result;

use crate::reader::{Reader, open, tracks, with_bytes};
use crate::{Frame, MediaError, SAMPLE_RATE};

/// A decoder needs this much before the wanted place to get going.
const RUN_UP: Ticks = Ticks::from_millis(100);
/// Beyond this, in source frames, it is quicker to jump than to read on.
const JUMP: i64 = 48_000;
/// Timestamps may be uneven by this much, in frames, without meaning a gap.
const UNEVEN: i64 = 480;
/// Source frames used on each side when changing the sample rate.
const REACH: i64 = 12;

/// Reads any part of one sound track, as 48 kHz stereo.
pub struct SoundReader {
    reader: Reader,
    rate: u32,
    channels: usize,
    /// Decoded sound at the source's own rate, and the number of its first
    /// frame counted from the start of the file.
    decoded: VecDeque<Frame>,
    first: i64,
    at_end: bool,
}

impl SoundReader {
    /// `track` counts the file's sound tracks from 0.
    pub fn open(path: &Path, track: usize) -> std::result::Result<Self, MediaError> {
        let raw = open(path, None)?;
        let tracks = tracks(path, &raw, &MFMediaType_Audio);
        let track = tracks.get(track).ok_or(MediaError::Empty)?;
        let start = || -> Result<(Reader, u32, u32)> {
            // SAFETY: only sets constants on a new object.
            let format = unsafe {
                let format = MFCreateMediaType()?;
                format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                format.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
                format
            };
            let reader = Reader::new(raw.clone(), track, &format)?;
            let (rate, channels) = numbers(&reader)?;
            Ok((reader, rate, channels))
        };
        let (reader, rate, channels) = start().map_err(MediaError::Unsupported)?;
        Ok(Self {
            reader,
            rate: rate.max(1),
            channels: channels.max(1) as usize,
            decoded: VecDeque::new(),
            first: 0,
            at_end: false,
        })
    }

    /// Fills `out` with sound from frame `from` on, counted at 48 kHz from the
    /// start of the file. Where there is none, it is silent.
    pub fn read(&mut self, from: i64, out: &mut [Frame]) -> Result<()> {
        if self.rate == SAMPLE_RATE {
            self.load(from, from + out.len() as i64)?;
            for (n, frame) in (from..).zip(out) {
                *frame = self.get(n);
            }
            return Ok(());
        }
        let step = f64::from(self.rate) / f64::from(SAMPLE_RATE);
        let at = |n: i64| n as f64 * step;
        let end = from + out.len() as i64;
        self.load(at(from) as i64 - REACH, at(end) as i64 + REACH + 1)?;
        // Leaves out what the lower of the two rates cannot carry.
        let cutoff = (1.0 / step).min(1.0);
        for (n, frame) in (from..).zip(out) {
            *frame = self.between(at(n), cutoff);
        }
        Ok(())
    }

    fn get(&self, frame: i64) -> Frame {
        usize::try_from(frame - self.first)
            .ok()
            .and_then(|n| self.decoded.get(n))
            .copied()
            .unwrap_or_default()
    }

    /// The sound between two frames, by windowed sinc interpolation.
    fn between(&self, position: f64, cutoff: f64) -> Frame {
        let whole = position.floor();
        let (mut sum, mut total) = ([0.0f64; 2], 0.0);
        for n in 1 - REACH..=REACH {
            let distance = position - whole - n as f64;
            let x = std::f64::consts::PI * distance;
            let sinc = if x.abs() < 1e-9 {
                1.0
            } else {
                (x * cutoff).sin() / (x * cutoff)
            };
            let window = 0.5 + 0.5 * (x / (REACH as f64 + 0.5)).cos();
            let weight = sinc * window;
            let frame = self.get(whole as i64 + n);
            sum[0] += f64::from(frame[0]) * weight;
            sum[1] += f64::from(frame[1]) * weight;
            total += weight;
        }
        sum.map(|s| (s / total) as f32)
    }

    /// Makes sure that the source frames `from..to` are decoded.
    fn load(&mut self, from: i64, to: i64) -> Result<()> {
        let from = from.max(0);
        let end = |s: &Self| s.first + s.decoded.len() as i64;
        let is_empty = self.decoded.is_empty() && !self.at_end;
        if from < self.first || from > end(self) + JUMP || (is_empty && from > JUMP) {
            self.decoded.clear();
            self.at_end = false;
            let time = Ticks::from_units(from, self.rate) - RUN_UP;
            self.reader.seek(time)?;
            self.first = -1; // Set by the first timestamp.
        }
        while end(self) < to && !self.at_end {
            let Some((time, sample, has_changed)) = self.reader.next()? else {
                self.at_end = true;
                break;
            };
            if has_changed {
                let (rate, channels) = numbers(&self.reader)?;
                (self.rate, self.channels) = (rate.max(1), channels.max(1) as usize);
            }
            let channels = self.channels;
            let sound = with_bytes(&sample, |bytes| to_stereo(bytes, channels))?;
            let position = time.to_units(self.rate);
            if self.decoded.is_empty() {
                self.first = position;
            }
            let gap = position - end(self);
            if gap > UNEVEN {
                let silence = gap.min(10 * i64::from(self.rate)) as usize;
                self.decoded.extend(std::iter::repeat_n([0.0; 2], silence));
            }
            self.decoded.extend(sound);
            // Keep a little from before, for the next change of rate.
            let unneeded = (from - REACH - self.first).clamp(0, self.decoded.len() as i64);
            self.decoded.drain(..unneeded as usize);
            self.first += unneeded;
        }
        if self.first < 0 && self.decoded.is_empty() {
            self.first = from;
        }
        Ok(())
    }
}

/// Sample rate and number of channels.
fn numbers(reader: &Reader) -> Result<(u32, u32)> {
    let format = reader.format()?;
    // SAFETY: only reads values.
    unsafe {
        Ok((
            format.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?,
            format.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?,
        ))
    }
}

/// Mixes any number of channels down to two. Beyond stereo, the order is front
/// left and right, centre, bass, then the sides.
fn to_stereo(bytes: &[u8], channels: usize) -> Vec<Frame> {
    let samples: Vec<f32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .map(|s| if s.is_finite() { s } else { 0.0 })
        .collect();
    samples
        .chunks_exact(channels)
        .map(|c| match c {
            [one] => [*one, *one],
            [left, right] => [*left, *right],
            [left, right, rest @ ..] => {
                let centre = rest[0] * 0.707;
                let (mut l, mut r) = (left + centre, right + centre);
                for (n, side) in rest.iter().skip(2).enumerate() {
                    if n % 2 == 0 {
                        l += side * 0.707;
                    } else {
                        r += side * 0.707;
                    }
                }
                [l, r]
            }
            [] => [0.0; 2],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_mixed_down() {
        let bytes = |s: &[f32]| -> Vec<u8> { s.iter().flat_map(|v| v.to_le_bytes()).collect() };
        assert_eq!(to_stereo(&bytes(&[0.5, -0.5]), 1), [[0.5; 2], [-0.5; 2]]);
        assert_eq!(to_stereo(&bytes(&[0.1, 0.2]), 2), [[0.1, 0.2]]);
        let surround = to_stereo(&bytes(&[0.0, 0.0, 0.0, 9.0, 1.0, 0.0]), 6);
        assert_eq!(surround, [[0.707, 0.0]], "bass is left out");
        assert_eq!(to_stereo(&bytes(&[f32::NAN]), 1), [[0.0; 2]]);
    }
}
