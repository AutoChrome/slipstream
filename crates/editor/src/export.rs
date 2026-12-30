use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use slipstream_audio::{AAC_CONFIG, AacEncoder};
use slipstream_core::Ticks;
use slipstream_core::config::Codec;
use slipstream_core::output::write_new_file;
use slipstream_encode::{EncodeError, EncodedFrame, VideoEncoder, VideoSettings};
use slipstream_media::{Frame, SAMPLE_RATE};
use slipstream_mp4::{
    AudioTrack, Clip, Index, Recording, Sample, VideoConfig, VideoTrack, append_app_name,
    read_facts, read_index,
};
use slipstream_project::{Look, Project};
use slipstream_win::{MediaRuntime, Nv12Texture, Scaler};

use crate::{EditorError, Mixer, Renderer};

const KEYFRAME_EVERY: Ticks = Ticks::from_secs(1);
/// Footage is written in parts of this length.
const PART: Ticks = Ticks::from_secs(2);
const AUDIO_KBPS: u32 = 192;
/// Images that may be inside the encoder at once.
const POOL: usize = 8;
/// Copying cannot begin between keyframes, so it may begin this much too early.
const MOST_EXTRA: Ticks = Ticks::from_millis(1_100);

type Data = Box<[u8]>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportSettings {
    pub dir: PathBuf,
    /// The file's name, without `.mp4`.
    pub name: String,
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// Keep the original picture untouched. Only if [`copy_start`] allows it.
    pub copy_video: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Progress {
    /// From 0 to 1.
    pub done: f32,
    /// The finished file, or what went wrong.
    pub result: Option<Result<PathBuf, String>>,
    pub is_cancelled: bool,
}

/// An export running in the background. Dropping it cancels it.
pub struct Export {
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Export {
    /// `changed` is called from the export's thread when there is progress.
    pub fn start(
        project: Arc<Project>,
        settings: ExportSettings,
        changed: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let progress = Arc::new(Mutex::new(Progress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Job {
            progress: progress.clone(),
            cancel: cancel.clone(),
            changed: Box::new(changed),
        };
        let thread = std::thread::Builder::new()
            .name("export".into())
            .spawn(move || {
                let result = job.run(&project, &settings);
                let mut progress = lock(&job.progress);
                progress.is_cancelled = matches!(result, Err(EditorError::Cancelled));
                progress.result = Some(result.map_err(|e| e.to_string()));
                drop(progress);
                (job.changed)();
            })?;
        Ok(Self {
            progress,
            cancel,
            thread: Some(thread),
        })
    }

    pub fn progress(&self) -> Progress {
        lock(&self.progress).clone()
    }

    /// Stops soon, leaving no file behind.
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }
}

impl Drop for Export {
    fn drop(&mut self) {
        self.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(progress: &Mutex<Progress>) -> MutexGuard<'_, Progress> {
    progress.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where in the source copying would begin, if the project's picture is one
/// unchanged piece of a file. This is up to a second before the clip does.
pub fn copy_start(project: &Project) -> Option<Ticks> {
    copy_plan(project).map(|(_, _, start)| start)
}

fn copy_plan(project: &Project) -> Option<(&slipstream_project::Clip, Index, Ticks)> {
    let mut shown = project
        .layers
        .iter()
        .filter(|l| !l.hidden)
        .flat_map(|l| &l.clips)
        .filter(|c| c.picture().is_some());
    let (Some(clip), None) = (shown.next(), shown.next()) else {
        return None;
    };
    let is_unchanged = clip.start == Ticks::ZERO
        && clip.end() == project.length()
        && clip.speed == 1.0
        && clip.look == Look::default()
        && clip.key.is_none()
        && clip.frozen.is_none()
        && clip.steps.is_empty()
        && clip.fade_in == Ticks::ZERO
        && clip.fade_out == Ticks::ZERO;
    if !is_unchanged {
        return None;
    }
    let index = read_index(&mut File::open(&clip.media.path).ok()?).ok()??;
    if (u32::from(index.width), u32::from(index.height)) != (project.width, project.height) {
        return None;
    }
    let mut keys = index.samples.iter().filter(|s| s.keyframe);
    let start = keys.rfind(|s| s.pts <= clip.from)?.pts;
    (clip.from - start <= MOST_EXTRA).then_some((clip, index, start))
}

/// The application that the first piece of footage shows.
fn app_of(project: &Project) -> Option<String> {
    let has_file = |c: &&slipstream_project::Clip| c.picture().is_some() && c.text.is_none();
    let mut footage = project.clips().filter(has_file);
    footage.find_map(|c| read_facts(&mut File::open(&c.media.path).ok()?).ok()?.app)
}

struct Job {
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    changed: Box<dyn Fn() + Send>,
}

impl Job {
    fn run(&self, project: &Project, settings: &ExportSettings) -> Result<PathBuf, EditorError> {
        let _runtime = MediaRuntime::new()?;
        if project.is_empty() {
            return Err(EditorError::Empty);
        }
        write_new_file(&settings.dir, &settings.name, "mp4", |file| {
            if settings.copy_video
                && let Some((clip, index, start)) = copy_plan(project)
            {
                // Everything else moves along with the earlier start.
                let extra = clip.from - start;
                let (id, to) = (clip.id, clip.to);
                let mut project = project.clone();
                for clip in project.layers.iter_mut().flat_map(|l| &mut l.clips) {
                    if clip.id == id {
                        clip.from = start;
                    } else {
                        clip.start = clip.start + extra;
                    }
                }
                let mut source = File::open(&clip.media.path)?;
                return self.copy(&project, &index, (start, to), &mut source, file);
            }
            self.encode(project, settings, file)
        })
    }

    fn encode(
        &self,
        project: &Project,
        settings: &ExportSettings,
        file: &mut File,
    ) -> Result<(), EditorError> {
        let (width, height, fps) = (settings.width, settings.height, settings.fps);
        let mut renderer = Renderer::new(width, height)?;
        let mut scaler = Scaler::new(renderer.device(), width, height)?;
        let pool = (0..POOL)
            .map(|_| renderer.device().nv12_target(width, height))
            .collect::<Result<Vec<Nv12Texture>, _>>()?;
        let (wake, woken) = sync_channel(1);
        let mut encoder = VideoEncoder::new(
            renderer.device(),
            VideoSettings {
                codec: settings.codec,
                width,
                height,
                fps,
                bitrate_kbps: settings.bitrate_kbps,
            },
            move || {
                let _ = wake.try_send(());
            },
        )?;
        let length = project.length();
        let count = length.to_units(fps).max(1);
        let mut output = Output::new(project, settings.codec, (width, height), length, file)?;
        let mut encoded = vec![];
        let mut received = 0;
        let mut last_key = None;
        for n in 0..count {
            self.report(n as f32 / count as f32)?;
            let pts = Ticks::from_units(n, fps);
            let next = Ticks::from_units(n + 1, fps);
            // The middle of the frame's time, so that a source with the same
            // frame rate is not sampled right where its images change.
            let moment = Ticks((pts.0 + next.0) / 2).min(length - Ticks(1));
            let image = renderer.draw(project, moment)?;
            let target = &pool[n as usize % POOL];
            wait_for_room(&mut encoder, &woken, &mut encoded, |done| {
                n as usize - received - done < POOL
            })?;
            scaler.convert(image, (width, height), target)?;
            if let Some(problem) = renderer.problem() {
                return Err(EditorError::Unreadable(problem.into()));
            }
            let is_key = last_key.is_none_or(|k| pts - k >= KEYFRAME_EVERY);
            if is_key {
                last_key = Some(pts);
            }
            encoder.submit(target, pts, next - pts, is_key)?;
            received += encoded.len();
            if !encoded.is_empty() {
                output.add_encoded(encoder.stream_header(), &mut encoded)?;
            }
        }
        let header = encoder.stream_header();
        encoder.finish(&mut |f| encoded.push(f))?;
        output.add_encoded(header, &mut encoded)?;
        output.finish()
    }

    fn copy(
        &self,
        project: &Project,
        index: &Index,
        (from, to): (Ticks, Ticks),
        source: &mut File,
        file: &mut File,
    ) -> Result<(), EditorError> {
        let size = (index.width.into(), index.height.into());
        let length = project.length();
        let mut output = Output::new(project, Codec::H264, size, length, file)?;
        output.begin(index.config.clone())?;
        let used = index.samples.iter();
        for sample in used.filter(|s| s.pts >= from && s.pts < to) {
            let pts = sample.pts - from;
            self.report((pts.as_secs_f64() / length.as_secs_f64()) as f32)?;
            let mut data = vec![0; sample.size as usize];
            source.seek(SeekFrom::Start(sample.offset))?;
            source.read_exact(&mut data)?;
            output.add(Sample {
                pts,
                duration: sample.duration.min(length - pts),
                keyframe: sample.keyframe,
                data: data.into(),
            })?;
        }
        output.finish()
    }

    fn report(&self, done: f32) -> Result<(), EditorError> {
        if self.cancel.load(Relaxed) {
            return Err(EditorError::Cancelled);
        }
        let mut progress = lock(&self.progress);
        if done - progress.done > 0.002 {
            progress.done = done;
            drop(progress);
            (self.changed)();
        }
        Ok(())
    }
}

/// Waits until the encoder takes another image and `has_slot`, given how many
/// images have come out meanwhile, says a texture is free to draw on.
fn wait_for_room(
    encoder: &mut VideoEncoder,
    woken: &Receiver<()>,
    encoded: &mut Vec<EncodedFrame>,
    has_slot: impl Fn(usize) -> bool,
) -> Result<(), EditorError> {
    loop {
        encoder.pump(&mut |f| encoded.push(f))?;
        if encoder.is_ready() && has_slot(encoded.len()) {
            return Ok(());
        }
        woken
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| EncodeError::Timeout)?;
    }
}

/// Writes the file, mixing the sound that belongs to each part of the video.
struct Output<'a> {
    project: &'a Project,
    codec: Codec,
    size: (u32, u32),
    length: Ticks,
    /// Until the video's header is known.
    file: Option<&'a mut File>,
    recording: Option<(Recording<&'a mut File>, VideoConfig)>,
    video: Vec<Sample<Data>>,
    sound: Option<Sound>,
}

struct Sound {
    mixer: Mixer,
    encoder: AacEncoder,
    /// Next frame to mix.
    next: i64,
    mixed: Vec<Frame>,
    samples: Vec<Sample<Data>>,
}

impl<'a> Output<'a> {
    fn new(
        project: &'a Project,
        codec: Codec,
        size: (u32, u32),
        length: Ticks,
        file: &'a mut File,
    ) -> Result<Self, EditorError> {
        let is_heard = project
            .layers
            .iter()
            .filter(|l| !l.muted && l.volume > 0.0)
            .flat_map(|l| &l.clips)
            .flat_map(|c| c.used_sounds())
            .any(|(_, s)| !s.muted && s.volume > 0.0);
        let sound = if is_heard {
            Some(Sound {
                mixer: Mixer::new(true),
                encoder: AacEncoder::new(Ticks::ZERO, AUDIO_KBPS)?,
                next: 0,
                mixed: vec![[0.0; 2]; SAMPLE_RATE as usize / 10],
                samples: vec![],
            })
        } else {
            None
        };
        Ok(Self {
            project,
            codec,
            size,
            length,
            file: Some(file),
            recording: None,
            video: vec![],
            sound,
        })
    }

    fn begin(&mut self, config: VideoConfig) -> Result<(), EditorError> {
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        let too_large = |_| slipstream_mp4::Mp4Error::TooLarge;
        let sound = self.sound.iter().map(|_| AudioTrack {
            name: "Sound".into(),
            sample_rate: SAMPLE_RATE,
            channels: 2,
            config: AAC_CONFIG.into(),
            samples: vec![],
        });
        let recording = Recording::new(
            file,
            Clip {
                start: Ticks::ZERO,
                end: Ticks::ZERO,
                video: VideoTrack {
                    config: config.clone(),
                    width: self.size.0.try_into().map_err(too_large)?,
                    height: self.size.1.try_into().map_err(too_large)?,
                    samples: vec![],
                },
                audio: sound.collect(),
            },
        )?;
        self.recording = Some((recording, config));
        Ok(())
    }

    fn add_encoded(
        &mut self,
        header: Option<Vec<u8>>,
        frames: &mut Vec<EncodedFrame>,
    ) -> Result<(), EditorError> {
        for frame in frames.drain(..) {
            if self.recording.is_none() {
                let build = |h: &[u8]| match self.codec {
                    Codec::H264 => VideoConfig::h264(h),
                    Codec::Hevc => VideoConfig::hevc(h),
                };
                let config = match header.as_deref().map(build) {
                    Some(Ok(config)) => config,
                    _ => build(&frame.data)?,
                };
                self.begin(config)?;
            }
            let Some((_, config)) = &self.recording else {
                continue;
            };
            let data = config.to_length_prefixed(&frame.data)?;
            self.add(Sample {
                pts: frame.pts,
                duration: frame.duration,
                keyframe: frame.keyframe,
                data,
            })?;
        }
        Ok(())
    }

    fn add(&mut self, sample: Sample<Data>) -> Result<(), EditorError> {
        let first = self.video.first().map_or(sample.pts, |s| s.pts);
        if sample.pts - first >= PART {
            self.write_part(sample.pts)?;
        }
        self.video.push(sample);
        Ok(())
    }

    /// Writes the video collected so far, with the sound up to `until`.
    fn write_part(&mut self, until: Ticks) -> Result<(), EditorError> {
        let mut audio = vec![];
        if let Some(sound) = &mut self.sound {
            sound.mix(self.project, until)?;
            audio.push(std::mem::take(&mut sound.samples));
        }
        if let Some((recording, _)) = &mut self.recording {
            recording.write(std::mem::take(&mut self.video), audio)?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(), EditorError> {
        // The encoder only gives out whole blocks, so the last needs filling.
        self.write_part(self.length + Ticks::from_millis(50))?;
        let (recording, _) = self.recording.ok_or(EditorError::Empty)?;
        let mut file = recording.finish(self.length)?;
        append_app_name(&mut file, &app_of(self.project).unwrap_or_default())?;
        Ok(())
    }
}

impl Sound {
    fn mix(&mut self, project: &Project, until: Ticks) -> Result<(), EditorError> {
        let until = until.to_units(SAMPLE_RATE);
        while self.next < until {
            self.mixer.mix(project, self.next, &mut self.mixed);
            if let Some(problem) = self.mixer.problem() {
                return Err(EditorError::Unreadable(problem.into()));
            }
            self.next += self.mixed.len() as i64;
            let whole = |s: &f32| (s * 32_767.0).round() as i16;
            let sound: Vec<i16> = self.mixed.iter().flatten().map(whole).collect();
            let samples = &mut self.samples;
            self.encoder.push(&sound, |pts, duration, data| {
                samples.push(Sample {
                    pts,
                    duration,
                    keyframe: true,
                    data,
                });
            })?;
        }
        Ok(())
    }
}
