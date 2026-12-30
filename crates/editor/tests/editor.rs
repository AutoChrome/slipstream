//! Exports and plays made-up projects, and checks the results with FFmpeg.
//! Shows nothing, and plays only silence.
//!
//! `cargo test -p slipstream-editor -- --ignored`

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use slipstream_core::Ticks;
use slipstream_core::config::Codec;
use slipstream_editor::{
    Export, ExportSettings, Mixer, Player, Size, Thumbnails, WAVE_RATE, copy_start, probe,
};
use slipstream_project::{ChromaKey, Look, Project};
use slipstream_win::MediaRuntime;

fn run(program: &str, args: &str, file: &Path, more: &[&str]) -> Vec<u8> {
    let mut command = Command::new(program);
    command.args(["-v", "error"]).args(args.split_whitespace());
    let output = command.arg(file).args(more).output().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success() && errors.is_empty(), "{errors}");
    output.stdout
}

/// Black, with a white flash and a beep during the last tenth of every second.
fn flashes(dir: &Path, name: &str, seconds: u32) -> PathBuf {
    let path = dir.join(name);
    run(
        "ffmpeg",
        &format!(
            "-f lavfi -i color=black:s=640x360:r=60:d={seconds},geq=lum='if(gte(mod(T\\,1)\\,0.8999),235,16)':cb=128:cr=128 -f lavfi -i aevalsrc=0.5*sin(2*PI*1000*t)*gte(mod(t\\,1)\\,0.9):s=48000:d={seconds} -pix_fmt yuv420p -c:v libx264 -g 60 -bf 0 -c:a aac -b:a 192k -shortest"
        ),
        &path,
        &[],
    );
    path
}

/// When each flash and each beep starts, in seconds.
fn starts(path: &Path) -> (Vec<f64>, Vec<f64>) {
    let times = run(
        "ffprobe",
        "-select_streams v -show_entries frame=pts_time -of csv=p=0",
        path,
        &[],
    );
    let times: Vec<f64> = String::from_utf8(times)
        .unwrap()
        .lines()
        .map(|l| l.trim_end_matches(',').parse().unwrap())
        .collect();
    let small = "-vf scale=1:1 -fps_mode passthrough -f rawvideo -pix_fmt gray -";
    let small: Vec<&str> = small.split_whitespace().collect();
    let images = run("ffmpeg", "-i", path, &small);
    assert_eq!(images.len(), times.len());
    let flashes = (0..images.len())
        .filter(|n| images[*n] > 128 && (*n == 0 || images[n - 1] <= 128))
        .map(|n| times[n])
        .collect();

    let raw = "-vn -f f32le -ac 1 -ar 48000 -".split_whitespace();
    let sound = run("ffmpeg", "-i", path, &raw.collect::<Vec<_>>());
    let sound: Vec<f32> = sound
        .as_chunks()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let mut beeps = vec![];
    let mut quiet = 4_800;
    for (n, s) in sound.iter().enumerate() {
        if s.abs() < 0.08 {
            quiet += 1;
            continue;
        }
        if quiet > 1_000 {
            beeps.push(n as f64 / 48_000.0);
        }
        quiet = 0;
    }
    (flashes, beeps)
}

fn settings(dir: &Path, name: &str) -> ExportSettings {
    ExportSettings {
        dir: dir.into(),
        name: name.into(),
        codec: Codec::H264,
        width: 640,
        height: 360,
        fps: 60,
        bitrate_kbps: 6_000,
        copy_video: false,
    }
}

fn export(project: &Project, settings: ExportSettings) -> PathBuf {
    let started = Instant::now();
    let name = settings.name.clone();
    let export = Export::start(Arc::new(project.clone()), settings, || {}).unwrap();
    let path = loop {
        if let Some(result) = export.progress().result {
            break result.unwrap();
        }
        assert!(started.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(10));
    };
    let length = project.length().as_secs_f64();
    println!(
        "{name}: {length:.2} s exported in {:.2?}",
        started.elapsed()
    );
    let shown = run(
        "ffprobe",
        "-show_entries format=duration -of csv=p=0",
        &path,
        &[],
    );
    let shown: f64 = String::from_utf8(shown).unwrap().trim().parse().unwrap();
    println!("  length {shown:.3}");
    path
}

