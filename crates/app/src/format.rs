//! Numbers as people read them.

use std::time::Duration;

/// "42 s", "3 min" or "3 min 20 s".
pub fn length(seconds: u32) -> String {
    match (seconds / 60, seconds % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

/// "0:42", "3:20" or "1:03:20".
pub fn clock(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// With hundredths, as "3:20.45".
pub fn exact_clock(seconds: f64) -> String {
    let hundredths = (seconds.max(0.0) * 100.0).round() as u64;
    let whole = u32::try_from(hundredths / 100).unwrap_or(u32::MAX);
    format!("{}.{:02}", clock(whole), hundredths % 100)
}

pub fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1000.0)
    } else if mb >= 10.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

pub fn age(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    let count = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match minutes {
        0 => "Just now".into(),
        1..60 => count(minutes, "minute"),
        60..1440 => count(minutes / 60, "hour"),
        _ => count(minutes / 1440, "day"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_naturally() {
        assert_eq!(length(42), "42 s");
        assert_eq!(length(180), "3 min");
        assert_eq!(length(200), "3 min 20 s");
        assert_eq!(clock(42), "0:42");
        assert_eq!(clock(3_800), "1:03:20");
        assert_eq!(exact_clock(59.999), "1:00.00");
        assert_eq!(exact_clock(200.456), "3:20.46");
        assert_eq!(size(4_200_000), "4.2 MB");
        assert_eq!(size(148_000_000), "148 MB");
        assert_eq!(size(4_500_000_000), "4.5 GB");
        assert_eq!(age(Duration::from_secs(59)), "Just now");
        assert_eq!(age(Duration::from_secs(60)), "1 minute ago");
        assert_eq!(age(Duration::from_secs(7300)), "2 hours ago");
        assert_eq!(age(Duration::from_secs(172_800)), "2 days ago");
    }
}
