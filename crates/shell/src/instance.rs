use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, LPARAM, WPARAM,
};
use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW,
};
use windows::core::{PCWSTR, Result, w};

use crate::tray::{CLASS_NAME, WM_SHOW};

const NAME: PCWSTR = w!("Local\\Slipstream-3f1c6c0e");

/// Held for as long as this is the only copy of Slipstream for this user.
pub struct Instance(HANDLE);

impl Instance {
    /// Returns `None` if Slipstream is already running.
    pub fn acquire() -> Result<Option<Self>> {
        // SAFETY: the name is a constant string, and no attributes are passed.
        let handle = unsafe { CreateMutexW(None, false, NAME)? };
        // SAFETY: reads this thread's error code, set by the call above.
        let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let instance = Self(handle);
        Ok((!exists).then_some(instance))
    }

    /// Whether Slipstream is running, without taking its place.
    pub fn is_running() -> bool {
        // SAFETY: the name is a constant string.
        match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, NAME) } {
            Ok(handle) => {
                drop(Self(handle));
                true
            }
            Err(_) => false,
        }
    }

    /// Asks the copy that is already running to show its window.
    pub fn show_other() {
        // SAFETY: a window that closes meanwhile only makes these calls fail.
        // `process` is writable.
        unsafe {
            let Ok(window) = FindWindowW(CLASS_NAME, None) else {
                return;
            };
            let mut process = 0;
            GetWindowThreadProcessId(window, Some(&mut process));
            // Windows only lets the foreground process hand over the focus.
            let _ = AllowSetForegroundWindow(process);
            let _ = PostMessageW(Some(window), WM_SHOW, WPARAM(0), LPARAM(0));
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed only once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}
