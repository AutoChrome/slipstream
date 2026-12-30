use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use slipstream_core::Ticks;
use slipstream_media::{Compositor, PictureReader, SAMPLE_RATE, SoundReader, Sprite, probe};
use slipstream_project::{Look, Media};
use slipstream_win::{Device, MediaRuntime};

use crate::{EditorError, Image, open_device};

/// Loudness values per second in a [`Wave`].
pub const WAVE_RATE: u32 = 50;
/// Images kept, in bytes. Those not used for longest go first.
const MOST_BYTES: usize = 96 << 20;
/// The graphics card is let go after this long without work.
const IDLE: Duration = Duration::from_secs(4);
/// Files much sooner, as nobody can rename, delete or star one that is open.
const FILE_IDLE: Duration = Duration::from_millis(250);
/// A failure can pass, such as when a game keeps the graphics card busy or a
/// file is still being copied. The wait doubles every time.
const FIRST_RETRY: Duration = Duration::from_secs(1);
const MOST_TRIES: u32 = 7;

/// How tall an image should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Size {
    /// For the strip on a timeline.
    Strip,
    /// For a grid of clips.
    Card,
    /// For things in the library, whose see-through parts stay so.
    Item,
}

impl Size {
    fn height(self) -> u32 {
        match self {
            Self::Strip => 72,
            Self::Card => 270,
            Self::Item => 144,
        }
    }
}

/// The loudest moment of each 50th of a second, from 0 to 255.
pub type Wave = Arc<Vec<u8>>;
type FrameKey = (PathBuf, i64, Size);
/// `None` while waiting, and `Some(None)` if there is no image.
type Answer = Option<Option<Arc<Image>>>;

/// Reads what is needed to show files at a glance, in the background. Ask
/// again until there is an answer. Everything is kept in RAM only.
pub struct Thumbnails {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    new_answer: Box<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct State {
    /// With the count of `uses` when it was last asked for.
    frames: HashMap<FrameKey, (Answer, u64)>,
    media: HashMap<PathBuf, Option<Result<Media, String>>>,
    failed_frames: HashMap<FrameKey, Failure>,
    failed_media: HashMap<PathBuf, Failure>,
    waves: HashMap<(PathBuf, usize), Wave>,
    /// The newest is done first, as it is what is on screen now.
    wanted: Vec<FrameKey>,
    wanted_media: Vec<PathBuf>,
    wanted_waves: Vec<(PathBuf, usize)>,
    bytes: usize,
    uses: u64,
    quits: bool,
}

struct Failure {
    at: Instant,
    tries: u32,
    is_waiting: bool,
}

impl Failure {
    fn after(last: Option<Self>) -> Self {
        Self {
            at: Instant::now(),
            tries: last.map_or(0, |f| f.tries) + 1,
            is_waiting: true,
        }
    }

    /// True once whenever it is time to try again.
    fn is_due(&mut self) -> bool {
        let is_due = self.is_waiting
            && self.tries < MOST_TRIES
            && self.at.elapsed() >= FIRST_RETRY * (1 << (self.tries - 1));
        self.is_waiting &= !is_due;
        is_due
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Thumbnails {
    /// `new_answer` is called from another thread.
    pub fn new(new_answer: impl Fn() + Send + Sync + 'static) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            changed: Condvar::new(),
            new_answer: Box::new(new_answer),
        });
        let mut thumbnails = Self {
            shared,
            threads: vec![],
        };
        for (name, run) in [
            ("thumbnails", draw_frames as fn(&Shared)),
            ("waveforms", measure as fn(&Shared)),
        ] {
            let shared = thumbnails.shared.clone();
            let thread = std::thread::Builder::new().name(name.into());
            thumbnails.threads.push(thread.spawn(move || run(&shared))?);
        }
        Ok(thumbnails)
    }

    /// An image from near `time`.
    pub fn frame(&self, path: &Path, time: Ticks, size: Size) -> Option<Arc<Image>> {
        let mut state = self.shared.lock();
        state.uses += 1;
        let uses = state.uses;
        let key = (path.to_owned(), time.0, size);
        if let Some((answer, used)) = state.frames.get_mut(&key) {
            *used = uses;
            let answer = answer.clone().flatten();
            if answer.is_none()
                && state
                    .failed_frames
                    .get_mut(&key)
                    .is_some_and(Failure::is_due)
            {
                state.wanted.push(key);
                self.shared.changed.notify_all();
            }
            return answer;
        }
        state.frames.insert(key.clone(), (None, uses));
        state.wanted.push(key);
        drop(state);
        self.shared.changed.notify_all();
        None
    }

