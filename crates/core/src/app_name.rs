//! Compares names of applications the way a person would.

/// Longer names say no more, and come from other programs.
pub const MAX_CHARS: usize = 60;
/// Shorter ones have to be whole words, as they are part of many others.
const SHORTEST_PART: usize = 4;
/// Shorter ones are too easily another name instead of a typing mistake.
const SHORTEST_TYPO: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Match {
    /// Such as "RuneLite" and "rune-lite launcher".
    Close,
    /// Apart from spaces, signs and capitals.
    Same,
}

/// Compares what the user has written with the name of an application.
pub fn compare(wanted: &str, name: &str) -> Option<Match> {
    let (wanted, name) = (Name::new(wanted), Name::new(name));
    if wanted.letters.is_empty() || name.letters.is_empty() {
        return None;
    }
    if wanted.letters == name.letters {
        return Some(Match::Same);
    }
    let is_most = name.letters.len() * 2 >= wanted.letters.len();
    let is_close = name.has(&wanted)
        || (is_most && wanted.has(&name))
        || is_typo(&wanted.letters, &name.letters);
    is_close.then_some(Match::Close)
}

struct Name {
    letters: Vec<char>,
    /// Where words begin. The end counts as well.
    words: Vec<usize>,
}

impl Name {
    fn new(text: &str) -> Self {
        let text = text.trim();
        let cut = text.len().saturating_sub(4);
        let text = match text.get(cut..) {
            Some(end) if end.eq_ignore_ascii_case(".exe") => &text[..cut],
            _ => text,
        };
        let (mut letters, mut words) = (vec![], vec![]);
        let mut last = ' ';
        for c in text.chars().take(MAX_CHARS) {
            if c.is_alphanumeric() {
                if !last.is_alphanumeric() || (last.is_lowercase() && c.is_uppercase()) {
                    words.push(letters.len());
                }
                letters.extend(c.to_lowercase());
            }
            last = c;
        }
        words.push(letters.len());
        Self { letters, words }
    }

    /// Whether the other name is in this one, from the beginning of a word.
    fn has(&self, part: &Self) -> bool {
        let length = part.letters.len();
        self.words.iter().any(|start| {
            self.letters[*start..].starts_with(&part.letters)
                && (length >= SHORTEST_PART || self.words.contains(&(start + length)))
        })
    }
}

/// One wrong, missing or extra letter, or two in long names.
fn is_typo(a: &[char], b: &[char]) -> bool {
    let shorter = a.len().min(b.len());
    if shorter < SHORTEST_TYPO {
        return false;
    }
    let allowed = if shorter >= 2 * SHORTEST_TYPO { 2 } else { 1 };
    if a.len().abs_diff(b.len()) > allowed {
        return false;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diagonal = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.iter().enumerate() {
            let change = diagonal + usize::from(x != y);
            diagonal = row[j + 1];
            row[j + 1] = change.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()] <= allowed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_only_have_to_be_close() {
        for (wanted, name) in [
            ("runelite", "RuneLite"),
            ("Rune Lite", "RuneLite.exe"),
            ("rune-lite", "RUNELITE"),
        ] {
            assert_eq!(compare(wanted, name), Some(Match::Same), "{wanted}, {name}");
        }
        for (wanted, name) in [
            ("runelite", "RuneLite Launcher"),
            ("RuneLite client", "RuneLite"),
            ("runelight", "RuneLite Beta"),
            ("runelitte", "RuneLite"),
            ("obs", "OBS Studio"),
            ("chrome", "Google Chrome"),
            ("minecraft", "Minecraft 1.21.4"),
            ("counter strike 2", "Counter-Strike"),
        ] {
            let is_expected = wanted != "runelight";
            let found = compare(wanted, name) == Some(Match::Close);
            assert_eq!(found, is_expected, "{wanted}, {name}");
        }
    }

    #[test]
    fn other_applications_are_left_alone() {
        for (wanted, name) in [
            ("steam", "Stream Deck"),
            ("steam", "Slipstream"),
            ("edge", "Knowledge Base"),
            ("obs", "Obsidian"),
            ("RuneLite", "Jagex Launcher"),
            ("Discord", "Disc Burner"),
            ("Microsoft Edge", "Microsoft Word"),
            ("", "RuneLite"),
            ("--", "RuneLite"),
            ("RuneLite", ""),
        ] {
            assert_eq!(compare(wanted, name), None, "{wanted}, {name}");
        }
    }
}
