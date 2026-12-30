//! The rolling replay buffer. Holds encoded packets in RAM, evicts whole GOPs,
//! and hands out cheap snapshots for saving.
//!
//! The ring is owned by one thread and has no locks. A [`Snapshot`] shares the
//! packets by reference count, so it can be written to disk on another thread
//! while capture carries on.
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use slipstream_core::{Packet, Ticks, TrackId};

/// Audio kept from before the oldest GOP. An AAC frame can only be decoded
/// correctly after the one before it, so a clip needs the frame covering its
/// first instant plus one more. Three 1024-sample frames at 44.1 kHz is 70 ms.
const AUDIO_PREROLL: Ticks = Ticks::from_millis(70);

/// How much audio to hold while there is no video yet.
const AUDIO_WITHOUT_VIDEO: Ticks = Ticks::from_secs(2);

/// A shared packet. Cloning copies a reference, not the data.
///
/// It counts towards [`GopRing::resident_bytes`] until the last clone is
/// dropped, even after the ring has evicted it.
#[derive(Debug, Clone)]
pub struct Stored(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    packet: Packet,
    resident: Arc<AtomicU64>,
}

impl Deref for Stored {
    type Target = Packet;
    fn deref(&self) -> &Packet {
        &self.0.packet
    }
}

impl AsRef<[u8]> for Stored {
    fn as_ref(&self) -> &[u8] {
        &self.0.packet.data
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.resident
            .fetch_sub(size_of_packet(&self.packet), Ordering::Relaxed);
    }
}

