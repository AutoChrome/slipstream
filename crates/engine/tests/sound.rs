//! Records the real screen, speakers and microphone for a few seconds, without
//! playing anything, and checks the clip. Its files are deleted afterwards.
//!
//! `cargo test -p slipstream-engine --test sound -- --ignored`

use std::path::Path;
use std::process::Command;
use std::sync::mpsc::channel;
use std::time::Duration;

use slipstream_buffer::Limits;
use slipstream_core::Ticks;
use slipstream_core::config::{Audio, Resolution, Video};
use slipstream_engine::{Event, Replay, ReplaySettings, SavedClip, Source, State};
use slipstream_win::now;

fn ffprobe(file: &Path, stream: &str, show: &str) -> String {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            stream,
            "-show_entries",
            show,
        ])
        .args(["-of", "csv=p=0"])
        .arg(file)
        .output()
        .unwrap();
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[ignore = "records the screen and microphone for a few seconds, and needs ffmpeg"]
fn clips_have_sound_for_their_whole_length() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = ReplaySettings {
        source: Source::Screen(None),
        show_cursor: true,
        video: Video {
            resolution: Resolution::P720,
            fps: 30,
            bitrate_kbps: 4_000,
            ..Default::default()
        },
        audio: Audio::default(),
        limits: Limits {
            duration: Ticks::from_secs(30),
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
    let save = |name: &str| -> SavedClip {
        let pressed = now();
        replay.save(pressed, None, name.into());
        let Ok(Event::Saved(clip)) = events.recv_timeout(Duration::from_secs(5)) else {
            panic!("the clip was not saved");
        };
        println!(
            "{name}: saved {:.0} ms after asking",
            (now() - pressed).as_secs_f64() * 1e3
        );
        clip
    };
    let check = |clip: &SavedClip, tracks: usize| {
        let names = ffprobe(&clip.path, "a", "stream_tags=handler_name");
        assert_eq!(names.lines().count(), tracks, "{names}");
        for n in 0..tracks {
            let stream = format!("a:{n}");
            let length: f64 = ffprobe(&clip.path, &stream, "stream=duration")
                .trim()
                .parse()
                .unwrap();
            // The packets, which begin before the clip and end after it.
            let times: Vec<f64> = ffprobe(&clip.path, &stream, "packet=pts_time")
                .lines()
                .map(|l| l.trim_end_matches(',').parse().unwrap())
                .collect();
            let widest = times.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
            println!(
                "  track {n}: {length:.3} s of {:.3} s, packets {:.3} to {:.3}, widest step {widest:.4}",
                clip.length.as_secs_f64(),
                times[0],
                times[times.len() - 1]
            );
            assert!(times[0] <= 0.0, "sound starts late");
            assert!(
                times[times.len() - 1] + 0.022 >= clip.length.as_secs_f64(),
                "sound ends early"
            );
            assert!(widest < 0.0215, "there is a gap");
        }
        let decoded = Command::new("ffmpeg")
            .args(["-v", "error", "-xerror", "-i"])
            .arg(&clip.path)
            .args(["-map", "0:a", "-f", "null", "-"])
            .output()
            .unwrap();
        assert!(decoded.status.success() && decoded.stderr.is_empty());
    };

    std::thread::sleep(Duration::from_secs(5));
    println!("problems: {:?}", replay.status().audio_problems);
    check(&save("both"), 2);

    // A new frame rate restarts the video, and the sound must carry on.
    settings.video.fps = 60;
    replay.configure(settings.clone());
    std::thread::sleep(Duration::from_secs(3));
    check(&save("after a restart"), 2);

    // Without the microphone, its track leaves the buffer once it is too old.
    settings.audio.microphone = false;
    settings.video.fps = 30;
    replay.configure(settings.clone());
    std::thread::sleep(Duration::from_secs(3));
    check(&save("system only"), 1);

    // Calls have a track even while nobody is in one.
    settings.audio.voice_app = Some("No such app".into());
    settings.video.fps = 60;
    replay.configure(settings);
    std::thread::sleep(Duration::from_secs(3));
    check(&save("with calls"), 2);
    assert!(replay.status().audio_problems.is_empty());
    assert_eq!(replay.status().state, State::Recording);
    replay.stop();
}
