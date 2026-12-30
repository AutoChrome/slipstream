//! Remembers which application was used when.

use std::collections::VecDeque;

use slipstream_core::Ticks;

#[derive(Default)]
pub struct AppLog(VecDeque<(Ticks, String)>);

impl AppLog {
    /// `app` is `None` if there is none worth naming, such as for the desktop
    /// or Slipstream itself. What is older than `oldest` is forgotten.
    pub fn note(&mut self, time: Ticks, app: Option<String>, oldest: Option<Ticks>) {
        self.0.extend(app.map(|app| (time, app)));
        if let Some(oldest) = oldest {
            self.0.retain(|(time, _)| *time >= oldest);
        }
    }

    /// The application used most between two times.
    pub fn main_app(&self, from: Ticks, to: Ticks) -> Option<String> {
        let mut counts: Vec<(&str, usize)> = vec![];
        for (_, app) in self.0.iter().filter(|(t, _)| (from..=to).contains(t)) {
            match counts.iter_mut().find(|(name, _)| name == app) {
                Some((_, count)) => *count += 1,
                None => counts.push((app, 1)),
            }
        }
        let most = counts.into_iter().max_by_key(|(_, count)| *count);
        most.map(|(name, _)| name.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_log_is_no_problem() {
        let at = Ticks::from_secs;
        let mut log = AppLog::default();
        // Slipstream itself is in front when recording starts. This once went
        // on for ever.
        log.note(at(5), None, Some(at(1)));
        log.note(at(6), Some("Game".into()), Some(at(1)));
        log.note(at(7), Some("Game".into()), Some(at(1)));
        log.note(at(8), Some("Browser".into()), None);
        assert_eq!(log.main_app(at(0), at(9)).as_deref(), Some("Game"));
        assert_eq!(log.main_app(at(8), at(9)).as_deref(), Some("Browser"));
        // Everything in it is too old, and nothing new is added.
        log.note(at(90), None, Some(at(60)));
        assert_eq!(log.main_app(at(0), at(99)), None);
    }
}
