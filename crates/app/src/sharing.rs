//! Sends a clip somewhere in the background: makes it fit, and uploads it.

use std::io;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use slipstream_editor::{Export, Plan, plan, probe};
use slipstream_publish::discord::{self, Webhook};
use slipstream_publish::youtube::{self, Account, Details};
use slipstream_publish::{PublishError, TIKTOK_UPLOAD_PAGE, YOUTUBE_UPLOAD_PAGE};
use slipstream_shell::{open_web_page, show_in_folder};
use slipstream_win::MediaRuntime;

/// Encoders sometimes miss the size they were asked for.
const TRIES: usize = 3;

#[derive(Clone)]
pub enum Task {
    Discord {
        webhook: Webhook,
        message: String,
        limit_mb: u32,
    },
    YouTube {
        account: Account,
        details: Details,
    },
    /// Opens a site's own upload page, and shows the file to drop there.
    Page(Site),
    /// Connects a YouTube account.
    Connect {
        client_id: String,
        client_secret: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Site {
    YouTube,
    TikTok,
}

impl Site {
    pub fn name(self) -> &'static str {
        match self {
            Self::YouTube => "YouTube",
            Self::TikTok => "TikTok",
        }
    }

    fn page(self) -> &'static str {
        match self {
            Self::YouTube => YOUTUBE_UPLOAD_PAGE,
            Self::TikTok => TIKTOK_UPLOAD_PAGE,
        }
    }
}

#[derive(Clone)]
pub enum Outcome {
    /// Text about it, and where it can be seen.
    Published(String, Option<String>),
    Handed(Site, PathBuf),
    Connected(Account),
}

#[derive(Clone, Default)]
pub struct Progress {
    pub stage: &'static str,
    /// From 0 to 1, if known.
    pub done: Option<f32>,
    pub result: Option<Result<Outcome, String>>,
    pub is_cancelled: bool,
    /// The account has to be connected again.
    pub needs_sign_in: bool,
}

