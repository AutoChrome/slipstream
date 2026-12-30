use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use slipstream_capture::{CaptureError, CaptureOptions, ScreenCapture, Target, monitor_of};
use slipstream_core::config;
use slipstream_win::{Device, MediaRuntime, adapters};

use crate::EngineError;
use crate::pipeline::{Pipeline, PipelineSettings, Stats, VideoEvent, Waker};
use crate::preview::PreviewFeed;

const MIN_SIZE: (u32, u32) = (256, 144);

#[derive(Debug, Clone)]
pub struct VideoRequest {
    pub target: Target,
    pub video: config::Video,
    pub show_cursor: bool,
}

/// Records a screen or window on its own thread until stopped or dropped.
pub struct VideoRecorder {
    thread: Option<JoinHandle<Result<(), EngineError>>>,
    stopping: Arc<AtomicBool>,
    waker: Waker,
    stats: Arc<Stats>,
}

impl VideoRecorder {
    /// Returns once capture is running, or with the reason it could not start.
    /// `sink` is called on the video thread and must not block for long.
    pub fn start(
        request: VideoRequest,
        preview: Option<Arc<PreviewFeed>>,
        sink: impl FnMut(VideoEvent) + Send + 'static,
    ) -> Result<Self, EngineError> {
        let stopping = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(Stats::default());
        let (waker, woken) = Waker::new();
        let (ready, started) = mpsc::sync_channel(1);

        let (stop, counters, wake) = (Arc::clone(&stopping), Arc::clone(&stats), waker.clone());
        let thread = std::thread::Builder::new()
            .name("video".into())
            .spawn(move || {
                // Declared first, so it is dropped after everything that needs it.
                let _runtime = MediaRuntime::new()?;
                let pipeline = match open(&request, preview, (wake, woken), counters) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return Ok(());
                    }
                };
                let _ = ready.send(Ok(()));
                pipeline.run(|| stop.load(Ordering::Acquire), sink)
            })?;

        match started.recv() {
            Ok(Ok(())) => Ok(Self {
                thread: Some(thread),
                stopping,
                waker,
                stats,
            }),
            Ok(Err(e)) => Err(e),
            // The thread ended before opening anything.
            Err(_) => Err(join(thread).err().unwrap_or(EngineError::Crashed)),
        }
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// False once the target has gone or recording has failed.
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Stops recording, delivers the last packets, and reports any failure.
    pub fn stop(mut self) -> Result<(), EngineError> {
        self.signal_stop();
        self.thread.take().map_or(Ok(()), join)
    }

    fn signal_stop(&self) {
        self.stopping.store(true, Ordering::Release);
        self.waker.wake();
    }
}

impl Drop for VideoRecorder {
    fn drop(&mut self) {
        self.signal_stop();
        if let Some(thread) = self.thread.take() {
            let _ = join(thread);
        }
    }
}

fn join(thread: JoinHandle<Result<(), EngineError>>) -> Result<(), EngineError> {
    thread.join().unwrap_or(Err(EngineError::Crashed))
}

fn open(
    request: &VideoRequest,
    preview: Option<Arc<PreviewFeed>>,
    wake: (Waker, mpsc::Receiver<()>),
    stats: Arc<Stats>,
) -> Result<Pipeline<ScreenCapture>, EngineError> {
    // Capture and encode on the GPU that drives the screen, so that frames are
    // never copied between GPUs.
    let monitor = monitor_of(request.target);
    let adapter = adapters()?
        .into_iter()
        .find(|a| a.outputs.iter().any(|o| o.monitor == monitor))
        .ok_or(CaptureError::TargetGone)?;
    let device = Device::new(&adapter)?;

    let video = &request.video;
    let options = CaptureOptions {
        show_cursor: request.show_cursor,
        max_fps: video.fps,
    };
    let waker = wake.0.clone();
    let capture = ScreenCapture::start(&device, request.target, options, move || waker.wake())?;
    let (width, height) = video.resolution.output_size(capture.size());
    // Encoders reject anything much smaller. The picture gets bars instead.
    let (width, height) = (width.max(MIN_SIZE.0), height.max(MIN_SIZE.1));
    let settings = PipelineSettings {
        codec: video.codec,
        width,
        height,
        fps: video.fps,
        bitrate_kbps: video.bitrate_kbps,
    };
    let pipeline = Pipeline::new(&device, capture, settings, wake, stats)?;
    Ok(match preview {
        Some(feed) => pipeline.with_preview(&device, feed),
        None => pipeline,
    })
}
