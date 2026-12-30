//! The single clock used for every stream.

use std::ops::{Add, Sub};
use std::time::Duration;

/// A point in time, or a signed span, in 100 ns units on the QPC timeline.
///
/// WGC frame times, WASAPI capture positions and Media Foundation sample times
/// all use this unit, so no conversion happens until a file is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Ticks(pub i64);

impl Ticks {
    pub const ZERO: Self = Self(0);
    pub const PER_SECOND: i64 = 10_000_000;

    pub const fn from_secs(secs: i64) -> Self {
        Self(secs * Self::PER_SECOND)
    }

    pub const fn from_millis(ms: i64) -> Self {
        Self(ms * (Self::PER_SECOND / 1000))
    }

    /// Time of unit `n` in a stream running at `rate` units per second.
    pub fn from_units(n: i64, rate: u32) -> Self {
        Self(div_round(
            i128::from(n) * i128::from(Self::PER_SECOND),
            i128::from(rate),
        ))
    }

    /// Converts to `rate` units per second, rounding to nearest.
    ///
    /// Convert absolute times and subtract the results. Converting individual
    /// durations and summing them would accumulate rounding error.
    pub fn to_units(self, rate: u32) -> i64 {
        div_round(
            i128::from(self.0) * i128::from(rate),
            i128::from(Self::PER_SECOND),
        )
    }

    pub fn as_secs_f64(self) -> f64 {
        self.0 as f64 / Self::PER_SECOND as f64
    }
}

fn div_round(n: i128, d: i128) -> i64 {
    let q = (n + d / 2).div_euclid(d);
    q.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

impl Add for Ticks {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }
}

impl Sub for Ticks {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }
}

impl From<Duration> for Ticks {
    fn from(d: Duration) -> Self {
        Self(i64::try_from(d.as_nanos() / 100).unwrap_or(i64::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aac_frame_times_survive_a_round_trip_for_a_day() {
        // 1024 / 48000 s is not a whole number of ticks, so this would drift
        // if conversion were not done on absolute positions.
        for frame in (0..4_050_000_i64).step_by(997) {
            let pos = frame * 1024;
            assert_eq!(Ticks::from_units(pos, 48_000).to_units(48_000), pos);
        }
    }

    #[test]
    fn rounds_to_nearest_for_negative_times_too() {
        assert_eq!(Ticks(-1).to_units(90_000), 0);
        assert_eq!(Ticks::from_secs(-2).to_units(90_000), -180_000);
    }
}
