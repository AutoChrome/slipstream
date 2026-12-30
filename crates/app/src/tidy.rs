//! Finds old clips that nobody seems to want, if the user asked for that.
//!
//! It errs on the side of keeping: a star, a tag, a new name or a place in a project
//! all mean that a clip matters to someone.

use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use slipstream_mp4::{read_facts, track_facts};
use slipstream_project::Project;

use crate::clips::{SavedFile, all};

const DAY: Duration = Duration::from_secs(86_400);

/// The clips that are older than `days` and may go.
pub fn old_clips(folder: &Path, projects: &Path, days: u32) -> Vec<SavedFile> {
    // Without knowing what every project uses, nothing is safe.
    let Some(used) = used_files(projects) else {
        return vec![];
    };
    let Some(oldest) = SystemTime::now().checked_sub(DAY * days) else {
        return vec![];
    };
    let mut old = all(folder);
    old.retain(|f| f.modified < oldest && has_own_name(&f.name));
    old.retain(|f| !used.contains(&key(&f.path)) && is_plain_clip(&f.path));
    old
}

/// Gives how many were removed. One that cannot be is tried again another day.
pub fn tidy(
    folder: &Path,
    projects: &Path,
    days: u32,
    remove: impl Fn(&Path) -> Result<(), String>,
) -> usize {
    let old = old_clips(folder, projects, days);
    old.iter().filter(|f| remove(&f.path).is_ok()).count()
}

/// Windows does not tell capitals from small letters.
fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn used_files(projects: &Path) -> Option<HashSet<String>> {
    let entries = match std::fs::read_dir(projects) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(HashSet::new()),
        Err(_) => return None,
    };
    let mut used = HashSet::new();
    for entry in entries {
        let path: PathBuf = entry.ok()?.path();
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
        {
            let project = Project::load(&path).ok()?;
            used.extend(project.clips().map(|c| key(&c.media.path)));
        }
    }
    Some(used)
}

/// Whether a name still ends with the date and time that it was given.
fn has_own_name(name: &str) -> bool {
    const PATTERN: &[u8] = b" 0000-00-00 00-00-00";
    let name = name.as_bytes();
    let Some(from) = name.len().checked_sub(PATTERN.len()) else {
        return false;
    };
    let fits = |(c, p): (&u8, &u8)| match p {
        b'0' => c.is_ascii_digit(),
        p => c == p,
    };
    name[from..].iter().zip(PATTERN).all(fits)
}

/// Whether it was made by Slipstream, and is not a favourite, tagged or an export.
fn is_plain_clip(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let is_wanted = read_facts(&mut file).map_or(true, |f| f.is_starred || !f.tags.is_empty());
    let tracks = track_facts(&mut file).unwrap_or_default();
    let is_ours = tracks.iter().any(|t| t.is_video && t.name == "Screen");
    let is_export = tracks.iter().any(|t| t.name == "Sound");
    is_ours && !is_export && !is_wanted
}

#[cfg(test)]
mod tests {
    use super::*;
    use slipstream_core::Ticks;
    use slipstream_mp4::{
        Clip, Sample, VideoConfig, VideoTrack, set_starred, set_tags, write_clip,
    };
    use slipstream_project::{Media, Picture};

    fn clip(folder: &Path, name: &str, days: u32) -> PathBuf {
        let path = folder.join(name).with_extension("mp4");
        let mut file = File::create_new(&path).unwrap();
        let header = [
            0, 0, 0, 1, 0x67, 100, 0, 40, 0xac, 0, 0, 0, 1, 0x68, 0xee, 0x3c,
        ];
        let video = VideoTrack {
            config: VideoConfig::h264(&header).unwrap(),
            width: 64,
            height: 64,
            samples: vec![Sample {
                pts: Ticks::ZERO,
                duration: Ticks::from_secs(1),
                keyframe: true,
                data: [0u8; 9],
            }],
        };
        let clip = Clip {
            start: Ticks::ZERO,
            end: Ticks::from_secs(1),
            video,
            audio: vec![],
        };
        write_clip(&mut file, clip).unwrap();
        file.set_modified(SystemTime::now() - DAY * days).unwrap();
        path
    }

    #[test]
    fn only_forgotten_clips_go() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, projects) = (dir.path().join("clips"), dir.path().join("projects"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&projects).unwrap();
        let old = clip(&folder, "Slipstream 2026-01-02 10-20-30", 40);
        clip(&folder, "Slipstream 2026-02-02 10-20-30", 20);
        clip(&folder, "My best fight", 40);
        let starred = clip(&folder, "Slipstream 2026-01-03 10-20-30", 40);
        let tagged = clip(&folder, "Slipstream 2026-01-06 10-20-30", 40);
        let used = clip(&folder, "Slipstream 2026-01-04 10-20-30", 40);
        // Not made here, whatever it is called.
        let other = folder.join("Holiday 2026-01-05 10-20-30.mp4");
        std::fs::write(&other, "something").unwrap();
        let file = File::options().write(true).open(&other).unwrap();
        file.set_modified(SystemTime::now() - DAY * 90).unwrap();

        let mut file = File::options().read(true).write(true).open(&starred);
        let file = file.as_mut().unwrap();
        let modified = file.metadata().unwrap().modified().unwrap();
        set_starred(file, true).unwrap();
        file.set_modified(modified).unwrap();
        let mut file = File::options().read(true).write(true).open(&tagged);
        let file = file.as_mut().unwrap();
        set_tags(file, &["Boss".into()]).unwrap();
        file.set_modified(modified).unwrap();
        let mut project = Project::new(640, 360, 30);
        let media = Media {
            path: used.to_string_lossy().to_uppercase().into(),
            length: Ticks::from_secs(1),
            picture: Some(Picture {
                width: 64,
                height: 64,
                fps: 30,
            }),
            sounds: vec![],
            shown_for: None,
            bookmarks: vec![],
        };
        project.add(media, 0, Ticks::ZERO);
        project.save(&projects.join("a.toml")).unwrap();

        let found = || -> Vec<PathBuf> {
            let old = old_clips(&folder, &projects, 30).into_iter();
            old.map(|f| f.path).collect()
        };
        assert_eq!(found(), std::slice::from_ref(&old));
        // A project that cannot be read might need any of them.
        std::fs::write(projects.join("b.toml"), "damaged").unwrap();
        assert!(found().is_empty());
        std::fs::remove_file(projects.join("b.toml")).unwrap();

        let remove = |p: &Path| std::fs::remove_file(p).map_err(|e| e.to_string());
        assert_eq!(tidy(&folder, &projects, 30, remove), 1);
        assert!(!old.exists() && starred.exists() && used.exists() && other.exists());
        assert_eq!(all(&folder).len(), 6);
    }
}
