//! Decides whether to record, going by the applications that are open and
//! where the electricity comes from.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use slipstream_capture::{AppNames, OpenApp, WindowId, open_apps};
use slipstream_core::app_name::{Match, compare};
use slipstream_core::config::{AppMode, Apps, Config};
use slipstream_shell::PowerSource;

use crate::games::{Games, certainty};

/// How often to look for applications, while that matters.
pub const INTERVAL: Duration = Duration::from_secs(1);
/// How often to look for installed games at most, when a program is new.
const GAMES_INTERVAL: Duration = Duration::from_secs(5);
/// How old the list of games may be when it is shown.
const GAMES_AGE: Duration = Duration::from_secs(30);

/// Why nothing is recorded, although the user has not paused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hold {
    Power,
    /// None of the games and applications to record is open.
    NoApp,
    /// This one must not be recorded.
    Blocked(String),
}

impl Hold {
    /// What it is waiting for, in a few words.
    pub fn status(&self) -> String {
        match self {
            Self::Power => "Waiting for the charger".into(),
            Self::NoApp => "Waiting for an app".into(),
            Self::Blocked(_) => "Paused by an app".into(),
        }
    }

    pub fn explanation(&self) -> String {
        match self {
            Self::Power => "This device runs on battery. Recording starts again when you plug it in. You can change that in Settings.".into(),
            Self::NoApp => "No game or app that you chose is open. Recording starts when you open one. You can change that in Settings.".into(),
            Self::Blocked(name) => format!("{name} is open, so nothing is recorded until you close it. You can change that in Settings."),
        }
    }
}

/// The application being recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub window: WindowId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub hold: Option<Hold>,
    pub app: Option<App>,
}

/// The order in which programs were opened.
#[derive(Debug, Clone, Default)]
pub struct Opened {
    looks: u64,
    /// At which look each was first there.
    first: HashMap<PathBuf, u64>,
}

impl Opened {
    fn note(&mut self, open: &[OpenApp]) {
        self.looks += 1;
        self.first
            .retain(|p, _| open.iter().any(|a| a.program == *p));
        for app in open {
            let first = self.first.entry(app.program.clone());
            first.or_insert(self.looks);
        }
    }

    fn of(&self, program: &Path) -> u64 {
        self.first.get(program).copied().unwrap_or(0)
    }
}

/// `current` is what is being recorded now, and `may_switch` says whether it
/// may be left for one that fits better.
pub fn decide(
    config: &Config,
    power: PowerSource,
    open: &[OpenApp],
    games: &Games,
    opened: &Opened,
    current: Option<&App>,
    may_switch: bool,
) -> Decision {
    let apps = &config.apps;
    let app = apps
        .picks_window()
        .then(|| choose(apps, open, games, opened, current, may_switch))
        .flatten();
    let hold = if config.power.only_plugged_in && power.on_battery {
        // Comes before everything else.
        Some(Hold::Power)
    } else {
        let is_unwanted = |a: &&OpenApp| fit(&apps.except, a, games).is_some();
        let blocked = open
            .iter()
            .find(|a| apps.mode == AppMode::Except && is_unwanted(a));
        let is_waiting = apps.picks_window() && app.is_none();
        blocked
            .map(|a| Hold::Blocked(a.name.clone()))
            .or(is_waiting.then_some(Hold::NoApp))
    };
    Decision { hold, app }
}

fn fit(wanted: &[String], app: &OpenApp, games: &Games) -> Option<Match> {
    // A game's program is often called something else.
    let game = games.of(&app.program).map(|g| &g.name);
    let names = [Some(&app.name), app.file.as_ref(), game];
    let names = names.into_iter().flatten();
    names
        .flat_map(|name| wanted.iter().filter_map(|w| compare(w, name)))
        .max()
}

/// Whether an application is one to record, and how well it fits.
fn fit_to_record(apps: &Apps, app: &OpenApp, games: &Games) -> Option<Match> {
    // The list of the other mode does not count.
    let ticked = match apps.mode {
        AppMode::Only => fit(&apps.only, app, games),
        _ => None,
    };
    ticked.max(fit_as_game(apps, app, games))
}

/// The same for a game that counts without being ticked.
fn fit_as_game(apps: &Apps, app: &OpenApp, games: &Games) -> Option<Match> {
    let game = games.of(&app.program).filter(|_| apps.follows_games())?;
    let is_same = |n: &String| compare(n, &game.name) == Some(Match::Same);
    if apps.mode == AppMode::Only && apps.skipped_games.iter().any(is_same) {
        return None;
    }
    certainty(&app.program)
}

