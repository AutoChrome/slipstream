//! Connects the window, tray, hotkeys and settings to the replay buffer.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui;
use slipstream_buffer::Limits;
use slipstream_core::Ticks;
use slipstream_core::config::{AppMode, Config, ConfigError, RamPlan};
use slipstream_core::hotkey::Hotkey;
use slipstream_editor::{Export, ExportSettings, Progress};
use slipstream_engine::{Event, Picture, Replay, ReplaySettings, SavedClip, Source, State, Status};
use slipstream_project::Project;
use slipstream_shell::{
    Action, Bindings, Clock, PowerSource, Shell, Startup, StartupState, TrayState, local_time,
    power_source, total_ram, videos_folder,
};
use slipstream_update::Version;
use slipstream_win::now;

use crate::accounts::Accounts;
use crate::app_tiles::Choice;
use crate::games::Games;
use crate::known_apps::KnownApps;
use crate::sharing::{self, Folders, Outcome, Sharing, Task};
use crate::updater::{Host, UpdateState, Updater};
use crate::watch::{self, App, Decision, Hold, Watcher};
use crate::{AnyError, clips, format, tidy};

/// Leaves room for the date and time within the longest allowed name.
const MAX_PREFIX_CHARS: usize = 40;
/// How long to wait before looking for old clips again.
const TIDY_INTERVAL: Duration = Duration::from_secs(6 * 3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiMessage {
    Show,
    Quit,
}

/// The latest thing worth telling the user.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    Saved(SavedClip),
    Problem(String),
}

enum Input {
    Action(Action, Ticks),
    Replay(Event),
}

struct Current {
    config: Config,
    source: Source,
    unavailable: Vec<Hotkey>,
    notice: Option<Notice>,
    /// Goes up with every saved clip, so the window knows to list them again.
    saves: u64,
    was_working: bool,
    power: PowerSource,
    /// What the user last chose, apart from `hold`.
    user_paused: bool,
    hold: Option<Hold>,
    /// What is recorded, if only certain applications are.
    app: Option<App>,
    explained_tray: bool,
    /// When old clips were last looked for.
    tidied: Option<Instant>,
    /// Start the program again after quitting, as it was updated.
    restart: bool,
}

struct Inner {
    path: PathBuf,
    default_folder: PathBuf,
    total_ram: u64,
    replay: Replay,
    shell: Shell,
    current: Mutex<Current>,
    ui: Sender<UiMessage>,
    startup: Startup,
    /// Asked at the start, as it changes when the file is renamed.
    program: PathBuf,
    export: Mutex<Option<Export>>,
    accounts: Mutex<Accounts>,
    watcher: Mutex<Watcher>,
    known_apps: Mutex<KnownApps>,
    sharing: Mutex<Option<Sharing>>,
    /// Present while the window is open.
    window: Mutex<Option<egui::Context>>,
    /// Set right after everything else has started.
    updater: OnceLock<Updater>,
}

#[derive(Clone)]
pub struct Controller(Arc<Inner>);

impl Controller {
    pub fn start(path: PathBuf, ui: Sender<UiMessage>) -> Result<Self, AnyError> {
        let (config, notice) = load(&path);
        let default_folder = videos_folder()?.join("Slipstream");
        let total_ram = total_ram();
        let source = Source::Screen(config.capture.screen.clone());

        let (inputs, received) = channel();
        let actions = inputs.clone();
        let shell = Shell::start(
            tray_state(&config, &Status::default(), None),
            move |action| {
                // The time is taken here, so a clip ends when the key was pressed.
                let _ = actions.send(Input::Action(action, now()));
            },
        )?;
        let unavailable = shell.bind(Some(bindings(&config)));
        let replay = Replay::start(
            replay_settings(&config, &source, &default_folder, total_ram),
            move |event| {
                let _ = inputs.send(Input::Replay(event));
            },
        )?;

        let controller = Self(Arc::new(Inner {
            accounts: Mutex::new(Accounts::load(&path.with_file_name("accounts"))),
            sharing: Mutex::new(None),
            watcher: Mutex::new(Watcher::new()),
            known_apps: Mutex::new(KnownApps::load(path.with_file_name("apps.json"))),
            path,
            default_folder,
            total_ram,
            replay,
            shell,
            current: Mutex::new(Current {
                config,
                source,
                unavailable,
                notice,
                saves: 0,
                was_working: true,
                power: power_source(),
                user_paused: false,
                hold: None,
                app: None,
                explained_tray: false,
                tidied: None,
                restart: false,
            }),
            ui,
            startup: if cfg!(test) {
                Startup::within(&format!(r"Software\Slipstream test {}", std::process::id()))
            } else {
                Startup::of_this_user()
            },
            program: std::env::current_exe()?,
            export: Mutex::new(None),
            window: Mutex::new(None),
            updater: OnceLock::new(),
        }));
        controller.follow();
        controller.tidy();
        let stamp = controller.0.path.with_file_name("last-update-check");
        let updater = Updater::start(stamp, controller.clone())?;
        let _ = controller.0.updater.set(updater);
        let handler = controller.clone();
        std::thread::Builder::new()
            .name("events".into())
            .spawn(move || handler.handle_inputs(received))?;
        Ok(controller)
    }

