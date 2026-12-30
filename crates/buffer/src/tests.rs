use super::*;
use proptest::prelude::*;

const FRAME: i64 = Ticks::PER_SECOND / 60;
const NO_CAP: u64 = u64::MAX;

fn video(n: i64, gop: i64, len: usize) -> Packet {
    Packet {
        track: TrackId::Video,
        pts: Ticks(n * FRAME),
        duration: Ticks(FRAME),
        keyframe: n % gop == 0,
        data: vec![0; len].into(),
    }
}

fn audio(track: TrackId, n: i64) -> Packet {
    let pts = Ticks::from_units(n * 1024, 48_000);
    Packet {
        track,
        pts,
        duration: Ticks::from_units((n + 1) * 1024, 48_000) - pts,
        keyframe: true,
        data: vec![0; 100].into(),
    }
}

fn ring(secs: i64, max_bytes: u64) -> GopRing {
    GopRing::new(Limits {
        duration: Ticks::from_secs(secs),
        max_bytes,
    })
}

/// Feeds `secs` of 60 fps video with 1 s GOPs plus every audio track.
fn fill(r: &mut GopRing, secs: i64, frame_len: usize) {
    let mut a = 0;
    for n in 0..secs * 60 {
        r.push(video(n, 60, frame_len)).unwrap();
        while Ticks::from_units(a * 1024, 48_000) < Ticks((n + 1) * FRAME) {
            r.push(audio(TrackId::SystemAudio, a)).unwrap();
            r.push(audio(TrackId::Microphone, a)).unwrap();
            r.push(audio(TrackId::VoiceChat, a)).unwrap();
            a += 1;
        }
    }
}

fn check(r: &GopRing) {
    let held: u64 = r
        .gops
        .iter()
        .flat_map(|g| &g.frames)
        .chain(&r.system)
        .chain(&r.microphone)
        .chain(&r.voice)
        .map(|p| p.data.len() as u64)
        .sum();
    assert_eq!(held, r.bytes());
    for g in &r.gops {
        assert!(g.frames[0].keyframe);
        assert!(g.frames[1..].iter().all(|f| !f.keyframe));
    }
}

#[test]
fn keeps_the_requested_time_plus_at_most_one_gop() {
    let mut r = ring(10, NO_CAP);
    fill(&mut r, 35, 1000);
    check(&r);
    let d = r.duration();
    assert!(
        d >= Ticks::from_secs(10) - Ticks(60) && d <= Ticks::from_secs(11),
        "{d:?}"
    );
    assert!(!r.is_byte_limited());
}

#[test]
fn byte_limit_wins_and_is_reported() {
    let mut r = ring(60, 1_000_000);
    fill(&mut r, 60, 5_000); // About 300 kB per second.
    check(&r);
    assert!(r.bytes() <= 1_000_000);
    assert!(r.is_byte_limited());
    assert!(r.duration() >= Ticks::from_secs(2));
    r.set_limits(Limits {
        duration: Ticks::from_secs(1),
        max_bytes: NO_CAP,
    });
    assert!(!r.is_byte_limited());
}

#[test]
fn memory_is_bounded_without_keyframes() {
    let mut r = ring(60, 100_000);
    for n in 0..10_000 {
        let mut p = video(n, i64::MAX, 1_000);
        p.keyframe = n == 0;
        r.push(p).unwrap();
        assert!(r.bytes() <= 100_000);
    }
    // Nothing decodable is left, so there must be nothing to save.
    assert!(r.snapshot(Ticks(i64::MAX), None).is_none());
}

#[test]
fn snapshot_starts_on_idr_and_ends_at_the_hotkey() {
    let mut r = ring(30, NO_CAP);
    fill(&mut r, 20, 500);
    let until = Ticks::from_millis(17_345);
    let s = r.snapshot(until, None).unwrap();
    assert_eq!((s.start, s.end), (Ticks::ZERO, until));
    assert!(s.video.last().unwrap().pts < until);
    assert!(s.system.last().unwrap().pts < until);

    let s = r.snapshot(until, Some(Ticks::from_secs(5))).unwrap();
    assert!(s.video[0].keyframe);
    let len = s.end - s.start;
    assert!(
        len >= Ticks::from_secs(5) && len < Ticks::from_secs(6),
        "{len:?}"
    );
    for a in [&s.system, &s.microphone, &s.voice] {
        // One frame before the one that covers `start`, for decoder priming.
        assert!(a[1].pts <= s.start);
        assert!(s.start - a[0].pts <= AUDIO_PREROLL + a[0].duration);
    }
}

