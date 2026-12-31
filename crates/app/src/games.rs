//! Finds the installed games of Steam, Epic and GOG, by reading what those
//! programs keep on this PC. Nothing is asked of them or of the internet, and
//! nothing is stored.

use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use slipstream_core::app_name::{MAX_CHARS, Match, compare};
use slipstream_core::config::Apps;
use slipstream_project::is_local;
use slipstream_shell::registry::{Root, keys_in, text};

/// Descriptions of games are a few kilobytes.
const MOST_BYTES: u64 = 1 << 20;
const MOST_GAMES: usize = 2_000;
/// When looking for the program of a game, which is only for its picture.
const MOST_FILES: usize = 3_000;
const DEEPEST: usize = 3;

/// Sold by Steam, but not games: what games share, SteamVR, Blender, Aseprite,
/// Wallpaper Engine, Soundpad, Lossless Scaling and OBS.
const NOT_GAMES: [&str; 8] = [
    "228980", "250820", "365670", "431730", "431960", "629520", "993090", "1905180",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Store {
    Steam,
    Epic,
    Gog,
}

impl Store {
    pub fn name(self) -> &'static str {
        match self {
            Self::Steam => "Steam",
            Self::Epic => "Epic",
            Self::Gog => "GOG",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub name: String,
    pub store: Store,
    pub folder: PathBuf,
    /// If the store says so. See also [`main_program`].
    pub program: Option<PathBuf>,
}

impl Game {
    /// `None` if it is not something to rely on.
    fn new(name: &str, store: Store, folder: &Path, program: Option<PathBuf>) -> Option<Self> {
        // Only as much as is compared, which is also what can be in a list.
        let name: String = name.trim().chars().take(MAX_CHARS).collect();
        let name = name.trim_end().to_owned();
        if !Apps::is_name(&name) || !is_local(folder) || !folder.is_dir() {
            return None;
        }
        // Windows tells where a program really is, also if there is a link.
        let folder = real(folder)?;
        if is_too_wide(&folder) {
            return None;
        }
        Some(Self {
            name,
            store,
            folder,
            program: program.filter(|p| is_local(p) && p.is_file()),
        })
    }
}

fn real(folder: &Path) -> Option<PathBuf> {
    let real = folder.canonicalize().ok()?;
    let text = real.to_str()?;
    let real = PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text));
    is_local(&real).then_some(real)
}

/// Whether other programs are in there as well, so it cannot be one game's.
fn is_too_wide(folder: &Path) -> bool {
    let shared = [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "USERPROFILE",
    ];
    let shared = shared.iter().filter_map(std::env::var_os);
    folder.parent().is_none() || shared.map(PathBuf::from).any(|s| is_within(&s, folder))
}

