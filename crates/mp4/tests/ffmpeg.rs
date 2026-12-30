//! End-to-end check with real codecs: encode, buffer, evict, snapshot, mux,
//! then measure audio/video sync in the finished file.
//!
//! Needs `ffmpeg` and `ffprobe` on PATH, so it only runs when asked:
//! `cargo test -p slipstream-mp4 --test ffmpeg -- --ignored`

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

use slipstream_buffer::{GopRing, Limits, Stored};
use slipstream_core::output::write_new_file;
use slipstream_core::{Packet, Ticks, TrackId};
use slipstream_mp4::nal::split_annex_b;
use slipstream_mp4::{
    AudioTrack, Clip, Cuttable, Mp4Error, Recording, Sample, VideoConfig, VideoTrack, write_clip,
};

fn run(program: &str, args: &[&str]) -> String {
    let out = Command::new(program)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("{program}: {e}"));
    let text = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
    assert!(out.status.success(), "{program} {args:?}\n{text}");
    text
}

/// Groups NAL units into frames. Assumes one slice per frame.
fn frames(stream: &[u8], hevc: bool) -> Vec<(Vec<u8>, bool)> {
    let mut out = vec![];
    let mut frame = vec![];
    for nal in split_annex_b(stream) {
        frame.extend([0, 0, 0, 1]);
        frame.extend(nal);
        let (is_picture, idr) = if hevc {
            let t = (nal[0] >> 1) & 0x3f;
            (t < 32, t == 19 || t == 20)
        } else {
            let t = nal[0] & 0x1f;
            (t == 1 || t == 5, t == 5)
        };
        if is_picture {
            out.push((std::mem::take(&mut frame), idr));
        }
    }
    out
}

/// Splits ADTS into raw AAC frames and the `AudioSpecificConfig`.
fn adts(mut data: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let object_type = (data[2] >> 6) + 1;
    let rate_index = (data[2] >> 2) & 0xf;
    let channels = ((data[2] & 1) << 2) | (data[3] >> 6);
    let config = vec![
        (object_type << 3) | (rate_index >> 1),
        (rate_index << 7) | (channels << 3),
    ];
    let mut out = vec![];
    while data.len() > 7 {
        let len =
            usize::from(data[3] & 3) << 11 | usize::from(data[4]) << 3 | usize::from(data[5]) >> 5;
        out.push(data[7..len].to_vec());
        data = &data[len..];
    }
    (config, out)
}

fn aac_track(dir: &Path, name: &str, expr: &str) -> (Vec<u8>, Vec<Vec<u8>>) {
    let path = dir.join(name);
    let source = format!("aevalsrc='{expr}|{expr}':s=48000:d=10");
    run(
        "ffmpeg",
        &[
            "-y",
            "-f",
            "lavfi",
            "-i",
            &source,
            "-c:a",
            "aac",
            "-b:a",
            "160k",
            path.to_str().unwrap(),
        ],
    );
    adts(&std::fs::read(path).unwrap())
}

/// All values following `key` in ffmpeg's log.
fn values(log: &str, key: &str) -> Vec<f64> {
    log.split(key)
        .skip(1)
        .map(|s| {
            s.trim_start()
                .split(|c: char| !c.is_ascii_digit() && c != '.' && c != '-')
                .next()
                .unwrap()
                .parse()
                .unwrap()
        })
        .collect()
}

