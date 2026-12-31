# Slipstream design

A Windows replay recorder with a video editor. Replay footage is held in RAM and
only written to disk when asked. Clips leave this computer only when the user shares
one.

## Rules that must not be broken

- Only `update`, `publish` and `speech` use the network, through `net` and over HTTPS. `update`
  downloads releases from GitHub and sends nothing about the user, the PC or the
  clips. `publish` sends a clip only after the user has pressed the button for it.
  `speech` downloads a model the first time the user asks for captions, and sends nothing.
  There is no telemetry. Media Foundation is started with `MFSTARTUP_NOSOCKET`, and output to
  network shares is refused.
- Nothing downloaded is run, or even written to disk, before its signature and
  hash are checked. Nothing is installed without asking the user.
- The replay buffer never writes to disk unless the user turns on disk-backed
  mode. Only a recording that the user started is written as it is made.
- The editor never changes the clips it uses.
- `unsafe` is limited to crates that call Windows, and every block has a
  `// SAFETY:` comment (enforced by clippy). All other crates forbid it.
- Keys to other sites are stored encrypted, and never logged or shown.
- Logs never contain window titles, audio levels or file contents.

## Crates

| Crate | Purpose | `unsafe` |
|---|---|---|
| `core` | Clock, packets, configuration, safe file output | Forbidden |
| `buffer` | Replay buffer | Forbidden |
| `mp4` | MP4 writer, and the facts about MP4 files that Windows leaves out | Forbidden |
| `project` | Editor projects: timeline, editing, undo, project files | Forbidden |
| `win` | Shared COM, Media Foundation and Direct3D wrappers | Yes |
| `encode` | Hardware video encoding | Yes |
| `capture` | Screen and window capture | Yes |
| `audio` | System sound and microphone, AAC encoding | Yes |
| `media` | Decoding, layering images on the GPU, playing sound | Yes |
| `engine` | Video pipeline, frame pacing, replay service, saving and recording | Forbidden |
| `editor` | Preview, playback, thumbnails, sound mixing and export | Forbidden |
| `shell` | Tray icon, hotkeys, notifications, single instance, file pickers, Recycle Bin, power, encryption | Yes |
| `library` | Sound effects and memes, built in and the user's own | Forbidden |
| `net` | Downloads and uploads through WinHTTP | Yes |
| `publish` | Discord, YouTube and Google Drive | Forbidden |
| `speech` | Captions: whisper.cpp and its models | Yes |
| `update` | Finding, checking and installing new versions | Yes |
| `app` | The program itself: window, settings and editor page | Forbidden |
| `tools/encoder-probe` | Tests a PC's encoders | Forbidden |
| `tools/release` | Checks, builds, signs and publishes a version | Forbidden |
| `tools/record` | Records the screen from the command line, without sound | Forbidden |

## Time and sync

Every stream uses one clock, QPC, in 100 ns units (`Ticks`). Times are only
converted to MP4 units on writing, always from absolute positions, so rounding
cannot accumulate.

## Sound

- System sound and the microphone are separate AAC tracks at 48 kHz in stereo.
  Windows converts from whatever the device uses.
- Each has its own thread, which sleeps until there is sound, or for 100 ms.
- `Timeline` makes one unbroken stream out of timestamped chunks. It adds silence
  while nothing plays (Windows then sends nothing), patches jumps over 40 ms, and
  steers out sound card drift by one frame per chunk, which cannot be heard.
- Windows' AAC encoder leaves out its lead-in, so it adds no delay to correct.
  A test checks this, because sync depends on it.
- If the default device changes, recording follows it within a second. While
  there is no device, the track is silent and the window says why.
- A device chosen in the settings is found by its ID, or else by its name if only one
  has it, as USB devices get another ID in another port. While it is not connected the
  track is silent. No other device takes its place, as that might hear something private.
- Sound runs exactly while video does, and carries on when video restarts.
- Single apps are heard through Windows' process loopback, whichever device they
  play on. `capture` finds their processes by name once a second, also those
  without a window. Each has its own clock, and they are added up.
- Voice chat has a third track. System sound then is everything except that app.
  Windows can leave out only one process with its children, so only one app can
  be chosen. Without it, Slipstream leaves out itself, to keep listening the same way.
- `audio::polish` cleans the microphone if wanted, before it is encoded, so it cannot
  be undone. A small network inside the program (`nnnoiseless`) does it, at about 2 %
  of one core. It takes hiss for a voice until somebody has spoken.
- Push to talk asks Windows only whether that one key is held, and never listens to
  the keyboard. The key goes on working in the game. Sound is held back 100 ms, so
  that the start of a word is kept, and the microphone stays open 250 ms longer.
- A Bluetooth headset switches to call quality while its microphone is in use.
  That is a limit of Bluetooth. Turning the microphone off avoids it.

