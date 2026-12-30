use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use slipstream_core::Ticks;
use slipstream_media::{Frame, SAMPLE_RATE, Speaker};
use slipstream_project::Project;
use slipstream_win::{MediaRuntime, now};

use crate::{Image, Mixer, Renderer};

/// Sound is mixed in pieces of 10 ms.
const PIECE: usize = 480;
/// A clock that is off by more than this jumps. Otherwise it is eased.
const JUMP: Ticks = Ticks::from_millis(60);
const KEEP_OPEN: Duration = Duration::from_secs(20);
/// Only then does the clock also jump backwards.
const HUGE: Ticks = Ticks::from_secs(1);

/// Plays a project's sound and picture, in step.
///
/// The sound card's clock leads, because a late image is hard to notice but a
/// gap in the sound is not.
pub struct Player {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

#[derive(Debug, Clone)]
pub struct PlayerStatus {
    pub time: Ticks,
    pub is_playing: bool,
    pub image: Option<Arc<Image>>,
    pub problem: Option<String>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    /// Sound is played, but silent.
    is_silent: bool,
    new_image: Box<dyn Fn() + Send + Sync>,
}

struct State {
    project: Arc<Project>,
    size: (u32, u32),
    is_playing: bool,
    /// The playing position, at the moment `since` if it is moving.
    position: Ticks,
    since: Ticks,
    /// Counts jumps, starts and stops, so the sound follows them.
    jumps: u64,
    /// Whether the image is out of date.
    is_stale: bool,
    image: Option<Arc<Image>>,
    picture_problem: Option<String>,
    sound_problem: Option<String>,
    quits: bool,
}

impl State {
    fn time(&self) -> Ticks {
        if !self.is_playing {
            return self.position;
        }
        let moved = (now() - self.since).max(Ticks::ZERO);
        (self.position + moved).min(self.project.length())
    }

    fn jump(&mut self, to: Ticks) {
        self.position = to.clamp(Ticks::ZERO, self.project.length());
        // Time stands still until the sound thread is ready to go on.
        self.since = now() + Ticks::from_secs(5);
        self.jumps += 1;
        self.is_stale = true;
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>, time: Duration) -> MutexGuard<'a, State> {
        let waited = self.changed.wait_timeout(state, time);
        waited.unwrap_or_else(PoisonError::into_inner).0
    }

    fn sleep<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        let waited = self.changed.wait(state);
        waited.unwrap_or_else(PoisonError::into_inner)
    }
}

