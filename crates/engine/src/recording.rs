//! Recording straight to disk, for as long as wanted.
//!
//! The buffer's thread hands over about a second of packets at a time. They are
//! written by a thread of their own, so a slow disk cannot disturb capture.

use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;

use slipstream_audio::{AAC_CONFIG, CHANNELS, SAMPLE_RATE};
use slipstream_buffer::{Snapshot, Stored};
use slipstream_core::output::create_new_file;
use slipstream_core::{Ticks, TrackId};
use slipstream_mp4::{
    AudioTrack, Clip, Mp4Error, Recording, VideoTrack, append_app_name, append_bookmarks,
};
use slipstream_win::free_space;

use crate::StreamInfo;
use crate::replay::{SavedClip, samples};

/// Seconds that may wait for the disk, in RAM.
const MAX_WAITING: usize = 30;
/// Recording stops while there is still room to complete the file, and for
/// Windows to work.
const KEEP_FREE: u64 = 1 << 30;

#[derive(Default)]
struct Part {
    video: Vec<Stored>,
    system: Vec<Stored>,
    microphone: Vec<Stored>,
    voice: Vec<Stored>,
}

impl Part {
    fn track(&mut self, track: TrackId) -> &mut Vec<Stored> {
        match track {
            TrackId::Video => &mut self.video,
            TrackId::SystemAudio => &mut self.system,
            TrackId::Microphone => &mut self.microphone,
            TrackId::VoiceChat => &mut self.voice,
        }
    }
}

enum Message {
    Part(Part),
    /// When it ends, which application it shows, and the bookmarks.
    Finish(Ticks, Option<String>, Vec<Ticks>),
}

/// How a recording ended.
pub(crate) struct Outcome {
    /// The file, if anything worth keeping was written.
    pub clip: Option<SavedClip>,
    /// What cut it short.
    pub problem: Option<String>,
}

/// One file being written.
pub(crate) struct ActiveRecording {
    pub start: Ticks,
    pub path: PathBuf,
    part: Part,
    messages: SyncSender<Message>,
    bytes: Arc<AtomicU64>,
    lost_seconds: u64,
    _writer: JoinHandle<()>,
}

impl ActiveRecording {
    /// Starts with the footage in `opening`. `on_end` is called on the writer's
    /// thread once the file is closed, for whatever reason.
    pub fn start(
        opening: Snapshot,
        info: StreamInfo,
        directory: PathBuf,
        name: &str,
        on_end: impl FnOnce(Outcome) + Send + 'static,
    ) -> Result<Self, Mp4Error> {
        std::fs::create_dir_all(&directory)?;
        if free_space(&directory).is_some_and(|free| free < KEEP_FREE) {
            return Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into());
        }
        let (file, path) = create_new_file(&directory, name, "mp4")?;
        let track = |name: &str| AudioTrack {
            name: name.into(),
            sample_rate: SAMPLE_RATE,
            channels: CHANNELS,
            config: AAC_CONFIG.into(),
            samples: vec![],
        };
        // The encoder rejects anything larger than 8192, well within 16 bits.
        let side = |n: u32| u16::try_from(n).unwrap_or(u16::MAX);
        let start = opening.start;
        let clip = Clip {
            start,
            end: start,
            video: VideoTrack {
                config: info.config,
                width: side(info.width),
                height: side(info.height),
                samples: vec![],
            },
            audio: vec![
                track("System audio"),
                track("Microphone"),
                track("Voice chat"),
            ],
        };
        let recording = Recording::new(file, clip)?;
        let (messages, received) = sync_channel(MAX_WAITING);
        let bytes = Arc::new(AtomicU64::new(0));
        let (counter, target) = (Arc::clone(&bytes), path.clone());
        let writer = std::thread::Builder::new()
            .name("recording".into())
            .spawn(move || on_end(write(recording, start, target, &received, &counter)))?;
        Ok(Self {
            start,
            path,
            part: Part {
                video: opening.video,
                system: opening.system,
                microphone: opening.microphone,
                voice: opening.voice,
            },
            messages,
            bytes,
            lost_seconds: 0,
            _writer: writer,
        })
    }

    pub fn push(&mut self, packet: Stored) {
        if packet.track == TrackId::Video && packet.keyframe && !self.part.video.is_empty() {
            self.hand_over();
        }
        self.part.track(packet.track).push(packet);
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    /// Seconds left out because the disk could not keep up.
    pub fn lost_seconds(&self) -> u64 {
        self.lost_seconds
    }

    fn hand_over(&mut self) {
        let part = std::mem::take(&mut self.part);
        // Each part starts with a keyframe, so leaving one out does no harm to
        // the next. A writer that has gone has already reported why.
        if let Err(TrySendError::Full(_)) = self.messages.try_send(Message::Part(part)) {
            self.lost_seconds += 1;
        }
    }

    /// Completes the file in the background. It will end at `end`.
    pub fn finish(mut self, end: Ticks, app: Option<String>, bookmarks: Vec<Ticks>) {
        for track in [
            TrackId::Video,
            TrackId::SystemAudio,
            TrackId::Microphone,
            TrackId::VoiceChat,
        ] {
            self.part.track(track).retain(|p| p.pts < end);
        }
        self.hand_over();
        // If the disk is far behind, the writer ends with the last part instead.
        let _ = self.messages.try_send(Message::Finish(end, app, bookmarks));
    }
}

fn write(
    mut recording: Recording<File>,
    start: Ticks,
    path: PathBuf,
    messages: &Receiver<Message>,
    bytes: &AtomicU64,
) -> Outcome {
    let mut written_until = start;
    let mut problem = None;
    // Without `Finish`, the end of the last part is the best answer.
    let mut end = None;
    let mut app = None;
    let mut bookmarks = vec![];
    for message in messages {
        let part = match message {
            Message::Part(part) => part,
            Message::Finish(time, name, marks) => {
                bookmarks = marks;
                end = Some(time);
                app = name;
                break;
            }
        };
        let last = part.video.last().map(|p| p.pts + p.duration);
        let sound = vec![
            samples(part.system),
            samples(part.microphone),
            samples(part.voice),
        ];
        if let Err(e) = recording.write(samples(part.video), sound) {
            problem = Some(e.to_string());
            break;
        }
        written_until = last.unwrap_or(written_until);
        bytes.store(recording.bytes(), Ordering::Relaxed);
        if free_space(&path).is_some_and(|free| free < KEEP_FREE) {
            problem = Some("the disk is almost full".into());
            break;
        }
    }
    let end = end.unwrap_or(written_until);
    let finished = recording.finish(end).and_then(|mut file| {
        append_app_name(&mut file, app.as_deref().unwrap_or_default())?;
        append_bookmarks(&mut file, &bookmarks)?;
        Ok(())
    });
    if let Err(e) = finished {
        problem.get_or_insert(e.to_string());
    }
    let clip = (written_until > start).then_some(SavedClip {
        path: path.clone(),
        length: end - start,
    });
    if clip.is_none() {
        // Created by this recording, and holds nothing.
        let _ = std::fs::remove_file(&path);
    }
    Outcome { clip, problem }
}