fn check_codec(hevc: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let raw = dir.join(if hevc { "v.hevc" } else { "v.h264" });
    let mut args = vec![
        "-y",
        "-f",
        "lavfi",
        "-i",
        // A white flash for the first 100 ms of each second.
        "color=black:s=640x360:r=60:d=10,drawbox=color=white:t=fill:enable='lt(mod(t,1),0.0999)'",
        "-pix_fmt",
        "yuv420p",
    ];
    args.extend(if hevc {
        [
            "-c:v",
            "libx265",
            "-x265-params",
            "bframes=0:keyint=60:min-keyint=60:scenecut=0:open-gop=0:slices=1",
        ]
    } else {
        [
            "-c:v",
            "libx264",
            "-x264-params",
            "bframes=0:keyint=60:min-keyint=60:scenecut=0:slices=1",
        ]
    });
    args.push(raw.to_str().unwrap());
    run("ffmpeg", &args);
    let video = frames(&std::fs::read(raw).unwrap(), hevc);
    assert_eq!(video.len(), 600);
    let config = if hevc {
        VideoConfig::hevc(&video[0].0)
    } else {
        VideoConfig::h264(&video[0].0)
    }
    .unwrap();

    // System audio beeps with the flash, the microphone half a second later.
    let (asc, system) = aac_track(dir, "s.aac", "sin(2*PI*1000*t)*lt(mod(t,1),0.1)");
    let (_, mic) = aac_track(dir, "m.aac", "sin(2*PI*700*t)*lt(mod(t+0.5,1),0.1)");

    // Any large base time, as QPC gives.
    let base = Ticks(987_654_321_987);
    let mut ring = GopRing::new(Limits {
        duration: Ticks::from_secs(5),
        max_bytes: 100 << 20,
    });
    let audio_packet = |track, n: usize, data: &[u8]| {
        // ffmpeg's encoder adds 1024 samples of priming.
        let at = |n: i64| base + Ticks::from_units((n - 1) * 1024, 48_000);
        Packet {
            track,
            pts: at(n as i64),
            duration: at(n as i64 + 1) - at(n as i64),
            keyframe: true,
            data: data.into(),
        }
    };
    let mut packets: Vec<Packet> = video
        .iter()
        .enumerate()
        .map(|(n, (data, keyframe))| {
            let at = |n: usize| base + Ticks::from_units(n as i64, 60);
            Packet {
                track: TrackId::Video,
                pts: at(n),
                duration: at(n + 1) - at(n),
                keyframe: *keyframe,
                data: config.to_length_prefixed(data).unwrap(),
            }
        })
        .collect();
    packets.extend(
        system
            .iter()
            .enumerate()
            .map(|(n, d)| audio_packet(TrackId::SystemAudio, n, d)),
    );
    packets.extend(
        mic.iter()
            .enumerate()
            .map(|(n, d)| audio_packet(TrackId::Microphone, n, d)),
    );
    packets.sort_by_key(|p| p.pts);
    for p in packets {
        ring.push(p).unwrap();
    }

    let snap = ring
        .snapshot(base + Ticks::from_millis(9_800), None)
        .unwrap();
    assert_eq!(snap.start, base + Ticks::from_secs(5));
    let samples = |v: Vec<Stored>| -> Vec<Sample<Stored>> {
        v.into_iter()
            .map(|p| Sample {
                pts: p.pts,
                duration: p.duration,
                keyframe: p.keyframe,
                data: p,
            })
            .collect()
    };
    let track = |name: &str, v| AudioTrack {
        name: name.into(),
        sample_rate: 48_000,
        channels: 2,
        config: asc.clone(),
        samples: samples(v),
    };
    let clip = Clip {
        start: snap.start,
        end: snap.end,
        video: VideoTrack {
            config,
            width: 640,
            height: 360,
            samples: samples(snap.video),
        },
        audio: vec![
            track("System Audio", snap.system),
            track("Microphone", snap.microphone),
        ],
    };
    let (recorded, interrupted) = record(dir, &clip);
    let path = write_new_file::<Mp4Error>(dir, "clip", "mp4", |f| write_clip(f, clip)).unwrap();
    check_sync(&path, hevc, 4);
    check_sync(&recorded, hevc, 4);
    check_sync(&interrupted, hevc, 2);

    // Cutting needs no encoder, whichever way the file was written.
    let mut file = File::open(&recorded).unwrap();
    let source = Cuttable::read(&mut file).unwrap().unwrap();
    let ms = Ticks::from_millis;
    let cut = write_new_file::<Mp4Error>(dir, "cut", "mp4", |f| {
        source.write(&mut file, f, ms(1_400), ms(4_700))
    });
    check_sync(&cut.unwrap(), hevc, 3);
}

