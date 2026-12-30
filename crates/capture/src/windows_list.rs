use windows::Win32::Foundation::{HWND, LPARAM, TRUE};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

use crate::WindowId;

/// A window that can be recorded. Titles are private: show them to the user,
/// but never log them.
#[derive(Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: WindowId,
    pub title: String,
}

/// Windows a user would recognise as open, frontmost first. Not those of this
/// program.
pub fn open_windows() -> Vec<WindowInfo> {
    let mut found: Vec<WindowInfo> = vec![];
    // SAFETY: `collect` only uses the pointer during this call, on this thread,
    // and `found` is not touched until it returns.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut found as isize)) };
    found
}

extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
    let mut title = [0u16; 256];
    let mut cloaked = 0u32;
    let mut process = 0u32;
    // SAFETY: every call accepts a window that has just closed, and the output
    // buffers are writable with their sizes given.
    let length = unsafe {
        let style = GetWindowLongW(window, GWL_EXSTYLE) as u32;
        if !IsWindowVisible(window).as_bool() || style & WS_EX_TOOLWINDOW.0 != 0 {
            return TRUE;
        }
        // Windows asks a window of this very process for its title, and waits
        // for the answer. If the thread of that window were waiting for this
        // one, neither would ever go on.
        GetWindowThreadProcessId(window, Some(&mut process));
        if process == std::process::id() {
            return TRUE;
        }
        // Suspended apps and windows on other desktops count as visible, but
        // are cloaked. If the call fails, `cloaked` stays zero.
        let _ = DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        GetWindowTextW(window, &mut title)
    };
    let length = usize::try_from(length).unwrap_or(0);
    if cloaked == 0 && length > 0 {
        // SAFETY: `open_windows` passes a pointer to a live `Vec` that nothing
        // else uses during the enumeration.
        let found = unsafe { &mut *(found.0 as *mut Vec<WindowInfo>) };
        found.push(WindowInfo {
            id: WindowId(window.0 as isize),
            title: String::from_utf16_lossy(&title[..length]),
        });
    }
    TRUE
}
