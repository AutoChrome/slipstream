//! Installing, making a portable copy, and uninstalling.
//!
//! The setup program is Slipstream itself under another name, so there is only
//! one program to build and sign. Deleting only ever touches files that
//! Slipstream made, never a whole folder that the user chose.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use slipstream_core::output::validate_output_dir;
use slipstream_shell::{
    APP_KEY, Instance, Startup, StartupState, create_shortcut, installed_folder, register,
    start_menu_folder, unregister,
};
use slipstream_update::{PROGRAM, Version, swap};

const PREVIOUS: &str = "slipstream.previous.exe";
const SHORTCUT: &str = "Slipstream.lnk";
/// A copy with this folder beside it is portable: it keeps its settings and
/// projects in there.
const PORTABLE: &str = "slipstream-data";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Installed,
    Portable,
}

/// The parts of Windows that installing changes. Tests use others.
#[derive(Clone)]
pub struct Places {
    pub app_key: String,
    pub start_menu: PathBuf,
    pub settings: PathBuf,
    pub startup: Startup,
    pub is_running: fn() -> bool,
}

impl Places {
    pub fn of_this_user() -> Result<Self, crate::AnyError> {
        Ok(Self {
            app_key: APP_KEY.into(),
            start_menu: start_menu_folder()?,
            settings: settings_folder()?,
            startup: Startup::of_this_user(),
            is_running: Instance::is_running,
        })
    }

    pub fn installed(&self) -> Option<PathBuf> {
        installed_folder(&self.app_key)
    }

    /// Whether Windows starts the installed copy.
    pub fn starts_with_windows(&self) -> bool {
        let program = self.installed().map(|f| f.join(PROGRAM));
        program.is_some_and(|p| self.startup.state(&p) == StartupState::On)
    }
}

/// Where a copy that is not portable keeps its settings.
pub fn settings_folder() -> Result<PathBuf, crate::AnyError> {
    let folder = std::env::var_os("APPDATA").ok_or("APPDATA is not set")?;
    Ok(PathBuf::from(folder).join("Slipstream"))
}

/// The settings folder of the portable copy that `program` is, if it is one.
pub fn portable_settings(program: &Path) -> Option<PathBuf> {
    let folder = program.with_file_name(PORTABLE);
    folder.is_dir().then_some(folder)
}

/// Browsers may add a number to the name, such as `slipstream-setup (1).exe`.
pub fn is_setup(program: &Path) -> bool {
    program
        .file_stem()
        .is_some_and(|n| n.to_string_lossy().to_lowercase().contains("setup"))
}

pub fn suggested_folder(kind: Kind, places: &Places) -> PathBuf {
    let within = |variable: &str| PathBuf::from(std::env::var_os(variable).unwrap_or_default());
    match kind {
        Kind::Installed => places
            .installed()
            .unwrap_or_else(|| within("LOCALAPPDATA").join("Programs").join("Slipstream")),
        Kind::Portable => within("USERPROFILE").join("Slipstream"),
    }
}

/// Gives Slipstream a folder of its own in one that was picked, unless that is
/// one for Slipstream already.
pub fn folder_within(picked: PathBuf) -> PathBuf {
    let is_own = picked
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("Slipstream"));
    if is_own || picked.join(PROGRAM).exists() {
        picked
    } else {
        picked.join("Slipstream")
    }
}

/// What an installed copy adds to Windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Extras {
    pub in_start_menu: bool,
    pub starts_with_windows: bool,
}

/// Puts `program` in `folder`, and tells Windows about it if it is to be
/// installed. Returns the path of the new program.
pub fn install(
    places: &Places,
    kind: Kind,
    folder: &Path,
    extras: Extras,
    program: &[u8],
) -> Result<PathBuf, String> {
    validate_output_dir(folder)
        .map_err(|_| "Choose a folder on this PC, such as D:\\Slipstream.".to_owned())?;
    let installed = places.installed();
    let is_portable = folder.join(PORTABLE).exists();
    match kind {
        Kind::Installed if is_portable => {
            return Err("There is a portable copy in that folder. Choose another one.".into());
        }
        Kind::Portable if installed.as_deref().is_some_and(|f| is_same(f, folder)) => {
            return Err("Slipstream is installed in that folder. Choose another one.".into());
        }
        _ => {}
    }

    let target = folder.join(PROGRAM);
    put(&target, program).map_err(|e| match e.kind() {
        io::ErrorKind::PermissionDenied => {
            "You cannot write to that folder. Choose another one.".into()
        }
        _ => format!("The program could not be copied: {e}"),
    })?;
    if kind == Kind::Portable {
        std::fs::create_dir_all(folder.join(PORTABLE))
            .map_err(|e| format!("The settings folder could not be made: {e}"))?;
        return Ok(target);
    }

    register(&places.app_key, &target, &Version::current().to_string())
        .map_err(|e| format!("Windows did not list the program: {}", e.message()))?;
    let shortcut = places.start_menu.join(SHORTCUT);
    if extras.in_start_menu {
        create_shortcut(&shortcut, &target)
            .map_err(|e| format!("The Start menu entry could not be made: {}", e.message()))?;
    } else {
        delete(&shortcut).map_err(|e| format!("The Start menu entry is still there: {e}"))?;
    }
    if let Some(old) = &installed {
        places
            .startup
            .turn_off(&old.join(PROGRAM))
            .map_err(|e| format!("Windows still starts the old copy: {}", e.message()))?;
    }
    if extras.starts_with_windows {
        places
            .startup
            .turn_on(&target)
            .map_err(|e| format!("It will not start with Windows: {}", e.message()))?;
    }
    if let Some(old) = installed.filter(|old| !is_same(old, folder)) {
        // It was moved. What cannot be deleted does no harm.
        let _ = delete_program(&old);
    }
    Ok(target)
}

