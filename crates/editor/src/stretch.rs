//! Changes the speed of sound without changing its pitch.
//!
//! The sound is cut into short pieces that overlap. When sped up, they are
//! taken further apart than they are laid down, and closer when slowed. Each
//! piece is shifted slightly to where its waves line up with the last one, so
//! the joins cannot be heard. (This is known as WSOLA.)

use slipstream_media::Frame;

/// Frames laid down from each piece: 10 ms.
const PIECE: usize = 480;
/// Frames over which two pieces are blended.
const BLEND: usize = 480;
/// How far a piece may be shifted either way.
const SHIFT: usize = 360;
/// Every so many frames are compared, which is accurate enough.
const SPARSE: usize = 4;

#[derive(Debug, Default)]
pub(crate) struct Stretcher {
    /// Where the sound that would follow the last piece is, in the source.
    natural: Option<i64>,
    /// Finished sound not handed out yet.
    ready: Vec<Frame>,
    taken: usize,
    position: f64,
}

impl Stretcher {
    /// Starts at frame `position` of the source.
    pub fn new(position: f64) -> Self {
        Self {
            position,
            ..Default::default()
        }
    }

    /// The place in the source that will be heard next.
    pub fn position(&self, speed: f64) -> f64 {
        self.position - (self.ready.len() - self.taken) as f64 * speed
    }

    /// Fills `out`. `read` fetches sound from any frame of the source.
    pub fn fill<E>(
        &mut self,
        speed: f64,
        out: &mut [Frame],
        mut read: impl FnMut(i64, &mut [Frame]) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut filled = 0;
        while filled < out.len() {
            if self.taken == self.ready.len() {
                self.make_piece(speed, &mut read)?;
            }
            let count = (self.ready.len() - self.taken).min(out.len() - filled);
            out[filled..filled + count]
                .copy_from_slice(&self.ready[self.taken..self.taken + count]);
            self.taken += count;
            filled += count;
        }
        Ok(())
    }

    fn make_piece<E>(
        &mut self,
        speed: f64,
        read: &mut impl FnMut(i64, &mut [Frame]) -> Result<(), E>,
    ) -> Result<(), E> {
        let wanted = self.position.round() as i64;
        self.ready.resize(PIECE, [0.0; 2]);
        self.taken = 0;
        let Some(natural) = self.natural else {
            read(wanted, &mut self.ready)?;
            self.natural = Some(wanted + PIECE as i64);
            self.position += PIECE as f64 * speed;
            return Ok(());
        };

        let mut last = [[0.0; 2]; BLEND];
        read(natural, &mut last)?;
        let mut around = [[0.0; 2]; PIECE + 2 * SHIFT];
        let first = wanted - SHIFT as i64;
        read(first, &mut around)?;
        let shift = best_match(&last, &around);
        let new = &around[shift..shift + PIECE];
        for (n, out) in self.ready.iter_mut().enumerate() {
            let part = ((n as f32 + 0.5) / BLEND as f32).min(1.0);
            for side in 0..2 {
                out[side] = last[n][side] * (1.0 - part) + new[n][side] * part;
            }
        }
        self.natural = Some(first + (shift + PIECE) as i64);
        self.position += PIECE as f64 * speed;
        Ok(())
    }
}

/// The offset at which `around` is most like `wanted`.
fn best_match(wanted: &[Frame; BLEND], around: &[Frame]) -> usize {
    let mono = |f: &Frame| f[0] + f[1];
    let wanted: Vec<f32> = wanted.iter().step_by(SPARSE).map(mono).collect();
    let around: Vec<f32> = around.iter().map(mono).collect();
    let score = |offset: usize| {
        let (mut product, mut energy) = (0.0f32, 1e-6f32);
        for (a, b) in wanted.iter().zip(around[offset..].iter().step_by(SPARSE)) {
            product += a * b;
            energy += b * b;
        }
        product / energy.sqrt()
    };
    // Roughly first, then exactly. The middle is preferred if all are alike.
    let search = |candidates: &mut dyn Iterator<Item = usize>, start: usize| {
        let mut best = (score(start), start);
        for offset in candidates {
            let s = score(offset);
            if s > best.0 + 1e-6 {
                best = (s, offset);
            }
        }
        best.1
    };
    let rough = search(&mut (0..=2 * SHIFT).step_by(8), SHIFT);
    let near = rough.saturating_sub(7)..=(rough + 7).min(2 * SHIFT);
    search(&mut near.into_iter(), rough)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    fn tone(from: i64, out: &mut [Frame]) -> Result<(), Infallible> {
        for (n, f) in (from..).zip(out) {
            *f = [(n as f32 * 440.0 / 48_000.0 * std::f32::consts::TAU).sin() * 0.5; 2];
        }
        Ok(())
    }

    #[test]
    fn pitch_and_loudness_stay_the_same() {
        for speed in [0.25, 0.5, 0.8, 1.3, 2.0, 4.0] {
            let mut stretcher = Stretcher::new(1000.0);
            let mut out = vec![[0.0; 2]; 48_000];
            for part in out.chunks_mut(777) {
                stretcher.fill(speed, part, tone).unwrap();
            }
            let rises = out.windows(2).filter(|w| w[0][0] < 0.0 && w[1][0] >= 0.0);
            let pitch = rises.count() as i32;
            assert!((pitch - 440).abs() <= 2, "{speed}: {pitch} Hz");
            let power = out.iter().map(|f| f[0] * f[0]).sum::<f32>() / out.len() as f32;
            assert!((power - 0.125).abs() < 0.004, "{speed}: {power}");
            // A click would show as a jump between neighbours.
            let steepest = out.windows(2).map(|w| (w[1][0] - w[0][0]).abs());
            assert!(steepest.fold(0.0, f32::max) < 0.035, "{speed}");
            let expected = 1000.0 + 48_000.0 * speed;
            assert!((stretcher.position(speed) - expected).abs() < 2.0);
        }
    }
}