fn is_within(path: &Path, folder: &Path) -> bool {
    let mut path = path.components();
    folder.components().all(|part| {
        let other = path.next();
        other.is_some_and(|o| {
            let (a, b) = (part.as_os_str(), o.as_os_str());
            a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
        })
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Games(Vec<Game>);

impl Games {
    /// Those on this PC. Reads one small file for each.
    pub fn find() -> Self {
        let steam = text(Root::User, r"Software\Valve\Steam", "SteamPath")
            .or_else(|| {
                let key = r"SOFTWARE\WOW6432Node\Valve\Steam";
                text(Root::Machine, key, "InstallPath")
            })
            .map(|p| steam_games(Path::new(&p.replace('/', "\\"))));
        let epic = std::env::var_os("ProgramData").map(|data| {
            let within = r"Epic\EpicGamesLauncher\Data\Manifests";
            epic_games(&Path::new(&data).join(within))
        });
        let gog = gog_games(Root::Machine, r"SOFTWARE\WOW6432Node\GOG.com\Games");
        let all = [steam, epic, Some(gog)];
        Self::new(all.into_iter().flatten().flatten().collect())
    }

    pub fn new(mut games: Vec<Game>) -> Self {
        games.truncate(MOST_GAMES);
        games.sort_by_cached_key(|g| g.name.to_lowercase());
        Self(games)
    }

    pub fn list(&self) -> &[Game] {
        &self.0
    }

    /// The game that a program belongs to.
    pub fn of(&self, program: &Path) -> Option<&Game> {
        let owners = self.0.iter().filter(|g| is_within(program, &g.folder));
        owners.max_by_key(|g| g.folder.components().count())
    }
}

/// How sure it is that this program of a game is the game itself.
pub fn certainty(program: &Path) -> Option<Match> {
    let name = program.file_stem()?.to_string_lossy().to_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|p| name.contains(p));
    if has(&["crash", "unins", "redist", "setup", "bugreport", "dxweb"]) {
        None
    } else if has(&["launcher", "config", "settings", "server"]) {
        Some(Match::Close)
    } else {
        Some(Match::Same)
    }
}

/// Finds the program to take a game's picture from. Steam does not say.
pub fn main_program(folder: &Path) -> Option<PathBuf> {
    let title = folder.file_name()?.to_string_lossy().into_owned();
    let mut folders = VecDeque::from([(folder.to_owned(), 0)]);
    let mut best = None;
    let mut seen = 0;
    while let Some((folder, depth)) = folders.pop_front() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            seen += 1;
            if seen > MOST_FILES {
                return best.map(|(_, path)| path);
            }
            let path = entry.path();
            let Ok(facts) = entry.metadata() else {
                continue;
            };
            if facts.is_dir() && depth < DEEPEST {
                folders.push_back((path, depth + 1));
            } else if facts.is_file()
                && path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                && let Some(certainty) = certainty(&path)
            {
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                let fit = compare(&title, &stem);
                // The name says most, and then how near it is.
                let rank = (certainty, fit, DEEPEST - depth, facts.len());
                if best.as_ref().is_none_or(|(b, _)| rank > *b) {
                    best = Some((rank, path));
                }
            }
        }
    }
    best.map(|(_, path)| path)
}

fn read(file: &Path) -> Option<String> {
    let is_small = std::fs::metadata(file).is_ok_and(|m| m.len() <= MOST_BYTES);
    let data = is_small.then(|| std::fs::read(file).ok()).flatten()?;
    Some(String::from_utf8_lossy(&data).into_owned())
}

/// Files with this extension in a folder.
fn files(folder: &Path, extension: &str) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        })
        .take(MOST_GAMES)
        .collect()
}

/// Adds a path that must not lead out of `folder`.
fn below(folder: &Path, path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    let is_plain = path.components().all(|c| matches!(c, Component::Normal(_)));
    (is_plain && path.components().next().is_some()).then(|| folder.join(path))
}

fn steam_games(steam: &Path) -> Vec<Game> {
    if !is_local(steam) {
        return vec![];
    }
    let mut libraries = vec![steam.to_owned()];
    let list = read(&steam.join("steamapps").join("libraryfolders.vdf"));
    for (depth, key, value) in entries(&list.unwrap_or_default()) {
        let library = PathBuf::from(value);
        let is_new = !libraries
            .iter()
            .any(|l| is_within(l, &library) && is_within(&library, l));
        if depth == 2 && key.eq_ignore_ascii_case("path") && is_local(&library) && is_new {
            libraries.push(library);
        }
    }
    let mut games = vec![];
    for apps in libraries.iter().map(|l| l.join("steamapps")) {
        let texts = files(&apps, "acf").into_iter().filter_map(|f| read(&f));
        games.extend(texts.filter_map(|t| steam_game(&apps, &t)));
    }
    games
}

