//! Decides whether to record, going by the applications that are open and
//! where the electricity comes from.

use std::time::{Duration, Instant};

use slipstream_capture::{AppNames, OpenApp, WindowId, open_apps};
use slipstream_core::app_name::{Match, compare};
use slipstream_core::config::{AppMode, Config};
use slipstream_shell::PowerSource;

/// How often to look for applications, while that matters.
pub const INTERVAL: Duration = Duration::from_secs(1);

/// Why nothing is recorded, although the user has not paused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hold {
    Power,
    /// None of the applications to record is open.
    NoApp,
    /// This one must not be recorded.
    Blocked(String),
}

impl Hold {
    /// What it is waiting for, in a few words.
    pub fn status(&self) -> String {
        match self {
            Self::Power => "Waiting for the charger".into(),
            Self::NoApp => "Waiting for your app".into(),
            Self::Blocked(_) => "Paused by an app".into(),
        }
    }

    pub fn explanation(&self) -> String {
        match self {
            Self::Power => "This device runs on battery. Recording starts again when you plug it in. You can change that in Settings.".into(),
            Self::NoApp => "None of your chosen apps is open. Recording starts when you open one. You can change that in Settings.".into(),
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

/// `current` is what is being recorded now, and `may_switch` says whether it
/// may be left for one that fits better.
pub fn decide(
    config: &Config,
    power: PowerSource,
    open: &[OpenApp],
    current: Option<&App>,
    may_switch: bool,
) -> Decision {
    let app = match config.apps.mode {
        AppMode::Only => choose(&config.apps.only, open, current, may_switch),
        _ => None,
    };
    let hold = if config.power.only_plugged_in && power.on_battery {
        // Comes before everything else.
        Some(Hold::Power)
    } else {
        match config.apps.mode {
            AppMode::Always => None,
            AppMode::Only => app.is_none().then_some(Hold::NoApp),
            AppMode::Except => {
                let blocked = open.iter().find(|a| fit(&config.apps.except, a).is_some());
                blocked.map(|a| Hold::Blocked(a.name.clone()))
            }
        }
    };
    Decision { hold, app }
}

fn fit(wanted: &[String], app: &OpenApp) -> Option<Match> {
    let names = [Some(&app.name), app.file.as_ref()];
    let names = names.into_iter().flatten();
    names
        .flat_map(|name| wanted.iter().filter_map(|w| compare(w, name)))
        .max()
}

fn choose(
    wanted: &[String],
    open: &[OpenApp],
    current: Option<&App>,
    may_switch: bool,
) -> Option<App> {
    let kept = current.and_then(|c| {
        let app = open.iter().find(|a| a.window == c.window)?;
        Some((c, fit(wanted, app)?))
    });
    // The frontmost of those that fit best, so that a launcher which stays open
    // gives way to its game.
    let mut best: Option<(&OpenApp, Match)> = None;
    for app in open.iter().filter(|a| !a.is_minimised) {
        if let Some(fit) = fit(wanted, app)
            && best.is_none_or(|(_, b)| fit > b)
        {
            best = Some((app, fit));
        }
    }
    if let Some((app, fit)) = kept
        && (!may_switch || best.is_none_or(|(_, b)| b <= fit))
    {
        return Some(app.clone());
    }
    let (first, _) = best?;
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
    #[cfg(test)]
    pretended: Option<Vec<OpenApp>>,
}

impl Watcher {
    pub fn new() -> Self {
        Self {
            names: AppNames::default(),
            looked: None,
            #[cfg(test)]
            pretended: None,
        }
    }

    pub fn look(&mut self) -> Vec<OpenApp> {
        self.looked = Some(Instant::now());
        #[cfg(test)]
        if let Some(pretended) = &self.pretended {
            return pretended.clone();
        }
        open_apps(&mut self.names)
    }

    pub fn is_due(&self) -> bool {
        self.looked.is_none_or(|t| t.elapsed() >= INTERVAL)
    }

    #[cfg(test)]
    pub fn pretend(&mut self, open: Vec<OpenApp>) {
        self.pretended = Some(open);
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
        decide(config, PLUGGED, open, current, true)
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
        let stays = decide(&config, PLUGGED, &all, Some(&launcher), false);
        assert_eq!(stays.app.unwrap(), launcher);
        let game = run(&config, &all, Some(&launcher)).app.unwrap();
        assert_eq!(game.window, WindowId(2));
        all.reverse();
        assert_eq!(run(&config, &all, Some(&game)).app.unwrap(), game);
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
            let decision = decide(&config, battery, &all, None, true);
            assert_eq!(decision.hold, Some(Hold::Power));
        }
        config.apps.mode = AppMode::Always;
        assert_eq!(run(&config, &all, None).hold, None);
    }
}
