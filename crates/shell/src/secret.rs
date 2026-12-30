//! Encrypts what should not be readable by anyone else, such as the keys to an
//! account. Windows ties it to the user's sign-in, so a copy of the file is of
//! no use to another user or on another PC.

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::{Error, Result};

/// Mixed in, so that other programs do not decrypt it by accident.
const PURPOSE: &[u8] = b"Slipstream accounts";

pub fn encrypt(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: Windows only reads the inputs, which outlive the call, and sets
    // `out` to memory that `take` frees.
    unsafe {
        CryptProtectData(
            &blob(data)?,
            None,
            Some(&blob(PURPOSE)?),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )?;
    }
    Ok(take(out))
}

/// Fails if the data was changed, or encrypted by someone else.
pub fn decrypt(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `encrypt`.
    unsafe {
        CryptUnprotectData(
            &blob(data)?,
            None,
            Some(&blob(PURPOSE)?),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )?;
    }
    Ok(take(out))
}

fn blob(data: &[u8]) -> Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len()).map_err(|_| Error::empty())?,
        pbData: data.as_ptr().cast_mut(),
    })
}

fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if out.pbData.is_null() {
        return vec![];
    }
    // SAFETY: only called with what Windows has just filled in: memory of the
    // given length that belongs to us. It is wiped and freed once.
    unsafe {
        let data = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let copy = data.to_vec();
        data.fill(0);
        LocalFree(Some(HLOCAL(out.pbData.cast())));
        copy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_come_back_and_cannot_be_read() {
        let secret = b"a webhook address";
        let mut hidden = encrypt(secret).unwrap();
        assert!(!hidden.windows(9).any(|w| w == &secret[..9]));
        assert_eq!(decrypt(&hidden).unwrap(), secret);
        let middle = hidden.len() / 2;
        hidden[middle] ^= 1;
        assert!(decrypt(&hidden).is_err());
        assert!(decrypt(b"nonsense").is_err());
    }
}
