//! The replay buffer as a service: records in the background and saves clips on
//! request. The same footage can also be recorded straight to disk.
//!
//! One thread owns the buffer. Packets and requests reach it through one
//! bounded channel, so it needs no locks. Files are written on another thread,
//! so a slow disk cannot disturb recording.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use slipstream_audio::{
    AAC_CONFIG, AudioEvent, AudioRecorder, AudioSource, CHANNELS, Listen, Polish, SAMPLE_RATE,
};
use slipstream_buffer::{GopRing, Limits, Snapshot, Stored};
use slipstream_capture::{AppNames, AppProcesses, CaptureError, Target, WindowId};
use slipstream_core::hotkey::TalkKey;
use slipstream_core::output::write_new_file;
use slipstream_core::{Packet, Ticks, TrackId, config};
use slipstream_mp4::{
    AudioTrack, Clip, Mp4Error, Sample, VideoTrack, append_app_name, append_bookmarks, write_clip,
};
use slipstream_win::{adapters, now};

use crate::app_log::AppLog;
use crate::preview::{Picture, PreviewFeed};
use crate::recording::{ActiveRecording, Outcome};
use crate::{EngineError, StreamInfo, VideoEvent, VideoRecorder, VideoRequest};

/// About 25 s of packets at 240 fps. Only fills up if something is badly wrong.
const CHANNEL_SIZE: usize = 8192;
/// Saves that may wait for the disk. Each can keep old footage in RAM.
const MAX_WAITING_SAVES: usize = 4;
/// How long a save waits for the encoder to deliver the last few frames.
const SAVE_PATIENCE: Ticks = Ticks::from_millis(700);
const RETRY_INTERVAL: Ticks = Ticks::from_secs(3);
/// Dropped frames are reported over this many GOPs, so about a minute.
const DROP_WINDOW: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A screen by its Windows device name, or the first one if it is missing.
    Screen(Option<String>),
    Window(WindowId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaySettings {
    pub source: Source,
    pub show_cursor: bool,
    pub video: config::Video,
    pub audio: config::Audio,
    pub limits: Limits,
    /// Created when first needed.
    pub directory: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Starting,
    Recording,
    Paused,
    /// Recording failed and is tried again every few seconds.
    Retrying(String),
    /// The recorded window has closed. Its footage can still be saved.
    WindowClosed,
}

/// What a user interface needs to draw itself.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub state: State,
    /// Start time and size of each second or so of footage, oldest first.
    pub gops: Vec<(Ticks, u64)>,
    /// End of the footage.
    pub end: Ticks,
    pub bytes: u64,
    /// Moments the user marked in the footage, oldest first.
    pub bookmarks: Vec<Ticks>,
    /// The memory limit is keeping the buffer shorter than asked for.
    pub is_byte_limited: bool,
    /// Frames lost in the last minute because the GPU could not keep up.
    pub recently_dropped: u64,
    pub video_size: Option<(u32, u32)>,
    /// Why the speakers or the microphone are silent, in words for the user.
    pub audio_problems: Vec<String>,
    /// Saves not finished yet.
    pub saving: usize,
    pub recording: Option<RecordingStatus>,
}

/// A recording to disk that is in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingStatus {
    /// `None` until the first footage arrives.
    pub start: Option<Ticks>,
    pub path: Option<PathBuf>,
    pub bytes: u64,
    /// Seconds left out because the disk could not keep up.
    pub lost_seconds: u64,
}

