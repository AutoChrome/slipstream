//! Records the real screen to disk and checks the files, which are deleted
//! afterwards. Plays nothing and shows nothing.
//!
//! `cargo test -p slipstream-engine --test recording -- --ignored`

use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::thread::sleep;
use std::time::Duration;

use slipstream_buffer::Limits;
use slipstream_core::Ticks;
use slipstream_core::config::{Audio, Resolution, Video};
use slipstream_engine::{Event, Replay, ReplaySettings, SavedClip, Source, State};
use slipstream_mp4::{read_facts, read_index};
use slipstream_win::now;

/// `tolerance` is how much shorter than the picture the sound may be.
fn check(clip: &SavedClip, fps: f64, tolerance: f64) {
    let log = Command::new("ffmpeg")
        .args(["-v", "warning", "-xerror", "-i"])
        .arg(&clip.path)
        .args([
            "-map",
            "0",
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "demux",
        ])
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    assert!(
        log.status.success() && log.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&log.stderr)
    );
    let streams = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,duration",
            "-of",
            "csv=p=0",
        ])
        .arg(&clip.path)
        .output()
        .unwrap();
    let streams = String::from_utf8(streams.stdout).unwrap();
    assert_eq!(streams.lines().count(), 3, "{streams}");
    for line in streams.lines() {
        let length: f64 = line.split(',').nth(1).unwrap().parse().unwrap();
        assert!(
            (length - clip.length.as_secs_f64()).abs() < tolerance,
            "{streams} {:?}",
            clip.length
        );
    }
    let index = read_index(&mut std::fs::File::open(&clip.path).unwrap())
        .unwrap()
        .unwrap();
    let facts = read_facts(&mut std::fs::File::open(&clip.path).unwrap()).unwrap();
    let known = facts.length.expect("a length").as_secs_f64();
    assert!((known - clip.length.as_secs_f64()).abs() < tolerance);
    let rate = index.samples.len() as f64 / clip.length.as_secs_f64();
    println!("{:.2} s, {rate:.1} fps", clip.length.as_secs_f64());
    assert!(rate <= fps + 1.0);
}

fn next(events: &Receiver<Event>) -> SavedClip {
    match events.recv_timeout(Duration::from_secs(5)) {
        Ok(Event::Recorded {
            clip: Some(clip),
            problem: None,
        }) => clip,
        other => panic!("{other:?}"),
    }
}

fn names(folder: &Path) -> usize {
    std::fs::read_dir(folder).unwrap().count()
}

#[test]
#[ignore = "records the screen and microphone for a few seconds, and needs ffmpeg"]
fn recordings_start_at_once_and_survive_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = ReplaySettings {
        source: Source::Screen(None),
        show_cursor: true,
        video: Video {
            resolution: Resolution::P720,
            fps: 60,
            bitrate_kbps: 6_000,
            ..Default::default()
        },
        audio: Audio::default(),
        // Shorter than the recording, which must not depend on it.
        limits: Limits {
            duration: Ticks::from_secs(2),
            max_bytes: 1 << 28,
        },
        directory: dir.path().into(),
    };
    let (sender, events) = channel();
    let replay = Replay::start(settings.clone(), move |event| {
        if event != Event::Changed {
            let _ = sender.send(event);
        }
    })
    .unwrap();
    sleep(Duration::from_secs(3));

    let pressed = now();
    replay.start_recording("test".into());
    sleep(Duration::from_secs(4));
    let status = replay.status().recording.unwrap();
    let early = pressed - status.start.unwrap();
    println!(
        "starts {:.0} ms before the request",
        early.as_secs_f64() * 1e3
    );
    assert!(early >= Ticks::ZERO && early < Ticks::from_millis(1_300));
    assert!(status.bytes > 10_000 && status.lost_seconds == 0);

    // A change of picture carries on in a second file.
    settings.video.fps = 30;
    replay.configure(settings);
    check(&next(&events), 60.0, 0.06);
    sleep(Duration::from_secs(3));
    replay.stop_recording(now());
    check(&next(&events), 30.0, 0.06);
    assert!(replay.status().recording.is_none());
    assert_eq!(replay.status().state, State::Recording);

    // While paused, a recording runs on its own, and then pauses again.
    replay.set_paused(true);
    sleep(Duration::from_millis(300));
    replay.start_recording("test".into());
    sleep(Duration::from_secs(3));
    replay.stop_recording(now());
    check(&next(&events), 30.0, 0.06);
    sleep(Duration::from_millis(300));
    assert_eq!(replay.status().state, State::Paused);

    // Quitting completes the file.
    replay.start_recording("test".into());
    sleep(Duration::from_secs(2));
    replay.stop();
    // The sound still being gathered at that moment is lost.
    check(&next(&events), 30.0, 0.15);
    assert_eq!(names(dir.path()), 4);
}