    /// Finishes any saves, then removes the tray icon.
    pub fn stop(&self) {
        // Taken out first, as the export's thread may be waiting for the lock.
        let export = lock(&self.0.export).take();
        drop(export);
        let sharing = lock(&self.0.sharing).take();
        drop(sharing);
        self.0.replay.stop();
        self.0.shell.close();
    }

    fn current(&self) -> MutexGuard<'_, Current> {
        lock(&self.0.current)
    }

    fn handle_inputs(&self, inputs: Receiver<Input>) {
        loop {
            let watches = self.current().config.apps.mode != AppMode::Always;
            let input = if watches {
                inputs.recv_timeout(watch::INTERVAL)
            } else {
                inputs.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            // Other events can come more often than that.
            if watches && lock(&self.0.watcher).is_due() {
                self.follow();
            }
            let input = match input {
                Ok(input) => input,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            match input {
                Input::Action(Action::Open, _) => self.tell_ui(UiMessage::Show),
                Input::Action(Action::Quit, _) => self.tell_ui(UiMessage::Quit),
                Input::Action(Action::TogglePause, _) => self.toggle_pause(),
                Input::Action(Action::PowerChanged, _) => self.power_changed(power_source()),
                Input::Action(Action::ToggleRecording, time) => self.toggle_recording(time),
                Input::Action(Action::Bookmark, time) => self.0.replay.bookmark(time),
                Input::Action(Action::SaveAll, time) => self.save(time, None),
                Input::Action(Action::SaveRecent, time) => {
                    let seconds = self.current().config.hotkeys.save_recent_secs;
                    self.save(time, Some(seconds));
                }
                Input::Replay(Event::Changed) => self.status_changed(),
                Input::Replay(Event::Preview) => self.repaint(),
                Input::Replay(Event::Saved(clip)) => {
                    let text = format!(
                        "The last {} are in {}",
                        format::length(clip.length.as_secs_f64().round() as u32),
                        clip.path.parent().unwrap_or(&clip.path).display()
                    );
                    self.current().saves += 1;
                    self.report(Notice::Saved(clip), "Clip saved", &text);
                    self.tidy();
                }
                Input::Replay(Event::SaveFailed(reason)) => {
                    let text = format!("The clip was not saved: {reason}");
                    self.report(Notice::Problem(text.clone()), "Clip not saved", &text);
                }
                Input::Replay(Event::Recorded { clip, problem }) => self.recorded(clip, problem),
            }
            self.repaint();
        }
    }

    /// Moves old clips to the Recycle Bin now and then, if that is wanted.
    fn tidy(&self) {
        let (folder, days) = {
            let mut current = self.current();
            let Some(days) = current.config.output.tidy_after_days else {
                return;
            };
            if current.tidied.is_some_and(|t| t.elapsed() < TIDY_INTERVAL) {
                return;
            }
            current.tidied = Some(Instant::now());
            (self.folder(&current.config), days)
        };
        let controller = self.clone();
        let projects = self.projects_folder();
        std::thread::spawn(move || {
            if tidy::tidy(&folder, &projects, days, clips::recycle) > 0 {
                controller.current().saves += 1;
                controller.repaint();
            }
        });
    }

    fn recorded(&self, clip: Option<SavedClip>, problem: Option<String>) {
        if let Some(clip) = &clip {
            self.current().saves += 1;
            if problem.is_none() {
                let text = format!(
                    "{} recorded to {}",
                    format::length(clip.length.as_secs_f64().round() as u32),
                    clip.path.parent().unwrap_or(&clip.path).display()
                );
                self.report(Notice::Saved(clip.clone()), "Recording finished", &text);
            }
        }
        if let Some(problem) = problem {
            let kept = if clip.is_some() {
                " What was recorded until then is saved."
            } else {
                ""
            };
            let text = format!("The recording stopped: {problem}.{kept}");
            self.report(Notice::Problem(text.clone()), "Recording stopped", &text);
        }
    }

    fn tell_ui(&self, message: UiMessage) {
        let _ = self.0.ui.send(message);
        self.repaint();
    }

    fn repaint(&self) {
        // Cloned, so the lock is not held while egui takes its own.
        let window = lock(&self.0.window).clone();
        if let Some(window) = window {
            window.request_repaint();
        }
    }

    /// Shows a notice in the window, and as a notification if that may not be
    /// visible. Problems are always notified.
    fn report(&self, notice: Notice, title: &str, text: &str) {
        let is_problem = matches!(notice, Notice::Problem(_));
        self.current().notice = Some(notice);
        self.notify_if_unseen(title, text, is_problem);
    }

    /// Never shows anything during tests.
    fn notify(&self, title: &str, text: &str) {
        if !cfg!(test) {
            self.0.shell.notify(title, text);
        }
    }

    fn notify_if_unseen(&self, title: &str, text: &str, is_problem: bool) {
        let wanted = self.current().config.output.notify;
        let window = lock(&self.0.window).clone();
        let is_seen = window.is_some_and(|w| w.input(|i| i.focused));
        if !is_seen && (wanted || is_problem) {
            self.notify(title, text);
        }
    }

    fn status_changed(&self) {
        let status = self.0.replay.status();
        let state = &status.state;
        let problem = match state {
            State::Retrying(reason) => Some(format!(
                "The screen cannot be captured: {reason}. Slipstream keeps trying."
            )),
            // That application was closed, which is nothing to warn about.
            State::WindowClosed if self.current().app.is_some() => None,
            State::WindowClosed => Some(
                "The window you were recording has closed. You can still save what was recorded."
                    .into(),
            ),
            _ => None,
        };
        let is_new = {
            let mut current = self.current();
            self.0
                .shell
                .set_state(tray_state(&current.config, &status, current.hold.as_ref()));
            let was_working = std::mem::replace(&mut current.was_working, problem.is_none());
            was_working && problem.is_some()
        };
        // The window shows the state itself, so this needs no notice there.
        if let Some(problem) = problem.filter(|_| is_new)
            && lock(&self.0.window).is_none()
        {
            self.notify("Slipstream is not recording", &problem);
        }
    }

    pub fn status(&self) -> Status {
        self.0.replay.status()
    }

    /// See [`Replay::preview`].
    pub fn preview(&self, per_second: u32) -> Option<Arc<Picture>> {
        self.0.replay.preview(per_second)
    }

    pub fn config(&self) -> Config {
        self.current().config.clone()
    }

    pub fn source(&self) -> Source {
        self.current().source.clone()
    }

    pub fn notice(&self) -> Option<Notice> {
        self.current().notice.clone()
    }

    pub fn dismiss_notice(&self) {
        self.current().notice = None;
    }

    pub fn saves(&self) -> u64 {
        self.current().saves
    }

    /// Hotkeys that another program is using.
    pub fn unavailable_hotkeys(&self) -> Vec<Hotkey> {
        self.current().unavailable.clone()
    }

    pub fn ram_plan(&self, config: &Config) -> RamPlan {
        config.ram_plan(self.0.total_ram)
    }

    pub fn folder(&self, config: &Config) -> PathBuf {
        folder(config, &self.0.default_folder)
    }

    /// Saves up to `time`: the last `seconds`, or everything.
    pub fn save(&self, time: Ticks, seconds: Option<u32>) {
        let name = clip_name(&self.current().config.output.name_prefix, local_time());
        let recent = seconds.map(|s| Ticks::from_secs(s.into()));
        self.0.replay.save(time, recent, name);
    }

    pub fn save_now(&self, seconds: Option<u32>) {
        self.save(now(), seconds);
    }

    pub fn bookmark_now(&self) {
        self.0.replay.bookmark(now());
    }

    pub fn power(&self) -> PowerSource {
        self.current().power
    }

    /// Why nothing is recorded, apart from the user's own pause.
    pub fn hold(&self) -> Option<Hold> {
        self.current().hold.clone()
    }

    /// The application being recorded, if only certain ones are.
    pub fn followed_app(&self) -> Option<String> {
        self.current().app.as_ref().map(|a| a.name.clone())
    }

    /// Applications to choose from: those open now, and those seen before.
    pub fn app_choices(&self) -> Vec<Choice> {
        let open = lock(&self.0.watcher).look();
        let mut known = lock(&self.0.known_apps);
        known.note(&open);
        let mut choices: Vec<_> = known
            .list()
            .iter()
            .map(|a| Choice {
                name: a.name.clone(),
                program: Some(a.program.clone()),
                game: None,
                is_open: open.iter().any(|o| o.name == a.name),
            })
            .collect();
        for app in open {
            if !choices.iter().any(|c| c.name == app.name) {
                choices.push(Choice {
                    name: app.name,
                    program: Some(app.program),
                    game: None,
                    is_open: true,
                });
            }
        }
        choices
    }

    /// As above, with the installed games by the names their stores give them.
    pub fn app_and_game_choices(&self) -> Vec<Choice> {
        lock(&self.0.watcher).refresh_games();
        let choices = self.app_choices();
        let games = lock(&self.0.watcher).games();
        with_games(choices, &games)
    }

    /// Whether Windows starts this copy.
    pub fn startup_state(&self) -> StartupState {
        self.0.startup.state(&self.0.program)
    }

    pub fn start_with_windows(&self, starts: bool) -> Result<(), String> {
        let (startup, program) = (&self.0.startup, &self.0.program);
        let result = if starts {
            startup.turn_on(program)
        } else {
            startup.turn_off(program)
        };
        result.map_err(|e| format!("Windows did not accept that: {}", e.message()))
    }

    pub fn forget_app(&self, name: &str) {
        lock(&self.0.known_apps).forget(name);
    }

    #[cfg(test)]
    pub fn pretend_open(&self, open: Vec<slipstream_capture::OpenApp>) {
        lock(&self.0.watcher).pretend(open);
    }

    #[cfg(test)]
    pub fn pretend_games(&self, games: Games) {
        lock(&self.0.watcher).pretend_games(games);
    }

    pub fn power_changed(&self, power: PowerSource) {
        // Also called when the battery's level changes.
        if std::mem::replace(&mut self.current().power, power) != power {
            self.follow();
        }
    }

    /// Pauses or resumes, depending on the charger and on the applications that
    /// are open. A recording to a file is finished and kept.
    fn follow(&self) {
        let looks = self.current().config.apps.mode != AppMode::Always;
        let (open, games, opened) = if looks {
            let mut watcher = lock(&self.0.watcher);
            let open = watcher.look();
            let (games, opened) = (watcher.games(), watcher.opened());
            drop(watcher);
            lock(&self.0.known_apps).note(&open);
            (open, games, opened)
        } else {
            Default::default()
        };
        let is_recording = self.status().recording.is_some();
        let (hold, was_active) = {
            let mut current = self.current();
            let Decision { hold, app } = watch::decide(
                &current.config,
                current.power,
                &open,
                &games,
                &opened,
                current.app.as_ref(),
                !is_recording,
            );
            if hold == current.hold && app == current.app {
                return;
            }
            if app != current.app {
                current.source = match &app {
                    Some(app) => Source::Window(app.window),
                    None => Source::Screen(current.config.capture.screen.clone()),
                };
                // A pause was meant for the application that was open then.
                if app.is_none() || current.app.is_none() {
                    current.user_paused = false;
                }
                current.app = app;
                self.configure_replay(&current);
            }
            let was_active = (!current.user_paused && current.hold.is_none()) || is_recording;
            let was_held = std::mem::replace(&mut current.hold, hold.clone()).is_some();
            if hold.is_some() {
                if !was_held {
                    self.0.replay.set_paused(true);
                }
            } else if !current.user_paused {
                self.0.replay.set_paused(false);
            }
            (hold, was_active)
        };
        // Expected whenever an application is opened or closed, but not here.
        if hold == Some(Hold::Power) && was_active {
            self.notify_if_unseen(
                "Slipstream is paused",
                "It goes on when you plug in. You can still save what is in memory.",
                false,
            );
        }
        self.repaint();
    }

    /// Tells the user why nothing can be recorded now, if so.
    fn refuse(&self) -> bool {
        self.follow();
        let hold = self.hold();
        if let Some(hold) = &hold {
            // The replay page says so anyway, but this may be a hotkey.
            self.notify("Not recording", &hold.explanation());
        }
        hold.is_some()
    }

    /// A window that has closed will not come back, so return to the screen.
    fn leave_closed_window(&self) {
        let config = self.config();
        if !config.apps.picks_window() {
            self.set_source(Source::Screen(config.capture.screen));
        }
    }

    pub fn toggle_pause(&self) {
        if self.refuse() {
            return;
        }
        let state = self.status().state;
        self.current().user_paused = !matches!(state, State::Paused | State::WindowClosed);
        match state {
            State::Paused => self.0.replay.set_paused(false),
            State::WindowClosed => {
                self.leave_closed_window();
                self.0.replay.set_paused(false);
            }
            _ => self.0.replay.set_paused(true),
        }
    }

    pub fn resume_replay(&self) {
        let mut current = self.current();
        current.user_paused = false;
        // It starts by itself later.
        if current.hold.is_some() {
            return;
        }
        self.0.replay.set_paused(false);
    }

    /// Starts recording to a file, or ends the recording at `time`.
    pub fn toggle_recording(&self, time: Ticks) {
        if self.status().recording.is_some() {
            self.0.replay.stop_recording(time);
            return;
        }
        if self.refuse() {
            return;
        }
        if self.status().state == State::WindowClosed {
            self.leave_closed_window();
        }
        let name = clip_name(&self.current().config.output.name_prefix, local_time());
        self.0.replay.start_recording(name);
    }

    pub fn toggle_recording_now(&self) {
        self.toggle_recording(now());
    }

    /// Starts an export, which goes on if the window is closed. Only one runs
    /// at a time.
    pub fn start_export(&self, project: Arc<Project>, settings: ExportSettings) {
        let mut export = lock(&self.0.export);
        if export
            .as_ref()
            .is_some_and(|e| e.progress().result.is_none())
        {
            return;
        }
        let controller = self.clone();
        let started = std::fs::create_dir_all(&settings.dir)
            .and_then(|()| Export::start(project, settings, move || controller.export_changed()));
        match started {
            // The old one has ended, so dropping it does not wait.
            Ok(new) => *export = Some(new),
            Err(e) => {
                let text = format!("The export could not start: {e}");
                self.current().notice = Some(Notice::Problem(text));
            }
        }
    }

    fn export_changed(&self) {
        let progress = self.export_progress();
        match progress.and_then(|p| p.result.filter(|_| !p.is_cancelled)) {
            Some(Ok(path)) => {
                self.current().saves += 1;
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.notify_if_unseen("Export finished", &name, false);
            }
            Some(Err(reason)) => self.notify_if_unseen("Export failed", &reason, true),
            None => {}
        }
        self.repaint();
    }

    pub fn export_progress(&self) -> Option<Progress> {
        lock(&self.0.export).as_ref().map(Export::progress)
    }

    pub fn cancel_export(&self) {
        if let Some(export) = &*lock(&self.0.export) {
            export.cancel();
        }
    }

    /// Forgets an export that has ended.
    pub fn dismiss_export(&self) {
        let mut export = lock(&self.0.export);
        if export
            .as_ref()
            .is_some_and(|e| e.progress().result.is_some())
        {
            *export = None;
        }
    }

    pub fn accounts(&self) -> Accounts {
        lock(&self.0.accounts).clone()
    }

    pub fn change_accounts(&self, change: impl FnOnce(&mut Accounts)) -> Result<(), String> {
        let mut accounts = lock(&self.0.accounts);
        change(&mut accounts);
        accounts
            .save(&self.0.path.with_file_name("accounts"))
            .map_err(|e| format!("It could not be stored: {e}"))
    }

    /// Sends a clip somewhere, which goes on if the window is closed. Only one
    /// is sent at a time.
    pub fn start_share(&self, file: PathBuf, task: Task) -> Result<(), String> {
        let mut sharing = lock(&self.0.sharing);
        let is_running = |s: &Sharing| s.progress().result.is_none();
        if sharing.as_ref().is_some_and(is_running) {
            return Err("Another clip is still being shared.".into());
        }
        let folders = Folders {
            temporary: self.0.path.with_file_name("sharing"),
            lasting: self.folder(&self.config()).join("To upload"),
        };
        let controller = self.clone();
        let started = Sharing::start(file, task, folders, move || controller.share_changed());
        // The old one has ended, so dropping it does not wait.
        *sharing = Some(started.map_err(|e| format!("It could not start: {e}"))?);
        Ok(())
    }

    #[cfg(test)]
    pub fn pretend_shared(&self, outcome: Outcome) {
        *lock(&self.0.sharing) = Some(Sharing::pretend(outcome));
    }

    fn share_changed(&self) {
        let progress = self.share_progress();
        match progress.and_then(|p| p.result.filter(|_| !p.is_cancelled)) {
            Some(Ok(Outcome::Connected(service, account))) => {
                let store = |a: &mut Accounts| a.set_google(service, Some(account));
                if let Err(e) = self.change_accounts(store) {
                    self.current().notice = Some(Notice::Problem(e));
                }
            }
            Some(Ok(Outcome::Published(text, _))) => {
                self.notify_if_unseen("Clip shared", &text, false);
            }
            Some(Ok(Outcome::Posted(deliveries))) => {
                let all = deliveries.len();
                let posted = deliveries.iter().filter(|d| d.result.is_ok()).count();
                if posted == all {
                    self.notify_if_unseen("Clip shared", "Posted to Discord", false);
                } else {
                    let text = format!("Posted to {posted} of {all} Discord channels");
                    self.notify_if_unseen("Clip only partly shared", &text, true);
                }
            }
            Some(Err(reason)) => self.notify_if_unseen("Clip not shared", &reason, true),
            _ => {}
        }
        self.repaint();
    }

    pub fn share_progress(&self) -> Option<sharing::Progress> {
        lock(&self.0.sharing).as_ref().map(Sharing::progress)
    }

    pub fn cancel_share(&self) {
        if let Some(sharing) = &*lock(&self.0.sharing) {
            sharing.cancel();
        }
    }

    /// Forgets one that has ended.
    pub fn dismiss_share(&self) {
        let mut sharing = lock(&self.0.sharing);
        if sharing
            .as_ref()
            .is_some_and(|s| s.progress().result.is_some())
        {
            *sharing = None;
        }
    }

    pub fn update_state(&self) -> UpdateState {
        self.0
            .updater
            .get()
            .map_or(UpdateState::Unknown, Updater::state)
    }

    pub fn updater(&self) -> Option<&Updater> {
        self.0.updater.get()
    }

    /// Whether to start the program again after quitting.
    pub fn wants_restart(&self) -> bool {
        self.current().restart
    }

    /// Tells how an update went, as the first thing after a restart.
    pub fn updated(&self, is_well: bool) {
        let version = Version::current();
        if is_well {
            let text = format!("This is version {version}.");
            self.notify("Slipstream is up to date", &text);
        } else {
            let text = format!("The new version did not start, so you are back on {version}.");
            self.report(Notice::Problem(text.clone()), "Update failed", &text);
        }
    }

    /// Where projects are kept.
    pub fn projects_folder(&self) -> PathBuf {
        self.0.path.with_file_name("projects")
    }

    /// Where speech models are kept.
    pub fn speech_folder(&self) -> PathBuf {
        self.0.path.with_file_name("speech")
    }

    /// Where sound effects and memes are kept.
    pub fn library_folder(&self) -> PathBuf {
        self.0.path.with_file_name("library")
    }

    /// Changes what is recorded. A choice of screen is remembered. A window
    /// cannot be, as it has no lasting identity.
    pub fn set_source(&self, source: Source) {
        let mut current = self.current();
        // Then the open applications decide.
        if current.config.apps.picks_window() {
            return;
        }
        if let Source::Screen(name) = &source
            && current.config.capture.screen != *name
        {
            current.config.capture.screen = name.clone();
            if let Err(e) = current.config.save(&self.0.path) {
                current.notice = Some(Notice::Problem(e.to_string()));
            }
        }
        current.source = source;
        self.configure_replay(&current);
    }

    /// Validates, saves and applies new settings.
    pub fn apply(&self, config: Config) -> Result<(), ConfigError> {
        config.save(&self.0.path)?;
        let mut current = self.current();
        current.unavailable = self.0.shell.bind(Some(bindings(&config)));
        if current.config.output != config.output {
            current.tidied = None;
        }
        current.config = config;
        self.configure_replay(&current);
        drop(current);
        self.tidy();
        self.follow();
        Ok(())
    }

    /// Releases the hotkeys while the user is choosing a new one, because
    /// Windows would otherwise not pass the keys on to the window.
    pub fn suspend_hotkeys(&self, suspended: bool) {
        let wanted = (!suspended).then(|| bindings(&self.current().config));
        let unavailable = self.0.shell.bind(wanted);
        if !suspended {
            self.current().unavailable = unavailable;
        }
    }

    fn configure_replay(&self, current: &Current) {
        self.0.replay.configure(replay_settings(
            &current.config,
            &current.source,
            &self.0.default_folder,
            self.0.total_ram,
        ));
    }

    pub fn set_window(&self, window: Option<egui::Context>) {
        *lock(&self.0.window) = window;
    }

    pub fn window_dismissed(&self) {
        let explain = {
            let mut current = self.current();
            !std::mem::replace(&mut current.explained_tray, true) && current.config.output.notify
        };
        if explain {
            self.notify(
                "Slipstream is still running",
                "Click the tray icon to open it again. To quit, right-click the icon.",
            );
        }
    }

    pub fn window_failed(&self, reason: &str) {
        self.notify(
            "Slipstream could not open its window",
            &format!("{reason}. The hotkeys and tray menu still work."),
        );
    }
}

impl Host for Controller {
    fn wants_checks(&self) -> bool {
        self.current().config.updates.automatic
    }

    fn is_busy(&self) -> bool {
        let is_exporting = self.export_progress().is_some_and(|p| p.result.is_none());
        let is_sharing = self.share_progress().is_some_and(|p| p.result.is_none());
        is_exporting || is_sharing || self.status().recording.is_some()
    }

    fn changed(&self) {
        self.repaint();
    }

    fn found(&self, version: Version) {
        let text = "Open Slipstream to install it when it suits you.";
        let title = format!("Slipstream {version} is available");
        self.notify_if_unseen(&title, text, false);
    }

    fn restart(&self) {
        self.current().restart = true;
        self.tell_ui(UiMessage::Quit);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Puts games in place of their programs.
fn with_games(mut choices: Vec<Choice>, games: &Games) -> Vec<Choice> {
    let mut all: Vec<Choice> = vec![];
    for game in games.list() {
        // The same one may be there from two stores.
        if all.iter().any(|c| c.name == game.name) {
            continue;
        }
        let is_own = |c: &Choice| {
            let owner = c.program.as_ref().and_then(|p| games.of(p));
            owner.is_some_and(|g| g.name == game.name)
        };
        let is_open = choices.iter().any(|c| c.is_open && is_own(c));
        choices.retain(|c| !is_own(c));
        all.push(Choice {
            name: game.name.clone(),
            program: Some(game.program.as_ref().unwrap_or(&game.folder).clone()),
            game: Some(game.store),
            is_open,
        });
    }
    choices.retain(|c| !all.iter().any(|g| g.name == c.name));
    all.append(&mut choices);
    all
}

/// Loads the settings. A damaged file is kept under another name, so that the
/// next save does not destroy it.
fn load(path: &Path) -> (Config, Option<Notice>) {
    match Config::load(path) {
        Ok(config) => (config, None),
        Err(e) => {
            let kept = path.with_extension("broken.toml");
            let outcome = match std::fs::rename(path, &kept) {
                Ok(()) => format!("The old file is now {}.", kept.display()),
                Err(_) => "Saving settings will replace the old file.".into(),
            };
            let text = format!("Default settings are in use, because {e}. {outcome}");
            (Config::default(), Some(Notice::Problem(text)))
        }
    }
}

fn bindings(config: &Config) -> Bindings {
    Bindings {
        save_recent: config.hotkeys.save_recent,
        save_all: config.hotkeys.save_all,
        toggle_recording: config.hotkeys.toggle_recording,
        bookmark: config.hotkeys.bookmark,
    }
}

fn folder(config: &Config, default: &Path) -> PathBuf {
    config
        .output
        .directory
        .clone()
        .unwrap_or_else(|| default.to_path_buf())
}

fn replay_settings(
    config: &Config,
    source: &Source,
    default_folder: &Path,
    total_ram: u64,
) -> ReplaySettings {
    ReplaySettings {
        source: source.clone(),
        show_cursor: config.capture.show_cursor,
        video: config.video.clone(),
        audio: config.audio.clone(),
        limits: Limits {
            duration: Ticks::from_secs(config.buffer.seconds.into()),
            max_bytes: config.ram_plan(total_ram).limit,
        },
        directory: folder(config, default_folder),
    }
}

fn tray_state(config: &Config, status: &Status, hold: Option<&Hold>) -> TrayState {
    let (tooltip, is_active, can_pause) = match &status.state {
        _ if status.recording.is_some() => ("Slipstream: recording", true, true),
        State::Starting | State::Recording => ("Slipstream: replay is on", true, true),
        State::Paused if hold.is_some() => match hold {
            Some(Hold::Power) => ("Slipstream: paused until you plug in", false, false),
            Some(Hold::NoApp) => ("Slipstream: waiting for a game or app", false, false),
            _ => ("Slipstream: paused while an app is open", false, false),
        },
        State::Paused => ("Slipstream: replay is paused", false, false),
        State::Retrying(_) => ("Slipstream: cannot capture, trying again", false, true),
        State::WindowClosed => ("Slipstream: the captured window has closed", false, false),
    };
    let keys = &config.hotkeys;
    let start_or_stop = if status.recording.is_some() {
        "Stop recording"
    } else {
        "Start recording"
    };
    TrayState {
        is_active,
        can_pause,
        tooltip: tooltip.into(),
        save_recent: format!(
            "Save last {}\t{}",
            format::length(keys.save_recent_secs),
            keys.save_recent
        ),
        save_all: format!("Save everything\t{}", keys.save_all),
        toggle_recording: format!("{start_or_stop}\t{}", keys.toggle_recording),
        bookmark: format!("Bookmark this moment\t{}", keys.bookmark),
    }
}

fn clip_name(prefix: &str, t: Clock) -> String {
    let prefix: String = prefix.chars().take(MAX_PREFIX_CHARS).collect();
    format!(
        "{} {:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        prefix.trim_end(),
        t.year,
        t.month,
        t.day,
        t.hour,
        t.minute,
        t.second
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use slipstream_core::output::sanitise_stem;

    #[test]
    fn clip_names_survive_sanitising_whole() {
        let time = Clock {
            year: 2026,
            month: 1,
            day: 2,
            hour: 3,
            minute: 4,
            second: 5,
        };
        for prefix in ["Slipstream", &"x".repeat(64)] {
            let name = clip_name(prefix, time);
            assert!(name.ends_with(" 2026-01-02 03-04-05"));
            assert_eq!(sanitise_stem(&name), name);
        }
    }

    #[test]
    fn a_damaged_settings_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "video = 3").unwrap();
        let (config, notice) = load(&path);
        assert_eq!(config, Config::default());
        assert!(matches!(notice, Some(Notice::Problem(_))));
        let kept = std::fs::read_to_string(dir.path().join("config.broken.toml")).unwrap();
        assert_eq!(kept, "video = 3");
        assert!(!path.exists());
    }
}
