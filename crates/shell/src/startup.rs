//! Starting with Windows. Windows itself keeps this setting, and also shows it
//! in Task Manager, so it is not stored a second time.

use std::path::{Path, PathBuf};

use windows::core::Result;

use crate::registry::{self, Root};

const NAME: &str = "Slipstream";

/// Where Windows keeps what to start when this user signs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Startup {
    run: String,
    /// What was turned off in Task Manager or in Windows' settings.
    approved: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupState {
    Off,
    On,
    /// It would start, but the user has turned it off in Windows.
    Blocked,
}

impl Startup {
    pub fn of_this_user() -> Self {
        let within = r"Software\Microsoft\Windows\CurrentVersion";
        Self {
            run: format!(r"{within}\Run"),
            approved: format!(r"{within}\Explorer\StartupApproved\Run"),
        }
    }

    /// Elsewhere, so that tests do not change what this PC starts. `key` can be
    /// removed with [`crate::unregister`].
    pub fn within(key: &str) -> Self {
        Self {
            run: format!(r"{key}\Run"),
            approved: format!(r"{key}\Approved"),
        }
    }

    /// Whether Windows starts this very copy.
    pub fn state(&self, program: &Path) -> StartupState {
        let command = registry::text(Root::User, &self.run, NAME);
        let wanted = command_of(program);
        if !command.is_some_and(|c| c.to_lowercase() == wanted.to_lowercase()) {
            return StartupState::Off;
        }
        // The first byte is odd if it is turned off.
        let approval = registry::bytes(Root::User, &self.approved, NAME);
        match approval.and_then(|b| b.first().copied()) {
            Some(first) if first % 2 == 1 => StartupState::Blocked,
            _ => StartupState::On,
        }
    }

    /// Starts this copy from now on, in the tray, instead of any other.
    pub fn turn_on(&self, program: &Path) -> Result<()> {
        registry::set_text(&self.run, NAME, &command_of(program))?;
        registry::delete_value(&self.approved, NAME)
    }

    /// Leaves the entry of another copy alone.
    pub fn turn_off(&self, program: &Path) -> Result<()> {
        if self.state(program) == StartupState::Off {
            return Ok(());
        }
        registry::delete_value(&self.run, NAME)?;
        registry::delete_value(&self.approved, NAME)
    }
}

fn command_of(program: &Path) -> String {
    let program: PathBuf = program.components().collect();
    format!("\"{}\" --hidden", program.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_starts_one_copy_unless_told_otherwise() {
        let key = format!(r"Software\Slipstream test startup {}", std::process::id());
        let startup = Startup::within(&key);
        let ours = Path::new(r"C:\Some folder\ü\slipstream.exe");
        let other = Path::new(r"D:\slipstream.exe");
        assert_eq!(startup.state(ours), StartupState::Off);
        startup.turn_off(ours).unwrap();
        startup.turn_on(ours).unwrap();
        assert_eq!(startup.state(ours), StartupState::On);
        let command = registry::text(Root::User, &startup.run, NAME);
        let wanted = "\"C:\\Some folder\\ü\\slipstream.exe\" --hidden";
        assert_eq!(command.as_deref(), Some(wanted));

        // As Task Manager does it.
        let block = |first| registry::set(&startup.approved, NAME, 3, &[first, 0, 0, 0]).ok();
        block(3).unwrap();
        assert_eq!(startup.state(ours), StartupState::Blocked);
        block(2).unwrap();
        assert_eq!(startup.state(ours), StartupState::On);
        block(3).unwrap();
        startup.turn_on(ours).unwrap();
        assert_eq!(startup.state(ours), StartupState::On);

        startup.turn_off(other).unwrap();
        assert_eq!(startup.state(ours), StartupState::On);
        startup.turn_on(other).unwrap();
        assert_eq!(startup.state(ours), StartupState::Off);
        startup.turn_off(other).unwrap();
        assert_eq!(startup.state(other), StartupState::Off);
        assert_eq!(registry::keys_in(Root::User, &key).len(), 2);
        registry::delete_key(&key).unwrap();
        assert!(registry::keys_in(Root::User, &key).is_empty());
    }
}
