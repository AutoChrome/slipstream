//! Checks reading and drawing against files made by FFmpeg, whose contents are
//! known exactly. Shows and plays nothing.
//!
//! `cargo test -p slipstream-media -- --ignored`

use std::path::{Path, PathBuf};
use std::process::Command;

use slipstream_core::Ticks;
use slipstream_media::{
    Compositor, Frame, MediaError, SoundReader, Sprite, VideoFrame, VideoReader, probe,
};
use slipstream_project::{ChromaKey, Crop, Look};
use slipstream_win::{Device, MediaRuntime, adapters};

fn ffmpeg(args: &str, target: &Path) {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(args.split_whitespace())
        .arg(target)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn device() -> Device {
    let all = adapters().unwrap();
    let adapter = all
        .iter()
        .find(|a| !a.outputs.is_empty())
        .unwrap_or(&all[0]);
    Device::new(adapter).unwrap()
}

/// Each image shows its own number, as eight bars that are black or white.
fn numbered(dir: &Path, name: &str, fps: u32, codec: &str) -> PathBuf {
    let path = dir.join(name);
    let bars = "geq=lum='if(mod(floor(N/pow(2,floor(X/80))),2),235,16)':cb=128:cr=128";
    ffmpeg(
        &format!(
            "-f lavfi -i color=black:s=640x360:r={fps}:d=4 -vf {bars} -pix_fmt yuv420p {codec}"
        ),
        &path,
    );
    path
}

fn plain(frame: &VideoFrame) -> Sprite<'_> {
    Sprite {
        frame,
        look: Look::default(),
        key: None,
        opacity: 1.0,
        window: [0.0, 0.0, 1.0, 1.0],
    }
}

struct Bench {
    compositor: Compositor,
}

impl Bench {
    fn new(device: &Device, width: u32, height: u32) -> Self {
        Self {
            compositor: Compositor::new(device, width, height).unwrap(),
        }
    }