fn steam_game(apps: &Path, text: &str) -> Option<Game> {
    let entries = entries(text);
    let get = |name: &str| {
        let mut own = entries.iter().filter(|(depth, _, _)| *depth == 1);
        let entry = own.find(|(_, key, _)| key.eq_ignore_ascii_case(name));
        entry.map(|(_, _, value)| value.as_str())
    };
    let name = get("name")?;
    let is_tool = name.starts_with("Proton ") || name.starts_with("Steam Linux Runtime");
    if is_tool || get("appid").is_some_and(|id| NOT_GAMES.contains(&id)) {
        return None;
    }
    let folder = below(&apps.join("common"), get("installdir")?)?;
    Game::new(name, Store::Steam, &folder, None)
}

/// Reads Steam's own format: names and texts in quotes, and groups in braces.
/// Gives how many groups each text is in.
fn entries(text: &str) -> Vec<(usize, String, String)> {
    let mut found = vec![];
    let mut depth = 0usize;
    let mut key: Option<String> = None;
    let mut letters = text.chars();
    while let Some(letter) = letters.next() {
        match letter {
            '{' => {
                depth += 1;
                key = None;
            }
            '}' => {
                depth = depth.saturating_sub(1);
                key = None;
            }
            '"' => {
                let mut word = String::new();
                while let Some(letter) = letters.next() {
                    match letter {
                        '"' => break,
                        '\\' => word.extend(letters.next()),
                        letter => word.push(letter),
                    }
                }
                match key.take() {
                    Some(key) => found.push((depth, key, word)),
                    None => key = Some(word),
                }
            }
            _ => {}
        }
    }
    found
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EpicGame {
    display_name: String,
    install_location: String,
    #[serde(default)]
    launch_executable: String,
    #[serde(default)]
    app_categories: Vec<String>,
    #[serde(default, rename = "bIsIncompleteInstall")]
    is_incomplete: bool,
}

fn epic_games(folder: &Path) -> Vec<Game> {
    let texts = files(folder, "item").into_iter().filter_map(|f| read(&f));
    texts
        .filter_map(|text| {
            let game: EpicGame = serde_json::from_str(&text).ok()?;
            // Not additions to games, nor Epic's own tools.
            if game.is_incomplete || !game.app_categories.iter().any(|c| c == "games") {
                return None;
            }
            let folder = PathBuf::from(game.install_location.replace('/', "\\"));
            let program = below(&folder, &game.launch_executable);
            Game::new(&game.display_name, Store::Epic, &folder, program)
        })
        .collect()
}

fn gog_games(root: Root, key: &str) -> Vec<Game> {
    let games = keys_in(root, key).into_iter().map(|id| {
        let key = format!(r"{key}\{id}");
        let get = |name: &str| text(root, &key, name);
        // Additions to a game are in its folder, and depend on it.
        if get("dependsOn").is_some() {
            return None;
        }
        let program = get("exe").map(PathBuf::from);
        let folder = PathBuf::from(get("path")?);
        Game::new(&get("gameName")?, Store::Gog, &folder, program)
    });
    games.flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(file: PathBuf, text: &str) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    #[test]
    fn steam_games_are_found_in_every_library() {
        let dir = tempfile::tempdir().unwrap();
        let (steam, other) = (dir.path().join("Steam"), dir.path().join("Second ü"));
        let quoted = |p: &Path| p.display().to_string().replace('\\', "\\\\");
        let list = format!(
            "\"libraryfolders\"\n{{\n\"0\"\n{{\n\"path\"\t\"{}\"\n\"apps\"\n{{\n\"1\"\t\"2\"\n}}\n}}\n\"1\"\n{{\n\"path\"\t\"{}\"\n}}\n\"2\"\n{{\n\"path\"\t\"\\\\\\\\server\\\\games\"\n}}\n}}",
            quoted(&steam),
            quoted(&other)
        );
        write(steam.join("steamapps").join("libraryfolders.vdf"), &list);
        let game = |library: &Path, id: &str, name: &str, folder: &str| {
            let apps = library.join("steamapps");
            let text = format!(
                "\"AppState\"\n{{\n\"appid\"\t\"{id}\"\n\"name\"\t\"{name}\"\n\"UserConfig\"\n{{\n\"name\"\t\"wrong\"\n}}\n\"installdir\"\t\"{folder}\"\n}}"
            );
            write(apps.join(format!("appmanifest_{id}.acf")), &text);
        };
        let make = |library: &Path, folder: &str| {
            let folder = library.join("steamapps").join("common").join(folder);
            write(folder.join("Bin").join("play.exe"), "");
        };
        game(&steam, "1", "The \\\"Best\\\" Game™", "Best");
        make(&steam, "Best");
        game(&other, "2", "Another", "Another");
        make(&other, "Another");
        // Shared parts, one that is gone, and one that leads elsewhere.
        game(&steam, "228980", "Shared", "Best");
        game(&steam, "3", "Gone", "Gone");
        game(&steam, "4", "Escape", "..\\\\..\\\\..");
        write(
            steam.join("steamapps").join("broken.acf"),
            "\"AppState { \"name",
        );

        let games = Games::new(steam_games(&steam));
        let names: Vec<_> = games.list().iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Another", "The \"Best\" Game™"]);
        let folder = &games.list()[1].folder;
        let inside = folder.join("BIN").join("Play.exe");
        assert_eq!(games.of(&inside).unwrap().name, names[1]);
        let beside = PathBuf::from(format!("{} 2", folder.display())).join("play.exe");
        assert_eq!(games.of(&beside), None);
        assert_eq!(
            main_program(folder),
            Some(folder.join("Bin").join("play.exe"))
        );
    }

    #[test]
    fn epic_games_are_found_without_their_additions() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Game");
        write(folder.join("Bin").join("game.exe"), "");
        let item = |name: &str, kind: &str, folder: &Path, program: &str, partly: bool| {
            let text = serde_json::json!({
                "DisplayName": name, "InstallLocation": folder, "LaunchExecutable": program,
                "AppCategories": [kind], "bIsIncompleteInstall": partly, "Other": 1,
            });
            write(dir.path().join(format!("{name}.item")), &text.to_string());
        };
        item("Game", "games", &folder, "Bin/game.exe", false);
        item("Extra", "addons", &folder, "", false);
        item("Partly", "games", &folder, "", true);
        item("Wide", "games", Path::new(r"C:\"), "", false);
        let programs = PathBuf::from(std::env::var_os("ProgramFiles").unwrap());
        item("Shared", "games", &programs, "", false);
        write(dir.path().join("broken.item"), "{");
        let games = epic_games(dir.path());
        assert_eq!(games.len(), 1);
        assert_eq!(
            (games[0].name.as_str(), games[0].store),
            ("Game", Store::Epic)
        );
        assert!(games[0].program.as_ref().unwrap().is_file());
    }

    #[test]
    fn helpers_are_not_the_game() {
        let of = |name: &str| certainty(Path::new(name));
        assert_eq!(of(r"C:\Game\UnityCrashHandler64.exe"), None);
        assert_eq!(of(r"C:\Game\GameLauncher.exe"), Some(Match::Close));
        assert_eq!(of(r"C:\Game\Game.exe"), Some(Match::Same));
    }

    /// Prints what there is on this PC, for checking by hand.
    #[test]
    #[ignore = "reads the game libraries of this PC"]
    fn games_of_this_pc_are_found() {
        let started = std::time::Instant::now();
        let games = Games::find();
        println!("{} games in {:?}", games.list().len(), started.elapsed());
        for game in games.list() {
            let started = std::time::Instant::now();
            let program = game.program.clone().or_else(|| main_program(&game.folder));
            let program = program.map(|p| p.strip_prefix(&game.folder).unwrap().to_owned());
            let name = game.store.name();
            println!(
                "{name:5} {}: {program:?} {:?}",
                game.name,
                started.elapsed()
            );
        }
    }
}
