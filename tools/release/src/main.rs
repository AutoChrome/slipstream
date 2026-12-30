//! Makes a new version of Slipstream: checks and builds it, signs it, and
//! publishes it on GitHub, where installed copies find it.
//!
//!     cargo run -p release -- 0.2.0
//!
//! What is new has to be in `CHANGELOG.md` first. Add `--dry-run` to do
//! everything short of committing and publishing.
#![forbid(unsafe_code)]

use std::error::Error;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ed25519_dalek::SigningKey;
use slipstream_update::{MANIFEST, PROGRAM, PUBLIC_KEY, Release, SETUP, Version, sign};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["new-key"] => new_key(),
        [version] => release(version.parse()?, false),
        [version, "--dry-run"] => release(version.parse()?, true),
        _ => Err("usage: release <version> [--dry-run], or release new-key".into()),
    }
}

fn home() -> Result<PathBuf> {
    Ok(std::env::var_os("USERPROFILE")
        .ok_or("USERPROFILE is not set")?
        .into())
}

/// Outside the repository, so that it cannot be published by accident.
fn key_path() -> Result<PathBuf> {
    Ok(home()?.join(".slipstream-release").join("private-key.bin"))
}

fn new_key() -> Result<()> {
    let path = key_path()?;
    fs::create_dir_all(path.parent().ok_or("no folder")?)?;
    let mut key = [0; 32];
    getrandom::fill(&mut key)?;
    // Never replaces a key, as installed copies could not be updated any more.
    let mut file = fs::File::create_new(&path)?;
    std::io::Write::write_all(&mut file, &key)?;
    let public = SigningKey::from_bytes(&key).verifying_key().to_bytes();
    println!("The private key is in {}. Back it up.", path.display());
    println!("PUBLIC_KEY: {public:?}");
    Ok(())
}

