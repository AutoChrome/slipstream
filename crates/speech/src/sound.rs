//! Makes sound fit for the model: one channel of 16,000 samples per second.

use std::f32::consts::PI;

const STEP: usize = 3;
const LENGTH: usize = 63;

/// Goes from 48,000 to 16,000 samples per second, piece by piece.
pub struct Thinner {
    filter: [f32; LENGTH],
    /// What the next piece still needs, starting with silence.
    rest: Vec<f32>,
}

impl Default for Thinner {
    fn default() -> Self {
        // A low-pass at 7 kHz. Higher tones would come out as others.
        let middle = (LENGTH / 2) as f32;
        let edge = 7_000.0 / 48_000.0;
        let mut filter: [f32; LENGTH] = std::array::from_fn(|n| {
            let x = n as f32 - middle;
            let wave = if x == 0.0 {
                2.0 * edge
            } else {
                (2.0 * PI * edge * x).sin() / (PI * x)
            };
            let window = 0.54 + 0.46 * (PI * x / middle).cos();
            wave * window
        });
        let sum: f32 = filter.iter().sum();
        filter.iter_mut().for_each(|f| *f /= sum);
        Self {
            filter,
            rest: vec![0.0; LENGTH / 2],
        }
    }
}

impl Thinner {
    pub fn add(&mut self, sound: &[[f32; 2]], out: &mut Vec<f32>) {
        self.rest.extend(sound.iter().map(|[l, r]| (l + r) / 2.0));
        let mut at = 0;
        while let Some(part) = self.rest.get(at..at + LENGTH) {
            out.push(part.iter().zip(&self.filter).map(|(s, f)| s * f).sum());
            at += STEP;
        }
        self.rest.drain(..at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The strength of a tone after it was thinned out.
    fn strength(frequency: f32) -> f32 {
        let tone = |n: usize| (2.0 * PI * frequency * n as f32 / 48_000.0).sin();
        let sound: Vec<_> = (0..48_000).map(|n| [tone(n); 2]).collect();
        let (mut whole, mut pieces) = (vec![], vec![]);
        Thinner::default().add(&sound, &mut whole);
        let mut thinner = Thinner::default();
        for piece in sound.chunks(1_001) {
            thinner.add(piece, &mut pieces);
        }
        assert_eq!(whole, pieces);
        assert!((15_980..=16_000).contains(&whole.len()));
        let power: f32 = whole[100..15_900].iter().map(|s| s * s).sum();
        (2.0 * power / 15_800.0).sqrt()
    }

    #[test]
    fn speech_stays_and_higher_tones_go() {
        for frequency in [100.0, 1_000.0, 5_000.0] {
            assert!((strength(frequency) - 1.0).abs() < 0.02);
        }
        for frequency in [9_000.0, 15_000.0, 20_000.0] {
            assert!(strength(frequency) < 0.01);
        }
    }
}
