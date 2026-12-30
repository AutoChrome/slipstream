//! Sound effects and memes that can be dropped into a video. Some come with
//! Slipstream, and anyone can add their own.
//!
//! They are plain files in folders, because projects refer to files. Each
//! folder is shown as a group.
#![forbid(unsafe_code)]

use std::io;
use std::path::{Path, PathBuf};

use slipstream_core::output::{replace_file, write_new_file};

/// Larger files are footage rather than something to drop in.
const MAX_BYTES: u64 = 200 << 20;
const MAX_ITEMS: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sounds,
    Memes,
}

impl Kind {
    const ALL: [Self; 2] = [Self::Sounds, Self::Memes];

    fn folder(self) -> &'static str {
        match self {
            Self::Sounds => "Sounds",
            Self::Memes => "Memes",
        }
    }

    /// Where files go that the user adds.
    pub fn own_group(self) -> &'static str {
        match self {
            Self::Sounds => "My sounds",
            Self::Memes => "My memes",
        }
    }

    fn accepts(self, path: &Path) -> bool {
        let extensions: &[&str] = match self {
            Self::Sounds => &["aac", "flac", "m4a", "mp3", "wav", "wma"],
            Self::Memes => &[
                "avi", "gif", "jpeg", "jpg", "m4v", "mkv", "mov", "mp4", "png", "webm", "webp",
                "wmv",
            ],
        };
        path.extension()
            .is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
    }
}

struct BuiltIn {
    kind: Kind,
    group: &'static str,
    file: &'static str,
    bytes: &'static [u8],
}

static BUILT_IN: &[BuiltIn] = &include!(concat!(env!("OUT_DIR"), "/built_in.rs"));

impl BuiltIn {
    fn path(&self, root: &Path) -> PathBuf {
        root.join(self.kind.folder())
            .join(self.group)
            .join(self.file)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    pub name: String,
    pub group: String,
    /// Added by the user.
    pub is_own: bool,
}

/// Writes what comes with Slipstream to disk, where it is not there yet.
pub fn unpack(root: &Path) -> io::Result<()> {
    for item in BUILT_IN {
        let path = item.path(root);
        let is_there = std::fs::metadata(&path).is_ok_and(|m| m.len() == item.bytes.len() as u64);
        if !is_there {
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            replace_file(&path, item.bytes)?;
        }
    }
    Ok(())
}

pub fn folder(root: &Path, kind: Kind) -> PathBuf {
    root.join(kind.folder())
}

/// Everything of one kind, the user's own first, sorted by group and name.
pub fn list(root: &Path, kind: Kind) -> Vec<Item> {
    let folder = folder(root, kind);
    let mut items = vec![];
    // Files that were put right into the folder count as the user's own.
    collect(&folder, kind, kind.own_group(), &mut items);
    for entry in entries(&folder) {
        if entry.is_dir()
            && let Some(name) = entry.file_name()
        {
            collect(&entry, kind, &name.to_string_lossy(), &mut items);
        }
    }
    let built_in: Vec<_> = BUILT_IN.iter().map(|b| b.path(root)).collect();
    for item in &mut items {
        item.is_own = !built_in.contains(&item.path);
    }
    let own = kind.own_group();
    items.sort_by_cached_key(|i| {
        let group = i.group.to_lowercase();
        (i.group != own, group, i.name.to_lowercase())
    });
    items.truncate(MAX_ITEMS);
    items
}

fn entries(folder: &Path) -> impl Iterator<Item = PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.map(|e| e.path())
}

fn collect(folder: &Path, kind: Kind, group: &str, items: &mut Vec<Item>) {
    let files = entries(folder).filter(|p| kind.accepts(p) && p.is_file());
    items.extend(files.filter_map(|path| {
        Some(Item {
            name: path.file_stem()?.to_string_lossy().into_owned(),
            group: group.into(),
            is_own: false,
            path,
        })
    }));
}