/// Writes the same footage bit by bit. Also gives the file as it would be left
/// by a crash in the middle of the fourth second.
fn record(dir: &Path, clip: &Clip<Stored>) -> (PathBuf, PathBuf) {
    let empty = Clip {
        start: clip.start,
        end: clip.start,
        video: VideoTrack {
            config: clip.video.config.clone(),
            width: clip.video.width,
            height: clip.video.height,
            samples: vec![],
        },
        audio: clip
            .audio
            .iter()
            .map(|t| AudioTrack {
                name: t.name.clone(),
                sample_rate: t.sample_rate,
                channels: t.channels,
                config: t.config.clone(),
                samples: vec![],
            })
            .collect(),
    };
    let path = dir.join("recording.mp4");
    let mut recording = Recording::new(File::create(&path).unwrap(), empty).unwrap();
    let mut crashed_at = 0;
    for second in 0..5 {
        let of = |all: &[Sample<Stored>]| -> Vec<_> {
            let part =
                |s: &&Sample<Stored>| (s.pts - clip.start).0.div_euclid(10_000_000) == second;
            all.iter().filter(part).cloned().collect()
        };
        let before = recording.bytes();
        let audio = clip.audio.iter().map(|t| of(&t.samples)).collect();
        recording.write(of(&clip.video.samples), audio).unwrap();
        if second == 3 {
            crashed_at = usize::midpoint(before as usize, recording.bytes() as usize);
        }
    }
    let written = std::fs::read(&path).unwrap();
    let interrupted = dir.join("interrupted.mp4");
    std::fs::write(&interrupted, &written[..crashed_at]).unwrap();
    recording.finish(clip.end).unwrap();
    (path, interrupted)
}

/// Checks that the flashes and beeps come at the right times, `seconds` of them.
fn check_sync(path: &Path, hevc: bool, seconds: usize) {
    let is_whole = seconds > 2;
    let path = path.to_str().unwrap();

    let info = run(
        "ffprobe",
        &[
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,start_time,duration:stream_tags=handler_name",
            "-of",
            "csv=p=0",
            path,
        ],
    );
    println!("{info}");
    assert!(info.contains(if hevc { "hevc" } else { "h264" }));
    assert!(info.contains("System Audio") && info.contains("Microphone"));

    // `-xerror` and an empty log mean every frame decoded cleanly.
    let log = run(
        "ffmpeg",
        &[
            "-v",
            "warning",
            if is_whole { "-xerror" } else { "-hide_banner" },
            "-i",
            path,
            "-map",
            "0",
            "-f",
            "null",
            "-",
        ],
    );
    assert!(log.trim().is_empty() || !is_whole, "{log}");

    let flashes = values(
        &run(
            "ffmpeg",
            &[
                "-i",
                path,
                "-map",
                "0:v",
                "-vf",
                "blackdetect=d=0.2:pix_th=0.2",
                "-f",
                "null",
                "-",
            ],
        ),
        "black_end:",
    );
    let beeps = |n: usize| {
        let map = format!("0:a:{n}");
        values(
            &run(
                "ffmpeg",
                &[
                    "-i",
                    path,
                    "-map",
                    &map,
                    "-af",
                    "silencedetect=n=-30dB:d=0.2",
                    "-f",
                    "null",
                    "-",
                ],
            ),
            "silence_end:",
        )
    };
    let (sys, mic) = (beeps(0), beeps(1));
    println!("flashes {flashes:?}\nsystem  {sys:?}\nmic     {mic:?}");
    for (found, expected) in [
        (&flashes, &[1.0, 2.0, 3.0, 4.0][..seconds]),
        (&sys, &[1.0, 2.0, 3.0, 4.0][..seconds]),
        (&mic, &[0.5, 1.5, 2.5, 3.5, 4.5][..seconds]),
    ] {
        // The end of the file may be reported as one more event.
        assert!(found.len() >= expected.len(), "{found:?}");
        for (f, e) in found.iter().zip(expected) {
            assert!((f - e).abs() < 0.005, "expected {e}, found {f}");
        }
    }
}

#[test]
#[ignore = "needs ffmpeg"]
fn h264_clip_is_valid_and_in_sync() {
    check_codec(false);
}

#[test]
#[ignore = "needs ffmpeg"]
fn hevc_clip_is_valid_and_in_sync() {
    check_codec(true);
}
