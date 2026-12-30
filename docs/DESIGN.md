# Slipstream design

A Windows replay recorder with a video editor. Replay footage is held in RAM and
only written to disk when asked. Everything stays on this computer.

## Rules that must not be broken

- No network code. Media Foundation is started with `MFSTARTUP_NOSOCKET`, and
  output to network shares is refused.
- The replay buffer never writes to disk unless the user turns on disk-backed
  mode. Only a recording that the user started is written as it is made.
- The editor never changes the clips it uses.
- `unsafe` is limited to crates that call Windows, and every block has a
  `// SAFETY:` comment (enforced by clippy). All other crates forbid it.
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
| `shell` | Tray icon, hotkeys, notifications, single instance, file pickers, Recycle Bin | Yes |
| `app` | The program itself: window, settings and editor page | Forbidden |
| `tools/encoder-probe` | Tests a PC's encoders | Forbidden |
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
- Sound runs exactly while video does, and carries on when video restarts.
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
- Thumbnails and waveforms are only kept in RAM, up to 96 MB.
- An export carries on when the window is closed.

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
colours, green screen and export. It has no text, still images or reverse play.

## Commands

```powershell
cargo test --workspace
cargo test -p slipstream-mp4 --test ffmpeg -- --ignored   # needs ffmpeg
cargo test -p slipstream-audio --test aac -- --ignored    # needs ffmpeg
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