/// Runs until done or dropped, which cancels it.
pub struct Sharing {
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Where files may be written.
pub struct Folders {
    /// Emptied afterwards.
    pub temporary: PathBuf,
    /// For copies that the user uploads.
    pub lasting: PathBuf,
}

impl Sharing {
    /// `changed` is called from another thread when there is progress.
    pub fn start(
        file: PathBuf,
        task: Task,
        folders: Folders,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let progress = Arc::new(Mutex::new(Progress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let work = Work {
            progress: progress.clone(),
            cancel: cancel.clone(),
            changed: Arc::new(changed),
            folders,
        };
        let thread = std::thread::Builder::new()
            .name("sharing".into())
            .spawn(move || {
                let result = work.run(&file, task);
                let _ = std::fs::remove_dir_all(&work.folders.temporary);
                let mut progress = lock(&work.progress);
                progress.is_cancelled = matches!(result, Err(Problem(PublishError::Cancelled)));
                progress.needs_sign_in = matches!(result, Err(Problem(PublishError::SignInAgain)));
                progress.result = Some(result.map_err(|e| e.0.to_string()));
                drop(progress);
                (work.changed)();
            })?;
        Ok(Self {
            progress,
            cancel,
            thread: Some(thread),
        })
    }

    pub fn progress(&self) -> Progress {
        lock(&self.progress).clone()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }
}

impl Drop for Sharing {
    fn drop(&mut self) {
        self.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(progress: &Mutex<Progress>) -> MutexGuard<'_, Progress> {
    progress.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Problem(PublishError);

impl From<PublishError> for Problem {
    fn from(e: PublishError) -> Self {
        Self(e)
    }
}

impl From<String> for Problem {
    fn from(e: String) -> Self {
        Self(PublishError::Refused(e))
    }
}

struct Work {
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    changed: Arc<dyn Fn() + Send + Sync>,
    folders: Folders,
}

impl Work {
    fn run(&self, file: &Path, task: Task) -> Result<Outcome, Problem> {
        match task {
            Task::Connect {
                client_id,
                client_secret,
            } => {
                let _ = self.report("Waiting for you to allow it in your browser", None);
                let is_cancelled = || self.cancel.load(Relaxed);
                let account = youtube::connect(&client_id, &client_secret, page, &is_cancelled)?;
                Ok(Outcome::Connected(account))
            }
            Task::Discord {
                webhook,
                message,
                limit_mb,
            } => {
                let most = u64::from(limit_mb) << 20;
                let ready = self.prepare(file, Some(most), true, &self.folders.temporary)?;
                discord::post(&webhook, &message, &ready, |done| {
                    self.report("Uploading to Discord", Some(done))
                })?;
                Ok(Outcome::Published("Posted to Discord".into(), None))
            }
            Task::YouTube { account, details } => {
                let ready = self.prepare(file, None, false, &self.folders.temporary)?;
                let video = youtube::upload(&account, &details, &ready, |done| {
                    self.report("Uploading to YouTube", Some(done))
                })?;
                let text = if video.was_made_private {
                    "Uploaded to YouTube, which made it private. It does that with videos from Google projects it has not checked. You can change it in YouTube Studio if YouTube lets you."
                } else {
                    "Uploaded to YouTube. It may take a few minutes until it can be watched."
                };
                Ok(Outcome::Published(text.into(), Some(video.link)))
            }
            Task::Page(site) => {
                let ready = self.prepare(file, None, true, &self.folders.lasting)?;
                let _ = page(site.page());
                if !cfg!(test) {
                    let _ = show_in_folder(&ready);
                }
                Ok(Outcome::Handed(site, ready))
            }
        }
    }

    fn report(&self, stage: &'static str, done: Option<f32>) -> ControlFlow<()> {
        if self.cancel.load(Relaxed) {
            return ControlFlow::Break(());
        }
        let mut progress = lock(&self.progress);
        let before = progress.done.unwrap_or(-1.0);
        let has_moved = (done.unwrap_or(-1.0) - before).abs() > 0.004;
        if progress.stage != stage || has_moved {
            (progress.stage, progress.done) = (stage, done);
            drop(progress);
            (self.changed)();
        }
        ControlFlow::Continue(())
    }

    /// Gives the clip itself, or a copy in `folder` that the site can use.
    fn prepare(
        &self,
        file: &Path,
        most: Option<u64>,
        everywhere: bool,
        folder: &Path,
    ) -> Result<PathBuf, Problem> {
        let _ = self.report("Getting the clip ready", None);
        let _runtime = MediaRuntime::new().map_err(|e| e.message())?;
        let media = probe(file).map_err(|e| e.to_string())?;
        let mut wanted = plan(file, &media, most, everywhere)?;
        let name = file.file_stem().unwrap_or_default().to_string_lossy();
        for _ in 0..TRIES {
            let Some((project, settings)) = wanted.export(&media, folder.to_owned(), &name) else {
                return Ok(file.to_owned());
            };
            std::fs::create_dir_all(folder).map_err(PublishError::from)?;
            let (wake, woken) = sync_channel(1);
            let export = Export::start(project, settings, move || {
                let _ = wake.try_send(());
            })
            .map_err(PublishError::from)?;
            let stage = if wanted == Plan::Mix {
                "Mixing the sound"
            } else {
                "Making a smaller copy"
            };
            let made = loop {
                let _ = woken.recv_timeout(Duration::from_millis(200));
                let progress = export.progress();
                if let Some(result) = progress.result {
                    break result?;
                }
                if self.report(stage, Some(progress.done)).is_break() {
                    return Err(Problem(PublishError::Cancelled));
                }
            };
            let bytes = std::fs::metadata(&made).map_or(0, |m| m.len());
            let Some(most) = most.filter(|most| bytes > *most) else {
                return Ok(made);
            };
            // Made just now, and of no use.
            let _ = std::fs::remove_file(&made);
            match &mut wanted {
                Plan::Encode { kbps, .. } => {
                    *kbps = (f64::from(*kbps) * most as f64 / bytes as f64 * 0.9) as u32;
                }
                _ => return Err("it could not be made small enough".to_owned().into()),
            }
        }
        Err("it could not be made small enough".to_owned().into())
    }
}

/// Never opens anything during tests.
pub fn page(address: &str) -> io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    let address = address.to_owned();
    let opened = std::thread::spawn(move || open_web_page(&address)).join();
    opened.unwrap_or_else(|_| Err(io::ErrorKind::Other.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything but the network.
    #[test]
    #[ignore = "needs ffmpeg and a GPU"]
    fn clips_are_made_ready_for_sites() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("Fight.mp4");
        // Noise is hard to compress, so this is far more than 20 MB.
        let status = std::process::Command::new("ffmpeg")
            .args("-v error -y -f lavfi -i nullsrc=s=1920x1080:r=60:d=8,geq=random(1)*255:128:128 -f lavfi -i sine=f=300:d=8 -f lavfi -i sine=f=900:d=8 -map 0 -map 1 -map 2 -pix_fmt yuv420p -c:v h264_nvenc -b:v 40M -g 60 -bf 0 -c:a aac".split_whitespace())
            .arg(&clip)
            .status()
            .unwrap();
        if !status.success() {
            // Without that encoder, the slower one.
            let status = std::process::Command::new("ffmpeg")
                .args("-v error -y -f lavfi -i nullsrc=s=1280x720:r=30:d=8,geq=random(1)*255:128:128 -f lavfi -i sine=f=300:d=8 -f lavfi -i sine=f=900:d=8 -map 0 -map 1 -map 2 -pix_fmt yuv420p -c:v libx264 -preset ultrafast -b:v 40M -g 30 -bf 0 -c:a aac".split_whitespace())
                .arg(&clip)
                .status()
                .unwrap();
            assert!(status.success());
        }
        let work = |cancel| Work {
            progress: Arc::default(),
            cancel: Arc::new(AtomicBool::new(cancel)),
            changed: Arc::new(|| {}),
            folders: Folders {
                temporary: dir.path().join("t"),
                lasting: dir.path().join("l"),
            },
        };
        let before = std::fs::read(&clip).unwrap();
        assert!(before.len() > 21 << 20, "{}", before.len());
        let work = work(false);
        let ready = |most, folder: &str| {
            let made = work.prepare(&clip, most, true, &dir.path().join(folder));
            made.map_err(|e| e.0.to_string()).unwrap()
        };
        let small = ready(Some(20 << 20), "t");
        let bytes = std::fs::metadata(&small).unwrap().len();
        assert!(bytes <= 20 << 20 && bytes > 5 << 20, "{bytes}");
        let _runtime = MediaRuntime::new().unwrap();
        let media = probe(&small).unwrap();
        assert_eq!(media.sounds.len(), 1);
        assert!((media.length.as_secs_f64() - 8.0).abs() < 0.1);

        // Both sounds are heard, and the picture is not touched.
        let mixed = ready(None, "l");
        assert_eq!(probe(&mixed).unwrap().sounds.len(), 1);
        let kept = std::fs::metadata(&mixed).unwrap().len() as f64 / before.len() as f64;
        assert!((0.98..1.02).contains(&kept), "{kept}");
        assert!(std::fs::read(&clip).unwrap() == before);
    }
}