## Video path

- One thread owns capture, scaling and encoding. It sleeps until Windows or the
  encoder signals it, so there is no polling.
- Images stay on the GPU from capture to encoder. Slipstream uses the GPU that
  drives the screen, so nothing is copied between GPUs.
- Scaling and conversion to NV12 (BT.709, limited range) are one GPU operation.
- Windows only sends an image when something changes. On a static screen the
  last one is repeated twice a second, so keyframes keep coming.
- The pacer keeps an even rhythm when the screen is faster than the recording.
- A recording keeps its size. If a window is resized, it is fitted with bars.
- The encoder is warmed up with blank frames, which are thrown away.

## Threads in the app

- **video**: capture, scaling and encoding. Never waits for another thread.
- **replay buffer**: owns the buffer. Packets and requests reach it through one
  bounded channel. If that ever fills, footage is skipped up to the next
  keyframe.
- **system audio**, **microphone**: one each. They never wait for others.
- **clip writer**: writes files one at a time. At most five saves can be in
  hand, because each may keep old footage in RAM.
- **tray**: a hidden window for the icon, menu and hotkeys. It notes the time of
  a hotkey at once, so a clip ends when the key was pressed.
- **main**: the window, which only exists while open. Dismissing it destroys it.

COM stays loaded until the program ends. The `windows` crate caches pointers into
Windows' libraries, and used to crash when they were unloaded between recordings.

Settings are in `%APPDATA%\Slipstream\config.toml`. A damaged file is renamed to
`config.broken.toml`, not overwritten. Changing the picture (source, size, rate,
quality, format or pointer) empties the buffer, as one file cannot hold two kinds.

## Replay buffer

- Video is stored in GOPs of about one second, each starting with an IDR frame.
  There are no B-frames.
- The oldest GOP is dropped when the rest still covers the requested time, so
  the buffer holds up to one GOP extra.
- The RAM limit takes priority over time. `is_byte_limited` reports when it is
  shortening the buffer, and the user must be told.
- The live preview is made on the video thread from the image that was encoded last. The
  GPU shrinks it to at most 960 × 360, and it is read only once it is ready, so nothing
  waits for it. The window asks for every picture (30 per second, or 10 while another
  program is in front). Nothing is made 1.5 s after it last asked, such as when it shows
  another page or is closed. Pictures are never written to disk.
- A snapshot shares packets by reference. Capture continues while it is written,
  and RAM is freed as each packet reaches the file.

## MP4 files

- The index comes first and the file is written in one forward pass.
- Audio starts a few frames early so the decoder can settle. An edit list hides
  the excess, so playback starts on the exact sample.
- Files are written under a temporary name in the destination folder, flushed,
  then renamed. Existing files are never overwritten.

- A recording is written in fragments, so it can be played even if the program
  or the PC stops part way.

## Reading files

Windows' reader has habits that `media` corrects, each guarded by a test:

- It ignores MP4 edit lists, so `mp4` reads the shift and `media` applies it.
- It numbers the tracks of MP4 and MOV files in reverse, but not those of others.
- It refuses to seek to the end, so seeks stop just before it.
- MP3 files start about 47 ms late, and seeking in them is approximate. This is
  not corrected.

## Editor

- A project is a list of layers with clips, kept as a TOML file in
  `%APPDATA%\Slipstream\projects`. It refers to clips and does not copy them.
- Preview and export use the same renderer and mixer, so they look and sound the
  same. Images are decoded, layered and encoded on the GPU.
- Preview, thumbnails and export each have their own Direct3D device, so none
  waits for another.
- The sound card is the clock during playback. Late images are skipped. The
  sound device stays open for 20 s after pausing, as opening it takes 0.3 s.
- Changing speed keeps the pitch (WSOLA).
- If a project is only cuts of one clip, export can copy the video without
  encoding it. It then has to start at a keyframe.
- Thumbnails and waveforms are only kept in RAM, up to 96 MB. One that fails is tried
  again a few times, after longer and longer waits.
- An export carries on when the window is closed.

**Movement and transitions** are in `project::motion`, as plain sums without a GPU:
`Layer::shown` says which clips are seen at a moment, where, how strongly and through
which window. The preview and the export both draw that list.

- The steps of a movement are at moments of the source, not of the timeline. So they stay
  with the same image when a clip is cut, trimmed or made faster.
- A transition happens at the start of the second clip, while the first plays on past its
  end. If its file has no more footage, its last image stays. Nothing on the timeline moves.
- A frozen clip has one moment of its source and a length of its own, without sound.

**Captions** (`speech`) are found by whisper.cpp, which runs on the processor. Its sources
are in `crates/speech/whisper.cpp`, unchanged, and are compiled by `build.rs` with the
C++ compiler that Rust needs anyway. `shim.cpp` leaves only four functions for Rust to
call, so none of the library's structs have to be described twice.

