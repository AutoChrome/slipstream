//! Turns speech into words on this PC, with whisper.cpp. Nothing that is said
//! leaves the computer. Only the model comes from the internet, once, when the
//! user asks for it.

mod ffi;
mod model;
mod sound;

use std::ffi::CString;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

use slipstream_core::Ticks;

pub use model::Model;
pub use sound::Thinner;

/// What [`Thinner`] makes, in samples per second.
pub const RATE: u32 = 16_000;
/// Fits on one line of a video.
const LETTERS: i32 = 42;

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

/// Finds what is said in sound of [`RATE`]. This takes a while, and half of the
/// processor. `model` comes from [`Model::load`].
pub fn captions(
    model: &[u8],
    sound: &[f32],
    language: &str,
    watch: &Watch,
) -> Result<Vec<Caption>, SpeechError> {
    let language = CString::new(language).map_err(|_| SpeechError::Failed)?;
    let mut speech = ffi::Speech::open(model).ok_or(SpeechError::Unable)?;
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2);
    let threads = threads.clamp(1, 8) as i32;
    let found = speech.run(
        sound,
        &language,
        threads,
        LETTERS,
        &watch.percent,
        &watch.stop,
    );
    if watch.is_stopped() {
        return Err(SpeechError::Cancelled);
    }
    Ok(tidy(found.ok_or(SpeechError::Failed)?, sound))
}

/// Leaves out what nobody said, and puts the rest one after the other.
fn tidy(pieces: Vec<ffi::Piece>, sound: &[f32]) -> Vec<Caption> {
    let mut captions: Vec<Caption> = vec![];
    for piece in pieces {
        let words = without_notes(&piece.words);
        // The model makes something up where there is only silence.
        if words.is_empty() || piece.silence > 0.8 || is_quiet(sound, piece.from, piece.to) {
            continue;
        }
        let time = |hundredths: i64| Ticks::from_millis(hundredths.max(0) * 10);
        let from = captions.last().map_or(Ticks::ZERO, |c| c.to);
        let from = time(piece.from).max(from);
        let to = time(piece.to);
        if to > from {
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

fn is_quiet(sound: &[f32], from: i64, to: i64) -> bool {
    let place = |t: i64| (t.max(0) as usize * RATE as usize / 100).min(sound.len());
    let part = &sound[place(from)..place(to).max(place(from))];
    // The loudest tenth of a second counts.
    let loudness = |part: &[f32]| part.iter().map(|s| s * s).sum::<f32>() / part.len() as f32;
    let loudest = part.chunks(RATE as usize / 10).map(loudness);
    loudest.fold(0.0, f32::max).sqrt() < 0.002
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::Piece;

    #[test]
    fn only_what_was_said_is_kept() {
        let mut sound = vec![0.1; 3 * RATE as usize];
        sound.extend(vec![0.0; 3 * RATE as usize]);
        let piece = |words: &str, from, to, silence| Piece {
            words: words.into(),
            from,
            to,
            silence,
        };
        let pieces = vec![
            piece(" Nice (laughs) one!", 0, 100, 0.1),
            piece("[Music]", 100, 120, 0.1),
            piece(" ...", 120, 130, 0.1),
            piece(" Overlaps", 90, 200, 0.1),
            piece(" Noise", 200, 250, 0.95),
            piece(" Thanks for watching", 400, 500, 0.1),
            piece(" After the end", 900, 950, 0.1),
        ];
        let found = tidy(pieces, &sound);
        let found: Vec<_> = found
            .iter()
            .map(|c| (c.words.as_str(), c.from, c.to))
            .collect();
        let ms = Ticks::from_millis;
        assert_eq!(
            found,
            [
                ("Nice one!", ms(0), ms(1_000)),
                ("Overlaps", ms(1_000), ms(2_000)),
            ]
        );
    }

    #[test]
    fn what_is_no_model_is_refused() {
        let watch = Watch::default();
        for model in [&b""[..], b"something else entirely, but long enough"] {
            let found = captions(model, &[0.0; 16_000], "en", &watch);
            assert!(matches!(found, Err(SpeechError::Unable)));
        }
    }
}