/// Removes the installed copy. Clips always stay.
pub fn uninstall(places: &Places, with_settings: bool) -> Result<(), String> {
    let folder = places.installed().ok_or("Slipstream is not installed.")?;
    delete_program(&folder).map_err(|e| format!("The program could not be deleted: {e}"))?;
    delete(&places.start_menu.join(SHORTCUT))
        .map_err(|e| format!("The Start menu entry could not be deleted: {e}"))?;
    places
        .startup
        .turn_off(&folder.join(PROGRAM))
        .map_err(|e| format!("Windows still tries to start it: {}", e.message()))?;
    if with_settings {
        delete_settings(&places.settings)
            .map_err(|e| format!("The settings could not be deleted: {e}"))?;
    }
    // Last, so that it can be tried again if something fails.
    unregister(&places.app_key)
        .map_err(|e| format!("Windows still lists the program: {}", e.message()))
}

/// Lets Windows show the right version after an update.
pub fn refresh(places: &Places, program: &Path) {
    let is_installed = places
        .installed()
        .is_some_and(|f| program.parent().is_some_and(|p| is_same(&f, p)));
    if is_installed {
        // Only for show, so it does not matter if this fails.
        let _ = register(&places.app_key, program, &Version::current().to_string());
    }
}

/// Whether `program` is in the installed folder. Such a copy cannot delete
/// itself.
pub fn is_installed_copy(places: &Places, program: &Path) -> bool {
    let folder = program.parent();
    places
        .installed()
        .is_some_and(|f| folder.is_some_and(|p| is_same(&f, p)))
}

fn is_same(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
    }
}

fn put(target: &Path, program: &[u8]) -> io::Result<()> {
    if target.exists() {
        return swap(target, program);
    }
    let folder = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(folder)?;
    let mut file = std::fs::File::create_new(target)?;
    let written = file.write_all(program).and_then(|()| file.sync_all());
    if written.is_err() {
        drop(file);
        let _ = std::fs::remove_file(target);
    }
    written
}

fn delete_program(folder: &Path) -> io::Result<()> {
    for name in [PROGRAM, PREVIOUS] {
        delete(&folder.join(name))?;
    }
    // Only works if nothing else is in there, which is what is wanted.
    let _ = std::fs::remove_dir(folder);
    Ok(())
}