- It needs AVX2, which is checked before anything is called.
- The models are pinned by address and SHA-256. They are checked after the download and
  each time before use, because the C++ code trusts them.
- The model makes up words where there is silence, and then loses track of the time. So the
  voice detector of `nnnoiseless` first finds the parts with speech. Only those are given to
  the model, joined together, and the time of every word is worked out from its place. Words are timed by the sound
  that the model attends to (DTW), as its own times are off by seconds.
- `cargo test -p slipstream -- --ignored spoken_words` checks real recognition with a voice
  of Windows. It needs `SLIPSTREAM_SPEECH` to be a folder with a model.

## Setup

- `slipstream-setup.exe` is the same file as `slipstream.exe`. With "setup" in its
  name, the program shows the setup window and copies itself.
- An installed copy is for one user: an entry in Windows' list of apps (under
  `HKEY_CURRENT_USER`) and, if wanted, a Start menu shortcut. The folder has to be
  writable, as updates replace the program.
- A copy with a folder `slipstream-data` beside it is portable, and keeps settings
  and projects in there instead of `%APPDATA%`.
- Uninstalling only deletes files that Slipstream made. Clips always stay, and
  settings and projects do unless the user ticks a box. A program cannot delete
  itself, so a copy in the temporary folder does the work and stays there.

Starting with Windows is an entry under `HKEY_CURRENT_USER`, `CurrentVersion\Run`, which
starts the program with `--hidden`. Windows is the only one to store it, so Settings
always agree with Task Manager. Uninstalling removes it, but never that of another copy.

## Updates

- A release on GitHub has `slipstream.exe`, `slipstream-setup.exe` and `update.txt`: the version, size,
  SHA-256 and notes, with an Ed25519 signature on the first line.
- The public key is in the program. The private key is only on the author's PC, in
  `%USERPROFILE%\.slipstream-release`. If it is lost, installed copies cannot be
  updated any more. If it is stolen, others can make updates.
- The check runs once a day, a minute after starting at the earliest, unless it is
  turned off. The time of `last-update-check`, beside the settings, tells when the
  last one was. Failed automatic checks are silent and repeated hourly.
- The running program is renamed to `slipstream.previous.exe`, and the new one takes
  its place. If the new one ends with an error within six seconds, the old one is
  put back and started.
- An update waits until recordings, exports and uploads have ended.
- New settings need a default, as older files lack them. Older versions refuse files
  with settings they do not know, so going back by hand resets the settings.

To publish a version, describe it in `CHANGELOG.md`, commit, and run
`cargo run -p release -- 0.2.0`. That sets the version, runs the checks, builds,
signs, tags, pushes and publishes. With `--dry-run` it publishes nothing.

## Sharing

- Sites play only the first sound track, so clips with several are mixed into one
  first. The picture is copied where possible. The clip itself is never changed.
- Discord: a multipart request to a webhook. Only addresses of Discord's own webhooks
  are accepted, and mentions are off. If a clip is over the limit (20, 50 or 100 MB)
  or not H.264, `editor::plan` works out a size, rate and quality that fit.
- A clip goes to the ticked Discord channels one after the other, those with the highest
  limit first. A copy is only made again if the last one is too large for the next
  channel. If one fails, the others still get the clip, and only the failed ones are
  tried again, so nothing is posted twice.
- YouTube: OAuth with PKCE through the user's browser and a temporary address on
  127.0.0.1, asking only for `youtube.upload`. Uploads are resumable, in pieces of
  16 MB. The user registers the app with Google, because an ID shared by everybody
  would need Google's approval and share one daily quota.
- Google Drive: the same sign-in and pieces, asking only for `drive.file`, which covers
  just the files that Slipstream made. Clips are private, also where a company shows new
  files to its staff, unless the user chooses otherwise. If sharing fails after the
  upload, the clip counts as uploaded, and the reason is shown.
- Ending access at Google ends it for the whole Google project. So if YouTube and Drive
  use one project, disconnecting the first only forgets it here, and Google is told when
  the second is disconnected.
- TikTok needs an approved app and a secret that an open program cannot keep, so its
  upload page is opened instead. The copy for it is in the folder `To upload`.
- `accounts`, beside the settings, is encrypted by Windows (DPAPI) for this user.
- Temporary copies are in the folder `sharing`, and are deleted afterwards.

## Clips and their application

The name of the program in front, from its file's description, is noted at every
keyframe. The most frequent one goes into a `uuid` box at the end of the file, which
players skip. Window titles are never used, as they can be private.

