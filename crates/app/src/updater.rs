//! Looks for new versions now and then, and installs one when asked.
//!
//! Its thread only wakes up once an hour, or when told to do something.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use slipstream_update::{Release, Version, check, download, swap};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const HOUR: Duration = Duration::from_secs(60 * 60);
/// Leaves the program, and the PC, alone while they start.
const FIRST_WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq)]
pub enum UpdateState {
    /// Nothing is known yet.
    Unknown,
    Checking,
    UpToDate,
    Available(Release),
    /// How much of it has arrived, from 0 to 1.
    Downloading(Release, f32),
    /// The program was replaced, and has to be started again.
    Installed,
    /// Why it did not work. The release is there if installing it failed.
    Failed(String, Option<Release>),
}

impl UpdateState {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading(..) | Self::Installed
        )
    }

    /// A release that can be installed.
    pub fn release(&self) -> Option<&Release> {
        match self {
            Self::Available(release) | Self::Failed(_, Some(release)) => Some(release),
            _ => None,
        }
    }
}

/// What the updater needs from the rest of the program.
pub trait Host: Send + 'static {
    fn wants_checks(&self) -> bool;
    /// Something that a restart would interrupt.
    fn is_busy(&self) -> bool;
    fn changed(&self);
    /// Found by itself, so the user does not know yet.
    fn found(&self, version: Version);
    fn restart(&self);
}

enum Command {
    Check,
    Install,
}

pub struct Updater {
    state: Arc<Mutex<UpdateState>>,
    commands: Sender<Command>,
}

impl Updater {
    /// `stamp` is a file whose age tells when the last check was.
    pub fn start(stamp: PathBuf, host: impl Host) -> std::io::Result<Self> {
        let state = Arc::new(Mutex::new(UpdateState::Unknown));
        let (commands, received) = channel();
        let worker = Worker {
            state: state.clone(),
            stamp,
            host,
        };
        // Not waited for when quitting, as it may be waiting for the network.
        std::thread::Builder::new()
            .name("updates".into())
            .spawn(move || worker.run(&received))?;
        Ok(Self { state, commands })
    }

    pub fn state(&self) -> UpdateState {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn check(&self) {
        let _ = self.commands.send(Command::Check);
    }

    pub fn install(&self) {
        let _ = self.commands.send(Command::Install);
    }

    #[cfg(test)]
    pub fn pretend(&self, state: UpdateState) {
        *self.state.lock().unwrap() = state;
    }
}

struct Worker<H> {
    state: Arc<Mutex<UpdateState>>,
    stamp: PathBuf,
    host: H,
}

impl<H: Host> Worker<H> {
    fn run(&self, commands: &Receiver<Command>) {
        let mut wait = FIRST_WAIT;
        loop {
            match commands.recv_timeout(wait) {
                Ok(Command::Check) => self.check(false),
                Ok(Command::Install) => self.install(),
                Err(RecvTimeoutError::Timeout) => {
                    if self.host.wants_checks() && is_due(&self.stamp) {
                        self.check(true);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
            wait = HOUR;
        }
    }

    fn state(&self) -> UpdateState {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set(&self, state: UpdateState) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
        self.host.changed();
    }

    fn check(&self, is_automatic: bool) {
        let before = self.state();
        self.set(UpdateState::Checking);
        match check(Version::current()) {
            Ok(found) => {
                // If this fails, the next check is only sooner.
                let _ = mark(&self.stamp);
                let is_new = found.as_ref() != before.release();
                let version = found.as_ref().map(|r| r.version);
                self.set(found.map_or(UpdateState::UpToDate, UpdateState::Available));
                if let Some(version) = version.filter(|_| is_automatic && is_new) {
                    self.host.found(version);
                }
            }
            // Being offline is normal. It is tried again in an hour.
            Err(_) if is_automatic => self.set(before),
            Err(e) => self.set(UpdateState::Failed(e.to_string(), None)),
        }
    }

    fn install(&self) {
        let Some(release) = self.state().release().cloned() else {
            return;
        };
        match self.replace_program(&release) {
            Ok(()) => {
                self.set(UpdateState::Installed);
                self.host.restart();
            }
            Err(reason) => self.set(UpdateState::Failed(reason, Some(release))),
        }
    }

    fn replace_program(&self, release: &Release) -> Result<(), String> {
        let refuse_if_busy = || match self.host.is_busy() {
            true => Err("finish your recording or export first".to_owned()),
            false => Ok(()),
        };
        refuse_if_busy()?;
        self.set(UpdateState::Downloading(release.clone(), 0.0));
        let mut shown = 0;
        let program = download(release, |bytes| {
            let percent = bytes * 100 / release.size.max(1);
            if percent != shown {
                shown = percent;
                let part = percent as f32 / 100.0;
                self.set(UpdateState::Downloading(release.clone(), part));
            }
        })
        .map_err(|e| e.to_string())?;
        // One may have been started during the download.
        refuse_if_busy()?;
        std::env::current_exe()
            .and_then(|path| swap(&path, &program))
            .map_err(|e| format!("the program could not be replaced: {e}"))
    }
}

/// Remembers that there was a check just now.
fn mark(stamp: &Path) -> std::io::Result<()> {
    // Windows leaves the time as it was if nothing is written.
    std::fs::write(stamp, "checked")
}

/// Whether the last check was a day ago. Also if the clock was turned back.
fn is_due(stamp: &Path) -> bool {
    std::fs::metadata(stamp)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_none_or(|age| age >= DAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_are_a_day_apart() {
        let dir = tempfile::tempdir().unwrap();
        let stamp = dir.path().join("stamp");
        assert!(is_due(&stamp));
        let file = std::fs::File::create(&stamp).unwrap();
        assert!(!is_due(&stamp));
        let now = SystemTime::now();
        file.set_modified(now - DAY + HOUR).unwrap();
        assert!(!is_due(&stamp));
        file.set_modified(now - DAY - HOUR).unwrap();
        assert!(is_due(&stamp));
        file.set_modified(now + DAY).unwrap();
        assert!(is_due(&stamp));
        for _ in 0..2 {
            file.set_modified(now - DAY - HOUR).unwrap();
            mark(&stamp).unwrap();
            assert!(!is_due(&stamp));
        }
    }
}