fn check(found: &[f64], wanted: &[f64], allowed: f64) {
    let is_right = found.len() == wanted.len()
        && found
            .iter()
            .zip(wanted)
            .all(|(a, b)| (a - b).abs() <= allowed);
    assert!(is_right, "found {found:.3?}, wanted {wanted:.3?}");
}

fn millis(ms: i64) -> Ticks {
    Ticks::from_millis(ms)
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn cuts_and_speeds_stay_in_sync() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let media = probe(&flashes(dir.path(), "source.mp4", 6)).unwrap();
    let mut project = Project::new(640, 360, 60);
    // Flashes in the source are at 0.9, 1.9, ... 5.9.
    let all = project.add(media.clone(), 0, Ticks::ZERO);

    let path = export(&project, settings(dir.path(), "plain"));
    let (flashes, beeps) = starts(&path);
    let wanted = [0.9, 1.9, 2.9, 3.9, 4.9, 5.9];
    check(&flashes, &wanted, 0.001);
    check(&beeps, &wanted, 0.003);

    // Take out 1.5 to 3.2, then play the rest from 5.0 at half and double speed.
    let second = project.split(all, millis(1_500)).unwrap();
    let third = project.split(second, millis(3_200)).unwrap();
    project.remove_and_close(second);
    let fourth = project.split(third, millis(3_300)).unwrap();
    assert_eq!(project.length(), millis(4_300));
    project.set_speed(fourth, 0.5);
    let path = export(&project, settings(dir.path(), "edited"));
    let (flashes, beeps) = starts(&path);
    // Third starts at 1.5 showing 3.2; fourth at 3.3 showing 5.0, slowed.
    let wanted = [0.9, 2.2, 3.2, 5.1];
    check(&flashes, &wanted, 0.0171);
    check(&beeps, &wanted, 0.03);

    let mut project = Project::new(640, 360, 60);
    let clip = project.add(media, 0, Ticks::ZERO);
    project.set_speed(clip, 2.0);
    let mut hevc = settings(dir.path(), "fast");
    hevc.codec = Codec::Hevc;
    let (flashes, beeps) = starts(&export(&project, hevc));
    let wanted = [0.45, 0.95, 1.45, 1.95, 2.45, 2.95];
    check(&flashes, &wanted, 0.0171);
    check(&beeps, &wanted, 0.03);
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn copying_keeps_the_picture_untouched() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let source = flashes(dir.path(), "source.mp4", 6);
    let mut project = Project::new(640, 360, 60);
    let clip = project.add(probe(&source).unwrap(), 0, Ticks::ZERO);
    let kept = project.split(clip, millis(2_400)).unwrap();
    project.remove_and_close(clip);
    let rest = project.split(kept, millis(2_200)).unwrap();
    project.remove(rest);
    // Keyframes are a second apart, so it starts at 2.0 rather than 2.4.
    assert_eq!(copy_start(&project), Some(millis(2_000)));
    let mut wanted = settings(dir.path(), "copy");
    wanted.copy_video = true;
    let path = export(&project, wanted);
    let (flashes, beeps) = starts(&path);
    check(&flashes, &[0.9, 1.9], 0.001);
    check(&beeps, &[0.9, 1.9], 0.003);

    let hash = |path: &Path, range: &str| {
        let more = format!("-map 0:v {range} -f framehash -hash md5 -");
        let more: Vec<&str> = more.split_whitespace().collect();
        let text = String::from_utf8(run("ffmpeg", "-i", path, &more)).unwrap();
        let lines = text.lines().filter(|l| !l.starts_with('#'));
        lines
            .map(|l| l.rsplit(',').next().unwrap().trim().to_owned())
            .collect::<Vec<_>>()
    };
    let (copied, original) = (hash(&path, ""), hash(&source, ""));
    assert_eq!(copied, original[120..120 + copied.len()]);

    let changed = project.clip_mut(kept).unwrap();
    changed.look.brightness = 0.1;
    assert_eq!(copy_start(&project), None);
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn layers_with_a_green_screen_are_exported() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let make = |name: &str, picture: &str| {
        let path = dir.path().join(name);
        let tail = "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p -colorspace bt709 -c:v libx264 -crf 8";
        run(
            "ffmpeg",
            &format!("-f lavfi -i {picture} -vf {tail}"),
            &path,
            &[],
        );
        probe(&path).unwrap()
    };
    let blue = make("blue.mp4", "color=0x2040C0:s=1280x720:r=30:d=2");
    let green = make(
        "green.mp4",
        "color=0x00C800:s=640x360:r=30:d=1,drawbox=x=220:y=80:w=200:h=200:color=0xE03020:t=fill",
    );
    let mut project = Project::new(1280, 720, 30);
    project.add(blue, 0, Ticks::ZERO);
    assert!(project.add_layer());
    let layer = 1;
    let front = project.add(green, layer, millis(500));
    let clip = project.clip_mut(front).unwrap();
    clip.key = Some(ChromaKey {
        colour: [0, 200, 0],
        ..Default::default()
    });
    clip.look = Look {
        x: 0.5,
        scale: 0.5,
        ..Default::default()
    };
    let mut wanted = settings(dir.path(), "layers");
    (wanted.width, wanted.height, wanted.fps) = (1920, 1080, 30);
    let path = export(&project, wanted);
    let pixels = |time: &str| {
        let more = format!("-ss {time} -frames:v 1 -f rawvideo -pix_fmt rgb24 -");
        run(
            "ffmpeg",
            "-i",
            &path,
            &more.split_whitespace().collect::<Vec<_>>(),
        )
    };
    let near = |image: &[u8], x: usize, y: usize, wanted: [u8; 3]| {
        let at = (y * 1920 + x) * 3;
        let found = &image[at..at + 3];
        let is_near = found.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 9);
        assert!(is_near, "at {x},{y}: found {found:?}, wanted {wanted:?}");
    };
    let image = pixels("1");
    assert_eq!(image.len(), 1920 * 1080 * 3);
    near(&image, 1440, 540, [224, 48, 32]);
    near(&image, 1020, 300, [32, 64, 192]);
    near(&image, 300, 540, [32, 64, 192]);
    // Before and after the upper clip.
    near(&pixels("0.2"), 1440, 540, [32, 64, 192]);
    near(&pixels("1.7"), 1440, 540, [32, 64, 192]);
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn a_cancelled_or_failed_export_leaves_nothing() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let source = flashes(dir.path(), "source.mp4", 20);
    let mut project = Project::new(640, 360, 60);
    project.add(probe(&source).unwrap(), 0, Ticks::ZERO);
    let project = Arc::new(project);
    let wait = |export: &Export| loop {
        let progress = export.progress();
        if progress.result.is_some() {
            return progress;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let export = Export::start(project.clone(), settings(out.path(), "a"), || {}).unwrap();
    while export.progress().done < 0.05 {
        std::thread::sleep(Duration::from_millis(5));
    }
    export.cancel();
    assert!(wait(&export).is_cancelled);
    drop(export);

    std::fs::remove_file(source).unwrap();
    let export = Export::start(project, settings(out.path(), "a"), || {}).unwrap();
    let progress = wait(&export);
    assert!(!progress.is_cancelled && progress.result.unwrap().is_err());
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);
}

