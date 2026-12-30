//! Decides which frames to encode when the screen updates faster than the
//! recording's frame rate.

use slipstream_core::Ticks;

#[derive(Debug)]
pub struct Pacer {
    interval: Ticks,
    due: Option<Ticks>,
    last_seen: Option<Ticks>,
    /// Average time between screen updates.
    refresh: Ticks,
}

impl Pacer {
    pub fn new(fps: u32) -> Self {
        let interval = Ticks(Ticks::PER_SECOND / i64::from(fps.max(1)));
        Self {
            interval,
            due: None,
            last_seen: None,
            // Assume a fast screen until measured, so the cap holds from the start.
            refresh: Ticks(interval.0 / 2),
        }
    }

    /// Notes the time of every image, including those that are not encoded.
    pub fn saw(&mut self, time: Ticks) {
        if let Some(last) = self.last_seen.replace(time) {
            let gap = time - last;
            // A long gap means nothing changed, not that the screen is slow.
            if gap.0 < self.interval.0 * 4 {
                self.refresh = self.refresh + Ticks((gap - self.refresh).0 / 16);
            }
        }
    }

    /// If the screen is no faster than the recording, there is nothing to cap,
    /// and every image is wanted however uneven its timing.
    fn is_capping(&self) -> bool {
        self.refresh.0 < self.interval.0 * 95 / 100
    }

    /// How early an image may be and still count as on time. Must be less than
    /// half a refresh, or it would be unclear which of two images is on time.
    fn tolerance(&self) -> Ticks {
        Ticks((self.interval.0 / 4).min(self.refresh.0 * 2 / 5))
    }

    /// The time from which the next frame may be encoded.
    pub fn is_due(&self, time: Ticks) -> bool {
        !self.is_capping() || self.due.is_none_or(|due| time >= due - self.tolerance())
    }

    /// Records that a frame shown at `time` was encoded.
    pub fn sent(&mut self, time: Ticks) {
        let next = match self.due {
            // Stay on a regular grid, so the average rate is right even if the
            // screen's rate is not a multiple of ours...
            Some(due) if time < due + self.interval => {
                // ...but follow a screen that is nearly in step. Otherwise a
                // "60 Hz" screen at 60.05 Hz would slip a frame now and then.
                let error = time - due;
                let in_step = error.0.abs() <= self.tolerance().0;
                due + self.interval + Ticks(if in_step { error.0 / 8 } else { 0 })
            }
            // After a pause, start again rather than catching up.
            _ => time + self.interval,
        };
        self.due = Some(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames kept per second over 20 s, and the shortest and longest gaps in
    /// milliseconds.
    fn simulate(screen_hz: f64, fps: u32, jitter_ms: f64) -> (f64, (f64, f64)) {
        let mut pacer = Pacer::new(fps);
        let (mut kept, mut last, mut gaps) = (0, None, (f64::MAX, 0.0_f64));
        let mut noise = 1u32;
        for n in 0..(screen_hz * 20.0) as u32 {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let jitter = (f64::from(noise >> 16) / 65_536.0 - 0.5) * 2.0 * jitter_ms;
            let ms = f64::from(n) * 1000.0 / screen_hz + jitter + 10.0;
            let time = Ticks((ms * 10_000.0) as i64);
            pacer.saw(time);
            if pacer.is_due(time) {
                pacer.sent(time);
                kept += 1;
                if let Some(last) = last.replace(ms) {
                    gaps = (gaps.0.min(ms - last), gaps.1.max(ms - last));
                }
            }
        }
        (f64::from(kept) / 20.0, gaps)
    }

    #[test]
    fn matching_rates_lose_nothing() {
        for (hz, jitter) in [
            (59.94, 1.0),
            (60.0, 1.0),
            (60.0, 3.0),
            (60.05, 1.0),
            (60.05, 3.0),
            (60.5, 1.0),
        ] {
            let (rate, _) = simulate(hz, 60, jitter);
            assert!(
                (rate - hz).abs() < 0.06,
                "{hz} Hz with {jitter} ms jitter gave {rate}"
            );
        }
    }

    #[test]
    fn faster_screens_are_capped() {
        for (hz, fps) in [
            (144.0, 60),
            (165.0, 60),
            (240.0, 60),
            (144.0, 90),
            (165.0, 120),
            (120.0, 30),
        ] {
            let (rate, (_, gap)) = simulate(hz, fps, 0.3);
            let fps = f64::from(fps);
            assert!(
                rate > fps * 0.98 && rate < fps * 1.04,
                "{hz} Hz to {fps} gave {rate}"
            );
            // Never worse than one screen refresh beyond the ideal gap.
            assert!(
                gap < 1000.0 / fps + 1000.0 / hz + 1.0,
                "{hz} Hz to {fps}: gap {gap} ms"
            );
        }
    }

    #[test]
    fn whole_fractions_of_the_screen_rate_are_perfectly_even() {
        for (hz, fps) in [
            (60.0, 30),
            (59.94, 30),
            (60.05, 30),
            (120.0, 60),
            (143.9, 72),
            (240.0, 60),
        ] {
            let (_, (shortest, longest)) = simulate(hz, fps, 0.5);
            let ideal = 1000.0 / f64::from(fps);
            assert!(
                shortest > ideal - 1.6 && longest < ideal + 1.6,
                "{hz} to {fps}: {shortest} to {longest} ms"
            );
        }
    }

    #[test]
    fn slower_screens_pass_through() {
        let (rate, _) = simulate(60.0, 120, 1.0);
        assert!((rate - 60.0).abs() < 0.1);
    }

    #[test]
    fn a_pause_does_not_cause_a_burst() {
        let mut p = Pacer::new(60);
        p.sent(Ticks::ZERO);
        let late = Ticks::from_secs(10);
        assert!(p.is_due(late));
        p.sent(late);
        assert!(!p.is_due(late + Ticks::from_millis(8)));
        assert!(p.is_due(late + Ticks::from_millis(16)));
    }
}