Bookmarks, tags and the star are kept in boxes of the same kind. Setting a star adds 25
bytes once, and from then on changes a single one. Tags take up 536 bytes, which are
written over when they change. The file keeps its date. All changes go through one thread,
as two at a time could damage a file.

Trimming (`mp4::Cuttable`) copies the packets, so nothing is encoded again. The start
can therefore only be at a keyframe, about once a second.

Tidying is off by default. `app::tidy` moves clips to the Recycle Bin only if they are
old, made by Slipstream, still have the name they were given, have no star or tag and are in
no project. Exports stay. If a project cannot be read, nothing is moved, and neither is
a file that Windows would delete for good.

## Which applications to record

`watch::decide` chooses between three modes: always, only while one of a list is open
(recording just its window), or except while one of a list is open. The battery rule
comes first, and then the mode. The user's own pause works on top of both, until a
chosen application is closed or opened again.

- "Open" means having a visible window. While a list is in use, the windows are listed
  once a second, which takes under half a millisecond. Otherwise nothing is checked.
- `core::app_name::compare` allows other spacing, capitals, extra words and a typing
  mistake. It looks at the names of programs and not at titles, or a web page about a
  game would count as the game. Java programs all have the same name, so for those
  alone the title is used.
- `games` finds installed games by reading files of Steam and Epic and the registry
  entries of GOG. It runs on a thread of its own when a program is open that was not
  there before, and takes under half a second. Nothing is stored.
- A program counts as a game if it is in a game's folder, whatever it is called. Crash
  reporters and installers do not, and launchers and servers give way to others.
- Detected games go with either list. With "only", they count as if ticked, unless this is
  turned off, except for those the user unticks. One that starts later than what is being
  recorded takes over, but not in the middle of a recording. With "except", only they are recorded, unless something ticked
  is open.
- An exact name beats a close one, so a launcher gives way to its game, but never in
  the middle of a recording.
- Applications seen while a list is in use, or while its tiles are on screen, are kept
  in `apps.json` beside the settings, so they can be ticked while closed. It holds
  names and places of programs, never window titles or times.
- While something is on hold, recording by hand is refused with the reason.

## Power

Windows tells the tray's window when the charger is plugged in or out. If the user
wants to record only when plugged in, the replay then pauses, a recording is finished
and kept, and the replay starts afresh later. The choice is shown only on devices
with a battery.

## Milestones

| | Scope | State |
|---|---|---|
| M0 | Workspace and encoder test | Done, except AMD and Intel |
| M1 | `core`, `buffer`, `mp4` | Done |
| M2 | Screen capture, GPU scaling, high frame rates | Done |
| M3 | System audio and microphone | Done |
| M4 | Engine, save path, "save recent" | Done |
| M5 | Start/stop recording | Done |
| M6 | Tray, hotkeys, settings with a live RAM estimate | Done |
| M7 | Recovery from device changes, sleep and GPU resets | Retries every 3 s, untested |
| M8 | Disk-backed replay (off by default) | |
| M9 | Hardening, 24-hour run, AMD test | |

Stage 2, the editor, is done: layers, cuts, trimming, speed, sound levels, fades,
colours, green screen and export. Also audio tracks, images, and libraries of sounds and memes.
Text is drawn by Direct2D on an image as large as the frame, once per
change, and then handled like any other image. It has no reverse play.

## Commands

```powershell
cargo test --workspace
python crates/app/make_licences.py             # after every change of Cargo.lock
cargo test -p slipstream-mp4 --test ffmpeg -- --ignored   # needs ffmpeg
cargo test -p slipstream-audio --test aac -- --ignored    # needs ffmpeg
cargo test -p slipstream-update -- --ignored   # asks GitHub
cargo clippy --workspace --all-targets -- -D warnings
cargo run --release -p slipstream              # --hidden starts it in the tray
cargo run --release -p encoder-probe
cargo run --release -p record -- C:\Clips --seconds 10   # C:\Clips must exist

# These need a GPU. Run them with nothing else using it.
cargo test -p slipstream-win -- --ignored
cargo test -p slipstream-engine --test sound -- --ignored   # needs ffmpeg; uses the microphone
cargo test -p slipstream-engine --test restart -- --ignored
cargo test -p slipstream-engine --test recording -- --ignored   # needs ffmpeg; uses the microphone
cargo test -p slipstream-media --test media -- --ignored --test-threads=1     # needs ffmpeg
cargo test -p slipstream-editor --test editor -- --ignored --test-threads=1   # needs ffmpeg
cargo test -p slipstream -- --ignored --test-threads=1   # needs ffmpeg; set SLIPSTREAM_PICTURES to a folder for pictures of the UI
cargo test --release -p slipstream-engine --test synthetic -- --ignored --test-threads=1
```

To test another PC, copy `target\release\encoder-probe.exe` to it and run it.