#[test]
#[ignore = "needs ffmpeg"]
fn volumes_mutes_and_fades_are_mixed() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.wav");
    run(
        "ffmpeg",
        "-f lavfi -i aevalsrc=0.4|0.4:s=48000:d=4",
        &path,
        &[],
    );
    let media = probe(&path).unwrap();
    let mut project = Project::new(640, 360, 60);
    let a = project.add(media.clone(), 0, Ticks::ZERO);
    assert!(project.add_layer());
    let layer = 1;
    let b = project.add(media, layer, millis(1_000));
    project.clip_mut(a).unwrap().sounds[0].volume = 0.5;
    project.clip_mut(b).unwrap().fade_in = millis(1_000);
    let level = |project: &Project, time: i64| {
        let mut out = [[0.0; 2]; 480];
        Mixer::new(true).mix(project, millis(time).to_units(48_000), &mut out);
        out[240][0]
    };
    let near = |a: f32, b: f32| assert!((a - b).abs() < 0.01, "found {a}, wanted {b}");
    near(level(&project, 500), 0.2);
    near(level(&project, 1_495), 0.2 + 0.2);
    near(level(&project, 2_500), 0.6);
    near(level(&project, 4_500), 0.4);
    near(level(&project, 5_500), 0.0);
    project.layers[0].muted = true;
    near(level(&project, 2_500), 0.4);
    project.clip_mut(b).unwrap().sounds[0].muted = true;
    near(level(&project, 2_500), 0.0);
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn playback_keeps_time() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let source = flashes(dir.path(), "source.mp4", 6);
    let mut project = Project::new(640, 360, 60);
    project.add(probe(&source).unwrap(), 0, Ticks::ZERO);
    let images = Arc::new(AtomicUsize::new(0));
    let counter = images.clone();
    let player = Player::new(Arc::new(project), true, move || {
        counter.fetch_add(1, Relaxed);
    })
    .unwrap();
    player.set_size(640, 360);
    let is_white = || {
        let image = player.status().image;
        image.map(|i| i.pixels[i.pixels.len() / 2] > 128)
    };
    let settle = |time: i64| {
        player.seek(millis(time));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(player.status().time, millis(time));
        is_white()
    };
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(settle(850), Some(false));
    assert_eq!(settle(950), Some(true));
    assert_eq!(settle(3_100), Some(false));

    // The first time, the sound device has to be opened.
    let started = Instant::now();
    player.play();
    while player.status().time == millis(3_100) {
        std::thread::sleep(Duration::from_millis(1));
    }
    println!("first start after {:.0?}", started.elapsed());
    player.pause();
    std::thread::sleep(Duration::from_millis(100));

    let before = images.load(Relaxed);
    let from = player.status().time;
    player.play();
    let started = Instant::now();
    let mut last = Ticks::ZERO;
    let (mut worst, mut wrong, mut looks) = (0.0f64, 0, 0);
    while started.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(7));
        let status = player.status();
        assert!(status.time >= last - millis(3), "time ran backwards");
        last = status.time;
        let expected = started.elapsed().as_secs_f64();
        worst = worst.max((expected - (status.time - from).as_secs_f64()).abs());
        // Away from the edges of a flash, the image must fit the time.
        let phase = status.time.as_secs_f64().fract();
        if (0.1..0.85).contains(&phase) || (0.95..0.98).contains(&phase) {
            looks += 1;
            wrong += usize::from(is_white() != Some(phase > 0.9));
        }
    }
    player.pause();
    let shown = images.load(Relaxed) - before;
    println!("{shown} images in 2 s, clock off by at most {worst:.3} s, {wrong} of {looks} wrong");
    assert!(shown > 110 && worst < 0.08 && wrong <= 1);
    assert_eq!(player.status().problem, None);

    player.seek(millis(5_800));
    player.play();
    std::thread::sleep(Duration::from_millis(700));
    let status = player.status();
    assert!(!status.is_playing && status.time == millis(6_000));
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn thumbnails_and_waveforms_arrive() {
    let dir = tempfile::tempdir().unwrap();
    let source = flashes(dir.path(), "source.mp4", 6);
    let thumbnails = Thumbnails::new(|| {}).unwrap();
    let started = Instant::now();
    let mut found = None;
    while started.elapsed() < Duration::from_secs(10) {
        let image = thumbnails.frame(&source, millis(3_000), Size::Card);
        let media = thumbnails.media(&source);
        let wave = thumbnails.wave(&source, 0);
        if let (Some(image), Some(Ok(media)), false) = (image, media, wave.is_empty()) {
            found = Some((image, media, wave));
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("ready after {:.2?}", started.elapsed());
    let (image, media, wave) = found.unwrap();
    assert_eq!((image.width, image.height), (480, 270));
    assert_eq!(media.picture.unwrap().width, 640);
    assert!(wave.len().abs_diff(6 * WAVE_RATE as usize) < 4);
    for (n, level) in wave.iter().enumerate().take(295) {
        let phase = n as u32 % WAVE_RATE;
        match phase {
            2..=43 => assert!(*level < 10, "{n}: {level}"),
            46..=48 => assert!(*level > 110, "{n}: {level}"),
            _ => {}
        }
    }
}
