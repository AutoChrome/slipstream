//! Records the screen, without sound, through the real replay buffer. A test
//! tool until the app itself exists.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use slipstream_buffer::{GopRing, Limits};
use slipstream_capture::{Target, find_window};
use slipstream_core::Ticks;
use slipstream_core::config::{Codec, Config, Resolution};
use slipstream_core::output::write_new_file;
use slipstream_engine::{VideoEvent, VideoRecorder, VideoRequest};
use slipstream_mp4::{Clip, Mp4Error, Sample, VideoTrack, write_clip};
use slipstream_win::{adapters, now, use_physical_pixels};

const HELP: &str = "record <folder> [options]
  --seconds N          how long to record (default 10)
  --keep N             buffer length, to save only the end (default: all)
  --screen N           which screen, from 0 (default 0)
  --window TITLE       record one window instead, by its exact title
  --size S             native, 2160p, 1440p, 1080p or 720p (default 1080p)
  --fps N              10 to 240 (default 60)
  --mbps N             bitrate (default 20)
  --hevc               use HEVC instead of H.264
  --no-cursor          leave out the mouse pointer";

type AnyError = Box<dyn std::error::Error>;

fn main() -> Result<(), AnyError> {
    let mut args = std::env::args().skip(1);
    let Some(folder) = args.next().filter(|a| !a.starts_with('-')) else {
        println!("{HELP}");
        return Ok(());
    };
    let folder = std::path::absolute(PathBuf::from(folder))?;
    let mut config = Config::default();
    let (mut seconds, mut keep, mut screen, mut window, mut show_cursor) =
        (10u32, None, 0usize, None, true);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--seconds" => seconds = value()?.parse()?,
            "--keep" => keep = Some(value()?.parse::<u32>()?),
            "--screen" => screen = value()?.parse()?,
            "--window" => window = Some(value()?),
            "--fps" => config.video.fps = value()?.parse()?,
            "--mbps" => config.video.bitrate_kbps = value()?.parse::<u32>()?.saturating_mul(1000),
            "--hevc" => config.video.codec = Codec::Hevc,
            "--no-cursor" => show_cursor = false,
            "--size" => {
                config.video.resolution = match value()?.as_str() {
                    "native" => Resolution::Native,
                    "2160p" => Resolution::P2160,
                    "1440p" => Resolution::P1440,
                    "1080p" => Resolution::P1080,
                    "720p" => Resolution::P720,
                    other => return Err(format!("unknown size {other}").into()),
                }
            }
            other => return Err(format!("unknown option {other}\n{HELP}").into()),
        }
    }
    config.output.directory = Some(folder.clone());
    config.validate()?;

    use_physical_pixels()?;
    let target = match window {
        Some(title) => Target::Window(find_window(&title).ok_or("no window has that title")?),
        None => {
            let screens = adapters()?.into_iter().flat_map(|a| a.outputs);
            Target::Monitor(
                screens
                    .into_iter()
                    .nth(screen)
                    .ok_or("there is no such screen")?
                    .monitor,
            )
        }
    };

    let (sender, events) = mpsc::channel();
    let recorder = VideoRecorder::start(
        VideoRequest {
            target,
            video: config.video.clone(),
            show_cursor,
        },
        None,
        move |e| {
            let _ = sender.send(e);
        },
    )?;
    let mut ring = GopRing::new(Limits {
        duration: Ticks::from_secs(keep.unwrap_or(seconds).into()),
        max_bytes: 2 << 30,
    });
    let mut info = None;
    let mut handle = |event| match event {
        VideoEvent::Started(i) => {
            info = Some(i);
            Ok(())
        }
        VideoEvent::Packet(p) => ring.push(p).map(drop),
    };
    println!("recording for {seconds} s");
    let deadline = Instant::now() + Duration::from_secs(seconds.into());
    while let Some(left) = deadline.checked_duration_since(Instant::now())
        && recorder.is_running()
    {
        if let Ok(event) = events.recv_timeout(left.min(Duration::from_millis(250))) {
            handle(event)?;
        }
    }
    let until = now();
    println!("{:?}", recorder.stats());
    recorder.stop()?;
    for event in events {
        handle(event)?;
    }

    let info = info.ok_or("nothing was recorded")?;
    let snapshot = ring.snapshot(until, None).ok_or("nothing was recorded")?;
    let samples = snapshot
        .video
        .into_iter()
        .map(|p| Sample {
            pts: p.pts,
            duration: p.duration,
            keyframe: p.keyframe,
            data: p,
        })
        .collect();
    let clip = Clip {
        start: snapshot.start,
        end: snapshot.end,
        video: VideoTrack {
            config: info.config,
            width: info.width.try_into()?,
            height: info.height.try_into()?,
            samples,
        },
        audio: vec![],
    };
    let length = (snapshot.end - snapshot.start).as_secs_f64();
    let path =
        write_new_file::<Mp4Error>(&folder, "Slipstream test", "mp4", |f| write_clip(f, clip))?;
    println!(
        "saved {length:.2} s at {}x{} to {}",
        info.width,
        info.height,
        path.display()
    );
    Ok(())
}