impl Player {
    /// `new_image` is called from another thread whenever there is something
    /// new to show.
    pub fn new(
        project: Arc<Project>,
        is_silent: bool,
        new_image: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                project,
                size: (960, 540),
                is_playing: false,
                position: Ticks::ZERO,
                since: Ticks::ZERO,
                jumps: 0,
                is_stale: true,
                image: None,
                picture_problem: None,
                sound_problem: None,
                quits: false,
            }),
            changed: Condvar::new(),
            is_silent,
            new_image: Box::new(new_image),
        });
        let mut player = Self {
            shared,
            threads: vec![],
        };
        for (name, run) in [
            ("preview", show as fn(&Shared)),
            ("preview sound", play as fn(&Shared)),
        ] {
            let shared = player.shared.clone();
            let thread = std::thread::Builder::new().name(name.into());
            player.threads.push(thread.spawn(move || run(&shared))?);
        }
        Ok(player)
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.shared.lock());
        self.shared.changed.notify_all();
    }

    /// Continues from the same place with a changed project.
    pub fn set_project(&self, project: Arc<Project>) {
        self.change(|s| {
            let time = s.time();
            s.project = project;
            s.is_stale = true;
            if time > s.project.length() {
                s.jump(time);
            }
        });
    }

    /// Size of the images, in pixels.
    pub fn set_size(&self, width: u32, height: u32) {
        let size = (width.max(2), height.max(2));
        if self.shared.lock().size != size {
            self.change(|s| {
                s.size = size;
                s.is_stale = true;
            });
        }
    }

    pub fn seek(&self, time: Ticks) {
        self.change(|s| s.jump(time));
    }

    /// Plays from the current position, or from the start if at the end.
    pub fn play(&self) {
        self.change(|s| {
            if s.is_playing || s.project.is_empty() {
                return;
            }
            let is_at_end = s.position >= s.project.length();
            s.jump(if is_at_end { Ticks::ZERO } else { s.position });
            s.is_playing = true;
        });
    }

    pub fn pause(&self) {
        self.change(|s| {
            let time = s.time();
            s.is_playing = false;
            s.jump(time);
        });
    }

    pub fn status(&self) -> PlayerStatus {
        let state = self.shared.lock();
        PlayerStatus {
            time: state.time(),
            is_playing: state.is_playing,
            image: state.image.clone(),
            problem: state
                .picture_problem
                .clone()
                .or_else(|| state.sound_problem.clone()),
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.change(|s| s.quits = true);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Draws the images.
fn show(shared: &Shared) {
    let _runtime = MediaRuntime::new();
    let mut renderer: Option<Renderer> = None;
    // The frame shown last, counted in the project's frame rate.
    let mut shown = -1;
    loop {
        let mut state = shared.lock();
        let (project, frame, size) = loop {
            if state.quits {
                return;
            }
            let time = state.time();
            let fps = state.project.fps;
            let frame = (time.0 * i64::from(fps)).div_euclid(Ticks::PER_SECOND);
            if state.is_stale || (state.is_playing && frame != shown) {
                state.is_stale = false;
                break (state.project.clone(), frame, state.size);
            }
            state = if state.is_playing {
                let next = Ticks::from_units(frame + 1, fps) - time;
                let next = Duration::from_nanos(next.0.max(5_000) as u64 * 100);
                shared.wait(state, next)
            } else {
                shared.sleep(state)
            };
        };
        drop(state);

        shown = frame;
        // As in the export, the middle of the frame's time.
        let middle = Ticks::from_units(frame * 2 + 1, project.fps * 2);
        let last = (project.length() - Ticks(1)).max(Ticks::ZERO);
        let result = draw(&mut renderer, &project, middle.min(last), size);
        let mut state = shared.lock();
        match result {
            Ok(image) => {
                state.image = Some(Arc::new(image));
                state.picture_problem = renderer
                    .as_ref()
                    .and_then(|r| r.problem())
                    .map(str::to_owned);
            }
            Err(e) => {
                // Such as a driver update. The next image starts afresh.
                renderer = None;
                state.picture_problem = Some(e.to_string());
            }
        }
        drop(state);
        (shared.new_image)();
    }
}

fn draw(
    renderer: &mut Option<Renderer>,
    project: &Project,
    time: Ticks,
    (width, height): (u32, u32),
) -> Result<Image, crate::EditorError> {
    let renderer = match renderer {
        Some(renderer) => renderer,
        None => renderer.insert(Renderer::new(width, height)?),
    };
    renderer.resize(width, height)?;
    renderer.draw(project, time)?;
    renderer.read()
}

/// Plays the sound, and keeps the clock in step with it.
fn play(shared: &Shared) {
    let _runtime = MediaRuntime::new();
    let mut mixer = Mixer::new(false);
    let mut speaker: Option<Speaker> = None;
    let mut jumps = 0;
    let mut next = 0i64;
    let mut piece: Vec<Frame> = vec![[0.0; 2]; PIECE];
    let mut last_try = Ticks(i64::MIN / 2);
    loop {
        let mut state = shared.lock();
        while !state.is_playing && !state.quits {
            if speaker.as_mut().is_some_and(|s| s.clear().is_err()) {
                speaker = None;
            }
            // Opening the device takes a moment, so it is kept for a while.
            // Closing it lets it, and the PC, sleep.
            state = if speaker.is_some() {
                let waited = shared.changed.wait_timeout(state, KEEP_OPEN);
                let (state, time) = waited.unwrap_or_else(PoisonError::into_inner);
                if time.timed_out() {
                    speaker = None;
                }
                state
            } else {
                shared.sleep(state)
            };
        }
        if state.quits {
            return;
        }
        if state.time() >= state.project.length() {
            state.is_playing = false;
            let end = state.project.length();
            state.jump(end);
            drop(state);
            shared.changed.notify_all();
            (shared.new_image)();
            continue;
        }
        let project = state.project.clone();
        let has_jumped = state.jumps != jumps;
        if has_jumped {
            jumps = state.jumps;
            // What the device still holds is from the old place.
            if speaker.as_mut().is_some_and(|s| s.clear().is_err()) {
                speaker = None;
            }
            last_try = Ticks(i64::MIN / 2);
        }
        drop(state);

        let mut starts = has_jumped;
        if speaker.is_none() && now() - last_try > Ticks::from_secs(1) {
            last_try = now();
            let opened = Speaker::open();
            shared.lock().sound_problem = opened
                .as_ref()
                .err()
                .map(|_| "No sound device is available, so there is no sound.".into());
            speaker = opened.ok();
            starts = true;
        }
        if starts {
            let mut state = shared.lock();
            if state.jumps == jumps {
                if has_jumped {
                    state.since = now();
                }
                next = state.time().to_units(SAMPLE_RATE);
            }
        }
        let Some(device) = &mut speaker else {
            // The picture goes on without it.
            drop(shared.wait(shared.lock(), Duration::from_millis(100)));
            continue;
        };

        let mut feed = || -> slipstream_win::Result<i64> {
            while device.room()? >= PIECE {
                mixer.mix(&project, next, &mut piece);
                if shared.is_silent {
                    piece.fill([0.0; 2]);
                }
                device.write(&piece)?;
                next += PIECE as i64;
            }
            Ok(next - i64::from(device.waiting()?))
        };
        match feed() {
            Ok(heard) => {
                let heard = Ticks::from_units(heard, SAMPLE_RATE);
                let mut state = shared.lock();
                if state.jumps == jumps {
                    let current = state.time();
                    let error = heard - current;
                    // If ahead, it slows down rather than running backwards.
                    let slowest = Ticks(-(now() - state.since).0 / 2);
                    let step = match error.0 {
                        e if (-HUGE.0..=JUMP.0).contains(&e) => Ticks(e / 16).max(slowest),
                        _ => error,
                    };
                    state.position = current + step;
                    state.since = now();
                }
                state.sound_problem = mixer.problem().map(str::to_owned);
                drop(state);
                device.wait(20);
            }
            // The device was unplugged. Another is tried right away.
            Err(_) => {
                speaker = None;
                last_try = Ticks(i64::MIN / 2);
            }
        }
    }
}
