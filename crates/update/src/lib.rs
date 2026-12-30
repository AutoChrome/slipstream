//! Finds, checks and installs new versions of Slipstream.
//!
//! It downloads two files from the project's releases on GitHub, and sends
//! nothing about the user or the PC. A release is only trusted if it is signed with the key that belongs to
//! [`PUBLIC_KEY`], so whoever controls the server or the connection cannot
//! make Slipstream run something else.

mod install;
mod release;

pub use install::{go_back, start, swap};
pub use release::{PUBLIC_KEY, Release, Version, sign};

use std::time::SystemTime;

use slipstream_net::{NetError, fetch};

/// Larger than any release will be.
const MAX_PROGRAM_BYTES: u64 = 200 << 20;
const MAX_MANIFEST_BYTES: u64 = 64 << 10;

const RELEASES: &str = "https://github.com/AutoChrome/slipstream/releases";
/// Names of the files in a release.
pub const MANIFEST: &str = "update.txt";
pub const PROGRAM: &str = "slipstream.exe";
pub const SETUP: &str = "slipstream-setup.exe";

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("GitHub could not be reached")]
    Network(#[source] NetError),
    #[error("GitHub answered with error {0}")]
    Status(u32),
    #[error("the download took too long")]
    TooSlow,
    #[error("the download is larger than it should be")]
    TooLarge,
    #[error("the release is not signed by Slipstream's author")]
    Signature,
    #[error("the release description is not valid")]
    Manifest,
    #[error("the download is damaged")]
    Damaged,
}

impl From<NetError> for UpdateError {
    fn from(e: NetError) -> Self {
        match e {
            NetError::Status(status) => Self::Status(status),
            NetError::TooSlow => Self::TooSlow,
            NetError::TooLarge => Self::TooLarge,
            e => Self::Network(e),
        }
    }
}

/// Looks up the newest release, and returns it if it is newer than `current`.
pub fn check(current: Version) -> Result<Option<Release>, UpdateError> {
    // GitHub remembers its answer for a few minutes, so a new release would not
    // be seen at once. It does not if the address is a new one.
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let seconds = now.map_or(0, |t| t.as_secs());
    let url = format!("{RELEASES}/latest/download/{MANIFEST}?t={seconds}");
    let manifest = fetch(&url, MAX_MANIFEST_BYTES, |_| {})?;
    let release = Release::verify(&manifest, &PUBLIC_KEY)?;
    Ok((release.version > current).then_some(release))
}

/// Downloads the program into memory, so that nothing unchecked reaches the
/// disk. `progress` gets the number of bytes so far.
pub fn download(release: &Release, progress: impl FnMut(u64)) -> Result<Vec<u8>, UpdateError> {
    let url = format!("{RELEASES}/download/v{}/{PROGRAM}", release.version);
    let most = release.size.min(MAX_PROGRAM_BYTES);
    let program = fetch(&url, most, progress)?;
    release.verify_program(&program)?;
    Ok(program)
}
