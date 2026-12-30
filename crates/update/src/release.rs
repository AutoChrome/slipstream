//! What a release says about itself, and the signature that vouches for it.

use std::fmt;
use std::str::FromStr;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::UpdateError;

/// Belongs to the private key that `tools/release` signs with. Copies that are
/// already installed only accept releases signed with that one.
pub const PUBLIC_KEY: [u8; 32] = [
    231, 124, 29, 227, 82, 162, 74, 206, 6, 99, 96, 167, 249, 241, 117, 111, 246, 132, 219, 45,
    219, 170, 79, 84, 169, 134, 235, 100, 20, 55, 85, 254,
];

/// Signed along with the text, so that a signature made for something else is
/// never taken for one of a release.
const CONTEXT: &[u8] = b"Slipstream release 1\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Version(u16, u16, u16);

impl Version {
    /// The version of this program.
    pub fn current() -> Self {
        env!("CARGO_PKG_VERSION")
            .parse()
            .expect("the workspace has a plain version")
    }
}

impl FromStr for Version {
    type Err = UpdateError;

    fn from_str(text: &str) -> Result<Self, UpdateError> {
        let mut parts = text.split('.').map(|part| {
            let is_plain = part.bytes().all(|b| b.is_ascii_digit());
            part.parse().ok().filter(|_| is_plain)
        });
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(Some(major)), Some(Some(minor)), Some(Some(patch)), None) => {
                Ok(Self(major, minor, patch))
            }
            _ => Err(UpdateError::Manifest),
        }
    }
}

impl TryFrom<String> for Version {
    type Error = UpdateError;

    fn try_from(text: String) -> Result<Self, UpdateError> {
        text.parse()
    }
}

impl From<Version> for String {
    fn from(version: Version) -> Self {
        version.to_string()
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub version: Version,
    /// Of the program, in bytes.
    pub size: u64,
    pub sha256: String,
    /// What is new, for the user.
    pub notes: String,
}

impl Release {
    pub fn describe(version: Version, program: &[u8], notes: &str) -> Self {
        Self {
            version,
            size: program.len() as u64,
            sha256: hex(&Sha256::digest(program)),
            notes: notes.into(),
        }
    }

    /// Reads a manifest: the signature on the first line, then the text it is
    /// for. Nothing of the text is looked at before the signature is checked.
    pub fn verify(manifest: &[u8], key: &[u8; 32]) -> Result<Self, UpdateError> {
        let end = manifest
            .iter()
            .position(|b| *b == b'\n')
            .ok_or(UpdateError::Signature)?;
        let (signature, text) = (&manifest[..end], &manifest[end + 1..]);
        let signature: [u8; 64] = unhex(signature).ok_or(UpdateError::Signature)?;
        VerifyingKey::from_bytes(key)
            .and_then(|k| {
                k.verify_strict(
                    &[CONTEXT, text].concat(),
                    &Signature::from_bytes(&signature),
                )
            })
            .map_err(|_| UpdateError::Signature)?;
        let text = str::from_utf8(text).map_err(|_| UpdateError::Manifest)?;
        toml::from_str(text).map_err(|_| UpdateError::Manifest)
    }

    pub fn verify_program(&self, program: &[u8]) -> Result<(), UpdateError> {
        let is_same = program.len() as u64 == self.size
            && hex(&Sha256::digest(program)).eq_ignore_ascii_case(&self.sha256);
        is_same.then_some(()).ok_or(UpdateError::Damaged)
    }
}

/// Makes the manifest that [`Release::verify`] reads.
pub fn sign(release: &Release, private_key: &[u8; 32]) -> Vec<u8> {
    let text = toml::to_string(release).expect("a release is plain text and numbers");
    let signature = SigningKey::from_bytes(private_key).sign(&[CONTEXT, text.as_bytes()].concat());
    format!("{}\n{text}", hex(&signature.to_bytes())).into_bytes()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(text: &[u8]) -> Option<[u8; N]> {
    if text.len() != N * 2 {
        return None;
    }
    let digit = |b: u8| char::from(b).to_digit(16).map(|d| d as u8);
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(text.as_chunks::<2>().0) {
        *byte = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIVATE: [u8; 32] = [7; 32];

    fn public(private: &[u8; 32]) -> [u8; 32] {
        SigningKey::from_bytes(private).verifying_key().to_bytes()
    }

    fn release() -> Release {
        Release::describe(Version(1, 2, 3), b"program", "Faster.\n\"Quotes\" and ü")
    }

    #[test]
    fn versions_are_compared_as_numbers() {
        let v = |s: &str| s.parse::<Version>().unwrap();
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert_eq!(v("1.2.3").to_string(), "1.2.3");
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "1.+2.3",
            "../1.2.3",
            "1.2.99999",
        ] {
            assert!(bad.parse::<Version>().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_signed_release_is_accepted() {
        let manifest = sign(&release(), &PRIVATE);
        let read = Release::verify(&manifest, &public(&PRIVATE)).unwrap();
        assert_eq!(read, release());
        read.verify_program(b"program").unwrap();
    }

    #[test]
    fn any_change_is_noticed() {
        let manifest = sign(&release(), &PRIVATE);
        for at in 0..manifest.len() {
            let mut changed = manifest.clone();
            changed[at] ^= 1;
            assert!(
                Release::verify(&changed, &public(&PRIVATE)).is_err(),
                "{at}"
            );
        }
        for length in 0..manifest.len() {
            assert!(Release::verify(&manifest[..length], &public(&PRIVATE)).is_err());
        }
        assert!(matches!(
            Release::verify(&manifest, &public(&[8; 32])),
            Err(UpdateError::Signature)
        ));
        for wrong in [&b"Program"[..], b"program ", b""] {
            assert!(release().verify_program(wrong).is_err());
        }
    }
}
