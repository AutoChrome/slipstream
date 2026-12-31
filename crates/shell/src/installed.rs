//! What Windows knows about an installed program: its entry in the list of
//! apps, and its shortcut in the Start menu. Both are for this user only, so
//! no administrator is needed.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink,
};
use windows::core::{HSTRING, Interface, Result, w};

use crate::registry::{self, Root, set_number, set_text};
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
    registry::text(Root::User, key, "InstallLocation").map(Into::into)
}

pub fn unregister(key: &str) -> Result<()> {
    registry::delete_key(key)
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