/// A game that was started after what is being recorded, and is not a part of
/// it.
fn started_since<'a>(
    current: &OpenApp,
    apps: &Apps,
    open: &'a [OpenApp],
    games: &Games,
    opened: &Opened,
) -> Option<&'a OpenApp> {
    let before = opened.of(&current.program);
    open.iter()
        .filter(|a| !a.is_minimised && opened.of(&a.program) > before)
        .filter(|a| fit_as_game(apps, a, games) == Some(Match::Same))
        .filter(|a| games.of(&a.program) != games.of(&current.program))
        .max_by_key(|a| opened.of(&a.program))
}

fn choose(
    apps: &Apps,
    open: &[OpenApp],
    games: &Games,
    opened: &Opened,
    current: Option<&App>,
    may_switch: bool,
) -> Option<App> {
    let kept = current.and_then(|c| {
        let app = open.iter().find(|a| a.window == c.window)?;
        Some((c, app, fit_to_record(apps, app, games)?))
    });
    // The frontmost of those that fit best, so that a launcher which stays open
    // gives way to its game.
    let mut best: Option<(&OpenApp, Match)> = None;
    for app in open.iter().filter(|a| !a.is_minimised) {
        if let Some(fit) = fit_to_record(apps, app, games)
            && best.is_none_or(|(_, b)| fit > b)
        {
            best = Some((app, fit));
        }
    }
    let mut first = best.map(|(app, _)| app);
    if let Some((kept, app, fit)) = kept {
        if !may_switch {
            return Some(kept.clone());
        }
        if let Some(game) = started_since(app, apps, open, games, opened) {
            first = Some(game);
        } else if best.is_none_or(|(_, b)| b <= fit) {
            return Some(kept.clone());
        }
    }
    let first = first?;
    // Its main window rather than a small one that happens to be in front.
    let own = open
        .iter()
        .filter(|a| !a.is_minimised && a.name == first.name);
    let main = own.max_by_key(|a| a.area)?;
    Some(App {
        window: main.window,
        name: main.name.clone(),
    })
}

/// Finds out which applications are open.
pub struct Watcher {
    names: AppNames,
    looked: Option<Instant>,
    opened: Opened,
    games: Arc<Games>,
    /// Looks for games on a thread of its own, as a disk may be asleep.
    finding: Option<JoinHandle<Games>>,
    found: Option<Instant>,
    /// Programs that were open when the games were last looked for.
    seen: HashSet<PathBuf>,
    #[cfg(test)]
    pretended: Option<Vec<OpenApp>>,
}

impl Watcher {
    pub fn new() -> Self {
        Self {
            names: AppNames::default(),
            looked: None,
            opened: Opened::default(),
            games: Arc::default(),
            finding: None,
            found: None,
            seen: HashSet::new(),
            #[cfg(test)]
            pretended: None,
        }
    }

    pub fn look(&mut self) -> Vec<OpenApp> {
        self.looked = Some(Instant::now());
        #[cfg(test)]
        if let Some(pretended) = &self.pretended {
            self.opened.note(pretended);
            return pretended.clone();
        }
        let open = open_apps(&mut self.names);
        self.opened.note(&open);
        self.find_games(&open);
        open
    }

    /// The installed games, as far as they are known by now.
    pub fn games(&self) -> Arc<Games> {
        Arc::clone(&self.games)
    }

    /// In which order the programs were opened that are open now.
    pub fn opened(&self) -> Opened {
        self.opened.clone()
    }

    /// Looks for games again soon, if that was a while ago.
    pub fn refresh_games(&mut self) {
        if self.found.is_some_and(|t| t.elapsed() >= GAMES_AGE) {
            self.seen.clear();
        }
    }

    /// Only if a program has been opened that was not there before, which may
    /// be a game that has just been installed.
    fn find_games(&mut self, open: &[OpenApp]) {
        if self.finding.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(Ok(games)) = self.finding.take().map(JoinHandle::join)
        {
            self.games = Arc::new(games);
        }
        let is_known = open.iter().all(|a| self.seen.contains(&a.program));
        let is_early = self.found.is_some_and(|t| t.elapsed() < GAMES_INTERVAL);
        // Tests must not depend on what is installed.
        if cfg!(test) || self.finding.is_some() || is_early || (is_known && !self.seen.is_empty()) {
            return;
        }
        self.found = Some(Instant::now());
        self.seen = open.iter().map(|a| a.program.clone()).collect();
        self.finding = std::thread::Builder::new()
            .name("game finder".into())
            .spawn(Games::find)
            .ok();
    }

    pub fn is_due(&self) -> bool {
        self.looked.is_none_or(|t| t.elapsed() >= INTERVAL)
    }

