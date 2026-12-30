use std::sync::OnceLock;

use slipstream_core::Ticks;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// The current time on the QPC timeline, which is also the timeline of
/// captured frames and audio.
pub fn now() -> Ticks {
    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    let frequency = *FREQUENCY.get_or_init(|| {
        let mut f = 0;
        // SAFETY: `f` is writable. This cannot fail on supported Windows versions.
        let _ = unsafe { QueryPerformanceFrequency(&mut f) };
        f.max(1)
    });
    let mut count = 0;
    // SAFETY: as above.
    let _ = unsafe { QueryPerformanceCounter(&mut count) };
    Ticks((i128::from(count) * i128::from(Ticks::PER_SECOND) / i128::from(frequency)) as i64)
}
