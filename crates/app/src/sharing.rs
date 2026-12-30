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
use slipstream_publish::google::{self, Account, Service};
use slipstream_publish::youtube::{self, Details};
use slipstream_publish::{
    DRIVE_PAGE, PublishError, TIKTOK_UPLOAD_PAGE, YOUTUBE_UPLOAD_PAGE, drive,
};
use slipstream_shell::{open_web_page, show_in_folder};
use slipstream_win::MediaRuntime;

/// Encoders sometimes miss the size they were asked for.
const TRIES: usize = 3;

/// A Discord channel to post to.
#[derive(Clone)]
pub struct Target {
    pub webhook: Webhook,
    pub name: String,
    pub limit_mb: u32,
}

/// What became of a post to one channel.
#[derive(Clone)]
pub struct Delivery {
    pub target: Target,
    pub result: Result<(), String>,
}

#[derive(Clone)]
pub enum Task {
    Discord {
        targets: Vec<Target>,
        message: String,
    },
    YouTube {
        account: Account,
        details: Details,
    },
    Drive {
        account: Account,
        details: drive::Details,
        /// Every sound track, although Drive plays only the first.
        keeps_tracks: bool,
    },
    /// Opens a site's own upload page, and shows the file to drop there.
    Page(Site),
    /// Connects a Google account.
    Connect {
        service: Service,
        client_id: String,
        client_secret: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Site {
    YouTube,
    Drive,
    TikTok,
}

impl Site {
    pub fn name(self) -> &'static str {
        match self {
            Self::YouTube => "YouTube",
            Self::Drive => "Google Drive",
            Self::TikTok => "TikTok",
        }
    }

    fn page(self) -> &'static str {
        match self {
            Self::YouTube => YOUTUBE_UPLOAD_PAGE,
            Self::Drive => DRIVE_PAGE,
            Self::TikTok => TIKTOK_UPLOAD_PAGE,
        }
    }
}

#[derive(Clone)]
pub enum Outcome {
    /// Text about it, and where it can be seen.
    Published(String, Option<String>),
    /// At least one channel has it.
    Posted(Vec<Delivery>),
    Handed(Site, PathBuf),
    Connected(Service, Account),
}

#[derive(Clone, Default)]
pub struct Progress {
    pub stage: String,
    /// From 0 to 1, if known.
    pub done: Option<f32>,
    pub result: Option<Result<Outcome, String>>,
    pub is_cancelled: bool,
    /// The account that has to be connected again.
    pub needs_sign_in: Option<Service>,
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
                progress.needs_sign_in = match result {
                    Err(Problem(PublishError::SignInAgain(service))) => Some(service),
                    _ => None,
                };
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