    /// What kind of file it is.
    pub fn media(&self, path: &Path) -> Option<Result<Media, String>> {
        let mut state = self.shared.lock();
        if let Some(answer) = state.media.get(path).cloned() {
            if state
                .failed_media
                .get_mut(path)
                .is_some_and(Failure::is_due)
            {
                state.wanted_media.push(path.to_owned());
                self.shared.changed.notify_all();
            }
            return answer;
        }
        state.media.insert(path.to_owned(), None);
        state.wanted_media.push(path.to_owned());
        drop(state);
        self.shared.changed.notify_all();
        None
    }

    /// The loudness of a sound track, as far as it has been measured.
    pub fn wave(&self, path: &Path, track: usize) -> Wave {
        let mut state = self.shared.lock();
        let key = (path.to_owned(), track);
        if let Some(wave) = state.waves.get(&key) {
            return wave.clone();
        }
        let empty = Wave::default();
        state.waves.insert(key.clone(), empty.clone());
        state.wanted_waves.push(key);
        drop(state);
        self.shared.changed.notify_all();
        empty
    }

    /// Reads a file anew when next asked, as it has changed.
    pub fn forget(&self, path: &Path) {
        let mut state = self.shared.lock();
        state.media.remove(path);
        state.failed_media.remove(path);
        state.failed_frames.retain(|(p, ..), _| p != path);
        state.waves.retain(|(p, _), _| p != path);
        state.frames.retain(|(p, ..), _| p != path);
        state.wanted.retain(|(p, ..)| p != path);
        state.bytes = state.count_bytes();
    }
}

impl Drop for Thumbnails {
    fn drop(&mut self) {
        self.shared.lock().quits = true;
        self.shared.changed.notify_all();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl State {
    fn count_bytes(&self) -> usize {
        let images = self
            .frames
            .values()
            .filter_map(|(a, _)| a.as_ref()?.as_ref());
        images.map(|i| i.pixels.len()).sum()
    }

    fn keep(&mut self, key: FrameKey, image: Option<Arc<Image>>) {
        // It may have been forgotten in the meantime.
        let Some((answer, _)) = self.frames.get_mut(&key) else {
            return;
        };
        let last = self.failed_frames.remove(&key);
        if image.is_none() {
            self.failed_frames.insert(key, Failure::after(last));
        }
        self.bytes += image.as_ref().map_or(0, |i| i.pixels.len());
        *answer = Some(image);
        if self.bytes <= MOST_BYTES {
            return;
        }
        let mut uses: Vec<u64> = self.frames.values().map(|(_, used)| *used).collect();
        uses.sort_unstable();
        let oldest = uses[uses.len() / 4];
        self.frames
            .retain(|_, (answer, used)| answer.is_none() || *used > oldest);
        self.bytes = self.count_bytes();
    }
}

fn draw_frames(shared: &Shared) {
    enum Work {
        Frame(FrameKey),
        Media(PathBuf),
    }
    let _runtime = MediaRuntime::new();
    let mut artist: Option<Artist> = None;
    let mut last_work = Instant::now();
    loop {
        let mut state = shared.lock();
        let work = loop {
            if state.quits {
                return;
            }
            // Cheap, and often needed to know which images to ask for.
            if let Some(path) = state.wanted_media.pop() {
                break Work::Media(path);
            }
            if let Some(key) = state.wanted.pop() {
                break Work::Frame(key);
            }
            let idle = last_work.elapsed();
            if idle >= IDLE {
                artist = None;
            }
            state = if let Some(artist) = &mut artist {
                if idle >= FILE_IDLE {
                    artist.open = None;
                }
                let next = if artist.open.is_some() {
                    FILE_IDLE
                } else {
                    IDLE
                };
                let waited = shared.changed.wait_timeout(state, next - idle);
                waited.unwrap_or_else(PoisonError::into_inner).0
            } else {
                let waited = shared.changed.wait(state);
                waited.unwrap_or_else(PoisonError::into_inner)
            };
        };
        drop(state);
        match work {
            Work::Media(path) => {
                let answer = probe(&path).map_err(|e| e.to_string());
                let mut state = shared.lock();
                let last = state.failed_media.remove(&path);
                if let Some(slot) = state.media.get_mut(&path) {
                    let has_failed = answer.is_err();
                    *slot = Some(answer);
                    if has_failed {
                        state.failed_media.insert(path, Failure::after(last));
                    }
                }
            }
            Work::Frame(key) => {
                let result = match &mut artist {
                    Some(artist) => artist.draw(&key),
                    None => Artist::new().and_then(|a| artist.insert(a).draw(&key)),
                };
                if result.is_err() {
                    artist = None;
                }
                let image = result.ok().flatten().map(Arc::new);
                shared.lock().keep(key, image);
            }
        }
        last_work = Instant::now();
        (shared.new_answer)();
    }
}

struct Artist {
    device: Device,
    compositor: Compositor,
    /// The file used last, as several images often come from the same one.
    open: Option<(PathBuf, PictureReader)>,
}

impl Artist {
    fn new() -> Result<Self, EditorError> {
        let device = open_device()?;
        Ok(Self {
            compositor: Compositor::new(&device, 2, 2)?,
            device,
            open: None,
        })
    }

    fn draw(&mut self, (path, time, size): &FrameKey) -> Result<Option<Image>, EditorError> {
        if self.open.as_ref().is_none_or(|(p, _)| p != path) {
            self.open = None;
            let reader = PictureReader::open(path, &self.device)?;
            self.open = Some((path.clone(), reader));
        }
        let Some((_, reader)) = &mut self.open else {
            return Ok(None);
        };
        // Some files have nothing there, but always something at the start.
        let time = match reader.frame_near(Ticks(*time)) {
            Ok(Some(_)) => Ticks(*time),
            _ => Ticks::ZERO,
        };
        let Some(frame) = reader.frame_near(time)? else {
            return Ok(None);
        };
        let (width, height) = frame.size();
        let scaled = size.height() * width / height.max(1);
        let (width, height) = (scaled.clamp(2, 1024), size.height());
        self.compositor.resize(width, height)?;
        if *size == Size::Item {
            self.compositor.clear_all();
        } else {
            self.compositor.clear();
        }
        self.compositor.draw(&Sprite {
            frame,
            look: Look::default(),
            key: None,
            opacity: 1.0,
            window: [0.0, 0.0, 1.0, 1.0],
        })?;
        Ok(Some(Image {
            width,
            height,
            pixels: if *size == Size::Item {
                self.compositor.read_see_through()?
            } else {
                self.compositor.read()?
            },
        }))
    }
}

fn measure(shared: &Shared) {
    let _runtime = MediaRuntime::new();
    let step = (SAMPLE_RATE / WAVE_RATE) as usize;
    loop {
        let mut state = shared.lock();
        let key = loop {
            if state.quits {
                return;
            }
            if let Some(key) = state.wanted_waves.pop() {
                break key;
            }
            let waited = shared.changed.wait(state);
            state = waited.unwrap_or_else(PoisonError::into_inner);
        };
        drop(state);
        let (path, track) = &key;
        let Ok(length) = probe(path).map(|m| m.length.to_units(SAMPLE_RATE)) else {
            continue;
        };
        let Ok(mut reader) = SoundReader::open(path, *track) else {
            continue;
        };
        let mut wave = vec![];
        // Shown piece by piece, as a long file takes a few seconds.
        let mut sound = vec![[0.0f32; 2]; 30 * SAMPLE_RATE as usize];
        for from in (0..length).step_by(sound.len()) {
            let count = (length - from).min(sound.len() as i64) as usize;
            if reader.read(from, &mut sound[..count]).is_err() {
                break;
            }
            wave.extend(sound[..count].chunks(step).map(|part| {
                let loudest = part.iter().flatten().fold(0.0f32, |a, s| a.max(s.abs()));
                (loudest.min(1.0) * 255.0) as u8
            }));
            let mut state = shared.lock();
            if state.quits {
                return;
            }
            let Some(slot) = state.waves.get_mut(&key) else {
                break;
            };
            *slot = Arc::new(wave.clone());
            drop(state);
            (shared.new_answer)();
        }
    }
}