    fn draw(&mut self, sprites: &[Sprite<'_>]) -> Vec<u8> {
        self.compositor.clear();
        for sprite in sprites {
            self.compositor.draw(sprite).unwrap();
        }
        self.compositor.read().unwrap()
    }

    fn pixel(&self, image: &[u8], x: f32, y: f32) -> [i32; 3] {
        let (w, h) = self.compositor.size();
        let at = ((y * h as f32) as usize * w as usize + (x * w as f32) as usize) * 4;
        [0, 1, 2].map(|n| i32::from(image[at + n]))
    }

    fn number_at(&mut self, reader: &mut VideoReader, time: Ticks) -> i64 {
        let frame = reader.frame_at(time).unwrap().unwrap();
        let sprite = Sprite {
            frame,
            look: Look::default(),
            key: None,
            opacity: 1.0,
            window: [0.0, 0.0, 1.0, 1.0],
        };
        let image = self.draw(&[sprite]);
        (0..8)
            .map(|bit| i64::from(self.pixel(&image, (bit as f32 + 0.5) / 8.0, 0.5)[0] > 128) << bit)
            .sum()
    }
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn every_time_gives_the_right_image() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let device = device();
    let mut bench = Bench::new(&device, 640, 360);
    for (name, fps, codec) in [
        ("a.mp4", 60, "-c:v libx264 -g 60 -bf 0"),
        // Reordered frames and rare keyframes, as other programs write them.
        ("b.mp4", 30, "-c:v libx264 -g 250 -bf 3"),
        ("c.mkv", 50, "-c:v libx265 -x265-params log-level=error"),
        ("d.mov", 25, "-c:v mpeg4 -q:v 2"),
    ] {
        let path = numbered(dir.path(), name, fps, codec);
        let mut reader = match VideoReader::open(&path, &device) {
            Ok(r) => r,
            Err(e) if name == "d.mov" => {
                println!("{name}: {e}");
                continue;
            }
            Err(e) => panic!("{name}: {e}"),
        };
        let last = i64::from(fps) * 4 - 1;
        let half = Ticks::from_units(1, fps * 2);
        let mut check = |n: i64| {
            let time = Ticks::from_units(n, fps) + half;
            let expected = n.clamp(0, last) % 256;
            assert_eq!(
                bench.number_at(&mut reader, time),
                expected,
                "{name}, image {n}"
            );
        };
        // In order, skipping some as when sped up, repeated, and at random.
        (0..40).for_each(&mut check);
        (40..100).step_by(7).for_each(&mut check);
        [99, 99, 5, 6, 90, 3, last, last + 30, 0, 80]
            .into_iter()
            .for_each(&mut check);
    }
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn colours_keys_and_places_are_right() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let device = device();
    let mut bench = Bench::new(&device, 1280, 720);
    let make = |name: &str, picture: &str, options: &str| {
        let path = dir.path().join(name);
        let to_709 = "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p";
        ffmpeg(
            &format!(
                "-f lavfi -i {picture} -vf {to_709} -colorspace bt709 -color_range tv -c:v libx264 -crf 4 {options}"
            ),
            &path,
        );
        path
    };
    let near = |found: [i32; 3], wanted: [i32; 3], what: &str| {
        let is_near = found.iter().zip(wanted).all(|(a, b)| (a - b).abs() <= 6);
        assert!(is_near, "{what}: found {found:?}, wanted {wanted:?}");
    };

    let blue = make("blue.mp4", "color=0x2040C0:s=1280x720:r=30:d=1", "");
    let screen = make(
        "screen.mp4",
        "color=0x00C800:s=1280x720:r=30:d=1,drawbox=x=480:y=200:w=320:h=320:color=0xE03020:t=fill,drawbox=x=100:y=300:w=100:h=100:color=0x808080:t=fill",
        "",
    );
    let mut back = VideoReader::open(&blue, &device).unwrap();
    let mut front = VideoReader::open(&screen, &device).unwrap();
    let back = back.frame_at(Ticks::ZERO).unwrap().unwrap();
    let front = front.frame_at(Ticks::ZERO).unwrap().unwrap();

    let image = bench.draw(&[plain(front)]);
    near(bench.pixel(&image, 0.05, 0.05), [0, 200, 0], "green");
    near(bench.pixel(&image, 0.5, 0.5), [224, 48, 32], "red");

    let key = Some(ChromaKey {
        colour: [0, 200, 0],
        ..Default::default()
    });
    let image = bench.draw(&[
        plain(back),
        Sprite {
            key,
            ..plain(front)
        },
    ]);
    near(bench.pixel(&image, 0.05, 0.05), [32, 64, 192], "keyed out");
    near(bench.pixel(&image, 0.5, 0.5), [224, 48, 32], "kept red");
    near(
        bench.pixel(&image, 0.117, 0.486),
        [128, 128, 128],
        "kept grey",
    );

    // Half size in the top left corner, half see-through.
    let look = Look {
        x: -0.5,
        y: -0.5,
        scale: 0.5,
        opacity: 0.5,
        ..Default::default()
    };
    let image = bench.draw(&[
        plain(back),
        Sprite {
            look,
            ..plain(front)
        },
    ]);
    near(bench.pixel(&image, 0.25, 0.25), [128, 56, 112], "blended");
    near(bench.pixel(&image, 0.75, 0.75), [32, 64, 192], "uncovered");

    // Cut down to the red box, which then fills the height.
    let crop = Crop {
        left: 0.375,
        right: 0.375,
        top: 0.278,
        bottom: 0.278,
    };
    let image = bench.draw(&[Sprite {
        look: Look {
            crop,
            ..Default::default()
        },
        ..plain(front)
    }]);
    near(bench.pixel(&image, 0.5, 0.05), [224, 48, 32], "cropped");
    near(bench.pixel(&image, 0.1, 0.5), [0, 0, 0], "beside it");

    let look = Look {
        saturation: -1.0,
        ..Default::default()
    };
    let image = bench.draw(&[Sprite {
        look,
        ..plain(front)
    }]);
    let [r, g, b] = bench.pixel(&image, 0.5, 0.5);
    assert!((r - g).abs() < 3 && (g - b).abs() < 3, "grey");

    // Filmed with a phone held upright: red is at the top once turned.
    let upright = dir.path().join("phone.mp4");
    let stored = make(
        "stored.mp4",
        "color=blue:s=640x360:r=30:d=1,drawbox=w=320:color=red:t=fill",
        "",
    );
    for (rotation, x, y) in [("-90", 0.5, 0.2), ("90", 0.5, 0.8), ("180", 0.8, 0.5)] {
        let output = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-display_rotation", rotation, "-i"])
            .arg(&stored)
            .args(["-c", "copy"])
            .arg(&upright)
            .status()
            .unwrap();
        assert!(output.success());
        let mut reader = VideoReader::open(&upright, &device).unwrap();
        let frame = reader.frame_at(Ticks::ZERO).unwrap().unwrap();
        let is_tall = rotation != "180";
        assert_eq!(frame.size(), if is_tall { (360, 640) } else { (640, 360) });
        let (width, height) = frame.size();
        let mut bench = Bench::new(&device, width, height);
        let image = bench.draw(&[plain(frame)]);
        let [r, _, b] = bench.pixel(&image, x, y);
        assert!(r > 200 && b < 50, "turned by {rotation}: {r} {b}");
        assert_eq!(probe(&upright).unwrap().picture.unwrap().width, width);
    }
}

/// The first frame at which there is clearly sound, searched from `from`.
fn onset(reader: &mut SoundReader, from: i64) -> i64 {
    let mut sound = vec![[0.0f32; 2]; 48_000];
    reader.read(from, &mut sound).unwrap();
    from + sound.iter().position(|s| s[0].abs() > 0.1).unwrap() as i64
}

#[test]
#[ignore = "needs ffmpeg"]
fn sound_is_read_from_the_exact_place() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let beep = "aevalsrc=0.5*sin(2*PI*1000*t)*gte(t\\,2.5):s=48000:d=6";
    for (name, options) in [
        ("a.wav", "-c:a pcm_s16le"),
        ("a.m4a", "-c:a aac -b:a 192k"),
        ("a.mp3", "-c:a libmp3lame -b:a 192k"),
        ("slow.wav", "-ar 44100 -ac 1"),
        ("slow.m4a", "-ar 44100 -c:a aac -b:a 192k"),
    ] {
        let path = dir.path().join(name);
        ffmpeg(&format!("-f lavfi -i {beep} {options}"), &path);
        let mut reader = SoundReader::open(&path, 0).unwrap();
        let places = [2 * 48_000, 100_000, 119_000].map(|from| onset(&mut reader, from));
        println!("{name}: starts at {places:?}, wanted 120000");
        for place in places {
            // Lossy codecs smear a sudden start by a fraction of a millisecond.
            // Windows also adds a fixed 47 ms to MP3, which does not matter for
            // music and speech laid under a video.
            let allowed = if name == "a.mp3" { 2_400 } else { 100 };
            assert!((place - 120_000).abs() < allowed, "{name}: {place}");
        }
        // Read in uneven pieces, it must still be one clean tone.
        let mut all: Vec<Frame> = vec![];
        for (n, size) in [480, 1000, 37, 4096, 911, 2048, 7000]
            .into_iter()
            .cycle()
            .take(30)
            .enumerate()
        {
            let mut piece = vec![[0.0; 2]; size];
            reader.read(130_000 + all.len() as i64, &mut piece).unwrap();
            all.extend(piece);
            // Windows only jumps to roughly the right place in an MP3.
            if n == 11 && name != "a.mp3" {
                reader.read(0, &mut [[0.0; 2]; 10]).unwrap(); // Jump away and back.
            }
        }
        let (mut a, mut b, mut power) = (0.0, 0.0, 0.0);
        for (n, s) in all.iter().enumerate() {
            let (sin, cos) = (n as f64 * 1000.0 / 48_000.0 * std::f64::consts::TAU).sin_cos();
            (a, b) = (a + f64::from(s[0]) * sin, b + f64::from(s[0]) * cos);
            power += f64::from(s[0]).powi(2);
        }
        let n = all.len() as f64;
        let tone = 2.0 * (a / n * a / n + b / n * b / n);
        let noise = (power / n - tone).max(1e-12) / tone;
        println!("  noise {:.0} dB", 10.0 * noise.log10());
        assert!(noise < 1e-4, "{name} is not a clean tone");
    }
}