/// Leaves anything else in there, such as clips that the user saved there.
fn delete_settings(folder: &Path) -> io::Result<()> {
    for name in [
        "config.toml",
        "config.broken.toml",
        "last-update-check",
        "accounts",
        "apps.json",
    ] {
        delete(&folder.join(name))?;
    }
    match std::fs::remove_dir_all(folder.join("projects")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let _ = std::fs::remove_dir_all(folder.join("sharing"));
    slipstream_library::remove_built_in(&folder.join("library"));
    let _ = std::fs::remove_dir(folder);
    Ok(())
}

/// Deletes a file, if it is there. Tries for a while, as a program that has
/// just ended may still be in use.
fn delete(path: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const MENU: Extras = Extras {
        in_start_menu: true,
        starts_with_windows: false,
    };
    const NONE: Extras = Extras {
        in_start_menu: false,
        starts_with_windows: false,
    };
    const STARTS: Extras = Extras {
        in_start_menu: false,
        starts_with_windows: true,
    };

    /// Places in a temporary folder, removed from the registry at the end.
    pub struct TestPlaces {
        pub places: Places,
        pub dir: tempfile::TempDir,
    }

    impl TestPlaces {
        pub fn new(name: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let make = |name: &str| {
                let folder = dir.path().join(name);
                std::fs::create_dir(&folder).unwrap();
                folder
            };
            let app_key = format!(r"Software\Slipstream test {name} {}", std::process::id());
            let places = Places {
                startup: Startup::within(&app_key),
                app_key,
                start_menu: make("menu"),
                settings: make("settings"),
                is_running: || false,
            };
            Self { places, dir }
        }
    }

    impl Drop for TestPlaces {
        fn drop(&mut self) {
            let _ = unregister(&self.places.app_key);
        }
    }

    #[test]
    fn an_installed_copy_is_updated_moved_and_removed() {
        let test = TestPlaces::new("install");
        let (places, dir) = (&test.places, test.dir.path());
        let first = dir.join("One").join("Slipstream");
        let program = install(places, Kind::Installed, &first, MENU, b"1").unwrap();
        assert_eq!(program, first.join(PROGRAM));
        assert_eq!(places.installed().as_ref(), Some(&first));
        assert!(places.start_menu.join(SHORTCUT).exists());
        assert!(is_installed_copy(places, &program));
        assert_eq!(portable_settings(&program), None);
        assert!(install(places, Kind::Portable, &first, NONE, b"1").is_err());

        // Over itself, and without the Start menu this time.
        install(places, Kind::Installed, &first, NONE, b"2").unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"2");
        assert!(!places.start_menu.join(SHORTCUT).exists());

        // Elsewhere. A file that is not Slipstream's stays, and so its folder.
        std::fs::write(first.join("mine.txt"), "").unwrap();
        install(places, Kind::Installed, &first, STARTS, b"2").unwrap();
        assert!(places.starts_with_windows());
        let second = dir.join("Two");
        install(places, Kind::Installed, &second, MENU, b"3").unwrap();
        let left: Vec<_> = std::fs::read_dir(&first).unwrap().collect();
        assert_eq!(left.len(), 1);
        assert_eq!(places.startup.state(&program), StartupState::Off);
        assert!(!places.starts_with_windows());
        install(places, Kind::Installed, &second, STARTS, b"3").unwrap();
        assert!(places.starts_with_windows());

        std::fs::write(places.settings.join("config.toml"), "").unwrap();
        uninstall(places, false).unwrap();
        assert!(!second.exists() && !places.start_menu.join(SHORTCUT).exists());
        assert!(places.settings.join("config.toml").exists());
        assert_eq!(places.installed(), None);
        let state = places.startup.state(&second.join(PROGRAM));
        assert_eq!(state, StartupState::Off);
        assert!(uninstall(places, true).is_err());

        install(places, Kind::Installed, &second, NONE, b"4").unwrap();
        std::fs::create_dir(places.settings.join("projects")).unwrap();
        std::fs::write(places.settings.join("projects").join("a.toml"), "").unwrap();
        std::fs::write(places.settings.join("clip.mp4"), "").unwrap();
        uninstall(places, true).unwrap();
        let left: Vec<_> = std::fs::read_dir(&places.settings).unwrap().collect();
        assert_eq!(left.len(), 1);
        std::fs::remove_file(places.settings.join("clip.mp4")).unwrap();
        install(places, Kind::Installed, &second, NONE, b"5").unwrap();
        uninstall(places, true).unwrap();
        assert!(!places.settings.exists() && first.join("mine.txt").exists());
    }

    #[test]
    fn a_portable_copy_leaves_no_trace_in_windows() {
        let test = TestPlaces::new("portable");
        let (places, folder) = (&test.places, test.dir.path().join("Stick"));
        let program = install(places, Kind::Portable, &folder, MENU, b"1").unwrap();
        assert_eq!(places.installed(), None);
        assert_eq!(std::fs::read_dir(&places.start_menu).unwrap().count(), 0);
        assert_eq!(portable_settings(&program), Some(folder.join(PORTABLE)));
        assert!(!is_installed_copy(places, &program));
        assert!(install(places, Kind::Installed, &folder, MENU, b"1").is_err());
        for bad in ["", "Slipstream", r"\\server\share", r"C:\a\..\b"] {
            let result = install(places, Kind::Portable, Path::new(bad), NONE, b"1");
            assert!(result.is_err(), "{bad}");
        }
    }

    #[test]
    fn names_and_folders_are_recognised() {
        assert!(is_setup(Path::new(r"C:\x\slipstream-setup.exe")));
        assert!(is_setup(Path::new(r"C:\x\Slipstream-Setup (2).exe")));
        assert!(!is_setup(Path::new(r"C:\setup\slipstream.exe")));
        let within = |p: &str| folder_within(p.into());
        assert_eq!(within(r"D:\Games"), Path::new(r"D:\Games\Slipstream"));
        assert_eq!(within(r"D:\slipstream"), Path::new(r"D:\slipstream"));
    }
}
