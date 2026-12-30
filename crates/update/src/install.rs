//! Replaces the running program. Windows does not let a running program be
//! overwritten, but it can be renamed.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// A version that fails to start does so within this time.
const PROBATION: Duration = Duration::from_secs(6);

/// Where the version before this one is kept.
fn previous(program: &Path) -> PathBuf {
    program.with_extension("previous.exe")
}

/// Puts `new` in the place of `program`, which is kept beside it. If anything
/// fails, `program` stays as it was.
pub fn swap(program: &Path, new: &[u8]) -> io::Result<()> {
    let folder = program.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::Builder::new()
        .prefix(".slipstream-update-")
        .suffix(".tmp")
        .tempfile_in(folder)?;
    file.write_all(new)?;
    file.as_file().sync_all()?;
    let previous = previous(program);
    std::fs::rename(program, &previous)?;
    if let Err(e) = file.persist_noclobber(program) {
        std::fs::rename(&previous, program)?;
        return Err(e.error);
    }
    Ok(())
}

/// Starts the program and watches its first seconds. Returns whether it is
/// well, which includes having been closed by the user.
pub fn start(program: &Path, args: &[OsString]) -> io::Result<bool> {
    let mut child = Command::new(program).args(args).spawn()?;
    let started = Instant::now();
    while started.elapsed() < PROBATION {
        if let Some(status) = child.try_wait()? {
            return Ok(status.success());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(true)
}

/// Undoes [`swap`], once the new version has ended.
pub fn go_back(program: &Path) -> io::Result<()> {
    let previous = previous(program);
    let mut tries = 0;
    loop {
        match std::fs::rename(&previous, program) {
            // Virus scanners can hold on to a new program for a moment.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}
