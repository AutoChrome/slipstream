//! Updates a stand-in program while it runs, using small programs that come
//! with Windows.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use slipstream_update::{go_back, start, swap};

fn system(name: &str) -> PathBuf {
    let windows = std::env::var_os("SystemRoot").unwrap();
    Path::new(&windows).join("System32").join(name)
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_running_program_is_replaced_and_brought_back() {
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join("app.exe");
    // `sort` waits for its input, so it is still running during the update.
    let old = std::fs::read(system("sort.exe")).unwrap();
    std::fs::write(&program, &old).unwrap();
    let mut running = Command::new(&program)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();

    // `where` ends with an error if it is not told what to look for.
    let broken = std::fs::read(system("where.exe")).unwrap();
    swap(&program, &broken).unwrap();
    assert!(std::fs::read(&program).unwrap() == broken);
    assert_eq!(names(folder.path()), ["app.exe", "app.previous.exe"]);
    assert!(!start(&program, &[]).unwrap());
    go_back(&program).unwrap();
    assert!(std::fs::read(&program).unwrap() == old);
    assert_eq!(names(folder.path()), ["app.exe"]);
    assert!(running.try_wait().unwrap().is_none());

    // One that works, twice, so that an older copy is replaced as well.
    let good = std::fs::read(system("whoami.exe")).unwrap();
    swap(&program, &good).unwrap();
    assert!(start(&program, &["/?".into()]).unwrap());
    drop(running.stdin.take());
    running.wait().unwrap();
    swap(&program, &old).unwrap();
    assert!(std::fs::read(folder.path().join("app.previous.exe")).unwrap() == good);
}

#[test]
fn a_program_that_cannot_run_is_an_error() {
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join("app.exe");
    std::fs::write(&program, "old").unwrap();
    swap(&program, b"not a program").unwrap();
    assert!(start(&program, &[]).is_err());
    go_back(&program).unwrap();
    assert_eq!(std::fs::read(&program).unwrap(), b"old");
}

#[test]
#[ignore = "asks GitHub for the newest release"]
fn the_newest_release_is_valid() {
    let release = slipstream_update::check("0.0.0".parse().unwrap())
        .unwrap()
        .expect("there is a release");
    let program = slipstream_update::download(&release, |_| {}).unwrap();
    assert!(program.starts_with(b"MZ"));
    assert!(slipstream_update::check(release.version).unwrap().is_none());
}
