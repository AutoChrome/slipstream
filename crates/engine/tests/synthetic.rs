//! Runs the real scaler and encoder with generated frames, which allows rates
//! that the attached screen may not support.
//!
//! `cargo test -p slipstream-engine --test synthetic -- --ignored`

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use slipstream_capture::{CaptureError, Frame, FrameSource};
use slipstream_core::config::Codec;
use slipstream_core::{Packet, Ticks};
use slipstream_engine::{Pipeline, PipelineSettings, PreviewFeed, Stats, VideoEvent, Waker};
use slipstream_win::{BgraTexture, Device, MediaRuntime, adapters, now};

struct Generated {
    textures: Vec<BgraTexture>,
    times: Receiver<Ticks>,
    sent: usize,
}

impl FrameSource for Generated {
    fn next_frame(&mut self) -> Result<Option<Frame>, CaptureError> {
        let Ok(time) = self.times.try_recv() else {
            return Ok(None);
        };
        self.sent += 1;
        let texture = self.textures[self.sent % self.textures.len()].clone();
        Ok(Some(Frame {
            content: texture.size(),
            texture,
            time,
            hold: None,
        }))
    }
    fn has_ended(&self) -> bool {
        false
    }
}

struct Run {
    packets: Vec<Packet>,
    stats: Arc<Stats>,
}

impl Run {
    fn get(&self, f: impl Fn(&Stats) -> &std::sync::atomic::AtomicU64) -> u64 {
        f(&self.stats).load(Ordering::Relaxed)
    }
}

/// Sends frames at `hz` for `active`, then nothing until `total`.
fn run(
    source: (u32, u32),
    out: (u32, u32),
    hz: u32,
    fps: u32,
    codec: Codec,
    active: f64,
    total: f64,
) -> Run {
    run_shown(source, out, hz, fps, codec, active, total, None)
}

/// The same, while somebody may be watching.
#[expect(clippy::too_many_arguments)]
fn run_shown(
    source: (u32, u32),
    out: (u32, u32),
    hz: u32,
    fps: u32,
    codec: Codec,
    active: f64,
    total: f64,
    feed: Option<Arc<PreviewFeed>>,
) -> Run {
    let _runtime = MediaRuntime::new().unwrap();
    let device = Device::new(&adapters().unwrap()[0]).unwrap();
    let textures = (0..4u8)
        .map(|n| {
            let pixels: Vec<u8> = (0..source.0 * source.1)
                .flat_map(|i| [(i as u8).wrapping_mul(n + 3), n * 60, (i >> 9) as u8, 255])
                .collect();
            device.bgra_texture(source.0, source.1, &pixels).unwrap()
        })
        .collect();
    let (waker, woken) = Waker::new();
    let (time_tx, times) = channel();
    let stats = Arc::new(Stats::default());
    let settings = PipelineSettings {
        codec,
        width: out.0,
        height: out.1,
        fps,
        bitrate_kbps: 30_000,
    };
    let pipeline = Pipeline::new(
        &device,
        Generated {
            textures,
            times,
            sent: 0,
        },
        settings,
        (waker.clone(), woken),
        Arc::clone(&stats),
    )
    .unwrap();
    let pipeline = match feed {
        Some(feed) => pipeline.with_preview(&device, feed),
        None => pipeline,
    };

    let done = Arc::new(AtomicBool::new(false));
    let finished = Arc::clone(&done);
    let screen = std::thread::spawn(move || {
        let start = now();
        let end = |secs: f64| start + Ticks((secs * 1e7) as i64);
        for n in 1.. {
            let next = start + Ticks::from_units(n, hz);
            if next > end(active) {
                break;
            }
            std::thread::sleep(Duration::from_nanos((next - now()).0.max(0) as u64 * 100));
            time_tx.send(next).unwrap();
            waker.wake();
        }
        std::thread::sleep(Duration::from_nanos(
            (end(total) - now()).0.max(0) as u64 * 100,
        ));
        finished.store(true, Ordering::Release);
        waker.wake();
    });
    let mut packets = vec![];
    let mut started = 0;
    pipeline
        .run(
            || done.load(Ordering::Acquire),
            |e| match e {
                VideoEvent::Started(info) => {
                    assert!(packets.is_empty());
                    assert_eq!((info.width, info.height), out);
                    started += 1;
                }
                VideoEvent::Packet(p) => packets.push(p),
            },
        )
        .unwrap();
    screen.join().unwrap();
    assert_eq!(started, 1);
    assert!(packets[0].keyframe);
    assert!(packets.windows(2).all(|w| w[0].pts < w[1].pts));
    let run = Run { packets, stats };
    println!(
        "{source:?} at {hz} Hz to {out:?} at {fps} fps {codec:?}: {} packets, {:?}",
        run.packets.len(),
        run.stats
    );
    let total = run.get(|s| &s.encoded) + run.get(|s| &s.repeated);
    assert_eq!(
        run.packets.len() as u64,
        total,
        "every submitted frame must come out"
    );
    run
}

