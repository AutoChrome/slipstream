//! What Windows knows about an installed program: its entry in the list of
//! apps, and its shortcut in the Start menu. Both are for this user only, so
//! no administrator is needed.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, HANDLE, WIN32_ERROR};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_SZ, RegDeleteTreeW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink,
};
use windows::core::{HSTRING, Interface, Result, w};

use crate::system::{in_apartment, take_path};

/// Where Windows looks for the apps it lists in Settings.
pub const APP_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Slipstream";

/// Lists the program among the installed apps, or updates its entry. `key` is
/// [`APP_KEY`], except in tests. Uninstalling runs it with `--uninstall`.
pub fn register(key: &str, program: &Path, version: &str) -> Result<()> {
    let folder = program.parent().unwrap_or(program);
    let program_text = program.display().to_string();
    let texts = [
        ("DisplayName", "Slipstream".to_owned()),
        ("DisplayVersion", version.to_owned()),
        ("Publisher", "AutoChrome".to_owned()),
        ("DisplayIcon", program_text.clone()),
        ("InstallLocation", folder.display().to_string()),
        ("UninstallString", format!("\"{program_text}\" --uninstall")),
    ];
    for (name, text) in texts {
        set_text(key, name, &text)?;
    }
    let kilobytes = std::fs::metadata(program).map_or(0, |m| m.len() / 1024);
    for (name, number) in [
        ("EstimatedSize", u32::try_from(kilobytes).unwrap_or(0)),
        ("NoModify", 1),
        ("NoRepair", 1),
    ] {
        set_number(key, name, number)?;
    }
    Ok(())
}

/// The folder of the installed copy, if there is one.
pub fn installed_folder(key: &str) -> Option<PathBuf> {
    let mut text = [0u16; 1024];
    let mut size = size_of_val(&text) as u32;
    // SAFETY: the strings outlive the call, and `size` is that of the buffer
    // in bytes. With this flag, Windows only returns text that ends in a zero.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let length = text.iter().position(|c| *c == 0)?;
    let folder = String::from_utf16(&text[..length]).ok()?;
    (!folder.is_empty()).then(|| folder.into())
}

pub fn unregister(key: &str) -> Result<()> {
    // SAFETY: the string outlives the call.
    match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        result => result.ok(),
    }
}

fn set_text(key: &str, name: &str, text: &str) -> Result<()> {
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_ne_bytes)
        .collect();
    set(key, name, REG_SZ.0, &bytes).ok()
}

fn set_number(key: &str, name: &str, number: u32) -> Result<()> {
    set(key, name, REG_DWORD.0, &number.to_ne_bytes()).ok()
}

fn set(key: &str, name: &str, kind: u32, data: &[u8]) -> WIN32_ERROR {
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

/// The folder with this user's Start menu entries.
pub fn start_menu_folder() -> Result<PathBuf> {
    // SAFETY: the folder id is a constant, and the current user is implied.
    let path =
        unsafe { SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None::<HANDLE>)? };
    take_path(path)
}

/// Makes a shortcut, or replaces it.
pub fn create_shortcut(shortcut: &Path, program: &Path) -> Result<()> {
    in_apartment(|| {
        // SAFETY: COM is running on this thread, and the strings outlive the
        // calls that copy them.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(program))?;
            if let Some(folder) = program.parent() {
                link.SetWorkingDirectory(&HSTRING::from(folder))?;
            }
            link.SetDescription(w!("Replay recorder and video editor"))?;
            let file: IPersistFile = link.cast()?;
            file.Save(&HSTRING::from(shortcut), true)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_listed_updated_and_removed() {
        let key = format!(r"Software\Slipstream test {}", std::process::id());
        assert_eq!(installed_folder(&key), None);
        let program = Path::new(r"C:\Some folder\ü\slipstream.exe");
        register(&key, program, "1.2.3").unwrap();
        register(&key, program, "1.2.4").unwrap();
        assert_eq!(installed_folder(&key).as_deref(), program.parent());
        unregister(&key).unwrap();
        assert_eq!(installed_folder(&key), None);
        unregister(&key).unwrap();
    }
}