fn read_key() -> Result<[u8; 32]> {
    let path = key_path()?;
    let key: [u8; 32] = fs::read(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .try_into()
        .map_err(|_| "the private key is damaged")?;
    if SigningKey::from_bytes(&key).verifying_key().to_bytes() != PUBLIC_KEY {
        return Err("the private key does not belong to PUBLIC_KEY".into());
    }
    Ok(key)
}

fn release(version: Version, is_dry_run: bool) -> Result<()> {
    let tag = format!("v{version}");
    let key = read_key()?;
    if !output("git", &["status", "--porcelain"])?.is_empty() {
        return Err("commit your changes first".into());
    }
    if output("git", &["branch", "--show-current"])? != "main" {
        return Err("releases are made from the main branch".into());
    }
    run("git", &["fetch", "--quiet", "--tags", "origin", "main"])?;
    if output("git", &["rev-list", "--count", "HEAD..origin/main"])? != "0" {
        return Err("GitHub has newer commits. Pull them first".into());
    }
    let newest = output("git", &["tag", "--list", "v*"])?
        .lines()
        .filter_map(|t| t.strip_prefix('v')?.parse::<Version>().ok())
        .max();
    if newest.is_some_and(|n| n >= version) {
        return Err(format!("{version} is not newer than the last release").into());
    }
    let notes = notes(&fs::read_to_string("CHANGELOG.md")?, version)
        .ok_or_else(|| format!("CHANGELOG.md says nothing about {version}"))?;

    let old = fs::read_to_string("Cargo.toml")?;
    fs::write("Cargo.toml", with_version(&old, version)?)?;
    let made = build(version, &notes, &key);
    if is_dry_run || made.is_err() {
        run("git", &["restore", "Cargo.toml", "Cargo.lock"])?;
    }
    let folder = made?;
    let [program, setup, manifest] = [PROGRAM, SETUP, MANIFEST].map(|name| folder.join(name));
    if is_dry_run {
        println!("Dry run. {} was not published.", program.display());
        return Ok(());
    }

    if !output("git", &["status", "--porcelain"])?.is_empty() {
        let message = format!("Release {version}");
        run("git", &["commit", "--quiet", "--all", "-m", &message])?;
    }
    run("git", &["tag", "--annotate", &tag, "-m", &tag])?;
    run("git", &["push", "--atomic", "origin", "main", &tag])?;
    let notes_file = folder.join("notes.md");
    fs::write(&notes_file, &notes)?;
    let title = format!("Slipstream {version}");
    run(
        "gh",
        &[
            OsStr::new("release"),
            "create".as_ref(),
            tag.as_ref(),
            program.as_ref(),
            setup.as_ref(),
            manifest.as_ref(),
            "--verify-tag".as_ref(),
            "--title".as_ref(),
            title.as_ref(),
            "--notes-file".as_ref(),
            notes_file.as_ref(),
        ],
    )?;
    println!("Slipstream {version} is published.");
    Ok(())
}

/// Checks and builds everything. Returns the folder with the files to publish.
fn build(version: Version, notes: &str, key: &[u8; 32]) -> Result<PathBuf> {
    run("cargo", &["fmt", "--all", "--check"])?;
    run(
        "cargo",
        &[
            "clippy",
            "--quiet",
            "--workspace",
            "--all-targets",
            "--",
            "-Dwarnings",
        ],
    )?;
    run("cargo", &["test", "--quiet", "--workspace"])?;

    // In a folder of its own, as the usual one may hold a copy that is running.
    let target = Path::new("target").join("publish");
    // Without this, the program would contain the name of whoever built it.
    let home = home()?;
    let here = std::env::current_dir()?;
    let flags = [
        format!("--remap-path-prefix={}=home", home.display()),
        format!("--remap-path-prefix={}=slipstream", here.display()),
        "-Clink-arg=/PDBALTPATH:%_PDB%".into(),
    ];
    let built = Command::new("cargo")
        .args(["build", "--locked", "--release", "-p", "slipstream"])
        .arg("--target-dir")
        .arg(&target)
        .env("CARGO_ENCODED_RUSTFLAGS", flags.join("\x1f"))
        .status()?;
    if !built.success() {
        return Err("the build failed".into());
    }
    let program = fs::read(target.join("release").join(PROGRAM))?;
    let user = home.file_name().ok_or("no user name")?.to_string_lossy();
    if contains(&program, format!("Users\\{user}").as_bytes()) {
        return Err("the program contains the path of your user folder".into());
    }

    let manifest = sign(&Release::describe(version, &program, notes), key);
    // What installed copies will do with it.
    Release::verify(&manifest, &PUBLIC_KEY)?.verify_program(&program)?;
    let folder = target.join(version.to_string());
    fs::create_dir_all(&folder)?;
    // The same program, which installs itself when it has this name.
    fs::write(folder.join(SETUP), &program)?;
    fs::write(folder.join(PROGRAM), program)?;
    fs::write(folder.join(MANIFEST), manifest)?;
    Ok(folder)
}

fn contains(data: &[u8], text: &[u8]) -> bool {
    data.windows(text.len()).any(|w| w == text)
}

/// The text below the heading of a version, up to the next heading.
fn notes(changelog: &str, version: Version) -> Option<String> {
    let heading = format!("## {version}");
    let text: Vec<_> = changelog
        .lines()
        .skip_while(|l| l.trim_end() != heading)
        .skip(1)
        .take_while(|l| !l.starts_with("## "))
        .collect();
    let text = text.join("\n").trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// The workspace's `Cargo.toml` with another version.
fn with_version(manifest: &str, version: Version) -> Result<String> {
    let start = manifest
        .find("[workspace.package]\nversion = \"")
        .ok_or("Cargo.toml has no workspace version")?;
    let from = start + "[workspace.package]\nversion = \"".len();
    let length = manifest[from..].find('"').ok_or("Cargo.toml is damaged")?;
    Ok(format!(
        "{}{version}{}",
        &manifest[..from],
        &manifest[from + length..]
    ))
}

fn run(program: &str, args: &[impl AsRef<OsStr>]) -> Result<()> {
    let status = Command::new(program).args(args).status()?;
    if status.success() {
        return Ok(());
    }
    Err(format!("{program} failed").into())
}

fn output(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program).args(args).output()?;
    if !output.status.success() {
        return Err(format!("{program} {} failed", args.join(" ")).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_those_of_the_version() {
        let log = "# Changes\n\n## 0.2.0\n\n- New\n- Faster\n\n## 0.1.0\n\nFirst\n\n## 0.0.1\n";
        let of = |v: &str| notes(log, v.parse().unwrap());
        assert_eq!(of("0.2.0").unwrap(), "- New\n- Faster");
        assert_eq!(of("0.1.0").unwrap(), "First");
        assert_eq!((of("0.0.1"), of("0.3.0")), (None, None));
    }

    #[test]
    fn only_the_version_changes() {
        let old = "[workspace]\n[workspace.package]\nversion = \"0.1.0\"\nx = 1\nversion = \"9\"\n";
        let new = with_version(old, "0.2.0".parse().unwrap()).unwrap();
        assert_eq!(new, old.replace("0.1.0", "0.2.0"));
    }
}
