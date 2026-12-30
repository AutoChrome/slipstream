use std::marker::PhantomData;
use std::sync::OnceLock;

use windows::Win32::Media::MediaFoundation::{
    MF_VERSION, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::core::Result;

/// Makes Windows report real pixels. Otherwise a 1920x1200 screen at 125%
/// scaling looks like 1536x960, and would be captured at the wrong size.
///
/// Call once at the start of `main`, before creating any window.
pub fn use_physical_pixels() -> Result<()> {
    // SAFETY: takes a predefined constant and affects only this process.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
}

/// Keeps COM and Media Foundation running. Create one per thread that uses
/// them, and drop it after every object created on that thread.
#[derive(Debug)]
pub struct MediaRuntime {
    /// COM must be uninitialised on the same thread, so this is not `Send`.
    _not_send: PhantomData<*const ()>,
}

impl MediaRuntime {
    pub fn new() -> Result<Self> {
        keep_com_loaded()?;
        // SAFETY: no pointer is passed. Success, including S_FALSE, is balanced
        // by `CoUninitialize` below or in `drop`.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        // NOSOCKET: Slipstream never uses the network.
        // SAFETY: takes plain values, and is balanced by `MFShutdown` in `drop`.
        if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) } {
            // SAFETY: balances the successful call above, on the same thread.
            unsafe { CoUninitialize() };
            return Err(e);
        }
        Ok(Self {
            _not_send: PhantomData,
        })
    }
}

/// Keeps COM loaded until the program ends.
///
/// The `windows` crate caches pointers into Windows' libraries. If the last
/// thread using COM stopped it, those libraries would be unloaded, and the next
/// recording would crash on a stale pointer.
fn keep_com_loaded() -> Result<()> {
    static KEPT: OnceLock<()> = OnceLock::new();
    if KEPT.get().is_none() {
        // SAFETY: takes no pointer. It is deliberately never undone, and if two
        // threads get here at once, the extra count does no harm.
        unsafe { CoIncrementMTAUsage()? };
        let _ = KEPT.set(());
    }
    Ok(())
}

impl Drop for MediaRuntime {
    fn drop(&mut self) {
        // SAFETY: balances the calls in `new`. The type is not `Send`, so this
        // is the same thread. Shutdown failure cannot be acted upon.
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}