impl Status {
    /// Length of the footage held.
    pub fn held(&self) -> Ticks {
        self.gops.first().map_or(Ticks::ZERO, |g| self.end - g.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SavedClip {
    pub path: PathBuf,
    pub length: Ticks,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// [`Replay::status`] has something new. Sent about once a second.
    Changed,
    /// [`Replay::preview`] has something new.
    Preview,
    Saved(SavedClip),
    SaveFailed(String),
    /// A recording to disk has ended. There may be a file, a problem, or both.
    Recorded {
        clip: Option<SavedClip>,
        problem: Option<String>,
    },
}

enum Message {
    Video(VideoEvent),
    Audio(AudioSource, AudioEvent),
    Configure(ReplaySettings),
    SetPaused(bool),
    Bookmark(Ticks),
    Save {
        until: Ticks,
        recent: Option<Ticks>,
        name: String,
    },
    SaveFinished,
    StartRecording(String),
    StopRecording(Ticks),
    RecordingEnded(PathBuf),
    Stop,
}

/// What the user has asked for. One request can fill several files, because a
/// change of picture needs a new one.
struct Wanted {
    name: String,
    /// Set once the user has asked to stop.
    until: Option<Ticks>,
    /// Go back to being paused afterwards.
    then_pause: bool,
}

/// A running replay buffer. Shared between threads by reference.
pub struct Replay {
    messages: SyncSender<Message>,
    status: Arc<Mutex<Status>>,
    preview: Arc<PreviewFeed>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Replay {
    /// Starts recording straight away. Problems with the screen or encoder are
    /// reported through [`Status`], not here. `on_event` must return quickly.
    pub fn start(
        settings: ReplaySettings,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, EngineError> {
        let (messages, received) = sync_channel(CHANNEL_SIZE);
        let status = Arc::new(Mutex::new(Status::default()));
        let on_event: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(on_event);

        let (jobs, waiting) = sync_channel::<Job>(MAX_WAITING_SAVES);
        let (finished, report) = (messages.clone(), Arc::clone(&on_event));
        let writer = std::thread::Builder::new()
            .name("clip writer".into())
            .spawn(move || {
                for job in waiting {
                    report(match write(job) {
                        Ok(clip) => Event::Saved(clip),
                        Err(e) => Event::SaveFailed(e.to_string()),
                    });
                    // The worker is gone once it is waiting for this thread.
                    let _ = finished.send(Message::SaveFinished);
                }
            })?;

        let report = Arc::clone(&on_event);
        let preview = Arc::new(PreviewFeed::new(move || report(Event::Preview)));
        let worker = Worker {
            preview: Arc::clone(&preview),
            ring: GopRing::new(settings.limits),
            settings,
            messages: messages.clone(),
            status: Arc::clone(&status),
            on_event,
            jobs,
            recorder: None,
            audio: vec![],
            audio_problems: vec![],
            info: None,
            is_fresh: false,
            state: State::Starting,
            retry_at: None,
            pending: vec![],
            saving: 0,
            dropped: VecDeque::new(),
            wanted: None,
            active: None,
            writers: 0,
            names: AppNames::default(),
            apps: AppLog::default(),
            bookmarks: vec![],
        };
        let thread = std::thread::Builder::new()
            .name("replay buffer".into())
            .spawn(move || {
                worker.run(received);
                // `run` drops the job queue, so the writer ends after the last.
                let _ = writer.join();
            })?;
        Ok(Self {
            messages,
            status,
            preview,
            thread: Mutex::new(Some(thread)),
        })
    }

    pub fn status(&self) -> Status {
        lock(&self.status).clone()
    }

    /// A small picture of what is being recorded now. `None` if nothing is, or
    /// if there is none yet. Asking keeps new ones coming for a moment, at most
    /// `per_second`, each with an [`Event::Preview`].
    pub fn preview(&self, per_second: u32) -> Option<Arc<Picture>> {
        self.preview.picture(per_second)
    }

    /// Applies new settings. Footage is only discarded if the picture itself
    /// changes, because two kinds of picture cannot share one file.
    pub fn configure(&self, settings: ReplaySettings) {
        self.send(Message::Configure(settings));
    }

    /// Pausing keeps the footage until recording starts again.
    pub fn set_paused(&self, paused: bool) {
        self.send(Message::SetPaused(paused));
    }

    /// Marks a moment, to be found again in the footage and what is saved of it.
    pub fn bookmark(&self, time: Ticks) {
        self.send(Message::Bookmark(time));
    }

    /// Saves everything up to `until`, or only the last `recent` of it, as a
    /// file called `name`. The result arrives as an [`Event`].
    pub fn save(&self, until: Ticks, recent: Option<Ticks>, name: String) {
        self.send(Message::Save {
            until,
            recent,
            name,
        });
    }

    /// Starts writing to disk, in a file called `name`, until told to stop. If
    /// the buffer was paused, it runs for as long as the recording does.
    pub fn start_recording(&self, name: String) {
        self.send(Message::StartRecording(name));
    }

    /// Ends the recording at `until`. The result arrives as an [`Event`].
    pub fn stop_recording(&self, until: Ticks) {
        self.send(Message::StopRecording(until));
    }

    /// Stops recording, after finishing any saves.
    pub fn stop(&self) {
        self.send(Message::Stop);
        if let Some(thread) = lock(&self.thread).take() {
            let _ = thread.join();
        }
    }

    fn send(&self, message: Message) {
        // Fails only after `stop`, when there is nothing left to control.
        let _ = self.messages.send(message);
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        self.stop();
    }
}

/// No code here can leave the data half changed, so a panic elsewhere while
/// holding the lock does not matter.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct PendingSave {
    until: Ticks,
    recent: Option<Ticks>,
    name: String,
    give_up_waiting: Ticks,
}

struct Job {
    snapshot: Snapshot,
    info: StreamInfo,
    directory: PathBuf,
    name: String,
    /// What it shows most of the time.
    app: Option<String>,
    /// Counted from the start.
    bookmarks: Vec<Ticks>,
}

/// One track of sound, as the settings ask for it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sound {
    source: AudioSource,
    from: Origin,
    polish: Polish,
    kbps: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Origin {
    Device(Option<config::AudioDevice>),
    Only {
        apps: Vec<String>,
        except: Option<String>,
    },
    Except(String),
}

impl Sound {
    fn wanted(settings: &config::Audio) -> Vec<Self> {
        let voice = settings.voice_app.clone();
        let system = match &voice {
            _ if settings.only_chosen_apps => Origin::Only {
                apps: settings.chosen_apps.clone(),
                except: voice.clone(),
            },
            Some(voice) => Origin::Except(voice.clone()),
            None => Origin::Device(settings.system_device.clone()),
        };
        let microphone = Origin::Device(settings.microphone_device.clone());
        let polish = Polish {
            removes_noise: settings.microphone_clean_up,
            push_to_talk: settings.push_to_talk.map(TalkKey::virtual_key),
        };
        let calls = voice.map(|voice| Origin::Only {
            apps: vec![voice],
            except: None,
        });
        [
            (AudioSource::System, settings.system.then_some(system)),
            (
                AudioSource::Microphone,
                settings.microphone.then_some(microphone),
            ),
            (AudioSource::VoiceChat, calls),
        ]
        .into_iter()
        .filter_map(|(source, from)| {
            Some(Self {
                source,
                from: from?,
                polish: match source {
                    AudioSource::Microphone => polish,
                    _ => Polish::default(),
                },
                kbps: settings.bitrate_kbps,
            })
        })
        .collect()
    }

    fn listen(&self) -> std::io::Result<Listen> {
        let find = |wanted, unwanted| {
            let processes = AppProcesses::watch(wanted, unwanted)?;
            std::io::Result::Ok(Box::new(move || processes.found()))
        };
        Ok(match self.from.clone() {
            Origin::Device(device) => Listen::Device(device),
            Origin::Only { apps, except } => Listen::Only(find(apps, except)?),
            Origin::Except(app) => Listen::Except(find(vec![app], None)?),
        })
    }
}

struct Worker {
    preview: Arc<PreviewFeed>,
    settings: ReplaySettings,
    ring: GopRing,
    messages: SyncSender<Message>,
    status: Arc<Mutex<Status>>,
    on_event: Arc<dyn Fn(Event) + Send + Sync>,
    jobs: SyncSender<Job>,
    recorder: Option<VideoRecorder>,
    /// Running exactly while video is.
    audio: Vec<(Sound, AudioRecorder)>,
    audio_problems: Vec<(AudioSource, String)>,
    /// Describes the footage in `ring`.
    info: Option<StreamInfo>,
    /// Whether the footage held is from the recorder that runs now. After a
    /// pause it is not at first, and may show another application.
    is_fresh: bool,
    state: State,
    retry_at: Option<Ticks>,
    pending: Vec<PendingSave>,
    saving: usize,
    /// The recorder's drop counter at each recent GOP.
    dropped: VecDeque<u64>,
    wanted: Option<Wanted>,
    active: Option<ActiveRecording>,
    /// Recordings whose files are not closed yet.
    writers: usize,
    names: AppNames,
    /// Which application was used, about once a second.
    apps: AppLog,
    /// Moments the user marked, oldest first.
    bookmarks: Vec<Ticks>,
}

impl Worker {
    fn run(mut self, received: Receiver<Message>) {
        self.start_recorder();
        loop {
            let message = match self.next_deadline() {
                Some(wait) => received.recv_timeout(wait),
                None => received.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(message) => self.handle(message),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.finish_pending_saves(false);
            self.finish_recording(false);
            self.check_recorder();
            if self.retry_at.is_some_and(|t| now() >= t) {
                self.start_recorder();
            }
        }
        self.stop_recorder();
        self.update_audio();
        // Packets that were already on their way may belong to a pending save.
        for message in received.try_iter() {
            match message {
                Message::Video(event) => self.handle_video(event),
                Message::Audio(source, event) => self.handle_audio(source, event),
                Message::RecordingEnded(_) => self.writers -= 1,
                _ => {}
            }
        }
        self.finish_pending_saves(true);
        self.end_file(now());
        while self.writers > 0 {
            match received.recv() {
                Ok(Message::RecordingEnded(_)) => self.writers -= 1,
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }

    /// How long to sleep if no message arrives. `None` means for ever.
    fn next_deadline(&self) -> Option<Duration> {
        let mut wait = self.recorder.as_ref().map(|_| Ticks::from_secs(1));
        let deadlines = self.pending.iter().map(|p| p.give_up_waiting);
        let stop = self.wanted.as_ref().and_then(|w| w.until);
        let deadlines = deadlines.chain(stop.map(|t| t + SAVE_PATIENCE));
        for deadline in deadlines.chain(self.retry_at) {
            let left = (deadline - now()).max(Ticks::from_millis(1));
            wait = Some(wait.map_or(left, |w| w.min(left)));
        }
        wait.map(|w| Duration::from_nanos(w.0 as u64 * 100))
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Video(event) => self.handle_video(event),
            Message::Audio(source, event) => self.handle_audio(source, event),
            Message::Configure(new) => self.configure(new),
            Message::SetPaused(true) => {
                self.stop_recorder();
                self.wanted = None;
                self.end_file(now());
                self.update_audio();
                self.set_state(State::Paused);
            }
            Message::SetPaused(false) => {
                if self.recorder.is_none() {
                    self.start_recorder();
                }
            }
            Message::Bookmark(time) => {
                // Without footage, there is nothing to mark.
                if self.recorder.is_some() {
                    self.bookmarks.push(time);
                    self.publish();
                }
            }
            Message::Save {
                until,
                recent,
                name,
            } => {
                self.pending.push(PendingSave {
                    until,
                    recent,
                    name,
                    give_up_waiting: until + SAVE_PATIENCE,
                });
            }
            Message::SaveFinished => {
                self.saving = self.saving.saturating_sub(1);
                self.publish();
            }
            Message::StartRecording(name) => self.want_recording(name),
            Message::StopRecording(until) => {
                if let Some(wanted) = &mut self.wanted {
                    wanted.until.get_or_insert(until);
                }
            }
            Message::RecordingEnded(path) => {
                self.writers = self.writers.saturating_sub(1);
                // Still active means that the disk ended it, not the user.
                if self.active.as_ref().is_some_and(|a| a.path == path) {
                    self.active = None;
                    if let Some(wanted) = &mut self.wanted {
                        wanted.until = Some(now());
                    }
                }
                self.publish();
            }
            Message::Stop => {}
        }
    }

    fn want_recording(&mut self, name: String) {
        if self.wanted.is_some() {
            return;
        }
        let then_pause = matches!(self.state, State::Paused | State::WindowClosed);
        self.wanted = Some(Wanted {
            name,
            until: None,
            then_pause,
        });
        if then_pause {
            self.start_recorder();
        } else {
            // What is in the buffer lets it start at the very moment of the
            // request, instead of at the next keyframe.
            self.begin_file();
        }
        self.publish();
    }

    /// Opens a file as soon as one is wanted and there is footage for it.
    fn begin_file(&mut self) {
        let Some(wanted) = self.wanted.as_ref().filter(|w| w.until.is_none()) else {
            return;
        };
        if self.active.is_some() || self.recorder.is_none() || !self.is_fresh {
            return;
        }
        let (Some(info), Some(end)) = (self.info.clone(), self.ring.received_until(TrackId::Video))
        else {
            return;
        };
        // The newest second, with any sound that is ahead of the picture.
        let Some(opening) = self.ring.snapshot(end + SAVE_PATIENCE, Some(SAVE_PATIENCE)) else {
            return;
        };
        let (messages, report) = (self.messages.clone(), Arc::clone(&self.on_event));
        let (path_sender, path) = std::sync::mpsc::channel::<PathBuf>();
        let started = ActiveRecording::start(
            opening,
            info,
            self.settings.directory.clone(),
            &wanted.name,
            move |Outcome { clip, problem }| {
                report(Event::Recorded { clip, problem });
                if let Ok(path) = path.recv() {
                    let _ = messages.send(Message::RecordingEnded(path));
                }
            },
        );
        match started {
            Ok(active) => {
                let _ = path_sender.send(active.path.clone());
                self.active = Some(active);
                self.writers += 1;
            }
            Err(e) => {
                self.wanted = None;
                (self.on_event)(Event::Recorded {
                    clip: None,
                    problem: Some(e.to_string()),
                });
            }
        }
    }

    /// Completes the current file, if there is one.
    fn end_file(&mut self, until: Ticks) {
        if let Some(active) = self.active.take() {
            // A frozen last image would only pad the file.
            let end = self.ring.received_until(TrackId::Video).unwrap_or(until);
            let app = self.apps.main_app(active.start, end);
            let end = until.min(end);
            let bookmarks = self.bookmarks_between(active.start, end);
            active.finish(end, app, bookmarks);
        }
    }

    /// Ends the recording once the footage up to the wanted end has arrived.
    fn finish_recording(&mut self, all: bool) {
        let Some(until) = self.wanted.as_ref().and_then(|w| w.until) else {
            return;
        };
        let is_complete = self.received_all() >= Some(until);
        if all || is_complete || self.recorder.is_none() || now() >= until + SAVE_PATIENCE {
            self.end_file(until);
            if self.wanted.take().is_some_and(|w| w.then_pause) {
                self.stop_recorder();
                self.update_audio();
                self.set_state(State::Paused);
            }
            self.publish();
        }
    }

    /// The time up to which every track has arrived.
    fn received_all(&self) -> Option<Ticks> {
        std::iter::once(TrackId::Video)
            .chain(self.audio.iter().map(|(sound, _)| sound.source.track()))
            .map(|track| self.ring.received_until(track))
            .min()
            .flatten()
    }

    fn store(&mut self, packet: Packet) {
        // Refused only if out of order. The video encoder is set up never to do
        // that. A restarted sound recorder may overlap the last one by a
        // moment, which the packets already held cover.
        if let Ok(Some(stored)) = self.ring.push(packet)
            && let Some(active) = &mut self.active
        {
            active.push(stored);
        }
    }

    fn handle_video(&mut self, event: VideoEvent) {
        match event {
            VideoEvent::Started(info) => {
                self.finish_pending_saves(true);
                self.finish_recording(true);
                self.end_file(now());
                self.ring.clear_video();
                self.dropped.clear();
                self.info = Some(info);
                self.is_fresh = true;
            }
            VideoEvent::Packet(packet) => {
                let keyframe = packet.keyframe;
                self.store(packet);
                if keyframe {
                    self.note_app();
                    self.begin_file();
                    self.count_drops();
                    self.publish();
                }
            }
        }
    }

    fn handle_audio(&mut self, source: AudioSource, event: AudioEvent) {
        match event {
            AudioEvent::Packet(packet) => self.store(packet),
            AudioEvent::Problem(problem) => {
                self.audio_problems.retain(|(s, _)| *s != source);
                self.audio_problems.extend(problem.map(|p| (source, p)));
                self.publish();
            }
        }
    }

    /// Starts and stops sound to match the settings and the video. Recorders
    /// that are already right carry on without a gap.
    fn update_audio(&mut self) {
        let wanted = match &self.recorder {
            Some(_) => Sound::wanted(&self.settings.audio),
            None => vec![],
        };
        self.audio.retain(|(sound, _)| wanted.contains(sound));
        self.audio_problems
            .retain(|(s, _)| self.audio.iter().any(|(sound, _)| sound.source == *s));
        for sound in wanted {
            if self.audio.iter().any(|(s, _)| *s == sound) {
                continue;
            }
            let messages = self.messages.clone();
            let source = sound.source;
            let started = sound.listen().map_err(Into::into).and_then(|listen| {
                AudioRecorder::start(source, listen, sound.polish, sound.kbps, move |event| {
                    // Never waits. If the channel is full, something is badly
                    // wrong, and a lost packet is heard only as a brief gap.
                    let _ = messages.try_send(Message::Audio(source, event));
                })
            });
            match started {
                Ok(recorder) => self.audio.push((sound, recorder)),
                Err(e) => self.audio_problems.push((source, e.to_string())),
            }
        }
    }

    /// Counted from `start`.
    fn bookmarks_between(&self, start: Ticks, end: Ticks) -> Vec<Ticks> {
        let inside = self.bookmarks.iter().filter(|t| (start..end).contains(t));
        inside.map(|t| *t - start).collect()
    }

    /// Notes the application in use, and forgets what is no longer needed.
    fn note_app(&mut self) {
        let time = now();
        let app = match self.settings.source {
            Source::Window(window) => self.names.of_window(window),
            Source::Screen(_) => self.names.in_front(),
        };
        // A recording may go on for longer than the buffer remembers.
        let recorded = self.active.as_ref().map(|a| a.start);
        let held = self.ring.gops().next().map(|(start, _)| start);
        let oldest = [recorded, held].into_iter().flatten().min();
        self.apps.note(time, app, oldest);
        if let Some(oldest) = oldest {
            self.bookmarks.retain(|t| *t >= oldest);
        }
    }

    fn count_drops(&mut self) {
        if let Some(recorder) = &self.recorder {
            let total = recorder.stats().dropped.load(Ordering::Relaxed);
            self.dropped.push_back(total);
            if self.dropped.len() > DROP_WINDOW {
                self.dropped.pop_front();
            }
        }
    }

    fn configure(&mut self, new: ReplaySettings) {
        let old = std::mem::replace(&mut self.settings, new);
        let new = &self.settings;
        self.ring.set_limits(new.limits);
        let picture_changed = old.source != new.source
            || old.show_cursor != new.show_cursor
            || old.video != new.video;
        // First, so that turning the microphone off works at once.
        self.update_audio();
        // While paused, the change takes effect when recording starts again.
        if picture_changed && matches!(self.state, State::Recording | State::Retrying(_)) {
            self.start_recorder();
        } else {
            self.publish();
        }
    }

    fn start_recorder(&mut self) {
        self.stop_recorder();
        self.is_fresh = false;
        self.retry_at = None;
        let result = target(&self.settings.source).and_then(|target| {
            VideoRecorder::start(
                VideoRequest {
                    target,
                    video: self.settings.video.clone(),
                    show_cursor: self.settings.show_cursor,
                },
                Some(Arc::clone(&self.preview)),
                forwarder(self.messages.clone()),
            )
        });
        match result {
            Ok(recorder) => {
                self.recorder = Some(recorder);
                self.update_audio();
                self.set_state(State::Recording);
            }
            Err(e) => self.recording_ended(Some(e)),
        }
    }

    fn stop_recorder(&mut self) {
        self.retry_at = None;
        // Dropping it waits until its last packets are in the channel. That
        // cannot deadlock, because the video thread never waits for the channel.
        self.recorder = None;
    }

    fn check_recorder(&mut self) {
        if self.recorder.as_ref().is_some_and(|r| !r.is_running())
            && let Some(recorder) = self.recorder.take()
        {
            let error = recorder.stop().err();
            self.recording_ended(error);
        }
    }

    fn recording_ended(&mut self, error: Option<EngineError>) {
        self.update_audio();
        let gone = matches!(
            error,
            None | Some(EngineError::Capture(CaptureError::TargetGone))
        );
        if gone && matches!(self.settings.source, Source::Window(_)) {
            self.end_file(now());
            self.wanted = None;
            return self.set_state(State::WindowClosed);
        }
        self.retry_at = Some(now() + RETRY_INTERVAL);
        self.set_state(State::Retrying(error.map_or_else(
            || "the screen was disconnected".into(),
            |e| e.to_string(),
        )));
    }

    /// Hands over the saves whose footage has arrived, or with `all`, every one.
    fn finish_pending_saves(&mut self, all: bool) {
        if self.pending.is_empty() {
            return;
        }
        // Every track must have arrived, or the clip would lose its last moment.
        let end = self.received_all();
        let idle = self.recorder.is_none();
        let time = now();
        let (ready, waiting) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| all || idle || end >= Some(p.until) || time >= p.give_up_waiting);
        self.pending = waiting;
        for save in ready {
            if let Err(reason) = self.hand_over(save, idle) {
                (self.on_event)(Event::SaveFailed(reason.into()));
            }
        }
        self.publish();
    }

    fn hand_over(&mut self, save: PendingSave, idle: bool) -> Result<(), &'static str> {
        const EMPTY: &str = "nothing has been recorded yet";
        let end = self.ring.received_until(TrackId::Video).ok_or(EMPTY)?;
        // After recording stops, a clip ends with the footage. Otherwise it
        // would show a frozen picture up to the present.
        let until = if idle {
            save.until.min(end)
        } else {
            save.until
        };
        let snapshot = self.ring.snapshot(until, save.recent).ok_or(EMPTY)?;
        let info = self.info.clone().ok_or(EMPTY)?;
        let app = self.apps.main_app(snapshot.start, snapshot.end);
        let bookmarks = self.bookmarks_between(snapshot.start, snapshot.end);
        self.jobs
            .try_send(Job {
                snapshot,
                info,
                directory: self.settings.directory.clone(),
                name: save.name,
                app,
                bookmarks,
            })
            .map_err(|_| "too many clips are already being saved")?;
        self.saving += 1;
        Ok(())
    }

    fn set_state(&mut self, state: State) {
        self.state = state;
        self.publish();
    }

    fn publish(&self) {
        let oldest_drops = self.dropped.front().copied().unwrap_or(0);
        *lock(&self.status) = Status {
            state: self.state.clone(),
            gops: self.ring.gops().collect(),
            end: self
                .ring
                .received_until(TrackId::Video)
                .unwrap_or(Ticks::ZERO),
            bytes: self.ring.bytes(),
            bookmarks: self.bookmarks.clone(),
            is_byte_limited: self.ring.is_byte_limited(),
            recently_dropped: self.dropped.back().map_or(0, |d| d - oldest_drops),
            video_size: self.info.as_ref().map(|i| (i.width, i.height)),
            audio_problems: self.audio_problems.iter().map(|p| p.1.clone()).collect(),
            saving: self.saving + self.pending.len(),
            recording: self.wanted.as_ref().map(|_| RecordingStatus {
                start: self.active.as_ref().map(|a| a.start),
                path: self.active.as_ref().map(|a| a.path.clone()),
                bytes: self.active.as_ref().map_or(0, ActiveRecording::bytes),
                lost_seconds: self
                    .active
                    .as_ref()
                    .map_or(0, ActiveRecording::lost_seconds),
            }),
        };
        (self.on_event)(Event::Changed);
    }
}

fn target(source: &Source) -> Result<Target, EngineError> {
    match source {
        Source::Window(id) => Ok(Target::Window(*id)),
        Source::Screen(name) => {
            let mut screens: Vec<_> = adapters()?.into_iter().flat_map(|a| a.outputs).collect();
            let chosen = screens
                .iter()
                .position(|s| Some(&s.device_name) == name.as_ref())
                .unwrap_or(0);
            if screens.is_empty() {
                return Err(CaptureError::TargetGone.into());
            }
            Ok(Target::Monitor(screens.swap_remove(chosen).monitor))
        }
    }
}

/// Passes video to the worker without ever blocking the video thread. If the
/// channel is full, footage is left out up to the next keyframe, because what
/// follows a gap cannot be decoded.
fn forwarder(messages: SyncSender<Message>) -> impl FnMut(VideoEvent) + Send {
    let mut unsent_start = None;
    let mut skipping = false;
    move |event| {
        if let VideoEvent::Packet(Packet { keyframe, .. }) = event {
            if skipping && !keyframe {
                return;
            }
            if let Some(start) = unsent_start.take()
                && let Err(TrySendError::Full(Message::Video(start))) =
                    messages.try_send(Message::Video(start))
            {
                unsent_start = Some(start);
                skipping = true;
                return;
            }
        }
        match messages.try_send(Message::Video(event)) {
            Ok(()) => skipping = false,
            Err(TrySendError::Full(Message::Video(start @ VideoEvent::Started(_)))) => {
                unsent_start = Some(start);
                skipping = true;
            }
            Err(_) => skipping = true,
        }
    }
}

fn write(job: Job) -> Result<SavedClip, Mp4Error> {
    std::fs::create_dir_all(&job.directory)?;
    let length = job.snapshot.end - job.snapshot.start;
    let clip = clip_from_snapshot(job.snapshot, job.info);
    let path = write_new_file::<Mp4Error>(&job.directory, &job.name, "mp4", |file| {
        write_clip(file, clip)?;
        append_app_name(file, job.app.as_deref().unwrap_or_default())?;
        append_bookmarks(file, &job.bookmarks)?;
        Ok(())
    })?;
    Ok(SavedClip { path, length })
}

pub fn clip_from_snapshot(snapshot: Snapshot, info: StreamInfo) -> Clip<Stored> {
    let track = |name: &str, packets| AudioTrack {
        name: name.into(),
        sample_rate: SAMPLE_RATE,
        channels: CHANNELS,
        config: AAC_CONFIG.into(),
        samples: samples(packets),
    };
    // The encoder rejects anything larger than 8192, well within 16 bits.
    let side = |n: u32| u16::try_from(n).unwrap_or(u16::MAX);
    Clip {
        start: snapshot.start,
        end: snapshot.end,
        audio: vec![
            track("System audio", snapshot.system),
            track("Microphone", snapshot.microphone),
            track("Voice chat", snapshot.voice),
        ],
        video: VideoTrack {
            config: info.config,
            width: side(info.width),
            height: side(info.height),
            samples: samples(snapshot.video),
        },
    }
}

pub(crate) fn samples(packets: Vec<Stored>) -> Vec<Sample<Stored>> {
    packets
        .into_iter()
        .map(|p| Sample {
            pts: p.pts,
            duration: p.duration,
            keyframe: p.keyframe,
            data: p,
        })
        .collect()
}
