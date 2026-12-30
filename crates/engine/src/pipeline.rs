//! The video path: captured image, GPU scaling, encoder, packet.
//!
//! One thread owns all of it and sleeps until there is something to do, so
//! there are no locks and no polling.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Duration;

use slipstream_capture::{Frame, FrameSource};
use slipstream_core::config::Codec;
use slipstream_core::{Packet, Ticks, TrackId};
use slipstream_encode::{EncodedFrame, VideoEncoder, VideoSettings};
use slipstream_mp4::VideoConfig;
use slipstream_win::{Device, Nv12Texture, Scaler, now};

use crate::EngineError;
use crate::pacer::Pacer;
use crate::preview::{PreviewFeed, Previewer};

/// Time between keyframes, which is also the smallest unit the buffer drops.
const KEYFRAME_INTERVAL: Ticks = Ticks::from_secs(1);
/// How often the last image is repeated while nothing on screen changes. This
/// keeps keyframes coming, so the buffer can still drop old footage.
const REPEAT_INTERVAL: Ticks = Ticks::from_millis(500);
/// How soon to look again for a preview picture that the GPU is working on.
const PREVIEW_WAIT: Duration = Duration::from_millis(4);
/// Scaled frames waiting for or inside the encoder.
const POOL_SIZE: usize = 8;

/// Wakes the pipeline's thread. Cheap to clone, and never blocks.
#[derive(Debug, Clone)]
pub struct Waker(SyncSender<()>);

impl Waker {
    /// Creates a waker and the receiver to give to [`Pipeline::new`].
    pub fn new() -> (Self, Receiver<()>) {
        // One slot is enough: a pending wake-up covers any later ones.
        let (sender, receiver) = sync_channel(1);
        (Self(sender), receiver)
    }

    pub fn wake(&self) {
        let _ = self.0.try_send(());
    }
}

/// Counters that can be read from any thread.
#[derive(Debug, Default)]
pub struct Stats {
    /// Images received from the screen.
    pub captured: AtomicU64,
    /// Images encoded, not counting repeats.
    pub encoded: AtomicU64,
    /// Repeats of the last image while the screen was static.
    pub repeated: AtomicU64,
    /// Images left out because the screen is faster than the recording.
    pub skipped: AtomicU64,
    /// Images lost because the GPU could not keep up. Ideally zero.
    pub dropped: AtomicU64,
}

fn count(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    pub config: VideoConfig,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug)]
pub enum VideoEvent {
    /// Always sent before the first packet.
    Started(StreamInfo),
    Packet(Packet),
}

#[derive(Debug, Clone, Copy)]
pub struct PipelineSettings {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

pub struct Pipeline<S> {
    source: S,
    scaler: Scaler,
    encoder: VideoEncoder,
    pool: Vec<Nv12Texture>,
    pacer: Pacer,
    woken: Receiver<()>,
    stats: Arc<Stats>,
    output: Output,
    /// The newest image that has not been encoded yet. Kept even if it came too
    /// early, because if the screen then goes static it is the one to show.
    pending: Option<Frame>,
    /// Scaled images waiting for the encoder, oldest first, by pool index. This
    /// absorbs short pauses in the encoder without losing any.
    queued: VecDeque<(usize, Ticks)>,
    /// Pool index of the last encoded image, for repeats.
    last: Option<usize>,
    /// When that image was captured.
    last_time: Ticks,
    previewer: Option<Previewer>,
    last_pts: Ticks,
    last_keyframe: Option<Ticks>,
    interval: Ticks,
}

/// Turns encoder output into packets.
struct Output {
    settings: PipelineSettings,
    info: Option<StreamInfo>,
    /// Pool indices inside the encoder, oldest first.
    in_flight: VecDeque<usize>,
    waiting: Vec<EncodedFrame>,
    /// Warm-up frames still to come out, which are thrown away.
    discard: usize,
}

impl<S: FrameSource> Pipeline<S> {
    pub fn new(
        device: &Device,
        source: S,
        settings: PipelineSettings,
        (waker, woken): (Waker, Receiver<()>),
        stats: Arc<Stats>,
    ) -> Result<Self, EngineError> {
        let PipelineSettings {
            codec,
            width,
            height,
            fps,
            bitrate_kbps,
        } = settings;
        let encoder = VideoEncoder::new(
            device,
            VideoSettings {
                codec,
                width,
                height,
                fps,
                bitrate_kbps,
            },
            move || waker.wake(),
        )?;
        Ok(Self {
            source,
            scaler: Scaler::new(device, width, height)?,
            encoder,
            pool: (0..POOL_SIZE)
                .map(|_| device.nv12_target(width, height))
                .collect::<Result<_, _>>()?,
            pacer: Pacer::new(fps),
            woken,
            stats,
            output: Output {
                settings,
                info: None,
                in_flight: VecDeque::new(),
                waiting: vec![],
                discard: 0,
            },
            pending: None,
            queued: VecDeque::new(),
            last: None,
            last_time: Ticks::ZERO,
            previewer: None,
            last_pts: Ticks(i64::MIN),
            last_keyframe: None,
            interval: Ticks::from_units(1, fps),
        })
    }