fn largest_keyframe_gap(packets: &[Packet]) -> f64 {
    let keys: Vec<_> = packets
        .iter()
        .filter(|p| p.keyframe)
        .map(|p| p.pts)
        .collect();
    keys.windows(2)
        .map(|w| (w[1] - w[0]).as_secs_f64())
        .fold(0.0, f64::max)
}

#[test]
#[ignore = "needs a GPU"]
fn high_frame_rates_are_kept_without_drops() {
    for (source, out, rate, codec) in [
        ((2560, 1440), (2560, 1440), 90, Codec::H264),
        ((2560, 1440), (1920, 1080), 120, Codec::H264),
        ((2560, 1440), (2560, 1440), 120, Codec::Hevc),
        ((3840, 2160), (1920, 1080), 60, Codec::Hevc),
    ] {
        let r = run(source, out, rate, rate, codec, 4.0, 4.0);
        assert_eq!(r.get(|s| &s.dropped), 0);
        let expected = u64::from(rate) * 4;
        assert!(r.get(|s| &s.encoded) >= expected * 98 / 100);
        assert!(largest_keyframe_gap(&r.packets) < 1.05);
    }
}

#[test]
#[ignore = "needs a GPU"]
fn a_fast_screen_is_capped_to_the_chosen_rate() {
    let r = run((1920, 1080), (1920, 1080), 144, 60, Codec::H264, 4.0, 4.0);
    let encoded = r.get(|s| &s.encoded);
    assert!((235..=250).contains(&encoded), "{encoded}");
    assert_eq!(r.get(|s| &s.dropped), 0);
}

#[test]
#[ignore = "needs a GPU"]
fn a_static_screen_stays_cheap_but_keeps_keyframes_coming() {
    // 144 Hz, so that the last image is likely to have arrived early.
    let r = run((1920, 1080), (1280, 720), 144, 60, Codec::H264, 0.5, 5.0);
    let repeated = r.get(|s| &s.repeated);
    assert!((7..=10).contains(&repeated), "{repeated}");
    assert!(largest_keyframe_gap(&r.packets) < 1.6);
    // The very last image must not be lost to the frame rate cap.
    let (captured, encoded, skipped) = (
        r.get(|s| &s.captured),
        r.get(|s| &s.encoded),
        r.get(|s| &s.skipped),
    );
    assert_eq!(captured, encoded + skipped);
}

#[test]
#[ignore = "needs a hardware encoder"]
fn a_preview_does_not_disturb_the_recording() {
    let shown = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counter = Arc::clone(&shown);
    let feed = Arc::new(PreviewFeed::new(move || {
        counter.fetch_add(1, Ordering::Relaxed);
    }));
    // Nobody is watching.
    let args = ((2560, 1440), (1920, 1080), 165, 165, Codec::H264);
    let go = |total| {
        let feed = Some(Arc::clone(&feed));
        run_shown(args.0, args.1, args.2, args.3, args.4, 3.0, total, feed)
    };
    let alone = go(3.0);
    assert_eq!(shown.load(Ordering::Relaxed), 0, "nobody asked");

    let watched = Arc::new(AtomicBool::new(true));
    let watcher = {
        let (feed, watched) = (Arc::clone(&feed), Arc::clone(&watched));
        std::thread::spawn(move || {
            let mut size = None;
            while watched.load(Ordering::Relaxed) {
                if let Some(picture) = feed.picture(30) {
                    size = Some((picture.width, picture.height));
                    let bytes = picture.width * picture.height * 4;
                    assert_eq!(picture.pixels.len() as u32, bytes);
                    assert!(picture.pixels.iter().any(|c| *c > 60));
                }
                std::thread::sleep(Duration::from_millis(16));
            }
            size
        })
    };
    // Nothing changes in the last second, so there is nothing new to show.
    let both = go(4.0);
    watched.store(false, Ordering::Relaxed);
    assert_eq!(watcher.join().unwrap(), Some((640, 360)));
    let count = shown.load(Ordering::Relaxed);
    println!("{count} pictures in 3 s");
    assert!((60..=95).contains(&count), "{count}");
    // Gone with the recording.
    assert!(feed.picture(30).is_none());
    let lost = |run: &Run| run.get(|s| &s.dropped);
    println!(
        "dropped {} alone, {} while watched",
        lost(&alone),
        lost(&both)
    );
    assert!(lost(&both) <= lost(&alone) + 3);
}
