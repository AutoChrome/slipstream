# Slipstream

A replay recorder and video editor for Windows 11, written in Rust. It keeps the
last minutes of your screen in memory, and saves them when you press a shortcut.

Your recordings never leave your PC. Slipstream has no telemetry and no account. It
goes online for one thing: asking GitHub once a day whether there is a new version.
You can turn that off in Settings.

## Install

Download `slipstream-setup.exe` from the
[latest release](https://github.com/AutoChrome/slipstream/releases/latest) and start
it. It asks for a folder, and whether you want Slipstream:

- **Installed:** Windows lists it with your other apps, where you can uninstall it.
  It can add itself to the Start menu. No administrator is needed.
- **Portable:** the program, its settings and projects stay together in one folder.

Windows may warn that the publisher is unknown, because the program has no paid
certificate. Later versions are installed from Settings.

## Build

```powershell
cargo run --release -p slipstream
```

[docs/DESIGN.md](docs/DESIGN.md) explains how it works, how to test it, and how to
publish a version. [CHANGELOG.md](CHANGELOG.md) lists what is new.
