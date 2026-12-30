//! Needs a GPU and a screen:
//! `cargo test -p slipstream-engine --test restart -- --ignored`

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use slipstream_capture::Target;
use slipstream_core::config::Video;
use slipstream_engine::{VideoEvent, VideoRecorder, VideoRequest};
use slipstream_win::adapters;

/// Stopping the only recording used to unload COM, so the next one crashed.
#[test]
#[ignore = "records the screen for a few seconds, and needs a GPU"]
fn recording_can_start_again_and_again() {
    let screen = adapters()
        .unwrap()
        .into_iter()
        .flat_map(|a| a.outputs)
        .next();
    let target = Target::Monitor(screen.expect("a screen").monitor);
    for fps in [60, 90, 60, 30, 60] {
        let packets = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&packets);
        let request = VideoRequest {
            target,
            video: Video {
                fps,
                ..Default::default()
            },
            show_cursor: true,
        };
        let recorder = VideoRecorder::start(request, None, move |event| {
            if matches!(event, VideoEvent::Packet(_)) {
                counter.fetch_add(1, Ordering::Relaxed);
            }
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(800));
        recorder.stop().unwrap();
        assert!(packets.load(Ordering::Relaxed) > 0);
    }
}