    /// Has ended like this, without doing anything.
    #[cfg(test)]
    pub fn pretend(outcome: Outcome) -> Self {
        let progress = Progress {
            result: Some(Ok(outcome)),
            ..Progress::default()
        };
        Self {
            progress: Arc::new(Mutex::new(progress)),
            cancel: Arc::default(),
            thread: None,
        }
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
                service,
                client_id,
                client_secret,
            } => {
                let _ = self.report("Waiting for you to allow it in your browser", None);
                let is_cancelled = || self.cancel.load(Relaxed);
                let account =
                    google::connect(service, &client_id, &client_secret, page, &is_cancelled)?;
                Ok(Outcome::Connected(service, account))
            }
            Task::Discord { targets, message } => {
                let prepare = |limit_mb: u32| {
                    let folder = self.folders.temporary.join(limit_mb.to_string());
                    self.prepare(file, Some(u64::from(limit_mb) << 20), true, &folder)
                };
                self.post_to_all(targets, prepare, |target, file, progress| {
                    discord::post(&target.webhook, &message, file, progress)
                })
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
            Task::Drive {
                account,
                details,
                keeps_tracks,
            } => {
                let ready = match keeps_tracks {
                    true => file.to_owned(),
                    false => self.prepare(file, None, false, &self.folders.temporary)?,
                };
                let uploaded = drive::upload(&account, &details, &ready, |done| {
                    self.report("Uploading to Google Drive", Some(done))
                })?;
                let text = match uploaded.not_shared {
                    Some(reason) => format!(
                        "Uploaded to Google Drive, but only you can open it: {}.",
                        reason.trim_end_matches('.')
                    ),
                    None if details.is_shared => {
                        "Uploaded to Google Drive. Anyone with the link can watch it.".into()
                    }
                    None => "Uploaded to Google Drive. Only you can open it.".into(),
                };
                Ok(Outcome::Published(text, Some(uploaded.link)))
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

    /// One channel after the other. A problem with one does not keep the clip
    /// from the rest. Fails if none of them got it.
    fn post_to_all(
        &self,
        mut targets: Vec<Target>,
        prepare: impl Fn(u32) -> Result<PathBuf, Problem>,
        post: impl Fn(
            &Target,
            &Path,
            &mut dyn FnMut(f32) -> ControlFlow<()>,
        ) -> Result<(), PublishError>,
    ) -> Result<Outcome, Problem> {
        // The best quality first, as a file for a strict server also suits the
        // others, but should not have to do for them.
        targets.sort_by_key(|t| std::cmp::Reverse(t.limit_mb));
        let count = targets.len();
        let mut ready: Option<(u32, Result<PathBuf, String>)> = None;
        let mut deliveries: Vec<Delivery> = vec![];
        let mut is_cancelled = false;
        for (n, target) in targets.into_iter().enumerate() {
            let most = u64::from(target.limit_mb) << 20;
            let fits = ready.as_ref().is_some_and(|(limit, file)| match file {
                Ok(file) => std::fs::metadata(file).is_ok_and(|m| m.len() <= most),
                Err(_) => *limit == target.limit_mb,
            });
            if !fits && !is_cancelled {
                let file = match prepare(target.limit_mb) {
                    Err(Problem(PublishError::Cancelled)) => {
                        is_cancelled = true;
                        Err(String::new())
                    }
                    file => file.map_err(|e| e.0.to_string()),
                };
                ready = Some((target.limit_mb, file));
            }
            let result = match &ready {
                _ if is_cancelled => Err("stopped before it was posted".into()),
                Some((_, Ok(file))) => {
                    let stage = match count {
                        1 => format!("Uploading to {}", target.name),
                        _ => format!("Uploading to {} ({} of {count})", target.name, n + 1),
                    };
                    let mut progress = |done| self.report(&stage, Some(done));
                    match post(&target, file, &mut progress) {
                        Err(PublishError::Cancelled) => {
                            is_cancelled = true;
                            Err("stopped before it was posted".into())
                        }
                        result => result.map_err(|e| e.to_string()),
                    }
                }
                Some((_, Err(reason))) => Err(reason.clone()),
                None => Err("the clip could not be prepared".into()),
            };
            deliveries.push(Delivery { target, result });
        }
        if deliveries.iter().any(|d| d.result.is_ok()) {
            return Ok(Outcome::Posted(deliveries));
        }
        if is_cancelled {
            return Err(Problem(PublishError::Cancelled));
        }
        let mut reasons: Vec<String> = vec![];
        for Delivery { target, result } in deliveries {
            let reason = result.err().unwrap_or_default();
            reasons.push(match count {
                1 => reason,
                _ => format!("{}: {reason}", target.name),
            });
        }
        Err(reasons.join("\n").into())
    }

    fn report(&self, stage: &str, done: Option<f32>) -> ControlFlow<()> {
        if self.cancel.load(Relaxed) {
            return ControlFlow::Break(());
        }
        let mut progress = lock(&self.progress);
        let before = progress.done.unwrap_or(-1.0);
        let has_moved = (done.unwrap_or(-1.0) - before).abs() > 0.004;
        if progress.stage != stage || has_moved {
            (progress.stage, progress.done) = (stage.into(), done);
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

    fn target(name: &str, limit_mb: u32) -> Target {
        let address = format!("https://discord.com/api/webhooks/12345/{}", "x".repeat(30));
        Target {
            webhook: Webhook::parse(&address).unwrap(),
            name: name.into(),
            limit_mb,
        }
    }

    #[test]
    fn a_clip_goes_to_every_channel() {
        let dir = tempfile::tempdir().unwrap();
        let work = Work {
            progress: Arc::default(),
            cancel: Arc::default(),
            changed: Arc::new(|| {}),
            folders: Folders {
                temporary: dir.path().join("t"),
                lasting: dir.path().join("l"),
            },
        };
        let targets = || {
            vec![
                target("small", 20),
                target("big", 100),
                target("gone", 100),
                target("same", 20),
            ]
        };
        // Full quality is 30 MB, which only one kind of server takes.
        let made = Mutex::new(vec![]);
        let prepare = |limit: u32| {
            made.lock().unwrap().push(limit);
            let path = dir.path().join(limit.to_string());
            let file = std::fs::File::create(&path).unwrap();
            file.set_len(if limit == 100 { 30 << 20 } else { 19 << 20 })
                .unwrap();
            Ok(path)
        };
        let posted = Mutex::new(vec![]);
        let outcome = work.post_to_all(targets(), prepare, |target, file, progress| {
            assert!(progress(1.0).is_continue());
            if target.name == "gone" {
                return Err(PublishError::Refused("deleted".into()));
            }
            let file = file.file_name().unwrap().to_string_lossy().into_owned();
            posted.lock().unwrap().push((target.name.clone(), file));
            Ok(())
        });
        let Ok(Outcome::Posted(deliveries)) = outcome else {
            panic!("nothing was posted");
        };
        assert_eq!(*made.lock().unwrap(), [100, 20]);
        let expected = [("big", "100"), ("small", "20"), ("same", "20")];
        assert_eq!(
            *posted.lock().unwrap(),
            expected.map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
        let failed: Vec<_> = deliveries.iter().filter(|d| d.result.is_err()).collect();
        assert_eq!((failed.len(), failed[0].target.name.as_str()), (1, "gone"));
        assert_eq!(lock(&work.progress).stage, "Uploading to same (4 of 4)");

        // Stopping keeps what has been posted, and posts no more.
        let count = Mutex::new(0);
        let outcome = work.post_to_all(targets(), prepare, |_, _, _| {
            *count.lock().unwrap() += 1;
            match *count.lock().unwrap() {
                1 => Ok(()),
                _ => Err(PublishError::Cancelled),
            }
        });
        assert_eq!(*count.lock().unwrap(), 2);
        assert!(
            matches!(outcome, Ok(Outcome::Posted(d)) if d.iter().filter(|d| d.result.is_ok()).count() == 1)
        );

        // If nobody got it, that is a failure with all the reasons.
        let refuse = |_: &Target, _: &Path, _: &mut dyn FnMut(f32) -> ControlFlow<()>| {
            Err(PublishError::Refused("no".into()))
        };
        let problem = work.post_to_all(targets(), prepare, refuse).err().unwrap();
        assert_eq!(problem.0.to_string().lines().count(), 4);
        let one = work
            .post_to_all(vec![target("a", 20)], prepare, refuse)
            .err()
            .unwrap();
        assert_eq!(one.0.to_string(), "no");
    }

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
