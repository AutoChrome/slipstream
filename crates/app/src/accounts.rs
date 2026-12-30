//! Where clips can be sent to. Kept in a file of its own that only this user
//! on this PC can decrypt, as whoever has these keys can post.

use std::path::Path;

use serde::{Deserialize, Serialize};
use slipstream_core::output::replace_file;
use slipstream_publish::discord::{LIMITS_MB, Webhook};
use slipstream_publish::google::{Account, Service};
use slipstream_shell::{decrypt, encrypt};

pub const MOST_CHANNELS: usize = 50;

const LONGEST_NAME: usize = 40;

/// A Discord channel.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub name: String,
    /// May be empty. Discord does not tell either name, so the user does.
    #[serde(default)]
    pub server: String,
    address: String,
    /// The largest file, which depends on the server.
    #[serde(default)]
    pub limit_mb: u32,
    /// Whether the last clip was posted here.
    #[serde(default)]
    pub is_ticked: bool,
}

impl Channel {
    pub fn new(server: &str, name: &str, webhook: &Webhook, limit_mb: u32) -> Self {
        let tidy = |text: &str| text.trim().chars().take(LONGEST_NAME).collect();
        Self {
            name: tidy(name),
            server: tidy(server),
            address: webhook.address().into(),
            limit_mb,
            is_ticked: true,
        }
    }

    /// Tells channels apart. A secret, so never to be shown.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Such as "#clips on Raid team".
    pub fn full_name(&self) -> String {
        match self.server.as_str() {
            "" => self.name.clone(),
            server => format!("{} on {server}", self.name),
        }
    }

    pub fn webhook(&self) -> Option<Webhook> {
        Webhook::parse(&self.address)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Accounts {
    pub channels: Vec<Channel>,
    /// For channels stored by 0.2.0, which had one limit for all.
    discord_limit_mb: u32,
    pub youtube: Option<Account>,
    pub drive: Option<Account>,
}

impl Default for Accounts {
    fn default() -> Self {
        Self {
            channels: vec![],
            discord_limit_mb: LIMITS_MB[0],
            youtube: None,
            drive: None,
        }
    }
}

impl Accounts {
    pub fn google(&self, service: Service) -> Option<&Account> {
        match service {
            Service::YouTube => self.youtube.as_ref(),
            Service::Drive => self.drive.as_ref(),
        }
    }

    pub fn set_google(&mut self, service: Service, account: Option<Account>) {
        match service {
            Service::YouTube => self.youtube = account,
            Service::Drive => self.drive = account,
        }
    }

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
        let limit = accounts.discord_limit_mb;
        for (n, channel) in accounts.channels.iter_mut().enumerate() {
            if !LIMITS_MB.contains(&channel.limit_mb) {
                // It posted to the first one.
                (channel.limit_mb, channel.is_ticked) = (limit, n == 0);
            }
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
            channels: vec![Channel::new(" Raid team ", "#clips", &webhook, 50)],
            ..Accounts::default()
        };
        accounts.save(&path).unwrap();
        assert!(Accounts::load(&path) == accounts);
        assert_eq!(accounts.channels[0].full_name(), "#clips on Raid team");
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(10).any(|w| w == &token.as_bytes()[..10]));
        std::fs::write(&path, "damaged").unwrap();
        assert!(Accounts::load(&path) == Accounts::default());
    }

    #[test]
    fn channels_of_the_first_version_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts");
        let address = |n| format!("https://discord.com/api/webhooks/{n}/{}", "x".repeat(30));
        let old = serde_json::json!({
            "channels": [
                { "name": "one", "address": address(11111) },
                { "name": "two", "address": address(22222) },
            ],
            "discord_limit_mb": 100,
            "youtube": null,
        });
        std::fs::write(&path, encrypt(old.to_string().as_bytes()).unwrap()).unwrap();
        let channels = Accounts::load(&path).channels;
        let facts: Vec<_> = channels.iter().map(|c| (c.limit_mb, c.is_ticked)).collect();
        assert_eq!(facts, [(100, true), (100, false)]);
        assert_eq!(channels[1].full_name(), "two");
    }
}
