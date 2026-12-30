//! Applications that have been seen, so that they can be chosen while closed.
//! The list stays on this computer, and holds only names and places of files.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use slipstream_capture::OpenApp;
use slipstream_core::config::Apps;
use slipstream_core::output::replace_file;
use slipstream_project::is_local;

const MOST: usize = 200;
const MOST_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownApp {
    pub name: String,
    /// Where its icon is.
    pub program: PathBuf,
}

pub struct KnownApps {
    file: PathBuf,
    apps: Vec<KnownApp>,
}

impl KnownApps {
    /// A list that cannot be read is started again, as it fills by itself.
    pub fn load(file: PathBuf) -> Self {
        let is_small = std::fs::metadata(&file).is_ok_and(|m| m.len() <= MOST_BYTES);
        let data = is_small.then(|| std::fs::read(&file).ok()).flatten();
        let mut apps: Vec<KnownApp> = data
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default();
        apps.retain(|a| Apps::is_name(&a.name) && is_local(&a.program));
        apps.truncate(MOST);
        Self { file, apps }
    }

    pub fn list(&self) -> &[KnownApp] {
        &self.apps
    }

    /// Remembers those that are new. Writes to the disk only then.
    pub fn note(&mut self, open: &[OpenApp]) {
        let mut has_changed = false;
        for app in open {
            // Without a name of its own, it was named after its window, and
            // what is in titles is nobody's business.
            if app.file.is_none() || !Apps::is_name(&app.name) || !is_local(&app.program) {
                continue;
            }
            let has_room = self.apps.len() < MOST;
            match self.apps.iter_mut().find(|a| a.name == app.name) {
                // Some move with every update.
                Some(known) if known.program != app.program && !known.program.exists() => {
                    known.program.clone_from(&app.program);
                }
                None if has_room => self.apps.push(KnownApp {
                    name: app.name.clone(),
                    program: app.program.clone(),
                }),
                _ => continue,
            }
            has_changed = true;
        }
        if has_changed {
            self.save();
        }
    }

    pub fn forget(&mut self, name: &str) {
        self.apps.retain(|a| a.name != name);
        self.save();
    }

    fn save(&self) {
        // If that fails, they are found again when next open.
        if let Ok(data) = serde_json::to_vec_pretty(&self.apps) {
            let _ = replace_file(Path::new(&self.file), &data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slipstream_capture::WindowId;

    fn open(name: &str, file: Option<&str>, program: &str) -> OpenApp {
        OpenApp {
            window: WindowId(1),
            name: name.into(),
            file: file.map(Into::into),
            program: program.into(),
            area: 1,
            is_minimised: false,
        }
    }

    #[test]
    fn apps_are_remembered_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("apps.json");
        let mut known = KnownApps::load(file.clone());
        let game = open("Game", Some("game"), r"C:\Old\game.exe");
        known.note(&[game.clone(), game.clone()]);
        known.note(&[open("Private title", None, r"C:\Java\javaw.exe")]);
        known.note(&[open("Far", Some("far"), r"\\server\share\far.exe")]);
        assert_eq!(known.list().len(), 1);
        // It has moved, and the old place is gone.
        known.note(&[open("Game", Some("game"), r"C:\New\game.exe")]);
        let read = KnownApps::load(file.clone());
        assert_eq!(read.list(), known.list());
        assert_eq!(read.list()[0].program, Path::new(r"C:\New\game.exe"));
        known.forget("Game");
        assert!(KnownApps::load(file.clone()).list().is_empty());
        std::fs::write(&file, "broken").unwrap();
        assert!(KnownApps::load(file).list().is_empty());
    }
}
