//! Connects the window, tray, hotkeys and settings to the replay buffer.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use eframe::egui;
use slipstream_buffer::Limits;
use slipstream_core::Ticks;
use slipstream_core::config::{Config, ConfigError, RamPlan};
use slipstream_core::hotkey::Hotkey;
use slipstream_editor::{Export, ExportSettings, Progress};
use slipstream_engine::{Event, Replay, ReplaySettings, SavedClip, Source, State, Status};
use slipstream_project::Project;
use slipstream_shell::{
    Action, Bindings, Clock, Shell, TrayState, local_time, total_ram, videos_folder,
};
use slipstream_update::Version;
use slipstream_win::now;

use crate::updater::{Host, UpdateState, Updater};
use crate::{AnyError, format};

/// Leaves room for the date and time within the longest allowed name.
const MAX_PREFIX_CHARS: usize = 40;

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
    explained_tray: bool,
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
    export: Mutex<Option<Export>>,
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
        let shell = Shell::start(tray_state(&config, &Status::default()), move |action| {
            // The time is taken here, so a clip ends when the key was pressed.
            let _ = actions.send(Input::Action(action, now()));
        })?;
        let unavailable = shell.bind(Some(bindings(&config)));
        let replay = Replay::start(
            replay_settings(&config, &source, &default_folder, total_ram),
            move |event| {
                let _ = inputs.send(Input::Replay(event));
            },
        )?;

        let controller = Self(Arc::new(Inner {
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
                explained_tray: false,
                restart: false,
            }),
            ui,
            export: Mutex::new(None),
            window: Mutex::new(None),
            updater: OnceLock::new(),
        }));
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
        self.0.replay.stop();
        self.0.shell.close();
    }

    fn current(&self) -> MutexGuard<'_, Current> {
        lock(&self.0.current)
    }

    fn handle_inputs(&self, inputs: Receiver<Input>) {
        for input in inputs {
            match input {
                Input::Action(Action::Open, _) => self.tell_ui(UiMessage::Show),
                Input::Action(Action::Quit, _) => self.tell_ui(UiMessage::Quit),
                Input::Action(Action::TogglePause, _) => self.toggle_pause(),
                Input::Action(Action::ToggleRecording, time) => self.toggle_recording(time),
                Input::Action(Action::SaveAll, time) => self.save(time, None),
                Input::Action(Action::SaveRecent, time) => {
                    let seconds = self.current().config.hotkeys.save_recent_secs;
                    self.save(time, Some(seconds));
                }
                Input::Replay(Event::Changed) => self.status_changed(),
                Input::Replay(Event::Saved(clip)) => {
                    let text = format!(
                        "The last {} are in {}",
                        format::length(clip.length.as_secs_f64().round() as u32),
                        clip.path.parent().unwrap_or(&clip.path).display()
                    );
                    self.current().saves += 1;
                    self.report(Notice::Saved(clip), "Clip saved", &text);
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

    fn notify_if_unseen(&self, title: &str, text: &str, is_problem: bool) {
        let wanted = self.current().config.output.notify;
        let window = lock(&self.0.window).clone();
        let is_seen = window.is_some_and(|w| w.input(|i| i.focused));
        if !is_seen && (wanted || is_problem) {
            self.0.shell.notify(title, text);
        }
    }

    fn status_changed(&self) {
        let status = self.0.replay.status();
        let state = &status.state;
        let problem = match state {
            State::Retrying(reason) => Some(format!(
                "The screen cannot be captured: {reason}. Slipstream keeps trying."
            )),
            State::WindowClosed => Some(
                "The window you were recording has closed. You can still save what was recorded."
                    .into(),
            ),
            _ => None,
        };
        let is_new = {
            let mut current = self.current();
            self.0.shell.set_state(tray_state(&current.config, &status));
            let was_working = std::mem::replace(&mut current.was_working, problem.is_none());
            was_working && problem.is_some()
        };
        // The window shows the state itself, so this needs no notice there.
        if let Some(problem) = problem.filter(|_| is_new)
            && lock(&self.0.window).is_none()
        {
            self.0.shell.notify("Slipstream is not recording", &problem);
        }
    }

    pub fn status(&self) -> Status {
        self.0.replay.status()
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

    pub fn toggle_pause(&self) {
        match self.status().state {
            State::Paused => self.0.replay.set_paused(false),
            State::WindowClosed => {
                // That window will not come back, so return to the screen.
                let screen = self.config().capture.screen;
                self.set_source(Source::Screen(screen));
                self.0.replay.set_paused(false);
            }
            _ => self.0.replay.set_paused(true),
        }
    }

    pub fn resume_replay(&self) {
        self.0.replay.set_paused(false);
    }

    /// Starts recording to a file, or ends the recording at `time`.
    pub fn toggle_recording(&self, time: Ticks) {
        if self.status().recording.is_some() {
            self.0.replay.stop_recording(time);
            return;
        }
        if self.status().state == State::WindowClosed {
            let screen = self.config().capture.screen;
            self.set_source(Source::Screen(screen));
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
            self.0.shell.notify("Slipstream is up to date", &text);
        } else {
            let text = format!("The new version did not start, so you are back on {version}.");
            self.report(Notice::Problem(text.clone()), "Update failed", &text);
        }
    }

    /// Where projects are kept.
    pub fn projects_folder(&self) -> PathBuf {
        self.0.path.with_file_name("projects")
    }

    /// Changes what is recorded. A choice of screen is remembered. A window
    /// cannot be, as it has no lasting identity.
    pub fn set_source(&self, source: Source) {
        let mut current = self.current();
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
        current.config = config;
        self.configure_replay(&current);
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
            self.0.shell.notify(
                "Slipstream is still running",
                "Click the tray icon to open it again. To quit, right-click the icon.",
            );
        }
    }

    pub fn window_failed(&self, reason: &str) {
        self.0.shell.notify(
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
        is_exporting || self.status().recording.is_some()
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

fn tray_state(config: &Config, status: &Status) -> TrayState {
    let (tooltip, is_active, can_pause) = match &status.state {
        _ if status.recording.is_some() => ("Slipstream: recording", true, true),
        State::Starting | State::Recording => ("Slipstream: replay is on", true, true),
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
