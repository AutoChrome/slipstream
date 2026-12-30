//! Tests every GPU's hardware encoders with the settings Slipstream needs.
//!
//! Run `encoder-probe` for a report, or `encoder-probe <folder>` to also save a
//! two-second MP4 from each test. Nothing is captured from the screen: the
//! frames are a generated pattern.
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::time::Instant;

use slipstream_core::Ticks;
use slipstream_core::config::Codec;
use slipstream_core::output::write_new_file;
use slipstream_encode::{EncodedFrame, VideoEncoder, VideoSettings};
use slipstream_mp4::{Clip, Mp4Error, Sample, VideoConfig, VideoTrack, write_clip};
use slipstream_win::{Adapter, Device, MediaRuntime, Nv12Texture, adapters, use_physical_pixels};

/// Width, height, frames per second and kbps.
const CASES: &[(u32, u32, u32, u32)] = &[
    (1728, 1080, 60, 20_000), // A 16:10 screen scaled to 1080p.
    (1920, 1080, 60, 20_000),
    (1920, 1200, 60, 22_000),
    (2560, 1440, 60, 35_000),
    (2560, 1440, 90, 45_000),
    (3840, 2160, 60, 70_000),
];
const PATTERNS: u32 = 8;

type AnyError = Box<dyn std::error::Error>;

fn main() -> Result<(), AnyError> {
    let save_to = std::env::args_os().nth(1).map(PathBuf::from);
    use_physical_pixels()?;
    let _runtime = MediaRuntime::new()?;
    for adapter in adapters()? {
        println!("\n{} (vendor {:#06x})", adapter.name, adapter.vendor_id);
        match adapter.outputs.as_slice() {
            [] => println!("  drives no screen"),
            outputs => {
                for o in outputs {
                    println!("  drives {} at {}x{}", o.device_name, o.width, o.height);
                }
            }
        }
        for codec in [Codec::H264, Codec::Hevc] {
            for &(width, height, fps, bitrate_kbps) in CASES {
                let settings = VideoSettings {
                    codec,
                    width,
                    height,
                    fps,
                    bitrate_kbps,
                };
                let label = format!("{codec:?} {width}x{height} @ {fps}");
                match test(&adapter, settings, save_to.as_deref()) {
                    Ok(report) => println!("  ok    {label:<24} {report}"),
                    Err(e) => println!("  FAIL  {label:<24} {e}"),
                }
            }
        }
    }
    Ok(())
}

fn test(adapter: &Adapter, s: VideoSettings, save_to: Option<&Path>) -> Result<String, AnyError> {
    let device = Device::new(adapter)?;
    let textures = (0..PATTERNS)
        .map(|n| device.nv12_texture(s.width, s.height, &pattern(s.width, s.height, n)))
        .collect::<Result<Vec<Nv12Texture>, _>>()?;
    let mut encoder = VideoEncoder::new(&device, s, || ())?;
    let name = encoder.name().to_owned();
    let refused = encoder.refused_settings().join(", ");

    let count = s.fps * 2;
    let at = |n: u32| Ticks::from_units(i64::from(n), s.fps);
    let wants_key = |n: u32| n.is_multiple_of(s.fps / 2);
    let mut frames: Vec<EncodedFrame> = vec![];
    let mut sink = |f| frames.push(f);
    let started = Instant::now();
    for n in 0..count {
        let texture = &textures[(n % PATTERNS) as usize];
        encoder.wait_until_ready(&mut sink)?;
        encoder.submit(texture, at(n), at(n + 1) - at(n), wants_key(n))?;
    }
    let header = encoder.stream_header();
    encoder.finish(&mut sink)?;
    let speed = f64::from(count) / started.elapsed().as_secs_f64();

    if frames.len() != count as usize {
        return Err(format!("{} frames went in but {} came out", count, frames.len()).into());
    }
    if let Some(n) = (0..count).find(|&n| frames[n as usize].pts != at(n)) {
        return Err(format!("frame {n} came out with the wrong time").into());
    }
    let keys: Vec<u32> = (0..count)
        .filter(|&n| frames[n as usize].keyframe)
        .collect();
    if keys != (0..count).filter(|&n| wants_key(n)).collect::<Vec<_>>() {
        return Err(format!("keyframes at {keys:?}, not where they were requested").into());
    }

    let bytes: usize = frames.iter().map(|f| f.data.len()).sum();
    let mbps = bytes as f64 * 8.0 / 2.0 / 1e6;
    let build = |h: &[u8]| match s.codec {
        Codec::H264 => VideoConfig::h264(h),
        Codec::Hevc => VideoConfig::hevc(h),
    };
    let (config, source) = match header.as_deref().map(build) {
        Some(Ok(c)) => (c, "header"),
        _ => (build(&frames[0].data)?, "keyframe"),
    };
    if let Some(dir) = save_to {
        let stem = format!(
            "{:04x} {:?} {}x{} {}fps",
            adapter.vendor_id, s.codec, s.width, s.height, s.fps
        );
        save(dir, &stem, config, &frames, s, at(count))?;
    }
    let refused = if refused.is_empty() {
        String::new()
    } else {
        format!(", refused: {refused}")
    };
    Ok(format!(
        "{speed:>4.0} fps, {mbps:.0} of {} Mbps, config from {source}, {name}{refused}",
        s.bitrate_kbps / 1000
    ))
}

fn save(
    dir: &Path,
    stem: &str,
    config: VideoConfig,
    frames: &[EncodedFrame],
    s: VideoSettings,
    end: Ticks,
) -> Result<(), AnyError> {
    let samples = frames
        .iter()
        .map(|f| {
            Ok(Sample {
                pts: f.pts,
                duration: f.duration,
                keyframe: f.keyframe,
                data: config.to_length_prefixed(&f.data)?,
            })
        })
        .collect::<Result<Vec<_>, Mp4Error>>()?;
    let clip = Clip {
        start: Ticks::ZERO,
        end,
        video: VideoTrack {
            config,
            width: s.width.try_into()?,
            height: s.height.try_into()?,
            samples,
        },
        audio: vec![],
    };
    write_new_file::<Mp4Error>(dir, stem, "mp4", |f| write_clip(f, clip))?;
    Ok(())
}

/// Diagonal stripes that move with `n`, plus some fixed noise.
fn pattern(width: u32, height: u32, n: u32) -> Vec<u8> {
    let mut noise = 0x1234_5678_u32;
    let mut out = Vec::with_capacity(width as usize * height as usize * 3 / 2);
    for y in 0..height {
        for x in 0..width {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let stripe = ((x + y + n * 16) / 64 % 2) * 120;
            out.push((40 + stripe + noise % 24) as u8);
        }
    }
    for y in 0..height / 2 {
        for x in 0..width / 2 {
            out.push((x * 255 / width) as u8 + 64);
            out.push((y * 255 / height) as u8 + 64);
        }
    }
    out
}
