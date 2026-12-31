//! User configuration: loading, validation, and the RAM estimate.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::app_name;
use crate::hotkey::{Hotkey, TalkKey};
use crate::output;

pub const MIN_BUFFER_SECS: u32 = 15;
pub const MAX_BUFFER_SECS: u32 = 30 * 60;
/// In each list.
pub const MAX_APPS: usize = 50;
const MAX_CONFIG_BYTES: u64 = 64 * 1024;
const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub capture: Capture,
    pub video: Video,
    pub audio: Audio,
    pub buffer: Buffer,
    pub output: Output,
    pub hotkeys: Hotkeys,
    pub updates: Updates,
    /// Only written if changed, as older versions do not know it.
    #[serde(skip_serializing_if = "Power::is_default")]
    pub power: Power,
    /// As above.
    #[serde(skip_serializing_if = "Apps::is_default")]
    pub apps: Apps,
    /// Allows more detail in the log. Off by default for privacy.
    pub debug_logging: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Capture {
    /// Windows' name for the screen, such as `\\.\DISPLAY1`. `None`, or a screen
    /// that is not connected, means the first one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen: Option<String>,
    pub show_cursor: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Video {
    pub codec: Codec,
    pub resolution: Resolution,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    H264,
    Hevc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resolution {
    #[serde(rename = "native")]
    Native,
    #[serde(rename = "2160p")]
    P2160,
    #[serde(rename = "1440p")]
    P1440,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "720p")]
    P720,
    #[serde(rename = "custom")]
    Custom { width: u32, height: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Audio {
    pub system: bool,
    /// `None` follows the default device of Windows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_device: Option<AudioDevice>,
    /// Record only `chosen_apps`, whichever device they play on.
    #[serde(skip_serializing_if = "is_false")]
    pub only_chosen_apps: bool,
    /// Names, which only have to be close. See [`app_name::compare`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chosen_apps: Vec<String>,
    /// The application for calls. It is recorded on a track of its own, and
    /// left out of the system sound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_app: Option<String>,
    pub microphone: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub microphone_device: Option<AudioDevice>,
    /// Remove background noise from the microphone.
    #[serde(skip_serializing_if = "is_false")]
    pub microphone_clean_up: bool,
    /// Record the microphone only while this key is held.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push_to_talk: Option<TalkKey>,
    /// Per track.
    pub bitrate_kbps: u32,
}

fn is_false(value: &bool) -> bool {
    !value
}

fn is_true(value: &bool) -> bool {
    *value
}

/// Speakers, headphones or a microphone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioDevice {
    /// Given by Windows.
    pub id: String,
    /// What the user knows it by, also while it is not connected.
    pub name: String,
}

impl AudioDevice {
    /// Whether it can be stored.
    pub fn is_valid(&self) -> bool {
        let is_text = |t: &str| (1..=512).contains(&t.len()) && !t.chars().any(char::is_control);
        is_text(&self.id) && is_text(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Buffer {
    pub seconds: u32,
    /// Overrides the automatic RAM limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_ram_mib: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Output {
    /// `None` means `Slipstream` in the user's Videos folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<PathBuf>,
    pub name_prefix: String,
    /// Show a Windows notification when a clip is saved.
    pub notify: bool,
    /// Move clips to the Recycle Bin at this age, unless they are favourites.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tidy_after_days: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hotkeys {
    pub save_all: Hotkey,
    pub save_recent: Hotkey,
    pub save_recent_secs: u32,
    pub toggle_recording: Hotkey,
    /// Marks a moment without saving anything.
    pub bookmark: Hotkey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Updates {
    /// Ask GitHub once a day whether there is a new version. Nothing is
    /// installed without asking the user.
    pub automatic: bool,
}

/// Only matters on devices with a battery.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Power {
    /// Pause while the device runs on its battery.
    pub only_plugged_in: bool,
}

impl Power {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Which applications decide whether to record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Apps {
    pub mode: AppMode,
    /// Names, which only have to be close. See [`app_name::compare`].
    pub only: Vec<String>,
    pub except: Vec<String>,
    /// Every game of Steam, Epic and GOG counts as one of `only`, also those
    /// installed later, apart from `skipped_games`. Only written if changed,
    /// as above.
    #[serde(skip_serializing_if = "is_true")]
    pub add_games: bool,
    /// Together with `except`, only record games.
    #[serde(skip_serializing_if = "is_false")]
    pub games: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped_games: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppMode {
    #[default]
    Always,
    /// While one of `only` is open, and nothing but its window.
    Only,
    /// Unless one of `except` is open.
    Except,
}

impl Default for Apps {
    fn default() -> Self {
        Self {
            mode: AppMode::default(),
            only: vec![],
            except: vec![],
            add_games: true,
            games: false,
            skipped_games: vec![],
        }
    }
}

impl Apps {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Whether the window of one application is recorded instead of a screen.
    pub fn picks_window(&self) -> bool {
        match self.mode {
            AppMode::Always => false,
            AppMode::Only => true,
            AppMode::Except => self.games,
        }
    }

    /// Whether installed games are recorded without being ticked.
    pub fn follows_games(&self) -> bool {
        match self.mode {
            AppMode::Always => false,
            AppMode::Only => self.add_games,
            AppMode::Except => self.games,
        }
    }

    /// Whether it can be in a list.
    pub fn is_name(name: &str) -> bool {
        name.chars().count() <= app_name::MAX_CHARS
            && name.chars().any(char::is_alphanumeric)
            && !name.chars().any(char::is_control)
    }
}

impl Default for Updates {
    fn default() -> Self {
        Self { automatic: true }
    }
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            screen: None,
            show_cursor: true,
        }
    }
}

impl Default for Video {
    fn default() -> Self {
        Self {
            codec: Codec::H264,
            resolution: Resolution::P1080,
            fps: 60,
            bitrate_kbps: 20_000,
        }
    }
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            system: true,
            system_device: None,
            only_chosen_apps: false,
            chosen_apps: vec![],
            voice_app: None,
            microphone: true,
            microphone_device: None,
            microphone_clean_up: false,
            push_to_talk: None,
            bitrate_kbps: 160,
        }
    }
}

impl Default for Buffer {
    fn default() -> Self {
        Self {
            seconds: 60,
            max_ram_mib: None,
        }
    }
}

impl Default for Output {
    fn default() -> Self {
        Self {
            directory: None,
            name_prefix: "Slipstream".into(),
            notify: true,
            tidy_after_days: None,
        }
    }
}

impl Hotkeys {
    /// Settings from an older version do not have the newer shortcuts, whose
    /// usual keys may be in use for something else there.
    fn make_room(&mut self) {
        let older = [self.save_all, self.save_recent, self.toggle_recording];
        let others = (1..=8).rev().map(|n| format!("Ctrl+Alt+F{n}"));
        let mut others = others.filter_map(|k| k.parse().ok());
        while older.contains(&self.bookmark) {
            let Some(key) = others.next() else { return };
            self.bookmark = key;
        }
    }
}

impl Default for Hotkeys {
    fn default() -> Self {
        let key = |s: &str| s.parse().expect("built-in hotkeys are valid");
        Self {
            save_all: key("Ctrl+Alt+F9"),
            save_recent: key("Ctrl+Alt+F10"),
            save_recent_secs: 30,
            toggle_recording: key("Ctrl+Alt+F11"),
            bookmark: key("Ctrl+Alt+F8"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read or write the configuration: {0}")]
    Io(#[from] io::Error),
    #[error("the configuration file is larger than 64 KiB")]
    TooLarge,
    #[error("the configuration file is not valid: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("could not encode the configuration: {0}")]
    Encode(#[from] toml::ser::Error),
    #[error("{field} must be between {min} and {max}, but is {value}")]
    Range {
        field: &'static str,
        min: u32,
        max: u32,
        value: u32,
    },
    #[error("custom width and height must be even numbers")]
    OddResolution,
    #[error("each action needs its own hotkey, but {0} is used twice")]
    DuplicateHotkey(Hotkey),
    #[error("a list of apps is too long, or has a name that is not valid")]
    Apps,
    #[error("a sound device has an ID or a name that is not valid")]
    AudioDevice,
    #[error("the filename prefix contains characters that are not allowed")]
    NamePrefix,
    #[error(transparent)]
    OutputDir(#[from] output::PathError),
}

fn in_range(field: &'static str, value: u32, min: u32, max: u32) -> Result<(), ConfigError> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(ConfigError::Range {
            field,
            min,
            max,
            value,
        })
    }
}

impl Config {
    /// Loads and validates the file, or returns the defaults if there is none.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = match std::fs::metadata(path) {
            Ok(m) if m.len() > MAX_CONFIG_BYTES => return Err(ConfigError::TooLarge),
            Ok(_) => std::fs::read_to_string(path)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let mut config: Self = toml::from_str(&text)?;
        config.hotkeys.make_room();
        config.validate()?;
        Ok(config)
    }

    /// Validates first, so an invalid configuration can never reach the disk.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        output::replace_file(path, toml::to_string_pretty(self)?.as_bytes())?;
        Ok(())
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        in_range("video.fps", self.video.fps, 10, 240)?;
        in_range(
            "video.bitrate_kbps",
            self.video.bitrate_kbps,
            1_000,
            150_000,
        )?;
        if let Resolution::Custom { width, height } = self.video.resolution {
            in_range("video.resolution width", width, 320, 7680)?;
            in_range("video.resolution height", height, 240, 4320)?;
            if width % 2 != 0 || height % 2 != 0 {
                return Err(ConfigError::OddResolution);
            }
        }
        in_range("audio.bitrate_kbps", self.audio.bitrate_kbps, 96, 192)?;
        let chosen = [&self.audio.system_device, &self.audio.microphone_device];
        if !chosen.into_iter().flatten().all(AudioDevice::is_valid) {
            return Err(ConfigError::AudioDevice);
        }
        in_range(
            "buffer.seconds",
            self.buffer.seconds,
            MIN_BUFFER_SECS,
            MAX_BUFFER_SECS,
        )?;
        if let Some(mib) = self.buffer.max_ram_mib {
            in_range("buffer.max_ram_mib", mib, 64, 256 * 1024)?;
        }
        if let Some(days) = self.output.tidy_after_days {
            in_range("output.tidy_after_days", days, 1, 3650)?;
        }
        if let Some(dir) = &self.output.directory {
            output::validate_output_dir(dir)?;
        }
        if output::sanitise_stem(&self.output.name_prefix) != self.output.name_prefix {
            return Err(ConfigError::NamePrefix);
        }
        if !self.audio.voice_app.iter().all(|n| Apps::is_name(n)) {
            return Err(ConfigError::Apps);
        }
        let apps = &self.apps;
        for list in [
            &apps.only,
            &apps.except,
            &apps.skipped_games,
            &self.audio.chosen_apps,
        ] {
            if list.len() > MAX_APPS || !list.iter().all(|n| Apps::is_name(n)) {
                return Err(ConfigError::Apps);
            }
        }
        let h = &self.hotkeys;
        in_range(
            "hotkeys.save_recent_secs",
            h.save_recent_secs,
            5,
            MAX_BUFFER_SECS,
        )?;
        let keys = [h.save_all, h.save_recent, h.toggle_recording, h.bookmark];
        for (n, key) in keys.iter().enumerate() {
            if keys[..n].contains(key) {
                return Err(ConfigError::DuplicateHotkey(*key));
            }
        }
        Ok(())
    }

    /// Expected size of a full buffer. Includes one extra second, because
    /// eviction works in whole GOPs of about that length.
    pub fn estimated_buffer_bytes(&self) -> u64 {
        let audio = &self.audio;
        let tracks = [audio.system, audio.microphone, audio.voice_app.is_some()];
        let tracks = tracks.into_iter().filter(|t| *t).count() as u64;
        let kbps = u64::from(self.video.bitrate_kbps) + tracks * u64::from(self.audio.bitrate_kbps);
        kbps * 1000 / 8 * (u64::from(self.buffer.seconds) + 1)
    }

    /// Decides the RAM limit for a machine with `total_ram` bytes.
    pub fn ram_plan(&self, total_ram: u64) -> RamPlan {
        let needed = self.estimated_buffer_bytes();
        let limit = match self.buffer.max_ram_mib {
            Some(mib) => (u64::from(mib) * MIB).min(total_ram / 2),
            // Headroom because encoders overshoot their target bitrate.
            None => (needed + needed / 4).min(total_ram / 4),
        };
        RamPlan { needed, limit }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RamPlan {
    pub needed: u64,
    pub limit: u64,
}

impl RamPlan {
    /// If false, the buffer would silently be shorter than the user asked for,
    /// so the UI must say so.
    pub fn fits(&self) -> bool {
        self.needed <= self.limit
    }
}

impl Resolution {
    /// The size to encode for a given source. Keeps the aspect ratio, never
    /// upscales, and always gives the even dimensions that NV12 needs.
    pub fn output_size(self, source: (u32, u32)) -> (u32, u32) {
        let (sw, sh) = (source.0.max(2), source.1.max(2));
        let landscape_box = match self {
            Self::Native => (sw, sh),
            Self::P2160 => (3840, 2160),
            Self::P1440 => (2560, 1440),
            Self::P1080 => (1920, 1080),
            Self::P720 => (1280, 720),
            Self::Custom { width, height } => (width, height),
        };
        let is_preset = !matches!(self, Self::Native | Self::Custom { .. });
        let (bw, bh) = if is_preset && sh > sw {
            (landscape_box.1, landscape_box.0)
        } else {
            landscape_box
        };
        let even = |v: u64| u32::try_from(v & !1).unwrap_or(u32::MAX - 1).max(2);
        let (sw, sh, bw, bh) = (u64::from(sw), u64::from(sh), u64::from(bw), u64::from(bh));
        if sw <= bw && sh <= bh {
            (even(sw), even(sh))
        } else if sw * bh >= sh * bw {
            (even(bw), even(sh * bw / sw))
        } else {
            (even(sw * bh / sh), even(bh))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_shortcut_gives_way_to_older_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let text = "[hotkeys]\nsave_all = \"Ctrl+Alt+F8\"\ntoggle_recording = \"Ctrl+Alt+F7\"";
        std::fs::write(&path, text).unwrap();
        let keys = Config::load(&path).unwrap().hotkeys;
        assert_eq!(keys.save_all.to_string(), "Ctrl+Alt+F8");
        assert_eq!(keys.bookmark.to_string(), "Ctrl+Alt+F6");
    }
    use proptest::prelude::*;

    #[test]
    fn defaults_are_valid_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
        let mut c = Config::default();
        c.video.resolution = Resolution::Custom {
            width: 1600,
            height: 900,
        };
        c.output.directory = Some(r"D:\Clips".into());
        c.apps.mode = AppMode::Only;
        c.apps.only.push("RuneLite".into());
        c.apps.games = true;
        c.apps.add_games = false;
        c.apps.skipped_games.push("Terraria".into());
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), c);
    }

    #[test]
    fn sound_devices_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut c = Config::default();
        assert!(!toml::to_string_pretty(&c).unwrap().contains("device"));
        c.audio.only_chosen_apps = true;
        c.audio.chosen_apps = vec!["RuneLite".into()];
        c.audio.voice_app = Some("Discord".into());
        c.audio.microphone_device = Some(AudioDevice {
            id: "{0.0.1.00000000}.{6f}".into(),
            name: "Mikrofon \"Büro\" (2- USB)".into(),
        });
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), c);
    }

    #[test]
    fn partial_files_use_defaults_and_typos_are_errors() {
        let c: Config = toml::from_str("[video]\nfps = 90\nresolution = \"1440p\"").unwrap();
        assert_eq!(
            (c.video.fps, c.video.resolution, c.buffer.seconds),
            (90, Resolution::P1440, 60)
        );
        assert!(toml::from_str::<Config>("[video]\nfsp = 90").is_err());
        assert!(toml::from_str::<Config>("[hotkeys]\nsave_all = \"S\"").is_err());
    }

    #[test]
    fn invalid_values_are_rejected_and_never_saved() {
        let edits: [fn(&mut Config); 15] = [
            |c| c.video.fps = 0,
            |c| c.video.bitrate_kbps = u32::MAX,
            |c| {
                c.video.resolution = Resolution::Custom {
                    width: 1601,
                    height: 900,
                }
            },
            |c| c.buffer.seconds = MAX_BUFFER_SECS + 1,
            |c| c.buffer.seconds = 0,
            |c| c.output.directory = Some(r"C:\a\..\b".into()),
            |c| c.output.name_prefix = r"..\x".into(),
            |c| c.hotkeys.save_recent = c.hotkeys.save_all,
            |c| c.hotkeys.bookmark = c.hotkeys.save_all,
            |c| c.output.tidy_after_days = Some(0),
            |c| c.audio.bitrate_kbps = 1,
            |c| {
                c.audio.microphone_device = Some(AudioDevice {
                    id: "x\0".into(),
                    name: "Desk".into(),
                })
            },
            |c| c.apps.only = vec!["a\nb".into()],
            |c| c.apps.except = vec!["a".into(); MAX_APPS + 1],
            |c| c.apps.skipped_games = vec![String::new()],
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for (i, edit) in edits.iter().enumerate() {
            let mut c = Config::default();
            edit(&mut c);
            assert!(c.save(&path).is_err(), "edit {i}");
        }
        assert!(!path.exists());
    }

    #[test]
    fn ram_plan_matches_the_design_figures() {
        let gb = 1_000_000_000;
        let mut c = Config::default();
        assert_eq!(c.estimated_buffer_bytes() / 1_000_000, 154); // 1080p60, 60 s
        c.video.bitrate_kbps = 24_500; // 1440p60 HEVC
        c.buffer.seconds = 900;
        assert_eq!(c.estimated_buffer_bytes() / 10_000_000, 279); // 2.8 GB
        assert!(c.ram_plan(16 * gb).fits());
        c.buffer.seconds = 1800;
        assert!(!c.ram_plan(16 * gb).fits());
        c.buffer.max_ram_mib = Some(1024 * 1024);
        assert_eq!(c.ram_plan(16 * gb).limit, 8 * gb);
    }

    #[test]
    fn output_sizes() {
        use Resolution::*;
        assert_eq!(P1080.output_size((1920, 1200)), (1728, 1080));
        assert_eq!(P1080.output_size((2560, 1440)), (1920, 1080));
        assert_eq!(P1440.output_size((1920, 1080)), (1920, 1080));
        assert_eq!(P1080.output_size((1440, 2560)), (1080, 1920));
        assert_eq!(P1080.output_size((3440, 1440)), (1920, 802));
        assert_eq!(Native.output_size((1367, 769)), (1366, 768));
    }

    proptest! {
        #[test]
        fn output_size_is_even_and_never_larger(w in 2u32..8000, h in 2u32..8000) {
            for r in [Resolution::Native, Resolution::P2160, Resolution::P1080, Resolution::P720] {
                let (ow, oh) = r.output_size((w, h));
                prop_assert!(ow % 2 == 0 && oh % 2 == 0 && ow >= 2 && oh >= 2);
                prop_assert!(ow <= w && oh <= h);
            }
        }
    }
}
