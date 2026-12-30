//! Crash-safe file output and filename handling.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf, Prefix};

const TEMP_PREFIX: &str = ".slipstream-";
const TEMP_SUFFIX: &str = ".tmp";
const MAX_STEM_CHARS: usize = 64;

/// Turns arbitrary text into a filename stem that is valid on Windows.
///
/// The result never contains a path separator and is never empty.
pub fn sanitise_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(MAX_STEM_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "Slipstream".into();
    }
    if is_reserved_device_name(trimmed) {
        return format!("_{trimmed}");
    }
    trimmed.into()
}

fn is_reserved_device_name(s: &str) -> bool {
    let s = s.to_ascii_uppercase();
    if matches!(s.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    s.strip_prefix("COM")
        .or_else(|| s.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("the output folder must be a full path on a local drive, such as D:\\Clips")]
    NotLocalAbsolute,
    #[error("the output folder must not contain \"..\"")]
    Traversal,
}

/// Accepts only `X:\...` paths. Network shares are refused because Slipstream
/// is offline-only, and device paths because they bypass normal path rules.
pub fn validate_output_dir(path: &Path) -> Result<(), PathError> {
    let mut parts = path.components();
    let on_drive =
        matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)));
    if !on_drive || parts.next() != Some(Component::RootDir) {
        return Err(PathError::NotLocalAbsolute);
    }
    if parts.any(|c| !matches!(c, Component::Normal(_))) {
        return Err(PathError::Traversal);
    }
    Ok(())
}

/// Writes `dir\stem.ext` so that the final name only ever refers to a complete
/// file. An existing file is never overwritten; ` (2)` and so on is added.
///
/// If `write` fails, the temporary file is removed.
pub fn write_new_file<E: From<io::Error>>(
    dir: &Path,
    stem: &str,
    ext: &str,
    write: impl FnOnce(&mut File) -> Result<(), E>,
) -> Result<PathBuf, E> {
    let stem = sanitise_stem(stem);
    let mut temp = temp_in(dir)?;
    write(temp.as_file_mut())?;
    temp.as_file().sync_all()?;

    for n in 1..10_000 {
        let target = dir.join(numbered(&stem, n, ext));
        match temp.persist_noclobber(&target) {
            Ok(_) => return Ok(target),
            Err(e) if target.try_exists()? => temp = e.file,
            Err(e) => return Err(e.error.into()),
        }
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists).into())
}

/// Creates `dir\stem.ext` for a file that is written over a long time. As with
/// [`write_new_file`], an existing file is never touched.
pub fn create_new_file(dir: &Path, stem: &str, ext: &str) -> io::Result<(File, PathBuf)> {
    let stem = sanitise_stem(stem);
    for n in 1..10_000 {
        let path = dir.join(numbered(&stem, n, ext));
        match File::create_new(&path) {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Gives a file a new name in the same folder, without replacing another.
pub fn rename_file(path: &Path, stem: &str) -> io::Result<PathBuf> {
    let dir = path.parent().unwrap_or(Path::new(""));
    let ext = path.extension().unwrap_or_default().to_string_lossy();
    let target = dir.join(format!("{}.{ext}", sanitise_stem(stem)));
    if target == path {
        return Ok(target);
    }
    // Changing only upper and lower case finds the file itself.
    let is_same = target
        .to_string_lossy()
        .eq_ignore_ascii_case(&path.to_string_lossy());
    if !is_same && target.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(path, &target)?;
    Ok(target)
}

fn numbered(stem: &str, n: u32, ext: &str) -> String {
    if n == 1 {
        format!("{stem}.{ext}")
    } else {
        format!("{stem} ({n}).{ext}")
    }
}

/// Atomically replaces a small file, such as the configuration.
pub fn replace_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    std::fs::create_dir_all(dir)?;
    let mut temp = temp_in(dir)?;
    temp.write_all(contents)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn temp_in(dir: &Path) -> io::Result<tempfile::NamedTempFile> {
    // Same folder as the target, because a rename across volumes is a copy.
    tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .suffix(TEMP_SUFFIX)
        .tempfile_in(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        for body in ["a", "b"] {
            write_new_file::<io::Error>(dir.path(), "clip", "mp4", |f| {
                f.write_all(body.as_bytes())
            })
            .unwrap();
        }
        assert_eq!(names(dir.path()), ["clip (2).mp4", "clip.mp4"]);
        assert_eq!(std::fs::read(dir.path().join("clip.mp4")).unwrap(), b"a");
    }

    #[test]
    fn failed_write_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let r = write_new_file::<io::Error>(dir.path(), "clip", "mp4", |f| {
            f.write_all(b"partial")?;
            Err(io::ErrorKind::StorageFull.into())
        });
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::StorageFull);
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn output_dir_rules() {
        for good in [r"D:\Clips", r"C:\Users\me\Videos\Slipstream"] {
            assert_eq!(validate_output_dir(Path::new(good)), Ok(()), "{good}");
        }
        for bad in [
            "Clips",
            r"\Clips",
            "D:Clips",
            r"\\nas\clips",
            r"\\.\PhysicalDrive0",
            r"\\?\C:\Clips",
            "",
        ] {
            assert_eq!(
                validate_output_dir(Path::new(bad)),
                Err(PathError::NotLocalAbsolute),
                "{bad}"
            );
        }
        assert_eq!(
            validate_output_dir(Path::new(r"C:\Clips\..\Windows")),
            Err(PathError::Traversal)
        );
    }

    #[test]
    fn reserved_names_are_escaped() {
        assert_eq!(sanitise_stem("nul"), "_nul");
        assert_eq!(sanitise_stem("COM1"), "_COM1");
        assert_eq!(sanitise_stem("..\\..\\evil"), "______evil");
        assert_eq!(sanitise_stem("  "), "Slipstream");
    }

    proptest! {
        #[test]
        fn stem_is_always_one_plain_component(raw in ".*") {
            let s = sanitise_stem(&raw);
            prop_assert!(!s.is_empty() && s.chars().count() <= MAX_STEM_CHARS + 1);
            let p = Path::new(&s);
            prop_assert_eq!(p.components().collect::<Vec<_>>(), vec![Component::Normal(p.as_os_str())]);
            prop_assert!(!s.contains(['.', ':', '/', '\\']) && !s.ends_with(' '));
        }
    }
}
