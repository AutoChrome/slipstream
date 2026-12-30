//! Finding the processes of applications by name, also those without a window,
//! such as a chat program that sits beside the clock.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use slipstream_core::app_name::compare;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
use windows::core::Result;

use crate::app::{AppNames, open_apps, program_of};

const INTERVAL: Duration = Duration::from_secs(1);
/// Longer chains of parents are a mistake, as numbers are used again.
const MOST_PARENTS: usize = 32;

struct Process {
    id: u32,
    parent: u32,
    /// Such as "RuneLite.exe".
    file: String,
}

/// Keeps looking for applications on a thread of its own until dropped.
pub struct AppProcesses {
    found: Arc<Mutex<Option<Vec<u32>>>>,
    /// Dropping it ends the thread.
    _running: Sender<()>,
}

impl AppProcesses {
    /// `wanted` are names that only have to be close. Those that are also close
    /// to `unwanted` are left out.
    pub fn watch(wanted: Vec<String>, unwanted: Option<String>) -> std::io::Result<Self> {
        let (running, stopped) = channel();
        let found = Arc::new(Mutex::new(None));
        let result = Arc::clone(&found);
        std::thread::Builder::new()
            .name("app finder".into())
            .spawn(move || {
                let mut finder = Finder::default();
                loop {
                    // If Windows cannot say, what was found last still holds.
                    if let Ok(ids) = finder.find(&wanted, unwanted.as_deref()) {
                        *result.lock().unwrap_or_else(PoisonError::into_inner) = Some(ids);
                    }
                    if stopped.recv_timeout(INTERVAL) != Err(RecvTimeoutError::Timeout) {
                        return;
                    }
                }
            })?;
        Ok(Self {
            found,
            _running: running,
        })
    }

    /// The first process of each application. Others were started by those.
    /// `None` until it has looked once.
    pub fn found(&self) -> Option<Vec<u32>> {
        let found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        found.clone()
    }
}

#[derive(Default)]
struct Finder {
    names: AppNames,
    /// By number and file, as numbers are used again.
    programs: HashMap<(u32, String), Option<PathBuf>>,
}

impl Finder {
    fn find(&mut self, wanted: &[String], unwanted: Option<&str>) -> Result<Vec<u32>> {
        let all = processes()?;
        self.programs
            .retain(|(id, file), _| all.iter().any(|p| p.id == *id && p.file == *file));
        // Some, such as those in Java, are only known by their window.
        let mut titles: HashMap<u32, String> = HashMap::new();
        for app in open_apps(&mut self.names) {
            if app.file.is_none() {
                titles.insert(process_of(app.window), app.name);
            }
        }
        let is_named = |names: &[Option<&str>], wanted: &str| {
            let mut names = names.iter().flatten();
            names.any(|n| compare(wanted, n).is_some())
        };
        let mut matching = vec![];
        for process in &all {
            if process.id == 0 || process.id == std::process::id() {
                continue;
            }
            let key = (process.id, process.file.clone());
            let program = self.programs.entry(key).or_insert_with(|| {
                // Not allowed for parts of Windows, which do not matter.
                program_of(process.id)
            });
            let name = program.as_ref().and_then(|p| self.names.of_program(p));
            let names = [
                Some(process.file.as_str()),
                name.as_deref(),
                titles.get(&process.id).map(String::as_str),
            ];
            if wanted.iter().any(|w| is_named(&names, w))
                && !unwanted.is_some_and(|u| is_named(&names, u))
            {
                matching.push(process.id);
            }
        }
        Ok(first_of_each(&all, &matching))
    }
}

/// Leaves out those that another of them has started, directly or not.
fn first_of_each(all: &[Process], matching: &[u32]) -> Vec<u32> {
    let parents: HashMap<u32, u32> = all.iter().map(|p| (p.id, p.parent)).collect();
    let is_first = |id: &u32| {
        let next = |id: &u32| parents.get(id).copied();
        let mut above = std::iter::successors(next(id), next).take(MOST_PARENTS);
        !above.any(|parent| parent != *id && matching.contains(&parent))
    };
    matching.iter().copied().filter(is_first).collect()
}

fn process_of(window: crate::WindowId) -> u32 {
    let mut id = 0;
    let window = windows::Win32::Foundation::HWND(window.0 as *mut _);
    // SAFETY: accepts a window that has just closed, and `id` is writable.
    unsafe { GetWindowThreadProcessId(window, Some(&mut id)) };
    id
}

fn processes() -> Result<Vec<Process>> {
    let mut all = vec![];
    // SAFETY: the entry states its own size, as Windows requires, and the
    // handle is closed once.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut result = Process32FirstW(snapshot, &mut entry);
        while result.is_ok() {
            let name = entry.szExeFile;
            let length = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            all.push(Process {
                id: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                file: String::from_utf16_lossy(&name[..length]),
            });
            result = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_process_of_an_app_counts() {
        let process = |id, parent| Process {
            id,
            parent,
            file: String::new(),
        };
        // 5 and 6 claim to have started each other.
        let all = [
            process(1, 0),
            process(2, 1),
            process(3, 2),
            process(4, 3),
            process(5, 6),
            process(6, 5),
        ];
        assert_eq!(first_of_each(&all, &[2, 3, 4]), [2]);
        assert_eq!(first_of_each(&all, &[2, 4]), [2]);
        assert_eq!(first_of_each(&all, &[3, 1]), [1]);
        assert_eq!(first_of_each(&all, &[5]), [5]);
    }

    #[test]
    fn running_programs_are_found_by_name() {
        let mut child = std::process::Command::new("ping")
            .args(["-n", "20", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut finder = Finder::default();
        let found = finder.find(&["ping".into()], None).unwrap();
        let none = finder.find(&["ping".into()], Some("PING.EXE")).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(found.contains(&child.id()));
        assert!(none.is_empty());
    }
}
