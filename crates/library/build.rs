//! Lists the files in `assets`, so that each becomes part of the program.

use std::fmt::Write;
use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=assets");
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let mut list = String::from("[\n");
    for (folder, kind) in [("sounds", "Sounds"), ("memes", "Memes")] {
        for group in sorted(&Path::new(&root).join("assets").join(folder)) {
            for file in sorted(&group) {
                let name = |p: &Path| p.file_name().unwrap().to_str().unwrap().to_owned();
                let (group, own) = (name(&group), name(&file));
                writeln!(
                    list,
                    "BuiltIn {{ kind: Kind::{kind}, group: {group:?}, file: {own:?}, bytes: include_bytes!({file:?}) }},"
                )
                .unwrap();
            }
        }
    }
    list.push(']');
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::write(Path::new(&out).join("built_in.rs"), list).unwrap();
}

fn sorted(folder: &Path) -> Vec<std::path::PathBuf> {
    println!("cargo::rerun-if-changed={}", folder.display());
    let entries = std::fs::read_dir(folder).unwrap();
    let mut all: Vec<_> = entries.map(|e| e.unwrap().path()).collect();
    all.sort();
    all
}
