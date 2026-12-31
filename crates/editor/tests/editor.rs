//! Exports and plays made-up projects, and checks the results with FFmpeg.
//! Shows nothing, and plays only silence.
//!
//! `cargo test -p slipstream-editor -- --ignored`

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use slipstream_core::Ticks;
use slipstream_core::config::Codec;
use slipstream_editor::{
    Export, ExportSettings, Mixer, Player, Size, Thumbnails, WAVE_RATE, copy_start, listen, probe,
    sound_names,
};
use slipstream_project::{ChromaKey, Look, Project, Text, Transition, TransitionKind};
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

/// One at a time, as in the program. The GPU only has so many encoders, and
/// refuses more than it has.
static EXPORTING: Mutex<()> = Mutex::new(());

fn export(project: &Project, settings: ExportSettings) -> PathBuf {
    let _turn = EXPORTING.lock().unwrap_or_else(PoisonError::into_inner);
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
    // Opening the GPU and the file takes longer on a busy PC.
    let opened = Instant::now();
    while is_white().is_none() {
        assert!(opened.elapsed() < Duration::from_secs(10), "no picture");
        std::thread::sleep(Duration::from_millis(20));
    }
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

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn thumbnails_try_again() {
    let dir = tempfile::tempdir().unwrap();
    let source = flashes(dir.path(), "source.mp4", 6);
    // Half a file, as while it is being copied.
    let copy = dir.path().join("copy.mp4");
    let whole = std::fs::read(&source).unwrap();
    std::fs::write(&copy, &whole[..whole.len() / 2]).unwrap();
    let thumbnails = Thumbnails::new(|| {}).unwrap();
    let wait = |what: &str, is_there: &dyn Fn() -> bool| {
        let started = Instant::now();
        while !is_there() {
            assert!(started.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let picture = || thumbnails.frame(&copy, millis(3_000), Size::Card);
    wait("failure", &|| {
        picture().is_none() && matches!(thumbnails.media(&copy), Some(Err(_)))
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(picture().is_none());
    // It may be being read at this moment, but must not stay in use.
    wait("free file", &|| std::fs::write(&copy, &whole).is_ok());
    wait("media", &|| matches!(thumbnails.media(&copy), Some(Ok(_))));
    wait("picture", &|| picture().is_some());
}

/// The colour at a place in the picture at one second, as red, green and blue.
fn colour_at(path: &Path, x: u32, y: u32) -> [i32; 3] {
    let tail = format!(
        "-ss 1 -frames:v 1 -vf scale=in_color_matrix=bt709:in_range=tv,format=rgb24,crop=8:8:{x}:{y},scale=1:1:flags=area -f rawvideo -"
    );
    let raw = run("ffmpeg", "-i", path, &tail.split(' ').collect::<Vec<_>>());
    [raw[0].into(), raw[1].into(), raw[2].into()]
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn the_video_shows_through_a_png() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("video.mp4");
    run(
        "ffmpeg",
        "-f lavfi -i color=0x2040C0:s=640x360:r=60:d=2 -vf scale=out_color_matrix=bt709:out_range=tv,format=yuv420p -colorspace bt709 -c:v libx264 -crf 8",
        &video,
        &[],
    );
    // As from any drawing program: clear, half clear and solid, a third each.
    let png = dir.path().join("own.png");
    run(
        "ffmpeg",
        "-f lavfi -i nullsrc=s=640x360,format=rgba,geq=r=250:g=30:b=20:a='if(lt(X\\,213)\\,0\\,if(lt(X\\,426)\\,128\\,255))' -frames:v 1",
        &png,
        &[],
    );
    let mut project = Project::new(640, 360, 60);
    project.add(probe(&video).unwrap(), 0, Ticks::ZERO);
    let _ = project.add_layer();
    let meme = project.add(probe(&png).unwrap(), 1, Ticks::ZERO);
    let near = |found: [i32; 3], wanted: [i32; 3]| {
        let is_near = found.iter().zip(wanted).all(|(a, b)| (a - b).abs() <= 8);
        assert!(is_near, "found {found:?}, wanted {wanted:?}");
    };
    let made = export(&project, settings(dir.path(), "covered"));
    near(colour_at(&made, 100, 180), [32, 64, 192]);
    near(colour_at(&made, 316, 180), [141, 47, 106]);
    near(colour_at(&made, 540, 180), [250, 30, 20]);

    // At half its size, there is only video around it.
    project.clip_mut(meme).unwrap().look.scale = 0.5;
    let made = export(&project, settings(dir.path(), "small"));
    near(colour_at(&made, 620, 180), [32, 64, 192]);
    near(colour_at(&made, 200, 180), [32, 64, 192]);
    near(colour_at(&made, 440, 180), [250, 30, 20]);
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn text_is_part_of_an_export() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("video.mp4");
    run(
        "ffmpeg",
        "-f lavfi -i color=0x2040C0:s=640x360:r=60:d=2 -vf scale=out_color_matrix=bt709:out_range=tv,format=yuv420p -colorspace bt709 -c:v libx264 -crf 8",
        &video,
        &[],
    );
    let mut project = Project::new(640, 360, 60);
    project.add(probe(&video).unwrap(), 0, Ticks::ZERO);
    let _ = project.add_layer();
    // A full block, so the middle of the picture is all letter.
    let text = Text {
        content: "\u{2588}\u{2588}".into(),
        font: "Consolas".into(),
        size: 0.4,
        colour: [250, 30, 20],
        ..Text::default()
    };
    project.add_text(text, 1, Ticks::ZERO);
    let made = export(&project, settings(dir.path(), "titled"));
    let near = |found: [i32; 3], wanted: [i32; 3]| {
        let is_near = found.iter().zip(wanted).all(|(a, b)| (a - b).abs() <= 8);
        assert!(is_near, "found {found:?}, wanted {wanted:?}");
    };
    near(colour_at(&made, 300, 180), [250, 30, 20]);
    near(colour_at(&made, 20, 20), [32, 64, 192]);
}

/// One second into each, as [`colour_at`] looks there.
#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn transitions_still_pictures_and_movement_are_exported() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let make = |name: &str, graph: &str| {
        let path = dir.path().join(name);
        let args = format!(
            "-f lavfi -i {graph} -vf scale=out_color_matrix=bt709:out_range=tv,format=yuv420p -colorspace bt709 -c:v libx264 -crf 8 -g 30"
        );
        run("ffmpeg", &args, &path, &[]);
        probe(&path).unwrap()
    };
    // Red for the first half second, and blue from then on.
    let red_blue = make(
        "a.mp4",
        "color=0xE02020:s=640x360:r=60:d=0.5[a];color=0x2040C0:s=640x360:r=60:d=2.5[b];[a][b]concat",
    );
    let green = make("b.mp4", "color=0x20C040:s=640x360:r=60:d=3");
    let near = |found: [i32; 3], wanted: [i32; 3]| {
        let is_near = found.iter().zip(wanted).all(|(a, b)| (a - b).abs() <= 10);
        assert!(is_near, "found {found:?}, wanted {wanted:?}");
    };
    let (red, blue, middle) = ([224, 32, 32], [32, 64, 192], [32, 128, 128]);

    // The second takes over from 0.5 to 1.5 s.
    let mut project = Project::new(640, 360, 60);
    let a = project.add(red_blue.clone(), 0, Ticks::ZERO);
    project.trim(a, slipstream_project::Edge::End, millis(500));
    let b = project.add(green, 0, millis(500));
    for (kind, name, left, right) in [
        (TransitionKind::Crossfade, "crossfade", middle, middle),
        (TransitionKind::Wipe, "wipe", [32, 192, 64], blue),
        (TransitionKind::Push, "push", blue, [32, 192, 64]),
        (TransitionKind::Black, "black", [0; 3], [0; 3]),
    ] {
        project.clip_mut(b).unwrap().enter = Some(Transition {
            kind,
            length: millis(1_000),
        });
        let made = export(&project, settings(dir.path(), name));
        near(colour_at(&made, 100, 180), left);
        near(colour_at(&made, 540, 180), right);
    }

    // Still red, long after the source has changed.
    let mut project = Project::new(640, 360, 60);
    let a = project.add(red_blue, 0, Ticks::ZERO);
    let normal = export(&project, settings(dir.path(), "normal"));
    near(colour_at(&normal, 320, 180), blue);
    project.freeze(a, millis(250), millis(2_000)).unwrap();
    let still = export(&project, settings(dir.path(), "still"));
    near(colour_at(&still, 320, 180), red);

    // From half its size to the whole, so three quarters after one second.
    let frame = Ticks::from_units(1, 60);
    let still = project.layers[0].clips[1].id;
    let clip = project.clip_mut(still).unwrap();
    let half = Look {
        scale: 0.5,
        ..Look::default()
    };
    clip.add_step(millis(250), frame);
    clip.set_look(millis(250), half, frame);
    clip.set_look(millis(1_742), Look::default(), frame);
    let moving = export(&project, settings(dir.path(), "moving"));
    near(colour_at(&moving, 100, 180), red);
    near(colour_at(&moving, 50, 180), [0; 3]);
}

#[test]
#[ignore = "needs ffmpeg"]
fn one_sound_is_listened_to() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("two.mp4");
    run(
        "ffmpeg",
        "-f lavfi -i color=black:s=320x240:r=30:d=3 -f lavfi -i sine=f=300:d=3 -f lavfi -i anullsrc=d=3 -map 0 -map 1 -map 2 -metadata:s:a:0 handler_name=System -metadata:s:a:1 handler_name=Microphone -pix_fmt yuv420p -c:v libx264 -c:a aac",
        &path,
        &[],
    );
    let media = {
        let _runtime = MediaRuntime::new().unwrap();
        probe(&path).unwrap()
    };
    let mut project = Project::new(640, 360, 30);
    let id = project.add(media, 0, millis(1_000));
    assert_eq!(sound_names(&project), ["System", "Microphone"]);
    // How loud it is in the video does not matter for this.
    project.clip_mut(id).unwrap().sounds[0].volume = 0.1;
    let loudest = |project: &Project, only: &[&str]| {
        let (mut most, mut frames, mut end) = (0.0f32, 0, 0.0);
        let only: Vec<_> = only.iter().map(|&n| n.to_owned()).collect();
        listen(project, &only, |piece, done| {
            most = piece.iter().flatten().fold(most, |m, s| m.max(s.abs()));
            frames += piece.len();
            end = done;
            ControlFlow::Continue(())
        })
        .unwrap();
        assert!((192_000..=196_800).contains(&frames), "{frames}");
        assert_eq!(end, 1.0);
        most
    };
    assert!(loudest(&project, &[]) > 0.1);
    assert!(loudest(&project, &["System", "Microphone"]) > 0.1);
    assert!(loudest(&project, &["Microphone"]) < 0.001);
    let stopped = listen(&project, &[], |_, _| ControlFlow::Break(()));
    assert!(stopped.is_err());
    project.clip_mut(id).unwrap().sounds[0].muted = true;
    assert_eq!(sound_names(&project), ["Microphone"]);
}

#[test]
#[ignore = "needs ffmpeg"]
fn sound_passes_from_one_clip_to_the_next() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steady.wav");
    run(
        "ffmpeg",
        "-f lavfi -i aevalsrc=0.4|0.4:s=48000:d=6 -c:a pcm_s16le",
        &path,
        &[],
    );
    let mut project = Project::new(640, 360, 60);
    let a = project.add(probe(&path).unwrap(), 0, Ticks::ZERO);
    let b = project.split(a, millis(2_000)).unwrap();
    let layer = project.layer_of(b).unwrap();
    project.clip_mut(b).unwrap().sounds[0].volume = 0.5;
    let level = |project: &Project, time: i64| {
        let mut out = [[0.0; 2]; 480];
        Mixer::new(true).mix(project, millis(time).to_units(48_000), &mut out);
        out[240][0]
    };
    let near = |a: f32, b: f32| assert!((a - b).abs() < 0.01, "found {a}, wanted {b}");
    near(level(&project, 2_500), 0.2);
    project.clip_mut(b).unwrap().enter = Some(Transition {
        kind: TransitionKind::Crossfade,
        length: millis(1_000),
    });
    assert_eq!(project.layers[layer].tail(0), millis(1_000));
    near(level(&project, 1_900), 0.4);
    near(level(&project, 2_495), 0.3);
    near(level(&project, 2_995), 0.2);
    near(level(&project, 3_500), 0.2);
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn a_sound_track_has_its_own_volume() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let video = flashes(dir.path(), "source.mp4", 2);
    let effect = dir.path().join("effect.m4a");
    run(
        "ffmpeg",
        "-f lavfi -i sine=f=440:d=1:r=48000,volume=4 -c:a aac",
        &effect,
        &[],
    );
    let loudness = |volume: f32, muted: bool| {
        let mut project = Project::new(640, 360, 60);
        project.add(probe(&video).unwrap(), 0, Ticks::ZERO);
        assert!(project.add_audio_track());
        let track = project.layers.iter().position(|l| l.is_audio).unwrap();
        project.add(probe(&effect).unwrap(), track, Ticks::ZERO);
        project.layers[track].volume = volume;
        project.layers[track].muted = muted;
        let made = export(&project, settings(dir.path(), "sound"));
        let raw = "-vn -t 0.8 -f f32le -ac 1 -ar 48000 -";
        let raw = run("ffmpeg", "-i", &made, &raw.split(' ').collect::<Vec<_>>());
        let samples = raw.as_chunks().0.iter().map(|b| f32::from_le_bytes(*b));
        (samples.clone().map(|s| s * s).sum::<f32>() / samples.count() as f32).sqrt()
    };
    let (full, half, none) = (
        loudness(1.0, false),
        loudness(0.5, false),
        loudness(1.0, true),
    );
    assert!(full > 0.1, "{full}");
    assert!((half / full - 0.5).abs() < 0.03, "{half} of {full}");
    assert!(none < 0.001, "{none}");
}

#[test]
#[ignore = "needs a GPU"]
fn memes_are_shown_soon() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let memes = crates.join("library/assets/memes");
    let groups = std::fs::read_dir(memes).unwrap();
    let files = groups.flat_map(|g| std::fs::read_dir(g.unwrap().path()).unwrap());
    let files: Vec<PathBuf> = files.map(|f| f.unwrap().path()).collect();
    assert!(files.len() >= 20);
    let thumbnails = Thumbnails::new(|| {}).unwrap();
    let started = Instant::now();
    for file in &files {
        let wait = || assert!(started.elapsed() < Duration::from_secs(50), "{file:?}");
        let media = loop {
            match thumbnails.media(file) {
                Some(media) => break media.unwrap(),
                None => wait(),
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let known = started.elapsed();
        let middle = Ticks(media.natural_length().0 * 2 / 5);
        let image = loop {
            match thumbnails.frame(file, middle, Size::Item) {
                Some(image) => break image,
                None => wait(),
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        // Something to see, with something see-through around it.
        let alphas = || image.pixels.chunks(4).map(|p| p[3]);
        assert!(
            alphas().any(|a| a > 50) && alphas().any(|a| a < 50),
            "{file:?}"
        );
        println!(
            "{:.0?} {:.0?} {:?}",
            known,
            started.elapsed(),
            file.file_name().unwrap()
        );
    }
}
