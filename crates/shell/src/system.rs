use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::Win32::Foundation::{E_ABORT, HANDLE};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{
    GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FILEOPENDIALOGOPTIONS, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    FOFX_RECYCLEONDELETE, FOLDERID_Videos, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, FileOperation, IFileOpenDialog,
    IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
    KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderPath, SIGDN_FILESYSPATH,
    ShellExecuteW, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HRESULT, HSTRING, PCWSTR, PWSTR, Ref, Result, implement, w};

/// Bytes of RAM in this computer.
pub fn total_ram() -> u64 {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is writable with its size set.
    match unsafe { GlobalMemoryStatusEx(&mut status) } {
        Ok(()) => status.ullTotalPhys,
        // Cautious, because the replay buffer's limit is based on this.
        Err(_) => 4 << 30,
    }
}

/// Where the electricity comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PowerSource {
    pub has_battery: bool,
    /// Not plugged in.
    pub on_battery: bool,
}

pub fn power_source() -> PowerSource {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is writable for the whole call.
    match unsafe { GetSystemPowerStatus(&mut status) } {
        Ok(()) => read_power(status.ACLineStatus, status.BatteryFlag),
        Err(_) => PowerSource::default(),
    }
}

/// When Windows does not know, it is taken to be plugged in.
fn read_power(line: u8, battery: u8) -> PowerSource {
    const UNKNOWN: u8 = 255;
    const NO_BATTERY: u8 = 128;
    let has_battery = battery != UNKNOWN && battery & NO_BATTERY == 0;
    PowerSource {
        has_battery,
        on_battery: has_battery && line == 0,
    }
}

/// Local date and time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
}

pub fn local_time() -> Clock {
    // SAFETY: no arguments; returns a plain structure.
    let t = unsafe { GetLocalTime() };
    Clock {
        year: t.wYear,
        month: t.wMonth,
        day: t.wDay,
        hour: t.wHour,
        minute: t.wMinute,
        second: t.wSecond,
    }
}

/// The user's Videos folder, wherever they have moved it.
pub fn videos_folder() -> Result<PathBuf> {
    // SAFETY: the folder id is a constant, and the current user is implied.
    let path = unsafe { SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None::<HANDLE>)? };
    take_path(path)
}

/// Copies a string that Windows allocated, then frees it.
pub(crate) fn take_path(raw: PWSTR) -> Result<PathBuf> {
    // SAFETY: callers pass a valid string from a function that hands over
    // ownership, so it is read before being freed exactly once.
    unsafe {
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        Ok(PathBuf::from(path?))
    }
}

/// Lets the user choose a folder. Returns `None` if they cancel. Blocks until
/// they are done, so call it from a thread of its own.
pub fn pick_folder(title: &str) -> Result<Option<PathBuf>> {
    let mut chosen =
        in_apartment(|| ask(&HSTRING::from(title), FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM))?;
    Ok(chosen.pop())
}

/// Lets the user choose videos, images and sound files. As [`pick_folder`], it blocks.
pub fn pick_media() -> Result<Vec<PathBuf>> {
    in_apartment(|| {
        ask(
            &HSTRING::from("Add videos, images or sound"),
            FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM,
        )
    })
}

/// Stops Windows from deleting for good what does not fit in the Recycle Bin,
/// which it would do without asking.
#[implement(IFileOperationProgressSink)]
struct OnlyRecycle;

impl IFileOperationProgressSink_Impl for OnlyRecycle_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Result<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            return Err(E_ABORT.into());
        }
        Ok(())
    }
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

/// Moves a file to the Recycle Bin. Fails, leaving it where it is, if the drive
/// has none or the file does not fit.
pub fn move_to_recycle_bin(path: &Path) -> Result<()> {
    in_apartment(|| {
        // SAFETY: COM is running on this thread, the path is a valid string for
        // the call that parses it. The callback is only used during the last call.
        unsafe {
            let operation: IFileOperation =
                CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            operation.SetOperationFlags(
                FOFX_RECYCLEONDELETE
                    | FOF_ALLOWUNDO
                    | FOF_NOCONFIRMATION
                    | FOF_NOERRORUI
                    | FOF_SILENT,
            )?;
            let name = HSTRING::from(path);
            let item: IShellItem = SHCreateItemFromParsingName(&name, None)?;
            let sink: IFileOperationProgressSink = OnlyRecycle.into();
            operation.DeleteItem(&item, &sink)?;
            operation.PerformOperations()?;
            if operation.GetAnyOperationsAborted()?.as_bool() {
                return Err(E_ABORT.into());
            }
        }
        Ok(())
    })
}

