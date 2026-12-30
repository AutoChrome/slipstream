//! Where clips can be sent to. Kept in a file of its own that only this user
//! on this PC can decrypt, as whoever has these keys can post.

use std::path::Path;

use serde::{Deserialize, Serialize};
use slipstream_core::output::replace_file;
use slipstream_publish::discord::{LIMITS_MB, Webhook};
use slipstream_publish::youtube::Account;
use slipstream_shell::{decrypt, encrypt};

const MOST_CHANNELS: usize = 50;

/// A Discord channel.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub name: String,
    address: String,
}

impl Channel {
    pub fn new(name: &str, webhook: &Webhook) -> Self {
        Self {
            name: name.trim().chars().take(40).collect(),
            address: webhook.address().into(),
        }
    }

    pub fn webhook(&self) -> Option<Webhook> {
        Webhook::parse(&self.address)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Accounts {
    /// The one used last comes first.
    pub channels: Vec<Channel>,
    pub discord_limit_mb: u32,
    pub youtube: Option<Account>,
}

impl Default for Accounts {
    fn default() -> Self {
        Self {
            channels: vec![],
            discord_limit_mb: LIMITS_MB[0],
            youtube: None,
        }
    }
}

impl Accounts {
    /// Empty if there is no file, or if it belongs to another user or PC.
    pub fn load(path: &Path) -> Self {
        let read = || {
            let data = decrypt(&std::fs::read(path).ok()?).ok()?;
            serde_json::from_slice::<Self>(&data).ok()
        };
        let mut accounts = read().unwrap_or_default();
        accounts.channels.retain(|c| c.webhook().is_some());
        accounts.channels.truncate(MOST_CHANNELS);
        if !LIMITS_MB.contains(&accounts.discord_limit_mb) {
            accounts.discord_limit_mb = LIMITS_MB[0];
        }
        accounts
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let data = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let data = encrypt(&data).map_err(|e| e.message())?;
        replace_file(path, &data).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_are_kept_but_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts");
        assert!(Accounts::load(&path).channels.is_empty());
        let token = "abcdefghijklmnopqrstuvwxyz";
        let address = format!("https://discord.com/api/webhooks/1234567/{token}");
        let webhook = Webhook::parse(&address).unwrap();
        let accounts = Accounts {
            channels: vec![Channel::new("clips", &webhook)],
            discord_limit_mb: 50,
            youtube: None,
        };
        accounts.save(&path).unwrap();
        assert!(Accounts::load(&path) == accounts);
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(10).any(|w| w == &token.as_bytes()[..10]));
        std::fs::write(&path, "damaged").unwrap();
        assert!(Accounts::load(&path) == Accounts::default());
    }
}
