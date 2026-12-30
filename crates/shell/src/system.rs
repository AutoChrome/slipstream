use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::Win32::Foundation::{E_ABORT, HANDLE};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::SystemInformation::{
    GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FILEOPENDIALOGOPTIONS, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    FOFX_RECYCLEONDELETE, FOLDERID_Videos, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, FileOperation, IFileOpenDialog,
    IFileOperation, IShellItem, KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderPath,
    SIGDN_FILESYSPATH,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, Result, w};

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
fn take_path(raw: PWSTR) -> Result<PathBuf> {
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
pub fn pick_folder() -> Result<Option<PathBuf>> {
    let mut chosen = in_apartment(|| {
        ask(
            w!("Choose where to save clips"),
            FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM,
        )
    })?;
    Ok(chosen.pop())
}

/// Lets the user choose videos and sound files. As [`pick_folder`], it blocks.
pub fn pick_media() -> Result<Vec<PathBuf>> {
    in_apartment(|| {
        ask(
            w!("Add videos or sound"),
            FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM,
        )
    })
}

/// Moves a file to the Recycle Bin. Fails, leaving it where it is, if the drive
/// has none.
pub fn move_to_recycle_bin(path: &Path) -> Result<()> {
    in_apartment(|| {
        // SAFETY: COM is running on this thread, the path is a valid string for
        // the call that parses it, and no callback is given.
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
            operation.DeleteItem(&item, None)?;
            operation.PerformOperations()?;
            if operation.GetAnyOperationsAborted()?.as_bool() {
                return Err(E_ABORT.into());
            }
        }
        Ok(())
    })
}

/// Runs something that needs COM in the way that dialogs want it.
fn in_apartment<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    // SAFETY: balanced by `CoUninitialize` below, after `work` has released
    // every object. No pointer is passed.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let result = work();
    // SAFETY: balances the successful call above, on the same thread.
    unsafe { CoUninitialize() };
    result
}

fn ask(title: PCWSTR, options: FILEOPENDIALOGOPTIONS) -> Result<Vec<PathBuf>> {
    let kinds = [
        COMDLG_FILTERSPEC {
            pszName: w!("Videos and sound"),
            pszSpec: w!(
                "*.mp4;*.m4v;*.mov;*.mkv;*.webm;*.avi;*.wmv;*.mp3;*.m4a;*.aac;*.wav;*.flac;*.wma"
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

fn explorer(option: &str, path: &Path) -> io::Result<()> {
    // Quotes cannot occur in Windows file names, so quoting is enough. The
    // program is given by its full path, so no other one can take its place.
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    Command::new(Path::new(&windows).join("explorer.exe"))
        .raw_arg(format!("{option}\"{}\"", path.display()))
        .spawn()
        .map(drop)
}