    #[cfg(test)]
    pub fn pretend(&mut self, open: Vec<OpenApp>) {
        self.pretended = Some(open);
    }

    #[cfg(test)]
    pub fn pretend_games(&mut self, games: Games) {
        self.games = Arc::new(games);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(window: isize, name: &str, area: i64) -> OpenApp {
        OpenApp {
            window: WindowId(window),
            name: name.into(),
            file: None,
            program: Default::default(),
            area,
            is_minimised: false,
        }
    }

    fn config(mode: AppMode) -> Config {
        let mut config = Config::default();
        config.apps.mode = mode;
        config.apps.only = vec!["runelite".into(), "Minecraft".into()];
        config.apps.except = vec!["my bank".into()];
        config
    }

    const PLUGGED: PowerSource = PowerSource {
        has_battery: true,
        on_battery: false,
    };

    fn run(config: &Config, open: &[OpenApp], current: Option<&App>) -> Decision {
        decide(
            config,
            PLUGGED,
            open,
            &Games::default(),
            &Opened::default(),
            current,
            true,
        )
    }

    #[test]
    fn chosen_apps_are_recorded_while_open() {
        let config = config(AppMode::Only);
        assert_eq!(run(&config, &[], None).hold, Some(Hold::NoApp));
        let mut all = vec![
            open(1, "Notepad", 900),
            open(2, "RuneLite", 50),
            open(3, "RuneLite", 800),
        ];
        let decision = run(&config, &all, None);
        assert_eq!(decision.hold, None);
        let app = decision.app.unwrap();
        assert_eq!(app.window, WindowId(3));

        // It is kept while open, even minimised or behind another chosen one.
        all.insert(0, open(4, "Minecraft", 999));
        all[3].is_minimised = true;
        assert_eq!(run(&config, &all, Some(&app)).app.unwrap(), app);
        all.pop();
        let next = run(&config, &all, Some(&app)).app.unwrap();
        assert_eq!(next.window, WindowId(4));
        // Minimised from the start, there is nothing to see yet.
        let mut hidden = open(5, "RuneLite", 800);
        hidden.is_minimised = true;
        assert_eq!(run(&config, &[hidden], None).hold, Some(Hold::NoApp));
    }

    #[test]
    fn a_launcher_gives_way_to_its_game() {
        let config = config(AppMode::Only);
        let mut all = vec![open(1, "Minecraft Launcher", 500)];
        let launcher = run(&config, &all, None).app.unwrap();
        assert_eq!(launcher.window, WindowId(1));
        all.push(open(2, "Minecraft", 500));
        let stays = decide(
            &config,
            PLUGGED,
            &all,
            &Games::default(),
            &Opened::default(),
            Some(&launcher),
            false,
        );
        assert_eq!(stays.app.unwrap(), launcher);
        let game = run(&config, &all, Some(&launcher)).app.unwrap();
        assert_eq!(game.window, WindowId(2));
        all.reverse();
        assert_eq!(run(&config, &all, Some(&game)).app.unwrap(), game);
    }

    #[test]
    fn installed_games_count_unless_left_out() {
        let game = |name: &str, folder: &str| crate::games::Game {
            name: name.into(),
            store: crate::games::Store::Steam,
            folder: folder.into(),
            program: None,
        };
        let games = Games::new(vec![
            game("LEGO® Star Wars™", r"D:\Games\SW"),
            game("Tool", r"D:\Games\Tool"),
        ]);
        let at = |window, name: &str, program: &str| OpenApp {
            program: program.into(),
            ..open(window, name, 100)
        };
        let decide = |config: &Config, open: &[OpenApp], current: Option<&App>| {
            decide(
                config,
                PLUGGED,
                open,
                &games,
                &Opened::default(),
                current,
                true,
            )
        };
        let launcher = at(1, "Start", r"D:\Games\SW\Launcher.exe");
        let main = at(2, "SW_DX11", r"d:\games\sw\bin\sw_dx11.exe");
        let crash = at(3, "Reporter", r"D:\Games\SW\CrashReporter.exe");
        let tool = at(4, "Tool", r"D:\Games\Tool\tool.exe");
        let mut config = config(AppMode::Only);
        config.apps.add_games = false;
        let all = [tool.clone(), launcher.clone(), main.clone()];
        assert_eq!(decide(&config, &all, None).hold, Some(Hold::NoApp));
        // Its title was ticked, which is not what its program is called.
        config.apps.only = vec!["LEGO Star Wars".into()];
        let app = decide(&config, std::slice::from_ref(&main), None)
            .app
            .unwrap();
        assert_eq!(app.window, WindowId(2));
        config.apps.only.clear();

        config.apps.add_games = true;
        config.apps.games = true;
        config.apps.skipped_games = vec!["tool".into()];
        let first = decide(&config, &[tool.clone(), launcher], None)
            .app
            .unwrap();
        assert_eq!(first.window, WindowId(1));
        let then = decide(&config, &all, Some(&first)).app.unwrap();
        assert_eq!(then.window, WindowId(2));
        for other in [tool.clone(), crash, open(5, "Notepad", 100)] {
            assert_eq!(decide(&config, &[other], None).hold, Some(Hold::NoApp));
        }
        config.apps.mode = AppMode::Except;
        config.apps.except = vec!["LEGO Star Wars".into()];
        let blocked = Some(Hold::Blocked("SW_DX11".into()));
        let both = [main.clone(), tool.clone()];
        assert_eq!(decide(&config, &both, None).hold, blocked);
        // Together with games, only those are recorded. The lists of the other
        // mode do not matter.
        config.apps.only = vec!["Notepad".into()];
        let decision = decide(&config, std::slice::from_ref(&tool), None);
        assert_eq!(decision.hold, None);
        assert_eq!(decision.app.unwrap().window, WindowId(4));
        let notepad = open(5, "Notepad", 100);
        assert_eq!(
            decide(&config, std::slice::from_ref(&notepad), None).hold,
            Some(Hold::NoApp)
        );
        // Without them, everything else is.
        config.apps.games = false;
        let decision = decide(&config, &[notepad], None);
        assert_eq!((decision.hold, decision.app), (None, None));
    }

    #[test]
    fn a_game_takes_over_when_it_starts() {
        let game = |name: &str, folder: &str| crate::games::Game {
            name: name.into(),
            store: crate::games::Store::Epic,
            folder: folder.into(),
            program: None,
        };
        let games = Games::new(vec![game("One", r"D:\One"), game("Two", r"D:\Two")]);
        let at = |window, name: &str, program: &str| OpenApp {
            program: program.into(),
            ..open(window, name, 100)
        };
        let config = config(AppMode::Only);
        assert!(config.apps.add_games);
        let mut opened = Opened::default();
        let mut look = |open: &[OpenApp], current: Option<&App>, may_switch| {
            opened.note(open);
            let app = decide(&config, PLUGGED, open, &games, &opened, current, may_switch).app;
            app.unwrap()
        };
        let runelite = at(1, "RuneLite", r"D:\RuneLite.exe");
        let one = at(2, "One", r"D:\One\one.exe");
        let helper = at(3, "Overlay", r"D:\One\overlay.exe");
        let two = at(4, "Two", r"D:\Two\two.exe");

        // Both were there from the start, so neither is newer.
        let both = [runelite.clone(), one.clone()];
        let first = look(&both, None, true);
        assert_eq!(look(&both, Some(&first), true), first);
        let first = look(std::slice::from_ref(&runelite), None, true);
        assert_eq!(first.window, WindowId(1));
        // Not in the middle of a recording, but after it.
        assert_eq!(look(&both, Some(&first), false), first);
        let next = look(&both, Some(&first), true);
        assert_eq!(next.window, WindowId(2));
        assert_eq!(look(&both, Some(&next), true), next);
        // Another program of the same game does not.
        let all = [helper, runelite.clone(), one.clone()];
        assert_eq!(look(&all, Some(&next), true), next);
        let all = [runelite.clone(), one, two];
        let last = look(&all, Some(&next), true);
        assert_eq!(last.window, WindowId(4));
        // Back to what is left.
        assert_eq!(look(&[runelite], Some(&last), true).window, WindowId(1));
    }

    #[test]
    fn unwanted_apps_stop_it_and_the_battery_comes_first() {
        let mut config = config(AppMode::Except);
        let all = [open(1, "RuneLite", 9), open(2, "My Bank", 9)];
        assert_eq!(run(&config, &all[..1], None).hold, None);
        let blocked = Some(Hold::Blocked("My Bank".into()));
        assert_eq!(run(&config, &all, None).hold, blocked);
        config.power.only_plugged_in = true;
        let battery = PowerSource {
            has_battery: true,
            on_battery: true,
        };
        for mode in [AppMode::Always, AppMode::Only, AppMode::Except] {
            config.apps.mode = mode;
            let decision = decide(
                &config,
                battery,
                &all,
                &Games::default(),
                &Opened::default(),
                None,
                true,
            );
            assert_eq!(decision.hold, Some(Hold::Power));
        }
        config.apps.mode = AppMode::Always;
        assert_eq!(run(&config, &all, None).hold, None);
    }
}