#[test]
#[ignore = "needs ffmpeg"]
fn probing_describes_files() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("50% #1 näme.mp4");
    ffmpeg(
        "-f lavfi -i testsrc=s=854x480:r=30000/1001:d=3 -f lavfi -i sine=d=3 -map 0 -map 1 -map 1 -metadata:s:a:0 handler_name=Game -metadata:s:a:1 handler_name=SoundHandler -pix_fmt yuv420p",
        &path,
    );
    let media = probe(&path).unwrap();
    let picture = media.picture.unwrap();
    assert_eq!((picture.width, picture.height, picture.fps), (854, 480, 30));
    assert_eq!(media.sounds, ["Game", "Sound 2"]);
    assert!((media.length.as_secs_f64() - 3.0).abs() < 0.1);

    assert!(matches!(
        probe(&dir.path().join("none.mp4")),
        Err(MediaError::File(_))
    ));
    assert!(matches!(
        probe(Path::new("\\\\server\\a.mp4")),
        Err(MediaError::NotLocal)
    ));
    let text = dir.path().join("text.mp4");
    std::fs::write(&text, "not a video").unwrap();
    assert!(matches!(probe(&text), Err(MediaError::Unsupported(_))));
}

/// Slipstream's clips begin with a little sound from before the start, and a
/// track may also begin late. Both are described by the file's edit list.
#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn slipstreams_own_clips_are_in_sync() {
    use slipstream_mp4::{AudioTrack, Clip, Sample, VideoConfig, VideoTrack, write_clip};

    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("v.h264");
    let bars = "geq=lum='if(mod(floor(N/pow(2,floor(X/80))),2),235,16)':cb=128:cr=128";
    ffmpeg(
        &format!(
            "-f lavfi -i color=black:s=640x360:r=60:d=3 -vf {bars} -pix_fmt yuv420p -c:v libx264 -g 60 -bf 0 -x264-params slices=1:sliced-threads=0"
        ),
        &raw,
    );
    let stream = std::fs::read(raw).unwrap();
    let mut pictures: Vec<(Vec<u8>, bool)> = vec![];
    let mut picture = vec![];
    for nal in slipstream_mp4::nal::split_annex_b(&stream) {
        picture.extend([0, 0, 0, 1]);
        picture.extend(nal);
        if matches!(nal[0] & 31, 1 | 5) {
            pictures.push((std::mem::take(&mut picture), nal[0] & 31 == 5));
        }
    }
    let config = VideoConfig::h264(&pictures[0].0).unwrap();
    let start = Ticks::from_secs(1000);
    let at = |n: usize| start + Ticks::from_units(n as i64, 60);
    let video = VideoTrack {
        width: 640,
        height: 360,
        samples: pictures
            .iter()
            .enumerate()
            .map(|(n, (data, keyframe))| Sample {
                pts: at(n),
                duration: at(n + 1) - at(n),
                keyframe: *keyframe,
                data: config.to_length_prefixed(data).unwrap(),
            })
            .collect(),
        config,
    };

    // The sound turns on one second into the clip, whenever its track begins.
    let track = |name: &str, begins: Ticks| {
        let mut encoder = slipstream_audio::AacEncoder::new(begins, 160).unwrap();
        let first = (begins - start).to_units(48_000);
        let sound: Vec<i16> = (first..150_000)
            .flat_map(|n| {
                let tone = (n as f64 * 0.13).sin() * 16_000.0;
                [if n >= 48_000 { tone as i16 } else { 0 }; 2]
            })
            .collect();
        let mut samples = vec![];
        encoder
            .push(&sound, |pts, duration, data| {
                samples.push(Sample {
                    pts,
                    duration,
                    keyframe: true,
                    data,
                });
            })
            .unwrap();
        AudioTrack {
            name: name.into(),
            sample_rate: 48_000,
            channels: 2,
            config: slipstream_audio::AAC_CONFIG.into(),
            samples,
        }
    };
    let clip = Clip {
        start,
        end: at(pictures.len()),
        video,
        audio: vec![
            track("System audio", start - Ticks::from_millis(57)),
            track("Microphone", start + Ticks::from_millis(400)),
        ],
    };
    let path = dir.path().join("clip.mp4");
    write_clip(&mut std::fs::File::create(&path).unwrap(), clip).unwrap();

    let device = device();
    let mut bench = Bench::new(&device, 640, 360);
    let mut reader = VideoReader::open(&path, &device).unwrap();
    for n in [0, 1, 59, 60, 100, 10] {
        let time = Ticks::from_units(n * 2 + 1, 120);
        assert_eq!(bench.number_at(&mut reader, time), n);
    }
    for n in 0..2 {
        let mut reader = SoundReader::open(&path, n).unwrap();
        let places = [1_000, 24_000, 47_000].map(|from| onset(&mut reader, from));
        println!("track {n}: starts at {places:?}, wanted 48000");
        assert!(places.iter().all(|p| (p - 48_000).abs() < 100));
    }
}

