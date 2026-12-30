use std::path::Path;

use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::core::HSTRING;

/// Bytes the user can still write to the drive that holds `path`.
pub fn free_space(path: &Path) -> Option<u64> {
    let folder = if path.is_dir() { path } else { path.parent()? };
    let mut free = 0;
    // SAFETY: the string and `free` live through the call.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder), Some(&mut free), None, None).ok()? };
    Some(free)
}