    /// Also makes small pictures for `feed`, whenever they are wanted.
    pub fn with_preview(mut self, device: &Device, feed: Arc<PreviewFeed>) -> Self {
        let size = (self.output.settings.width, self.output.settings.height);
        self.previewer = Some(Previewer::new(device, feed, size));
        self
    }

    /// Runs until `stop` returns true or the source ends, then finishes the
    /// frames still in the encoder. `sink` must not block for long.
    pub fn run(
        mut self,
        stop: impl Fn() -> bool,
        mut sink: impl FnMut(VideoEvent),
    ) -> Result<(), EngineError> {
        self.warm_up()?;
        while !stop() && !self.source.has_ended() {
            self.deliver(&mut sink)?;
            self.take_frames()?;
            self.scale_pending()?;
            self.submit_queued()?;
            self.repeat_if_static()?;
            self.update_preview();
            // Both outcomes mean "look again": woken, or timed out.
            let _ = self.woken.recv_timeout(self.next_deadline());
        }
        while !self.queued.is_empty() {
            let waiting = &mut self.output.waiting;
            self.encoder.wait_until_ready(&mut |f| waiting.push(f))?;
            self.submit_queued()?;
        }
        let Self {
            encoder,
            mut output,
            ..
        } = self;
        // Read before draining, as the encoder is consumed.
        let header = encoder.stream_header();
        let mut rest = vec![];
        encoder.finish(&mut |f| rest.push(f))?;
        output.waiting.append(&mut rest);
        output.emit(header, &mut sink)
    }

    /// Encodes blank frames until one comes out. Encoders take 100 ms or more to
    /// start, which would otherwise leave a gap just after the first image.
    fn warm_up(&mut self) -> Result<(), EngineError> {
        let start = now() - Ticks::from_secs(1);
        for n in 0..POOL_SIZE as i64 {
            let waiting = &mut self.output.waiting;
            self.encoder.wait_until_ready(&mut |f| waiting.push(f))?;
            if !waiting.is_empty() {
                break;
            }
            self.encoder.submit(
                &self.pool[0],
                start + Ticks::from_millis(n),
                self.interval,
                n == 0,
            )?;
            self.output.discard += 1;
        }
        // Images from before now are out of date. Keep the newest, because on a
        // static screen it is the only one there will be.
        while let Some(frame) = self.source.next_frame()? {
            self.pending = Some(frame);
        }
        if let Some(frame) = &mut self.pending {
            // The queue was full, so even the newest is old by now. It starts
            // the recording, rather than leaving a gap after itself.
            frame.time = now();
        }
        Ok(())
    }

    fn deliver(&mut self, sink: &mut impl FnMut(VideoEvent)) -> Result<(), EngineError> {
        let waiting = &mut self.output.waiting;
        self.encoder.pump(&mut |f| waiting.push(f))?;
        if self.output.waiting.is_empty() {
            return Ok(());
        }
        let header = if self.output.info.is_none() {
            self.encoder.stream_header()
        } else {
            None
        };
        self.output.emit(header, sink)
    }

    /// Takes every waiting image, encoding those that are due and otherwise
    /// keeping only the newest.
    fn take_frames(&mut self) -> Result<(), EngineError> {
        while let Some(frame) = self.source.next_frame()? {
            count(&self.stats.captured);
            self.pacer.saw(frame.time);
            self.scale_pending()?;
            if let Some(old) = self.pending.replace(frame) {
                let was_due = self.pacer.is_due(old.time);
                count(if was_due {
                    &self.stats.dropped
                } else {
                    &self.stats.skipped
                });
            }
        }
        Ok(())
    }

    fn scale_pending(&mut self) -> Result<(), EngineError> {
        let Some(frame) = &self.pending else {
            return Ok(());
        };
        // An early image becomes due once its turn comes without a newer one.
        if !self.pacer.is_due(frame.time)
            && (!self.pacer.is_due(now()) || self.newer_is_likely(frame.time))
        {
            return Ok(());
        }
        let Some(slot) = self.free_slot() else {
            return Ok(());
        };
        let Some(frame) = self.pending.take() else {
            return Ok(());
        };
        self.scaler
            .convert(&frame.texture, frame.content, &self.pool[slot])?;
        self.queued.push_back((slot, frame.time));
        // The first image has no true time, so the rhythm starts with the next.
        if self.last.is_some() {
            self.pacer.sent(frame.time);
        }
        Ok(())
    }