/// Copies a file into the library.
pub fn import(root: &Path, kind: Kind, file: &Path) -> io::Result<PathBuf> {
    let refuse = |why: &str| Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    if !kind.accepts(file) {
        return refuse(match kind {
            Kind::Sounds => "it is not a sound file",
            Kind::Memes => "it is not an image or a video",
        });
    }
    if std::fs::metadata(file)?.len() > MAX_BYTES {
        return refuse("it is too large for the library");
    }
    let target = folder(root, kind).join(kind.own_group());
    std::fs::create_dir_all(&target)?;
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let extension = file.extension().unwrap_or_default().to_string_lossy();
    write_new_file(&target, &stem, &extension.to_lowercase(), |out| {
        io::copy(&mut std::fs::File::open(file)?, out).map(drop)
    })
}

/// Deletes what [`unpack`] wrote, and folders that are empty after that. What
/// the user added is kept.
pub fn remove_built_in(root: &Path) {
    for item in BUILT_IN {
        let path = item.path(root);
        let _ = std::fs::remove_file(&path);
        // Fails, as it should, while there is something in it.
        let _ = std::fs::remove_dir(path.parent().unwrap_or(root));
    }
    for kind in Kind::ALL {
        let _ = std::fs::remove_dir(folder(root, kind));
    }
    let _ = std::fs::remove_dir(root);
}

#[cfg(test)]
mod tests {
    use super::*;
    use slipstream_media::{is_image, probe};
    use slipstream_win::MediaRuntime;

    #[test]
    fn everything_that_comes_along_can_be_used() {
        let _runtime = MediaRuntime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        unpack(&root).unwrap();
        let sounds = list(&root, Kind::Sounds);
        assert!(sounds.len() >= 25 && sounds.iter().all(|i| !i.is_own));
        for item in &sounds {
            let media = probe(&item.path).unwrap();
            let seconds = media.length.as_secs_f64();
            let is_short = (0.03..6.0).contains(&seconds);
            assert!(is_short, "{}: {seconds}", item.name);
            assert!(media.picture.is_none() && media.sounds.len() == 1);
        }
        let memes = list(&root, Kind::Memes);
        assert!(memes.len() >= 25);
        for item in &memes {
            assert!(is_image(&item.path), "{}", item.name);
        }
        // Reading them all is slow without optimisation.
        for item in memes.iter().step_by(5) {
            assert!(probe(&item.path).unwrap().is_image(), "{}", item.name);
        }
    }

    #[test]
    fn own_files_are_added_and_survive() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        unpack(&root).unwrap();
        let sound = dir.path().join("Yell.WAV");
        std::fs::write(&sound, "x").unwrap();
        let first = import(&root, Kind::Sounds, &sound).unwrap();
        let second = import(&root, Kind::Sounds, &sound).unwrap();
        assert!(first != second && first.ends_with("My sounds/Yell.wav"));
        assert!(import(&root, Kind::Memes, &sound).is_err());
        let own = &list(&root, Kind::Sounds)[..2];
        assert!(own.iter().all(|i| i.is_own && i.group == "My sounds"));

        // A damaged one is replaced, and groups are just folders.
        let damaged = BUILT_IN[0].path(&root);
        std::fs::write(&damaged, "").unwrap();
        unpack(&root).unwrap();
        assert_eq!(std::fs::read(damaged).unwrap(), BUILT_IN[0].bytes);
        let group = folder(&root, Kind::Memes).join("Cats");
        std::fs::create_dir(&group).unwrap();
        std::fs::write(group.join("Cat.png"), "x").unwrap();
        let cat = list(&root, Kind::Memes)
            .into_iter()
            .find(|i| i.group == "Cats");
        assert!(cat.unwrap().is_own);

        remove_built_in(&root);
        assert!(first.exists() && group.join("Cat.png").exists());
        assert_eq!(list(&root, Kind::Memes).len(), 1);
        assert_eq!(list(&root, Kind::Sounds).len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
        unpack(&root).unwrap();
        remove_built_in(&root);
        assert!(!root.exists());
    }
}
