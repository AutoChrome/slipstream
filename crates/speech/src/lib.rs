//! Turns speech into words on this PC, with whisper.cpp. Nothing that is said
//! leaves the computer. Only the model comes from the internet, once, when the
//! user asks for it.

mod ffi;
mod model;
mod sound;
mod voice;

use std::ffi::CString;
use std::ops::Range;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

use slipstream_core::Ticks;
use voice::Speech;

pub use model::Model;
pub use voice::Sound;

/// What the model wants, in samples per second.
const RATE: u32 = 16_000;
/// Fits on one line of a video.
const LETTERS: usize = 42;
/// A longer one starts a new caption, in hundredths of a second.
const PAUSE: usize = 60;

#[derive(Debug, thiserror::Error)]
pub enum SpeechError {
    #[error("the speech model could not be downloaded: {0}")]
    Network(#[from] slipstream_net::NetError),
    #[error("the speech model could not be stored or read: {0}")]
    File(#[from] std::io::Error),
    #[error("the speech model is damaged. Download it again")]
    Damaged,
    #[error("captions need a processor with AVX2, and enough free memory")]
    Unable,
    #[error("the speech could not be recognised")]
    Failed,
    #[error("cancelled")]
    Cancelled,
}

/// Languages that can be chosen, with their code. The model knows more, which
/// it can find out by itself.
pub const LANGUAGES: [(&str, &str); 16] = [
    ("auto", "Detect automatically"),
    ("en", "English"),
    ("ar", "Arabic"),
    ("zh", "Chinese"),
    ("nl", "Dutch"),
    ("fr", "French"),
    ("de", "German"),
    ("hi", "Hindi"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("ru", "Russian"),
    ("es", "Spanish"),
    ("tr", "Turkish"),
];

/// A line of words, and when it is said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caption {
    pub words: String,
    pub from: Ticks,
    pub to: Ticks,
}

/// Shared with whoever waits for the result.
#[derive(Debug, Default)]
pub struct Watch {
    percent: AtomicI32,
    stop: AtomicI32,
}

impl Watch {
    /// From 0 to 1.
    pub fn done(&self) -> f32 {
        (self.percent.load(Relaxed) as f32 / 100.0).clamp(0.0, 1.0)
    }

    pub fn stop(&self) {
        self.stop.store(1, Relaxed);
    }

    pub fn is_stopped(&self) -> bool {
        self.stop.load(Relaxed) != 0
    }
}

/// Finds what is said. This takes a while, and half of the processor. `model`
/// comes from [`Model::load`].
pub fn captions(
    (model, kind): (&[u8], Model),
    sound: &Sound,
    language: &str,
    watch: &Watch,
) -> Result<Vec<Caption>, SpeechError> {
    let speech = sound.speech();
    if speech.samples.is_empty() {
        return Ok(vec![]);
    }
    let language = CString::new(language).map_err(|_| SpeechError::Failed)?;
    let mut engine =
        ffi::Speech::open(model, kind == Model::Accurate).ok_or(SpeechError::Unable)?;
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2);
    let threads = threads.clamp(1, 8) as i32;
    // It wants at least a second.
    let mut samples = speech.samples.clone();
    samples.resize(samples.len().max(RATE as usize * 11 / 10), 0.0);
    let found = engine.run(&samples, &language, threads, &watch.percent, &watch.stop);
    if watch.is_stopped() {
        return Err(SpeechError::Cancelled);
    }
    Ok(lines(&found.ok_or(SpeechError::Failed)?, &speech))
}

/// Puts words together that are said together.
fn lines(words: &[ffi::Piece], speech: &Speech) -> Vec<Caption> {
    let mut lines: Vec<(usize, String, Range<usize>)> = vec![];
    let mut words = words.iter().filter(|w| w.silence < 0.8).peekable();
    while let Some(word) = words.next() {
        let text = word.words.trim();
        let Some((part, time)) = speech.place(word.from, word.to, words.peek().map(|w| w.from))
        else {
            continue;
        };
        if let Some((last_part, line, last)) = lines.last_mut() {
            let length = line.chars().count() + 1 + text.chars().count();
            let ends = line.ends_with(['.', '?', '!', '…']) && line.chars().count() > 12;
            let pause = time.start.saturating_sub(last.end);
            if part == *last_part && length <= LETTERS && !ends && pause < PAUSE {
                // Some languages do not have spaces.
                if word.words.starts_with(' ') {
                    line.push(' ');
                }
                line.push_str(text);
                last.end = time.end.max(last.end);
                continue;
            }
        }
        let limit = lines.last().map_or(0, |(_, _, last)| last.end);
        let start = speech.start_of_voice(time.start, limit);
        lines.push((part, text.to_owned(), start..time.end));
    }
    let mut captions: Vec<Caption> = vec![];
    for (_, line, spoken) in lines {
        let words = without_notes(&line);
        let from = captions.last().map_or(Ticks::ZERO, |c| c.to);
        let from = voice::time(spoken.start).max(from);
        let to = voice::time(spoken.end);
        if !words.is_empty() && to > from {
            captions.push(Caption { words, from, to });
        }
    }
    captions
}

/// Drops descriptions of sounds, such as "[Music]" or "(laughs)".
fn without_notes(words: &str) -> String {
    let mut kept = String::new();
    let mut depth = 0u32;
    for c in words.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = depth.saturating_sub(1),
            '♪' | '♫' => {}
            c if depth == 0 => kept.push(c),
            _ => {}
        }
    }
    let kept = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let has_words = kept.chars().any(char::is_alphanumeric);
    if has_words { kept } else { String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::Piece;

    #[test]
    fn words_become_lines_with_their_own_times() {
        // Somebody speaks from 1 to 4 s, and from 6 to 8 s.
        let speech = Speech::of(&[100..400, 600..800], 1_000);
        let word = |words: &str, from, to| Piece {
            words: words.into(),
            from,
            to,
            silence: 0.1,
        };
        // Counted in speech alone, with a quarter of a second around each part.
        let words = [
            word(" Watch", 25, 25),
            word(" out,", 60, 70),
            word(" the", 100, 100),
            word(" dragon", 120, 150),
            word(" [Music]", 200, 210),
            word(" Behind", 380, 380),
            word(" you!", 420, 420),
            word(" Made up", 2_000, 2_100),
        ];
        let found = lines(&words, &speech);
        let found: Vec<_> = found
            .iter()
            .map(|c| (c.words.as_str(), c.from, c.to))
            .collect();
        let ms = |t: i64| Ticks::from_millis(t * 10);
        assert_eq!(
            found,
            [
                ("Watch out, the dragon", ms(100), ms(400)),
                ("Behind you!", ms(600), ms(800)),
            ]
        );
        let long: Vec<_> = (0..30)
            .map(|n| word(" word", n * 10, n * 10 + 10))
            .collect();
        let found = lines(&long, &speech);
        assert!(found.iter().all(|c| c.words.chars().count() <= LETTERS));
        assert_eq!(found.len(), 4);
    }

    #[test]
    fn descriptions_of_sounds_are_dropped() {
        assert_eq!(without_notes(" Nice (laughs) one!"), "Nice one!");
        assert_eq!(without_notes("[Music]"), "");
        assert_eq!(without_notes(" ..."), "");
    }

    #[test]
    fn what_is_no_model_is_refused() {
        for model in [&b""[..], b"something else entirely, but long enough"] {
            assert!(ffi::Speech::open(model, true).is_none());
        }
    }
}
