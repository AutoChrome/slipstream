//! Reading and changing Windows' registry. Only entries of this user are ever
//! changed.

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_ROUTINE_FLAGS, REG_SZ,
    RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegCloseKey, RegDeleteKeyValueW, RegDeleteTreeW,
    RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW,
};
use windows::core::{HSTRING, PWSTR, Result};

/// More than this is a mistake.
const MOST_KEYS: u32 = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Root {
    User,
    Machine,
}

impl Root {
    fn key(self) -> HKEY {
        match self {
            Self::User => HKEY_CURRENT_USER,
            Self::Machine => HKEY_LOCAL_MACHINE,
        }
    }
}

/// `None` if it is not there, is empty or is not text.
pub fn text(root: Root, key: &str, name: &str) -> Option<String> {
    let bytes = read(root, key, name, RRF_RT_REG_SZ)?;
    let (pairs, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|p| u16::from_ne_bytes(*p)).collect();
    let length = units.iter().position(|c| *c == 0)?;
    let text = String::from_utf16(&units[..length]).ok()?;
    (!text.is_empty()).then_some(text)
}

pub(crate) fn bytes(root: Root, key: &str, name: &str) -> Option<Vec<u8>> {
    read(root, key, name, RRF_RT_REG_BINARY)
}

fn read(root: Root, key: &str, name: &str, kind: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let mut data = vec![0u8; 4096];
    let mut size = data.len() as u32;
    // SAFETY: the strings outlive the call, and `size` is that of the buffer
    // in bytes. With the flag for text, Windows makes sure it ends in a zero.
    let result = unsafe {
        RegGetValueW(
            root.key(),
            &HSTRING::from(key),
            &HSTRING::from(name),
            kind,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    result.ok().ok()?;
    data.truncate(size as usize);
    Some(data)
}

/// Names of the keys right below this one.
pub fn keys_in(root: Root, key: &str) -> Vec<String> {
    let mut opened = HKEY::default();
    let mut names = vec![];
    // SAFETY: the string outlives the call, `opened` is writable, and it is
    // closed once, after its last use. The buffer's size is given in letters.
    unsafe {
        let result = RegOpenKeyExW(root.key(), &HSTRING::from(key), None, KEY_READ, &mut opened);
        if result != ERROR_SUCCESS {
            return names;
        }
        for n in 0..MOST_KEYS {
            // The longest that Windows allows, and a zero.
            let mut name = [0u16; 256];
            let mut length = name.len() as u32;
            let buffer = PWSTR(name.as_mut_ptr());
            let result =
                RegEnumKeyExW(opened, n, Some(buffer), &mut length, None, None, None, None);
            if result != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&name[..length as usize]));
        }
        let _ = RegCloseKey(opened);
    }
    names
}

pub(crate) fn set_text(key: &str, name: &str, text: &str) -> Result<()> {
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_ne_bytes)
        .collect();
    set(key, name, REG_SZ.0, &bytes).ok()
}

pub(crate) fn set_number(key: &str, name: &str, number: u32) -> Result<()> {
    set(key, name, REG_DWORD.0, &number.to_ne_bytes()).ok()
}

pub(crate) fn set(key: &str, name: &str, kind: u32, data: &[u8]) -> WIN32_ERROR {
    // SAFETY: the strings and the data outlive the call, and the size is that
    // of the data.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            kind,
            Some(data.as_ptr().cast()),
            data.len() as u32,
        )
    }
}

/// Deletes one entry, if it is there.
pub(crate) fn delete_value(key: &str, name: &str) -> Result<()> {
    // SAFETY: the strings outlive the call.
    gone(unsafe {
        RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name))
    })
}

/// Deletes a key and all that is in it, if it is there.
pub(crate) fn delete_key(key: &str) -> Result<()> {
    // SAFETY: the string outlives the call.
    gone(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) })
}

fn gone(result: WIN32_ERROR) -> Result<()> {
    match result {
        ERROR_FILE_NOT_FOUND => Ok(()),
        result => result.ok(),
    }
}
