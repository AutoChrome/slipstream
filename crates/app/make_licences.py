"""Collects the licences of everything the program is built from.

Run from the root of the repository whenever Cargo.lock changes:

    python crates/app/make_licences.py
"""

import json
import re
import subprocess
import textwrap
from pathlib import Path

TARGET = "x86_64-pc-windows-msvc"
OUT = Path("crates/app/assets/licences.txt")
NAMES = re.compile(r"(licen[sc]e|copying|copyright|notice|unlicense|ofl|ufl)", re.I)
IGNORED = {".rs", ".py", ".toml", ".json", ".ttf", ".html", ".sh", ".yml"}


def cargo(*args):
    done = subprocess.run(
        ["cargo", *args], capture_output=True, check=True, encoding="utf-8"
    )
    return done.stdout


def is_licence(path):
    return (
        path.is_file()
        and NAMES.search(path.name) is not None
        and path.suffix.lower() not in IGNORED
    )


tree = cargo(
    "tree", "--locked", "-p", "slipstream", "-e", "normal,build",
    "--target", TARGET, "--prefix", "none", "-f", "{p}",
)
used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
packages = json.loads(cargo("metadata", "--locked", "--format-version", "1"))["packages"]
packages = [
    p for p in packages
    if p["source"] and (p["name"], "v" + p["version"]) in used
]
# Parts that are kept in this repository, and so are unknown to Cargo.
packages.append({
    "name": "whisper.cpp", "version": "1.8.3", "license": "MIT", "authors": [],
    "license_file": None, "repository": "https://github.com/ggml-org/whisper.cpp",
    "manifest_path": "crates/speech/whisper.cpp/README.md",
})
packages.sort(key=lambda p: (p["name"], p["version"]))

# Many share the very same text, which is then listed once.
texts, lacking = {}, []
for p in packages:
    folder = Path(p["manifest_path"]).parent
    files = {f for f in folder.iterdir() if is_licence(f)}
    for sub in ("fonts", "LICENSES", "licenses"):
        if (folder / sub).is_dir():
            files |= {f for f in (folder / sub).iterdir() if is_licence(f)}
    if p["license_file"]:
        files.add((folder / p["license_file"]).resolve())
    title = f"{p['name']} {p['version']}"
    if not files:
        lacking.append((title, p))
    for f in sorted(files):
        text = f.read_text("utf-8", errors="replace").replace("\r\n", "\n")
        # Every line is one row on the page that shows them.
        lines = []
        for line in text.splitlines():
            lines += textwrap.wrap(line.expandtabs(4), 100, drop_whitespace=False) or [""]
        text = "\n".join(line.rstrip() for line in lines).strip("\n")
        texts.setdefault(text, []).append(title)

out = [
    "Slipstream is built with the work of many others. These are the parts it",
    "contains, and their licences.",
    "",
]
for p in packages:
    out.append(f"{p['name']} {p['version']}: {p['license'] or 'see below'}")
if lacking:
    out += ["", "These came without a copy of their licence. Its text is below, with other parts:", ""]
    for title, p in lacking:
        authors = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in p["authors"])
        out.append(f"{title}: {p['license']}. {authors or p['repository'] or ''}".rstrip())
for text, titles in sorted(texts.items(), key=lambda t: t[1][0]):
    out += ["", "-" * 72, ", ".join(dict.fromkeys(titles)), "-" * 72, "", text]
OUT.write_text("\n".join(out) + "\n", "utf-8", newline="\n")
print(f"{len(packages)} parts, {len(texts)} texts, {OUT.stat().st_size // 1024} KB")
print("without a text:", *(f"{t} ({p['license']})" for t, p in lacking), sep="\n  ")
