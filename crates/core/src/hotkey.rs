//! Parsing of user-defined hotkeys such as `Ctrl+Alt+F9`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    key: Key,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    /// `A`-`Z` or `0`-`9`.
    Char(u8),
    /// `F1`-`F24`.
    Function(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HotkeyError {
    #[error("unknown key \"{0}\"; use A-Z, 0-9 or F1-F24")]
    UnknownKey(String),
    #[error("a hotkey needs exactly one key besides Ctrl, Alt, Shift and Win")]
    KeyCount,
    #[error("letters and digits need Ctrl, Alt or Win, or they would block normal typing")]
    NeedsModifier,
    #[error("F12 on its own is reserved by Windows")]
    Reserved,
}

impl Hotkey {
    /// The Windows virtual-key code.
    pub fn virtual_key(&self) -> u32 {
        match self.key {
            // Windows defines these codes as the ASCII values.
            Key::Char(c) => u32::from(c),
            Key::Function(n) => 0x70 + u32::from(n) - 1,
        }
    }
}

impl FromStr for Hotkey {
    type Err = HotkeyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (mut ctrl, mut alt, mut shift, mut win) = (false, false, false, false);
        let mut key = None;
        for part in s.split('+').map(str::trim) {
            match part.to_ascii_uppercase().as_str() {
                "CTRL" => ctrl = true,
                "ALT" => alt = true,
                "SHIFT" => shift = true,
                "WIN" => win = true,
                other => {
                    let parsed = parse_key(other)
                        .ok_or_else(|| HotkeyError::UnknownKey(part.chars().take(16).collect()))?;
                    if key.replace(parsed).is_some() {
                        return Err(HotkeyError::KeyCount);
                    }
                }
            }
        }
        let key = key.ok_or(HotkeyError::KeyCount)?;
        if matches!(key, Key::Char(_)) && !(ctrl || alt || win) {
            return Err(HotkeyError::NeedsModifier);
        }
        if key == Key::Function(12) && !(ctrl || alt || shift || win) {
            return Err(HotkeyError::Reserved);
        }
        Ok(Self {
            ctrl,
            alt,
            shift,
            win,
            key,
        })
    }
}

fn parse_key(s: &str) -> Option<Key> {
    if let [c] = s.as_bytes()
        && c.is_ascii_alphanumeric()
    {
        return Some(Key::Char(*c));
    }
    let n: u8 = s.strip_prefix('F')?.parse().ok()?;
    (1..=24).contains(&n).then_some(Key::Function(n))
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (on, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
            (self.win, "Win+"),
        ] {
            if on {
                f.write_str(name)?;
            }
        }
        match self.key {
            Key::Char(c) => write!(f, "{}", char::from(c)),
            Key::Function(n) => write!(f, "F{n}"),
        }
    }
}

impl TryFrom<String> for Hotkey {
    type Error = HotkeyError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<Hotkey> for String {
    fn from(h: Hotkey) -> Self {
        h.to_string()
    }
}

/// A single key or mouse button that is held while talking. Unlike a [`Hotkey`]
/// it goes on working in other programs, so any key will do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TalkKey(u16);

/// The usual two mouse buttons are left out, as they are always in use.
const TALK_KEYS: [(&str, u16); 8] = [
    ("Middle mouse button", 0x04),
    ("Mouse button 4", 0x05),
    ("Mouse button 5", 0x06),
    ("Shift", 0x10),
    ("Ctrl", 0x11),
    ("Alt", 0x12),
    ("Caps Lock", 0x14),
    ("Space", 0x20),
];

impl TalkKey {
    /// The Windows virtual-key code.
    pub fn virtual_key(self) -> u16 {
        self.0
    }
}

impl Default for TalkKey {
    fn default() -> Self {
        Self(0x05)
    }
}

impl FromStr for TalkKey {
    type Err = HotkeyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let named = TALK_KEYS
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(s));
        if let Some((_, code)) = named {
            return Ok(Self(*code));
        }
        match parse_key(&s.to_ascii_uppercase()) {
            Some(Key::Char(c)) => Ok(Self(c.into())),
            Some(Key::Function(n)) => Ok(Self(0x70 + u16::from(n) - 1)),
            None => Err(HotkeyError::UnknownKey(s.chars().take(16).collect())),
        }
    }
}

impl fmt::Display for TalkKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some((name, _)) = TALK_KEYS.iter().find(|(_, code)| *code == self.0) {
            return f.write_str(name);
        }
        match u8::try_from(self.0) {
            Ok(n @ 0x70..=0x87) => write!(f, "F{}", n - 0x70 + 1),
            Ok(c) => write!(f, "{}", char::from(c)),
            Err(_) => Err(fmt::Error),
        }
    }
}

impl TryFrom<String> for TalkKey {
    type Error = HotkeyError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<TalkKey> for String {
    fn from(key: TalkKey) -> Self {
        key.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn talk_keys_keep_their_names() {
        let named = TALK_KEYS.iter().map(|(name, _)| (*name).to_owned());
        let names = named.chain(["V", "7", "F1", "F24"].map(String::from));
        for name in names {
            assert_eq!(name.parse::<TalkKey>().unwrap().to_string(), name);
        }
        assert_eq!("v".parse::<TalkKey>().unwrap().virtual_key(), 0x56);
        assert_eq!("F24".parse::<TalkKey>().unwrap().virtual_key(), 0x87);
        for wrong in ["", "Ctrl+V", "F25", "Left mouse button", "é"] {
            assert!(wrong.parse::<TalkKey>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn parses_and_displays() {
        let h: Hotkey = "alt + ctrl+f9".parse().unwrap();
        assert_eq!(h.to_string(), "Ctrl+Alt+F9");
        assert_eq!(h.virtual_key(), 0x78);
        assert_eq!("Ctrl+s".parse::<Hotkey>().unwrap().virtual_key(), 0x53);
    }

    #[test]
    fn rejects_unusable_hotkeys() {
        use HotkeyError::*;
        for (s, e) in [
            ("S", NeedsModifier),
            ("Shift+S", NeedsModifier),
            ("Ctrl+Alt", KeyCount),
            ("Ctrl+A+B", KeyCount),
            ("F12", Reserved),
            ("Ctrl+F25", UnknownKey("F25".into())),
            ("Ctrl+", UnknownKey(String::new())),
            ("Ctrl+é", UnknownKey("é".into())),
        ] {
            assert_eq!(s.parse::<Hotkey>(), Err(e), "{s}");
        }
    }
}
