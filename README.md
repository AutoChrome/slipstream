# Slipstream

A replay recorder and video editor for Windows 11, written in Rust. It keeps the
last minutes of your screen in memory, and saves them when you press a shortcut.

Your recordings stay on your PC unless you share one. Slipstream has no telemetry and
no account. It goes online for three things: asking GitHub once a day whether there is a
new version, which you can turn off in Settings, sending a clip when you press the button
for it, and downloading a speech model the first time you ask for captions. The [privacy policy](PRIVACY.md) has the details.

## Sharing

Set up your accounts on the Socials page. The Share button on a clip, or after an
export, offers:

- **Discord:** posts to one or more channels, on any of your servers, through webhooks
  that you create there. Clips over a server's size limit are posted as a smaller copy.
- **YouTube:** opens the upload page with the file at hand. With an app of your own,
  registered with Google, Slipstream uploads directly.
- **Google Drive:** opens your Drive with the file at hand. With that same app, Slipstream
  uploads directly into a folder called Slipstream, and gives you a link.
- **TikTok:** opens the upload page with the file at hand. TikTok lets only approved
  apps upload directly.

Webhooks and access to Google are stored encrypted, for your Windows account only.

Clips saved by Slipstream contain the name of the application they show, such as
"RuneLite", so you can filter by it. Whoever gets the file can read that name.

## Install

Download `slipstream-setup.exe` from the
[latest release](https://github.com/AutoChrome/slipstream/releases/latest) and start
it. It asks for a folder, and whether you want Slipstream:

- **Installed:** Windows lists it with your other apps, where you can uninstall it.
  It can add itself to the Start menu and start with Windows. No administrator is needed.
- **Portable:** the program, its settings and projects stay together in one folder.

Windows may warn that the publisher is unknown, because the program has no paid
certificate. Later versions are installed from Settings.

## Build

```powershell
cargo run --release -p slipstream
```

[docs/DESIGN.md](docs/DESIGN.md) explains how it works, how to test it, and how to
publish a version. [CHANGELOG.md](CHANGELOG.md) lists what is new.