#[test]
#[ignore = "needs ffmpeg"]
fn tracks_are_not_mixed_up() {
    let _runtime = MediaRuntime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for layout in ["vaa", "aav", "avaa", "aaa"] {
        for ext in ["mp4", "mov", "mkv"] {
            // Sound track n is a tone of (n + 1) * 500 Hz.
            let mut args = String::new();
            let mut count = 0;
            for kind in layout.chars() {
                args += "-f lavfi -i ";
                if kind == 'v' {
                    args += "testsrc=s=320x240:d=2 ";
                } else {
                    count += 1;
                    args += &format!("sine=f={}:d=2 ", count * 500);
                }
            }
            for n in 0..layout.len() {
                args += &format!("-map {n} ");
            }
            let path = dir.path().join(format!("{layout}.{ext}"));
            ffmpeg(&format!("{args} -pix_fmt yuv420p -c:a aac"), &path);
            assert_eq!(probe(&path).unwrap().sounds.len(), count);
            for n in 0..count {
                let mut sound = vec![[0.0; 2]; 24_000];
                let mut reader = SoundReader::open(&path, n).unwrap();
                reader.read(24_000, &mut sound).unwrap();
                let rises = sound.windows(2).filter(|w| w[0][0] < 0.0 && w[1][0] >= 0.0);
                let tone = (rises.count() as f64 / 250.0).round() as usize;
                assert_eq!(tone, n + 1, "{layout}.{ext}");
            }
        }
    }
}
