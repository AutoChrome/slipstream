//! Which application is being used, by the name its maker gave it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{CloseHandle, HWND, RECT};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic,
};
use windows::core::{HSTRING, PWSTR, w};

use crate::{WindowId, open_windows};

/// Parts of Windows that say nothing about what is on screen.
const IGNORED: [&str; 5] = [
    "explorer.exe",
    "applicationframehost.exe",
    "searchhost.exe",
    "shellexperiencehost.exe",
    "lockapp.exe",
];
const LONGEST: usize = 60;
/// Run programs of many kinds, so only the window can tell which one it is.
const RUNTIMES: [&str; 2] = ["java", "javaw"];

/// An application with a window. Its name can come from the title, so it must
/// never be logged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApp {
    pub window: WindowId,
    pub name: String,
    /// Name of the program's file, if that says anything.
    pub file: Option<String>,
    pub program: PathBuf,
    /// In pixels.
    pub area: i64,
    pub is_minimised: bool,
}

/// Applications with a window, frontmost first. One can be there repeatedly.
pub fn open_apps(names: &mut AppNames) -> Vec<OpenApp> {
    let windows = open_windows().into_iter();
    windows
        .filter_map(|w| {
            let (path, name) = names.look_up(HWND(w.id.0 as *mut _))?;
            let mut name = name?;
            let mut file = Some(path.file_stem()?.to_string_lossy().into_owned());
            let is_runtime = |f: &String| RUNTIMES.iter().any(|r| f.eq_ignore_ascii_case(r));
            if file.as_ref().is_some_and(is_runtime) {
                name = tidy(&w.title)?;
                file = None;
            }
            let mut place = RECT::default();
            // SAFETY: both accept a window that has just closed, and `place` is
            // writable.
            let is_minimised = unsafe {
                let _ = GetWindowRect(HWND(w.id.0 as *mut _), &mut place);
                IsIconic(HWND(w.id.0 as *mut _)).as_bool()
            };
            let side = |from: i32, to: i32| i64::from(to) - i64::from(from);
            Some(OpenApp {
                window: w.id,
                name,
                file,
                program: path,
                area: side(place.left, place.right) * side(place.top, place.bottom),
                is_minimised,
            })
        })
        .collect()
}

/// Finds names of applications, and remembers them.
#[derive(Default)]
pub struct AppNames(HashMap<PathBuf, Option<String>>);

impl AppNames {
    /// The application whose window is in front. `None` for Slipstream itself
    /// and for the desktop.
    pub fn in_front(&mut self) -> Option<String> {
        // SAFETY: no arguments; gives a null handle if there is none.
        self.of(unsafe { GetForegroundWindow() })
    }

    pub fn of_window(&mut self, window: WindowId) -> Option<String> {
        self.of(HWND(window.0 as *mut _))
    }

    /// What the program in this file calls itself.
    pub(crate) fn of_program(&mut self, path: &Path) -> Option<String> {
        let known = self.0.entry(path.to_owned());
        known.or_insert_with(|| name_of(path)).clone()
    }

    fn of(&mut self, window: HWND) -> Option<String> {
        self.look_up(window)?.1
    }

    fn look_up(&mut self, window: HWND) -> Option<(PathBuf, Option<String>)> {
        let path = program(window)?;
        let name = self.of_program(&path);
        Some((path, name))
    }
}

/// The program that a window belongs to.
fn program(window: HWND) -> Option<PathBuf> {
    let mut id = 0;
    // SAFETY: both calls accept a window that is null or has just closed, and
    // `id` is writable.
    unsafe {
        // Apps from the Store sit inside a window of Windows itself.
        let inner = FindWindowExW(Some(window), None, w!("Windows.UI.Core.CoreWindow"), None);
        GetWindowThreadProcessId(inner.unwrap_or(window), Some(&mut id));
    }
    if id == 0 || id == std::process::id() {
        return None;
    }
    program_of(id)
}

pub(crate) fn program_of(id: u32) -> Option<PathBuf> {
    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    // SAFETY: the process may have ended, which is an error. The buffer is
    // writable with its size given, and the handle is closed once.
    unsafe {
        // This right is given even for games that guard against cheating.
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let path = PWSTR(path.as_mut_ptr());
        let result = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, path, &mut length);
        let _ = CloseHandle(process);
        result.ok()?;
    }
    Some(String::from_utf16_lossy(&path[..length as usize]).into())
}

fn name_of(path: &Path) -> Option<String> {
    let file = path.file_name()?.to_string_lossy().to_lowercase();
    if IGNORED.contains(&file.as_str()) {
        return None;
    }
    let name = description(path).or_else(|| Some(path.file_stem()?.to_string_lossy().into()))?;
    tidy(&name)
}

fn tidy(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(LONGEST)
        .collect();
    Some(name.trim().to_owned()).filter(|n| !n.is_empty())
}

/// What the program calls itself, as shown in Task Manager.
fn description(path: &Path) -> Option<String> {
    let path = HSTRING::from(path);
    // SAFETY: the buffer has the size that Windows asked for. The results point
    // into it, and are read, within the lengths given, while it is alive.
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()).ok()?;
        let (mut found, mut length) = (std::ptr::null_mut(), 0);
        let list = w!("\\VarFileInfo\\Translation");
        let has_list = VerQueryValueW(data.as_ptr().cast(), list, &mut found, &mut length);
        if !has_list.as_bool() || length < 4 || found.is_null() {
            return None;
        }
        let [language, page] = found.cast::<[u16; 2]>().read_unaligned();
        let name = format!("\\StringFileInfo\\{language:04x}{page:04x}\\FileDescription");
        let name = HSTRING::from(name);
        let has_name = VerQueryValueW(data.as_ptr().cast(), &name, &mut found, &mut length);
        if !has_name.as_bool() || length == 0 || found.is_null() {
            return None;
        }
        let text: Vec<u16> = (0..length as usize)
            .map(|n| found.cast::<u16>().add(n).read_unaligned())
            .take_while(|c| *c != 0)
            .collect();
        Some(String::from_utf16_lossy(&text)).filter(|t| !t.trim().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_have_readable_names() {
        let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let notepad = name_of(&windows.join("System32").join("notepad.exe"));
        assert!(notepad.unwrap().to_lowercase().contains("notepad"));
        assert_eq!(name_of(&windows.join("explorer.exe")), None);
        let plain = name_of(Path::new("C:\\Games\\My Game.exe"));
        assert_eq!(plain.as_deref(), Some("My Game"));
        // Whatever is in front, asking is harmless.
        let mut names = AppNames::default();
        assert_eq!(names.in_front(), names.in_front());
        assert_eq!(names.of_window(WindowId(0)), None);
        assert!(open_apps(&mut names).iter().all(|a| !a.name.is_empty()));
    }
}