    fn submit_queued(&mut self) -> Result<(), EngineError> {
        while self.encoder.is_ready()
            && let Some((slot, time)) = self.queued.pop_front()
        {
            self.submit(slot, time)?;
            self.last_time = time;
            count(&self.stats.encoded);
        }
        Ok(())
    }

    /// While the screen is changing, another image follows within a frame time.
    /// Waiting for it gives more even motion than encoding an early one.
    fn newer_is_likely(&self, time: Ticks) -> bool {
        now() - time < self.interval + self.interval
    }

    fn repeat_if_static(&mut self) -> Result<(), EngineError> {
        let (Some(slot), None) = (self.last, &self.pending) else {
            return Ok(());
        };
        let time = now();
        if !self.queued.is_empty()
            || time - self.last_pts < REPEAT_INTERVAL
            || !self.encoder.is_ready()
        {
            return Ok(());
        }
        // The encoder only reads the texture, so it can be submitted again.
        self.submit(slot, time)?;
        count(&self.stats.repeated);
        Ok(())
    }

    fn update_preview(&mut self) {
        // The last image is not drawn over until there is a newer one.
        if let (Some(previewer), Some(slot)) = (&mut self.previewer, self.last) {
            previewer.update(&self.pool[slot], self.last_time);
        }
    }

    fn free_slot(&self) -> Option<usize> {
        (0..self.pool.len()).find(|i| {
            Some(*i) != self.last
                && !self.output.in_flight.contains(i)
                && !self.queued.iter().any(|(queued, _)| queued == i)
        })
    }

    fn submit(&mut self, slot: usize, time: Ticks) -> Result<(), EngineError> {
        // An image can carry a time just before the repeat it follows.
        let pts = time.max(self.last_pts + Ticks::from_millis(1));
        // Half a frame early is closer than half a frame late.
        let keyframe = self
            .last_keyframe
            .is_none_or(|k| pts - k >= KEYFRAME_INTERVAL - Ticks(self.interval.0 / 2));
        self.encoder
            .submit(&self.pool[slot], pts, self.interval, keyframe)?;
        self.output.in_flight.push_back(slot);
        self.last = Some(slot);
        self.last_pts = pts;
        if keyframe {
            self.last_keyframe = Some(pts);
        }
        Ok(())
    }

    /// How long the thread may sleep if nothing wakes it.
    fn next_deadline(&self) -> Duration {
        let wait = match (&self.pending, self.last) {
            (Some(_), _) => self.interval,
            (None, Some(_)) => self.last_pts + REPEAT_INTERVAL - now(),
            (None, None) => REPEAT_INTERVAL,
        };
        let wait = wait.0.clamp(Ticks::from_millis(1).0, REPEAT_INTERVAL.0);
        let wait = Duration::from_nanos(wait as u64 * 100);
        match &self.previewer {
            Some(previewer) if previewer.is_busy() => wait.min(PREVIEW_WAIT),
            _ => wait,
        }
    }
}

impl Output {
    fn emit(
        &mut self,
        header: Option<Vec<u8>>,
        sink: &mut impl FnMut(VideoEvent),
    ) -> Result<(), EngineError> {
        for frame in self.waiting.drain(..) {
            if self.discard > 0 {
                self.discard -= 1;
                continue;
            }
            self.in_flight.pop_front();
            let info = match &self.info {
                Some(info) => info,
                None => {
                    let build = |h: &[u8]| match self.settings.codec {
                        Codec::H264 => VideoConfig::h264(h),
                        Codec::Hevc => VideoConfig::hevc(h),
                    };
                    // Drivers publish the header separately, in the first
                    // keyframe, or both.
                    let config = match header.as_deref().map(build) {
                        Some(Ok(c)) => c,
                        _ => build(&frame.data)?,
                    };
                    let info = StreamInfo {
                        config,
                        width: self.settings.width,
                        height: self.settings.height,
                    };
                    sink(VideoEvent::Started(info.clone()));
                    self.info.insert(info)
                }
            };
            sink(VideoEvent::Packet(Packet {
                track: TrackId::Video,
                pts: frame.pts,
                duration: frame.duration,
                keyframe: frame.keyframe,
                data: info.config.to_length_prefixed(&frame.data)?,
            }));
        }
        Ok(())
    }
}