fn size_of_packet(p: &Packet) -> u64 {
    p.data.len() as u64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Footage to keep. The ring holds up to one GOP more than this.
    pub duration: Ticks,
    /// Hard limit on encoded bytes. Takes priority over `duration`.
    pub max_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PushError {
    #[error("packet is not newer than the previous one on its track")]
    OutOfOrder,
}

#[derive(Debug, Default)]
struct Gop {
    /// Never empty, and starts with a keyframe.
    frames: Vec<Stored>,
    bytes: u64,
}

impl Gop {
    fn start(&self) -> Ticks {
        self.frames[0].pts
    }
}

#[derive(Debug)]
pub struct GopRing {
    limits: Limits,
    gops: VecDeque<Gop>,
    system: VecDeque<Stored>,
    microphone: VecDeque<Stored>,
    voice: VecDeque<Stored>,
    bytes: u64,
    resident: Arc<AtomicU64>,
    byte_limited: bool,
}

/// An immutable view of part of the ring, ready to be written to a file.
#[derive(Debug)]
pub struct Snapshot {
    /// Time zero of the clip: exactly the first video frame, which is an IDR.
    pub start: Ticks,
    pub end: Ticks,
    pub video: Vec<Stored>,
    /// Starts slightly before `start`; the muxer trims it with an edit list.
    pub system: Vec<Stored>,
    pub microphone: Vec<Stored>,
    pub voice: Vec<Stored>,
}

impl GopRing {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            gops: VecDeque::new(),
            system: VecDeque::new(),
            microphone: VecDeque::new(),
            voice: VecDeque::new(),
            bytes: 0,
            resident: Arc::default(),
            byte_limited: false,
        }
    }

    /// Adds a packet, then evicts whatever is no longer needed.
    ///
    /// Video that arrives before the first keyframe is discarded, because it
    /// could not be decoded. Anything else is returned, to be shared further.
    pub fn push(&mut self, packet: Packet) -> Result<Option<Stored>, PushError> {
        let newest = match packet.track {
            TrackId::Video => self.gops.back().and_then(|g| g.frames.last()),
            TrackId::SystemAudio => self.system.back(),
            TrackId::Microphone => self.microphone.back(),
            TrackId::VoiceChat => self.voice.back(),
        };
        if newest.is_some_and(|n| packet.pts <= n.pts) {
            return Err(PushError::OutOfOrder);
        }
        if packet.track == TrackId::Video && !packet.keyframe && self.gops.is_empty() {
            return Ok(None);
        }

        let size = size_of_packet(&packet);
        self.bytes += size;
        self.resident.fetch_add(size, Ordering::Relaxed);
        let (track, keyframe) = (packet.track, packet.keyframe);
        let stored = Stored(Arc::new(Inner {
            packet,
            resident: Arc::clone(&self.resident),
        }));
        let shared = stored.clone();
        match track {
            TrackId::Video => {
                if keyframe {
                    self.gops.push_back(Gop::default());
                }
                let gop = self
                    .gops
                    .back_mut()
                    .expect("a delta frame is only kept after a keyframe");
                gop.frames.push(stored);
                gop.bytes += size;
            }
            TrackId::SystemAudio => self.system.push_back(stored),
            TrackId::Microphone => self.microphone.push_back(stored),
            TrackId::VoiceChat => self.voice.push_back(stored),
        }
        self.evict();
        Ok(Some(shared))
    }

    fn evict(&mut self) {
        // By time: drop the oldest GOP only if the rest still covers the target.
        while let (Some(next), Some(end)) = (self.gops.get(1), self.video_end())
            && end - next.start() >= self.limits.duration
        {
            self.drop_oldest_gop();
            self.byte_limited = false;
        }
        self.trim_audio();

        // By size: the limit wins, even if the clip becomes shorter.
        while self.bytes > self.limits.max_bytes && !self.gops.is_empty() {
            // Dropping the only GOP empties the ring until the next keyframe.
            // That bounds memory even if an encoder stops sending keyframes.
            self.drop_oldest_gop();
            self.byte_limited = true;
            self.trim_audio();
        }
    }

    fn drop_oldest_gop(&mut self) {
        if let Some(gop) = self.gops.pop_front() {
            self.bytes -= gop.bytes;
        }
    }

    fn trim_audio(&mut self) {
        let video_start = self.gops.front().map(Gop::start);
        for queue in [&mut self.system, &mut self.microphone, &mut self.voice] {
            let Some(newest) = queue.back().map(|p| p.pts) else {
                continue;
            };
            let keep_from = match video_start {
                Some(start) => start - AUDIO_PREROLL,
                None => newest - AUDIO_WITHOUT_VIDEO,
            };
            while let Some(p) = queue.front()
                && p.pts + p.duration <= keep_from
            {
                self.bytes -= size_of_packet(p);
                queue.pop_front();
            }
        }
    }

    fn video_end(&self) -> Option<Ticks> {
        let last = self.gops.back()?.frames.last()?;
        Some(last.pts + last.duration)
    }

    /// Takes a clip ending at `until` (the moment the hotkey was pressed).
    ///
    /// With `recent`, the clip covers at least that much time if available, and
    /// starts on the nearest earlier keyframe. Returns `None` if there is no
    /// video before `until`.
    pub fn snapshot(&self, until: Ticks, recent: Option<Ticks>) -> Option<Snapshot> {
        let usable = self.gops.partition_point(|g| g.start() < until);
        let first = match recent {
            Some(span) => self
                .gops
                .partition_point(|g| g.start() <= until - span)
                .saturating_sub(1),
            None => 0,
        };
        if first >= usable {
            return None;
        }

        let video: Vec<_> = self
            .gops
            .range(first..usable)
            .flat_map(|g| &g.frames)
            .take_while(|f| f.pts < until)
            .cloned()
            .collect();
        let start = video.first()?.pts;
        let audio = |queue: &VecDeque<Stored>| {
            let from = queue.partition_point(|p| p.pts + p.duration <= start - AUDIO_PREROLL);
            let to = queue.partition_point(|p| p.pts < until).max(from);
            queue.range(from..to).cloned().collect()
        };
        Some(Snapshot {
            start,
            end: until,
            system: audio(&self.system),
            microphone: audio(&self.microphone),
            voice: audio(&self.voice),
            video,
        })
    }

    /// The time up to which `track` has been received. A save waits for every
    /// active track to reach the hotkey time.
    pub fn received_until(&self, track: TrackId) -> Option<Ticks> {
        let last = match track {
            TrackId::Video => return self.video_end(),
            TrackId::SystemAudio => self.system.back()?,
            TrackId::Microphone => self.microphone.back()?,
            TrackId::VoiceChat => self.voice.back()?,
        };
        Some(last.pts + last.duration)
    }

    /// Start time and size of each GOP, oldest first. The sizes show how much
    /// was happening on screen.
    pub fn gops(&self) -> impl Iterator<Item = (Ticks, u64)> + '_ {
        self.gops.iter().map(|g| (g.start(), g.bytes))
    }

    /// Length of footage currently held.
    pub fn duration(&self) -> Ticks {
        match (self.gops.front(), self.video_end()) {
            (Some(g), Some(end)) => end - g.start(),
            _ => Ticks::ZERO,
        }
    }

    /// Bytes held by the ring itself. At most `max_bytes` plus the audio kept
    /// while there is no video.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Bytes in RAM including packets that only a pending save still holds.
    pub fn resident_bytes(&self) -> u64 {
        self.resident.load(Ordering::Relaxed)
    }

    /// True while the byte limit is keeping the buffer shorter than requested.
    pub fn is_byte_limited(&self) -> bool {
        self.byte_limited
    }

    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
        self.byte_limited = false;
        self.evict();
    }

    /// Drops the video but keeps the sound, which carries on unchanged. Needed
    /// when the video encoder restarts, because packets from before and after
    /// cannot share one MP4 track. Sound from before the next video is trimmed.
    pub fn clear_video(&mut self) {
        while !self.gops.is_empty() {
            self.drop_oldest_gop();
        }
        self.byte_limited = false;
        self.trim_audio();
    }

    /// Empties the ring.
    pub fn clear(&mut self) {
        self.gops.clear();
        self.system.clear();
        self.microphone.clear();
        self.voice.clear();
        self.bytes = 0;
        self.byte_limited = false;
    }
}

#[cfg(test)]
mod tests;