#[test]
fn audio_preroll_survives_eviction() {
    let mut r = ring(5, NO_CAP);
    fill(&mut r, 20, 500);
    let s = r.snapshot(Ticks::from_secs(20), None).unwrap();
    assert!(s.start > Ticks::ZERO);
    assert!(s.system[1].pts <= s.start && s.microphone[1].pts <= s.start);
}

#[test]
fn recent_longer_than_the_buffer_gives_everything() {
    let mut r = ring(5, NO_CAP);
    fill(&mut r, 3, 500);
    let s = r
        .snapshot(Ticks::from_secs(3), Some(Ticks::from_secs(600)))
        .unwrap();
    assert_eq!(s.start, Ticks::ZERO);
}

#[test]
fn snapshot_outlives_eviction_and_releases_memory_as_it_drops() {
    let mut r = ring(5, NO_CAP);
    fill(&mut r, 6, 1_000);
    let snap = r.snapshot(Ticks::from_secs(6), None).unwrap();
    let first = snap.video[0].clone();
    assert_eq!(r.resident_bytes(), r.bytes());

    r.clear();
    assert_eq!(r.bytes(), 0);
    let pinned = r.resident_bytes();
    assert!(pinned > 0);
    drop(snap);
    assert_eq!(r.resident_bytes(), first.data.len() as u64);
    drop(first);
    assert_eq!(r.resident_bytes(), 0);
}

#[test]
fn undecodable_and_out_of_order_packets_are_refused() {
    let mut r = ring(5, NO_CAP);
    r.push(video(1, 60, 10)).unwrap();
    assert_eq!(r.bytes(), 0);
    r.push(video(60, 60, 10)).unwrap();
    assert_eq!(
        r.push(video(60, 60, 10)).unwrap_err(),
        PushError::OutOfOrder
    );
    assert_eq!(
        r.push(video(59, 60, 10)).unwrap_err(),
        PushError::OutOfOrder
    );
    assert_eq!(r.bytes(), 10);
}

#[test]
fn audio_alone_does_not_accumulate() {
    let mut r = ring(60, NO_CAP);
    for n in 0..5_000 {
        r.push(audio(TrackId::Microphone, n)).unwrap();
    }
    assert!(r.microphone.len() < 100);
    check(&r);
}

proptest! {
    /// Irregular frame times, GOP lengths, sizes and limits.
    #[test]
    fn invariants_hold(
        frames in prop::collection::vec((1i64..5_000_000, any::<bool>(), 0usize..3_000), 1..400),
        secs in 1i64..20,
        cap in 5_000u64..200_000,
        recent in prop::option::of(1i64..30),
    ) {
        let mut r = ring(secs, cap);
        let mut now = 0;
        let mut a = 0;
        for (gap, keyframe, len) in frames {
            now += gap;
            r.push(Packet {
                track: TrackId::Video, pts: Ticks(now), duration: Ticks(gap), keyframe, data: vec![0; len].into(),
            }).unwrap();
            while Ticks::from_units(a * 1024, 48_000) < Ticks(now) {
                r.push(audio(TrackId::SystemAudio, a)).unwrap();
                a += 1;
            }
            check(&r);
            prop_assert!(r.gops.is_empty() || r.bytes() <= cap);
            prop_assert_eq!(r.bytes(), r.resident_bytes());
            if let Some(second) = r.gops.get(1) {
                prop_assert!(r.video_end().unwrap() - second.start() < Ticks::from_secs(secs));
            }
            if let Some(s) = r.snapshot(Ticks(now + 1), recent.map(Ticks::from_secs)) {
                prop_assert!(s.video[0].keyframe && s.video[0].pts == s.start);
                prop_assert_eq!(s.video.last().unwrap().pts, Ticks(now));
            }
        }
    }
}

#[test]
fn restarting_video_keeps_the_sound_around_it() {
    let mut r = ring(5, NO_CAP);
    fill(&mut r, 3, 500);
    r.clear_video();
    assert_eq!(r.received_until(TrackId::Video), None);
    let end = r.received_until(TrackId::SystemAudio).unwrap();
    assert!(end >= Ticks::from_millis(2_900));
    // Only what may still be needed is held.
    assert!(r.bytes() > 0 && r.bytes() < 500 * 200);

    r.push(Packet {
        track: TrackId::Video,
        pts: Ticks::from_millis(2_500),
        duration: Ticks::from_millis(16),
        keyframe: true,
        data: vec![0; 10].into(),
    })
    .unwrap();
    let s = r.snapshot(Ticks::from_secs(3), None).unwrap();
    assert!(s.system[0].pts <= s.start && s.start - s.system[0].pts < Ticks::from_millis(120));
}
