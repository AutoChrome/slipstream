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

#[cfg(test)]
mod tests {
    use super::*;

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