/// Runs something that needs COM in the way that dialogs want it.
pub(crate) fn in_apartment<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    // SAFETY: balanced by `CoUninitialize` below, after `work` has released
    // every object. No pointer is passed.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let result = work();
    // SAFETY: balances the successful call above, on the same thread.
    unsafe { CoUninitialize() };
    result
}

fn ask(title: &HSTRING, options: FILEOPENDIALOGOPTIONS) -> Result<Vec<PathBuf>> {
    let kinds = [
        COMDLG_FILTERSPEC {
            pszName: w!("Videos, images and sound"),
            pszSpec: w!(
                "*.mp4;*.m4v;*.mov;*.mkv;*.webm;*.avi;*.wmv;*.png;*.jpg;*.jpeg;*.gif;*.webp;*.mp3;*.m4a;*.aac;*.wav;*.flac;*.wma"
            ),
        },
        COMDLG_FILTERSPEC {
            pszName: w!("All files"),
            pszSpec: w!("*.*"),
        },
    ];
    // SAFETY: COM is running on this thread, every interface stays alive for
    // the calls made on it, and all strings are constants.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | options)?;
        if !options.contains(FOS_PICKFOLDERS) {
            dialog.SetFileTypes(&kinds)?;
        }
        dialog.SetTitle(title)?;
        // The only common failure is the user cancelling.
        if dialog.Show(None).is_err() {
            return Ok(vec![]);
        }
        let chosen = dialog.GetResults()?;
        (0..chosen.GetCount()?)
            .map(|n| take_path(chosen.GetItemAt(n)?.GetDisplayName(SIGDN_FILESYSPATH)?))
            .collect()
    }
}

/// Opens a file in the user's usual program for it.
pub fn open_file(path: &Path) -> io::Result<()> {
    explorer("", path)
}

/// Opens the file's folder with the file selected.
pub fn show_in_folder(path: &Path) -> io::Result<()> {
    explorer("/select,", path)
}

/// Opens a web page in the user's browser. Only for addresses that Slipstream
/// makes itself.
pub fn open_web_page(address: &str) -> io::Result<()> {
    let is_plain = |c: char| c.is_ascii_graphic() && !"\"<>\\^`{|}".contains(c);
    if !address.starts_with("https://") || !address.chars().all(is_plain) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let page = HSTRING::from(address);
    let result = in_apartment(|| {
        // SAFETY: COM is running on this thread, and both strings outlive the
        // call. The result is a number rather than a real handle.
        Ok(unsafe { ShellExecuteW(None, w!("open"), &page, None, None, SW_SHOWNORMAL) })
    })?;
    // As documented, larger numbers mean success.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn explorer(option: &str, path: &Path) -> io::Result<()> {
    // Quotes cannot occur in Windows file names, so quoting is enough. The
    // program is given by its full path, so no other one can take its place.
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    Command::new(Path::new(&windows).join("explorer.exe"))
        .raw_arg(format!("{option}\"{}\"", path.display()))
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_is_read_carefully() {
        let read = |line, battery| {
            let p = read_power(line, battery);
            (p.has_battery, p.on_battery)
        };
        assert_eq!(read(1, 128), (false, false));
        assert_eq!(read(0, 1), (true, true));
        assert_eq!(read(1, 8), (true, false));
        assert_eq!(read(255, 0), (true, false));
        assert_eq!(read(0, 255), (false, false));
        power_source();
    }

    #[test]
    #[ignore = "leaves a tiny file in the Recycle Bin"]
    fn files_go_to_the_recycle_bin() {
        let name = format!("slipstream-test-{}.txt", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, "Made by a test of Slipstream").unwrap();
        move_to_recycle_bin(&path).unwrap();
        assert!(!path.exists());
        assert!(move_to_recycle_bin(&path).is_err());
    }
}
