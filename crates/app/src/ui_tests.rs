//! Uses the whole app as a person would, with the real screen, GPU, tray and
//! hotkeys, but without showing a window, playing a sound or touching the
//! mouse. Set `SLIPSTREAM_PICTURES` to a folder to see what it looked like.
//!
//! `cargo test -p slipstream -- --ignored --test-threads=1`

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::thread::sleep;
use std::time::{Duration, Instant};

use eframe::egui::{self, Key, Modifiers, Pos2, Role, Vec2, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use slipstream_core::Ticks;
use slipstream_core::config::Config;
use slipstream_engine::State;
use slipstream_project::Project;
use slipstream_update::Release;

use crate::clips;
use crate::controller::{Controller, UiMessage};
use crate::install::{Extras, Kind, install, tests::TestPlaces};
use crate::setup::{InstallPage, UninstallPage};
use crate::theme;
use crate::updater::UpdateState;
use crate::window::{Closed, Window};

struct Setup {
    dir: tempfile::TempDir,
    config: PathBuf,
    controller: Controller,
    messages: Receiver<UiMessage>,
}

impl Setup {
    fn new() -> Self {
        let _ = slipstream_win::use_physical_pixels();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut config = Config::default();
        config.output.directory = Some(dir.path().join("clips"));
        config.output.notify = false;
        config.updates.automatic = false;
        // Other tests cover sound. This one need not listen in.
        config.audio.system = false;
        config.audio.microphone = false;
        // Not those of a copy that is in use.
        config.hotkeys.save_recent = "Ctrl+Alt+Shift+F5".parse().unwrap();
        config.hotkeys.save_all = "Ctrl+Alt+Shift+F6".parse().unwrap();
        config.hotkeys.toggle_recording = "Ctrl+Alt+Shift+F7".parse().unwrap();
        config.hotkeys.bookmark = "Ctrl+Alt+Shift+F8".parse().unwrap();
        config.save(&path).unwrap();
        std::fs::create_dir(dir.path().join("clips")).unwrap();
        let (ui, messages) = channel();
        let controller = Controller::start(path.clone(), ui).unwrap();
        Self {
            dir,
            config: path,
            controller,
            messages,
        }
    }

    fn clips(&self) -> PathBuf {
        self.dir.path().join("clips")
    }

    fn harness<'a>(&'a self, closed: &'a mut Closed, size: Vec2) -> Harness<'a> {
        let mut closed = Some(closed);
        let mut window: Option<Window<'a>> = None;
        let mut harness = Harness::builder()
            .with_size(size)
            .with_max_steps(8)
            .build_ui(move |ui| match &mut window {
                Some(window) => window.draw(ui),
                None => {
                    theme::install(ui.ctx());
                    let closed = closed.take().unwrap();
                    let new = Window::new(ui.ctx(), &self.controller, &self.messages, closed);
                    window = Some(new.unwrap());
                }
            });
        harness.run_steps(3);
        harness
    }
}

fn picture(harness: &mut Harness<'_>, name: &str) {
    if let Some(folder) = std::env::var_os("SLIPSTREAM_PICTURES") {
        let image = harness.render().unwrap();
        image.save(Path::new(&folder).join(name)).unwrap();
    }
}

fn click(harness: &mut Harness<'_>, label: &str) {
    harness.get_by_label(label).click();
    harness.run_steps(4);
}

/// Draws until something is there, as files are read in the background.
fn wait_for(harness: &mut Harness<'_>, what: &str, is_there: impl Fn(&Harness<'_>) -> bool) {
    let started = Instant::now();
    while !is_there(harness) {
        assert!(started.elapsed() < Duration::from_secs(20), "no {what}");
        sleep(Duration::from_millis(20));
        harness.run_steps(1);
    }
}

fn settle(harness: &mut Harness<'_>, milliseconds: u64) {
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(milliseconds) {
        sleep(Duration::from_millis(16));
        harness.run_steps(1);
    }
}

fn drag(harness: &mut Harness<'_>, from: Pos2, to: Pos2) {
    harness.hover_at(from);
    harness.run_steps(1);
    harness.drag_at(from);
    harness.run_steps(1);
    for n in 1..=6 {
        harness.hover_at(from + (to - from) * (n as f32 / 6.0));
        harness.run_steps(1);
    }
    harness.drop_at(to);
    harness.run_steps(2);
}

/// Draws a page of the setup program.
fn setup_harness<'a>(mut show: impl FnMut(&mut egui::Ui) + 'a) -> Harness<'a> {
    let mut is_new = true;
    let mut harness = Harness::builder()
        .with_size(Vec2::from(crate::setup::SIZE))
        .with_max_steps(8)
        .build_ui(move |ui| {
            if std::mem::take(&mut is_new) {
                theme::install(ui.ctx());
            } else {
                show(ui);
            }
        });
    harness.run_steps(3);
    harness
}

#[test]
#[ignore = "needs a GPU for pictures"]
fn setup_installs_and_uninstalls() {
    let test = TestPlaces::new("ui");
    let old = test.dir.path().join("Old");
    install(
        &test.places,
        Kind::Installed,
        &old,
        Extras::default(),
        b"old",
    )
    .unwrap();
    let mut page = InstallPage::new(test.places.clone(), b"new".to_vec());
    let mut harness = setup_harness(|ui| page.show(ui));
    harness.get_by_label("Add to the Start menu");
    picture(&mut harness, "setup-installed.png");

    // A portable copy, first in a place that will not do.
    click(&mut harness, "Portable");
    assert!(harness.query_by_label("Add to the Start menu").is_none());
    let type_folder = |harness: &mut Harness<'_>, folder: &Path| {
        harness.get_by_role(Role::TextInput).focus();
        harness.run_steps(2);
        harness.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::A);
        harness.run_steps(2);
        let text = folder.display().to_string();
        harness.get_by_role(Role::TextInput).type_text(&text);
        harness.run_steps(2);
    };
    type_folder(&mut harness, &old);
    click(&mut harness, "Create portable copy");
    harness.get_by_label("Slipstream is installed in that folder. Choose another one.");
    picture(&mut harness, "setup-portable.png");
    let stick = test.dir.path().join("Stick");
    type_folder(&mut harness, &stick);
    click(&mut harness, "Create portable copy");
    harness.get_by_label("Your portable copy is ready");
    picture(&mut harness, "setup-done.png");
    assert_eq!(std::fs::read(stick.join("slipstream.exe")).unwrap(), b"new");
    assert!(stick.join("slipstream-data").is_dir());
    drop(harness);

    // Install over the old copy, which is suggested.
    let mut page = InstallPage::new(test.places.clone(), b"new".to_vec());
    let mut harness = setup_harness(|ui| page.show(ui));
    click(&mut harness, "Start with Windows, in the tray");
    picture(&mut harness, "setup-starts.png");
    click(&mut harness, "Install");
    harness.get_by_label("Slipstream is installed");
    drop(harness);
    assert_eq!(std::fs::read(old.join("slipstream.exe")).unwrap(), b"new");
    let shortcut = test.places.start_menu.join("Slipstream.lnk");
    assert!(shortcut.exists() && test.places.starts_with_windows());

    let mut page = UninstallPage::new(test.places.clone());
    let mut harness = setup_harness(|ui| page.show(ui));
    picture(&mut harness, "uninstall.png");
    click(&mut harness, "Uninstall");
    harness.get_by_label("Slipstream is uninstalled. Your clips are still there.");
    assert!(!old.exists() && !shortcut.exists() && test.places.settings.exists());
}

fn ffmpeg(args: &str, target: &Path) {
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(args.split_whitespace())
        .arg(target)
        .status();
    assert!(status.unwrap().success());
}

#[test]
#[ignore = "records the screen for a few seconds, and needs a GPU"]
fn replay_clips_and_settings_work() {
    let setup = Setup::new();
    let controller = &setup.controller;
    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 900.0));
    settle(&mut harness, 3_500);
    harness.get_by_label("Live preview");
    assert!(controller.preview(30).is_some());

    // Save, and see the clip listed.
    harness.get_by_label_contains("Save all").click();
    harness.run_steps(2);
    wait_for(&mut harness, "saved clip", |_| {
        clips::list(&setup.clips()).len() == 1
    });
    settle(&mut harness, 800);
    let first = clips::list(&setup.clips()).remove(0);
    assert!(first.bytes > 1000);
    harness.get_by_label(&first.name);

    // Record to a file for a moment.
    click(&mut harness, "Record");
    settle(&mut harness, 2_500);
    harness.get_by_label_contains("Recording,");
    picture(&mut harness, "replay.png");
    harness.get_by_label_contains("Stop 0:0").click();
    harness.run_steps(2);
    wait_for(&mut harness, "recording", |h| {
        h.query_by_label("Record").is_some() && clips::list(&setup.clips()).len() == 2
    });

    // Rename one clip, and find it.
    click(&mut harness, "Clips");
    settle(&mut harness, 700);
    harness.get_all_by_label("More").next().unwrap().click();
    harness.run_steps(4);
    click(&mut harness, "Rename");
    let field = harness.get_all_by_role(Role::TextInput).last().unwrap();
    field.focus();
    harness.run_steps(2);
    harness.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::A);
    harness.run_steps(2);
    let field = harness.get_all_by_role(Role::TextInput).last().unwrap();
    field.type_text("Best fight");
    harness.run_steps(2);
    picture(&mut harness, "rename.png");
    harness.get_all_by_label("Rename").last().unwrap().click();
    harness.run_steps(4);
    settle(&mut harness, 500);
    harness.get_by_label("Best fight");
    assert!(setup.clips().join("Best fight.mp4").exists());

    // Change a setting and a shortcut, and apply them.
    click(&mut harness, "Settings");
    let top = |label| harness.get_by_label(label).rect().top();
    assert!(top("Updates") < top("Memory"));
    picture(&mut harness, "settings-top.png");
    harness.get_by_label("Show licences").scroll_to_me();
    harness.run_steps(8);
    click(&mut harness, "Show licences");
    harness.get_by_label_contains("the work of many others");
    picture(&mut harness, "licences.png");
    click(&mut harness, "Back to settings");
    harness.get_by_label("Memory").scroll_to_me();
    harness.run_steps(8);
    let menu = harness.get_by_role_and_label(Role::ComboBox, "Frames per second");
    menu.click();
    harness.run_steps(4);
    click(&mut harness, "165");
    harness.get_by_label("Ctrl+Alt+Shift+F5").scroll_to_me();
    harness.run_steps(8);
    click(&mut harness, "Ctrl+Alt+Shift+F5");
    harness.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::F8);
    harness.run_steps(4);
    harness.get_by_label("Ctrl+Shift+F8");
    picture(&mut harness, "settings.png");
    click(&mut harness, "Apply changes");
    assert!(harness.query_by_label("Apply changes").is_none());
    let saved = Config::load(&setup.config).unwrap();
    assert_eq!(saved.video.fps, 165);
    assert_eq!(saved.hotkeys.save_recent.to_string(), "Ctrl+Shift+F8");
    settle(&mut harness, 1_500);
    assert_eq!(controller.status().state, State::Recording);

    // An update is offered, but not in the middle of a recording.
    let release = Release::describe(
        "9.8.7".parse().unwrap(),
        b"new",
        "- Text titles in the editor\n- Starts faster",
    );
    let updater = controller.updater().unwrap();
    updater.pretend(UpdateState::Available(release.clone()));
    harness.run_steps(2);
    let replay = harness.get_by_role_and_label(Role::Button, "Replay");
    replay.click();
    harness.run_steps(4);
    click(&mut harness, "Update to 9.8.7");
    let offer = harness.get_by_label("Slipstream 9.8.7 is available");
    assert!(offer.rect().top() > 0.0);
    settle(&mut harness, 300);
    picture(&mut harness, "update.png");
    click(&mut harness, "Record");
    wait_for(&mut harness, "recording", |h| {
        h.query_by_label_contains("Recording,").is_some()
    });
    click(&mut harness, "Update and restart");
    wait_for(&mut harness, "refusal", |h| {
        h.query_by_label("Not updated: finish your recording or export first")
            .is_some()
    });
    assert!(!controller.wants_restart());
    harness.get_by_label_contains("Stop 0:0").click();
    harness.run_steps(2);
    wait_for(&mut harness, "end of the recording", |h| {
        h.query_by_label("Record").is_some()
    });
    updater.pretend(UpdateState::UpToDate);
    harness.run_steps(2);

    // Pause and start again. How far one page is scrolled is its own affair.
    harness
        .get_by_label("Start and stop recording")
        .scroll_to_me();
    harness.run_steps(8);
    let replay = harness.get_by_role_and_label(Role::Button, "Replay");
    replay.click();
    harness.run_steps(4);
    assert!(harness.get_by_label("Pause").rect().top() > 0.0);
    click(&mut harness, "Pause");
    settle(&mut harness, 500);
    harness.get_by_label("Replay is paused");
    click(&mut harness, "Resume");
    settle(&mut harness, 1_500);
    harness.get_by_label("Replay is on");
    drop(harness);
    controller.stop();
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn a_video_can_be_edited_and_exported() {
    let setup = Setup::new();
    // Nothing of the screen is needed here.
    setup.controller.toggle_pause();
    let clips = setup.clips();
    ffmpeg(
        "-f lavfi -i testsrc2=s=1280x720:r=60:d=8 -f lavfi -i sine=f=300:d=8 -f lavfi -i anoisesrc=d=8:a=0.2 -map 0 -map 1 -map 2 -metadata:s:a:0 handler_name=System -metadata:s:a:1 handler_name=Microphone -pix_fmt yuv420p -c:v libx264 -g 60 -bf 0 -c:a aac",
        &clips.join("Boss fight.mp4"),
    );
    ffmpeg(
        "-f lavfi -i color=0x00C800:s=640x360:r=30:d=3,drawbox=x=220:y=80:w=200:h=200:color=0xE03020:t=fill -pix_fmt yuv420p -c:v libx264 -g 30",
        &clips.join("Green screen.mp4"),
    );
    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1360.0, 860.0));
    click(&mut harness, "Clips");
    settle(&mut harness, 1_200);
    picture(&mut harness, "clips.png");

    // The edit button of the older clip, which comes second.
    let edit = harness.get_all_by_label("Edit").nth(1).unwrap();
    let is_boss = harness.get_by_label("Boss fight").rect().left();
    assert!((edit.rect().left() - is_boss).abs() < 260.0);
    let edits: Vec<_> = harness.get_all_by_label("Edit").collect();
    let nearest = edits
        .into_iter()
        .filter(|e| e.rect().left() > is_boss)
        .min_by_key(|e| (e.rect().left() - is_boss) as i32)
        .unwrap();
    nearest.click();
    harness.run_steps(2);
    let on_timeline = |name: &str| format!("{name} on the timeline");
    wait_for(&mut harness, "clip on the timeline", |h| {
        h.query_by_label(&on_timeline("Boss fight")).is_some()
    });
    settle(&mut harness, 900);
    picture(&mut harness, "editor.png");
    let file = setup.dir.path().join("projects").join("Boss fight.toml");
    let load = |harness: &mut Harness<'_>| {
        settle(harness, 2_300);
        Project::load(&file).unwrap()
    };
    let project = load(&mut harness);
    assert_eq!(
        (project.width, project.height, project.fps),
        (1280, 720, 60)
    );
    assert_eq!(project.length(), Ticks::from_secs(8));

    // Go to the middle on the ruler, split there, and trim the second part.
    let ruler = harness.get_by_label("Ruler").rect();
    let clip = harness.get_by_label(&on_timeline("Boss fight")).rect();
    let middle = clip.center();
    let there = Pos2::new(middle.x, ruler.center().y);
    harness.drag_at(there);
    harness.run_steps(1);
    harness.drop_at(there);
    settle(&mut harness, 300);
    harness.get_by_label_contains("0:04.0");
    harness.key_press(Key::S);
    harness.run_steps(3);
    let parts: Vec<_> = harness
        .get_all_by_label(&on_timeline("Boss fight"))
        .map(|n| n.rect())
        .collect();
    assert_eq!(parts.len(), 2);
    let end = parts[1].right_center() - vec2(3.0, 0.0);
    drag(&mut harness, end, end - vec2(clip.width() / 8.0, 0.0));
    let project = load(&mut harness);
    let second = &project.layers[0].clips[1];
    assert!((project.length().as_secs_f64() - 7.0).abs() < 0.1);
    assert!((second.start.as_secs_f64() - 4.0).abs() < 0.05);

    // It is selected now. Double its speed, and mute the microphone.
    click(&mut harness, "2×");
    click(&mut harness, "Mute Microphone");
    let project = load(&mut harness);
    let second = &project.layers[0].clips[1];
    assert_eq!(second.speed, 2.0);
    assert!(second.sounds[1].muted && !second.sounds[0].muted);
    assert!((project.length().as_secs_f64() - 5.5).abs() < 0.1);

    // Drag the green screen clip from the list to above the first layer.
    let source = harness
        .get_by_label("Add Green screen to the timeline")
        .rect();
    let above = Pos2::new(clip.left() + 40.0, ruler.bottom() + 2.0);
    let lane = harness.get_by_label("Timeline").rect();
    click(&mut harness, "Add layer");
    let top = Pos2::new(lane.left() + 60.0, above.y.max(lane.top() + 30.0));
    drag(&mut harness, source.center(), top);
    wait_for(&mut harness, "second clip", |h| {
        h.query_by_label(&on_timeline("Green screen")).is_some()
    });
    // Under the marker, remove the green, which starts with picking it.
    harness.hover_at(there);
    let green = harness.get_by_label(&on_timeline("Green screen")).rect();
    let over = Pos2::new(green.center().x, ruler.center().y);
    harness.drag_at(over);
    harness.run_steps(1);
    harness.drop_at(over);
    settle(&mut harness, 500);
    click(&mut harness, "Make a colour see-through");
    click(&mut harness, "Pick the colour in the preview");
    settle(&mut harness, 500);
    picture(&mut harness, "picking.png");
    let preview = harness.get_by_label("Preview").rect();
    let corner = preview.min + preview.size() * 0.1;
    harness.hover_at(corner);
    harness.run_steps(2);
    harness.drag_at(corner);
    harness.run_steps(1);
    harness.drop_at(corner);
    settle(&mut harness, 700);
    picture(&mut harness, "keyed.png");
    let project = load(&mut harness);
    assert_eq!(project.layers.len(), 2);
    let key = project.layers[1].clips[0].key.unwrap();
    let [r, g, b] = key.colour.map(i32::from);
    assert!(r < 20 && (g - 200).abs() < 15 && b < 20, "{:?}", key.colour);

    // Drag it in the preview, undo that, and play a little.
    drag(
        &mut harness,
        preview.center(),
        preview.center() + preview.size() * 0.2,
    );
    let moved = load(&mut harness).layers[1].clips[0].look;
    assert!((moved.x - 0.4).abs() < 0.03 && (moved.y - 0.4).abs() < 0.03);
    harness.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::Z);
    harness.run_steps(2);
    assert_eq!(load(&mut harness).layers[1].clips[0].look.x, 0.0);
    click(&mut harness, "Play (Space)");
    settle(&mut harness, 900);
    harness.get_by_label("Pause (Space)");
    picture(&mut harness, "playing.png");
    harness.key_press(Key::Space);
    settle(&mut harness, 200);
    harness.get_by_label("Play (Space)");

    // Export, in both themes for the pictures.
    harness.ctx.set_theme(egui::Theme::Light);
    click(&mut harness, "Export");
    picture(&mut harness, "export.png");
    harness.get_all_by_label("Export").last().unwrap().click();
    harness.run_steps(2);
    wait_for(&mut harness, "finished export", |h| {
        h.query_by_label("Export finished").is_some()
    });
    let made = clips.join("Boss fight (2).mp4");
    let media = slipstream_editor::probe(&made).unwrap();
    assert!((media.length - project.length()).0.abs() < Ticks::from_millis(40).0);
    // The window with the question has just changed its size.
    settle(&mut harness, 300);
    click(&mut harness, "Done");
    assert!(harness.query_by_label("Export finished").is_none());
    picture(&mut harness, "light.png");
    click(&mut harness, "All projects");
    settle(&mut harness, 200);
    harness.get_by_label_contains("Changed ");
    picture(&mut harness, "projects.png");
    drop(harness);
    setup.controller.stop();
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn library_items_are_dropped_in_and_shared() {
    let setup = Setup::new();
    let controller = &setup.controller;
    controller.toggle_pause();
    ffmpeg(
        "-f lavfi -i testsrc2=s=1280x720:r=60:d=4 -f lavfi -i sine=f=300:d=4 -f lavfi -i sine=f=500:d=4 -map 0 -map 1 -map 2 -metadata:s:a:0 handler_name=System -metadata:s:a:1 handler_name=Microphone -pix_fmt yuv420p -c:v libx264 -g 60 -bf 0 -c:a aac",
        &setup.clips().join("Raid.mp4"),
    );
    // A drawing of the user's own, clear except for a circle.
    let png = setup.dir.path().join("Shocked.png");
    ffmpeg(
        "-f lavfi -i nullsrc=s=300x300,format=rgba,geq=r=250:g=220:b=40:a='if(lt(hypot(X-150\\,Y-150)\\,140)\\,255\\,0)' -frames:v 1",
        &png,
    );
    let library = controller.library_folder();
    slipstream_library::import(&library, slipstream_library::Kind::Memes, &png).unwrap();

    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1360.0, 860.0));
    click(&mut harness, "Clips");
    settle(&mut harness, 600);
    click(&mut harness, "Edit");
    let on_timeline = |h: &Harness<'_>, name: &str| {
        h.query_by_label(&format!("{name} on the timeline"))
            .is_some()
    };
    wait_for(&mut harness, "clip", |h| on_timeline(h, "Raid"));

    click(&mut harness, "Memes");
    wait_for(&mut harness, "own meme", |h| {
        h.query_by_label("Add Shocked to the timeline").is_some()
    });
    // Long enough to unpack the animations.
    settle(&mut harness, 5_000);
    picture(&mut harness, "memes.png");
    click(&mut harness, "Add Shocked to the timeline");
    wait_for(&mut harness, "meme", |h| on_timeline(h, "Shocked"));

    click(&mut harness, "Sounds");
    settle(&mut harness, 1_000);
    let library = slipstream_library::list(&library, slipstream_library::Kind::Sounds);
    let sound = &library[0].name;
    // Plays silently in tests.
    click(&mut harness, &format!("Listen to {sound}"));
    settle(&mut harness, 200);
    click(&mut harness, &format!("Add {sound} to the timeline"));
    wait_for(&mut harness, "sound", |h| on_timeline(h, sound));
    settle(&mut harness, 1_000);
    picture(&mut harness, "tracks.png");
    let file = setup.dir.path().join("projects").join("Raid.toml");
    settle(&mut harness, 2_300);
    let project = Project::load(&file).unwrap();
    let track = project.layers.iter().find(|l| l.is_audio).unwrap();
    assert_eq!(track.clips.len(), 1);
    let mut all = project.layers.iter().flat_map(|l| &l.clips);
    let meme = all.find(|c| c.media.is_image()).unwrap();
    assert!((meme.look.scale - 0.4).abs() < 0.01);

    // Export, and share the result.
    click(&mut harness, "Export");
    harness.get_all_by_label("Export").last().unwrap().click();
    harness.run_steps(2);
    wait_for(&mut harness, "finished export", |h| {
        h.query_by_label("Export finished").is_some()
    });
    settle(&mut harness, 300);
    picture(&mut harness, "export-finished.png");
    click(&mut harness, "Share");
    settle(&mut harness, 300);
    harness.get_by_label("Webhook URL");
    picture(&mut harness, "share-first.png");
    click(&mut harness, "Add channel");
    harness.get_by_label_contains("That is not a webhook URL");

    // Nothing is posted in this test, as that would go to the real Discord.
    let webhook = |n: u32| {
        let address = format!(
            "https://discord.com/api/webhooks/12345678{n}/{}",
            "x".repeat(40)
        );
        slipstream_publish::discord::Webhook::parse(&address).unwrap()
    };
    let field = harness.get_all_by_role(Role::PasswordInput).next().unwrap();
    field.focus();
    harness.run_steps(2);
    // As if copied from Discord, with the line break that often comes along.
    let copied = format!("{}\n", webhook(0).address());
    harness.event(egui::Event::Paste(copied));
    harness.run_steps(2);
    click(&mut harness, "Add channel");
    settle(&mut harness, 800);
    assert!(controller.accounts().channels[0].webhook() == Some(webhook(0)));
    harness.get_by_label("Post to Discord");
    let others = [
        ("Raid team", "#clips", 50),
        ("Raid team", "#highlights", 50),
        ("Friends", "#gaming", 20),
    ];
    controller
        .change_accounts(|a| {
            for (n, (server, name, limit)) in others.into_iter().enumerate() {
                let webhook = webhook(n as u32 + 1);
                a.channels
                    .push(crate::accounts::Channel::new(server, name, &webhook, limit));
            }
        })
        .unwrap();
    settle(&mut harness, 200);
    click(&mut harness, "Channel 1");
    harness.get_by_label("Tick at least one channel.");
    click(&mut harness, "#clips");
    click(&mut harness, "#gaming");
    settle(&mut harness, 200);
    harness.get_by_label("Post to 2 channels");
    picture(&mut harness, "share-discord.png");
    click(&mut harness, "Tick all");
    harness.get_by_label("Post to 4 channels");
    click(&mut harness, "Edit Channel 1");
    settle(&mut harness, 100);
    picture(&mut harness, "share-edit.png");
    click(&mut harness, "Remove channel");
    settle(&mut harness, 200);
    harness.get_by_label("Post to 3 channels");

    // One of them has lost its webhook, and only that one is tried again.
    let channels = controller.accounts().channels;
    let deliveries = channels.iter().map(|c| crate::sharing::Delivery {
        target: crate::sharing::Target {
            webhook: c.webhook().unwrap(),
            name: c.full_name(),
            limit_mb: c.limit_mb,
        },
        result: match c.name.as_str() {
            "#gaming" => {
                Err("Discord does not know this webhook any more. It may have been deleted".into())
            }
            _ => Ok(()),
        },
    });
    controller.pretend_shared(crate::sharing::Outcome::Posted(deliveries.collect()));
    settle(&mut harness, 200);
    harness.get_by_label("Posted to 2 of 3 channels");
    picture(&mut harness, "share-partly.png");
    click(&mut harness, "Try the rest again");
    settle(&mut harness, 200);
    harness.get_by_label("Post to Discord");
    click(&mut harness, "YouTube");
    settle(&mut harness, 200);
    picture(&mut harness, "share-youtube.png");
    click(&mut harness, "Set up direct upload");
    settle(&mut harness, 200);
    picture(&mut harness, "share-setup.png");
    click(&mut harness, "Connect YouTube");
    harness.get_by_label_contains("A client ID ends with");

    // Leaving the page has left the form too.
    click(&mut harness, "Google Drive");
    settle(&mut harness, 200);
    harness.get_by_label("Open Google Drive");
    picture(&mut harness, "share-drive-first.png");
    controller
        .change_accounts(|a| a.drive = Some(google_account("Drive")))
        .unwrap();
    settle(&mut harness, 200);
    harness.get_by_label("Upload to Google Drive");
    picture(&mut harness, "share-drive.png");

    // Opens no page and no folder in tests, but does make the file.
    click(&mut harness, "TikTok");
    settle(&mut harness, 200);
    picture(&mut harness, "share-tiktok.png");
    click(&mut harness, "Open TikTok's upload page");
    wait_for(&mut harness, "end of sharing", |h| {
        h.query_by_label("Over to TikTok").is_some()
    });
    settle(&mut harness, 200);
    picture(&mut harness, "share-done.png");
    click(&mut harness, "Done");
    settle(&mut harness, 200);
    assert!(controller.share_progress().is_none());
    drop(harness);
    controller.stop();
}

/// Only paused, so that nothing is listened to.
#[test]
#[ignore = "needs a GPU and a sound device"]
fn sound_devices_can_be_chosen() {
    let setup = Setup::new();
    let controller = &setup.controller;
    controller.toggle_pause();
    let started = Instant::now();
    while controller.status().state != State::Paused {
        assert!(started.elapsed().as_secs() < 10);
        sleep(Duration::from_millis(20));
    }
    let mut config = controller.config();
    config.audio.system = true;
    config.audio.microphone = true;
    config.audio.microphone_device = Some(slipstream_core::config::AudioDevice {
        id: "gone".into(),
        name: "Old headset".into(),
    });
    controller.apply(config).unwrap();

    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 900.0));
    harness.run_steps(4);
    click(&mut harness, "Settings");
    let menu = |harness: &mut Harness<'_>, name: &str| {
        let menu = harness.get_by_role_and_label(Role::ComboBox, name);
        menu.scroll_to_me();
        harness.run_steps(8);
        harness.get_by_role_and_label(Role::ComboBox, name).click();
        harness.run_steps(4);
    };
    settle(&mut harness, 1_500);
    menu(&mut harness, "Microphone device");
    harness.get_by_label("Old headset (not connected)");
    picture(&mut harness, "sound-menu.png");
    click(&mut harness, "Windows default");
    settle(&mut harness, 300);
    picture(&mut harness, "sound.png");

    // The first real one for the speakers.
    let speakers = std::thread::spawn(|| {
        let _runtime = slipstream_win::MediaRuntime::new().unwrap();
        slipstream_audio::devices(slipstream_audio::AudioSource::System).unwrap()
    });
    let speakers = speakers.join().unwrap();
    menu(&mut harness, "System sound device");
    if let Some(first) = speakers.first() {
        click(&mut harness, &crate::widgets::shorten(&first.name, 46));
    }
    click(&mut harness, "Apply changes");
    let saved = Config::load(&setup.config).unwrap();
    assert_eq!(saved.audio.system_device.as_ref(), speakers.first());
    assert_eq!(saved.audio.microphone_device, None);

    // Without noise, and only while a key is held.
    assert!(!saved.audio.microphone_clean_up && saved.audio.push_to_talk.is_none());
    click(&mut harness, "Remove it from your voice");
    click(&mut harness, "Only record while you hold");
    let talk_key = |h: &Harness<'_>| h.query_by_label("Mouse button 4").is_some();
    assert!(talk_key(&harness));
    click(&mut harness, "Mouse button 4");
    harness.key_press(Key::Escape);
    harness.run_steps(2);
    assert!(talk_key(&harness));
    click(&mut harness, "Mouse button 4");
    harness.key_press(Key::Home);
    harness.run_steps(2);
    harness.get_by_label_contains("Home cannot be used");
    harness.key_press(Key::V);
    harness.run_steps(2);
    settle(&mut harness, 300);
    picture(&mut harness, "microphone.png");
    click(&mut harness, "Apply changes");
    let audio = Config::load(&setup.config).unwrap().audio;
    assert!(audio.microphone_clean_up);
    assert_eq!(audio.push_to_talk.unwrap().to_string(), "V");

    // Calls on their own track, and only the sound of one app.
    let option = |harness: &mut Harness<'_>, name: &str| {
        harness.get_by_label(name).scroll_to_me();
        harness.run_steps(8);
        click(harness, name);
    };
    option(&mut harness, "Keep it on its own track");
    harness.get_by_role_and_label(Role::ComboBox, "Voice chat app");
    assert!(
        harness
            .query_by_role_and_label(Role::ComboBox, "System sound device")
            .is_none()
    );
    menu(&mut harness, "Whose sound");
    click(&mut harness, "Only chosen apps");
    let first = |harness: &Harness<'_>, act: &dyn Fn(egui_kittest::Node<'_>)| {
        act(harness.get_all_by_role(Role::TextInput).next().unwrap());
    };
    first(&harness, &|field| field.scroll_to_me());
    harness.run_steps(8);
    first(&harness, &|field| field.focus());
    harness.run_steps(2);
    first(&harness, &|field| field.type_text("My Game"));
    harness.run_steps(2);
    click(&mut harness, "Add by name");
    settle(&mut harness, 300);
    picture(&mut harness, "sound-apps.png");
    click(&mut harness, "Apply changes");
    let audio = Config::load(&setup.config).unwrap().audio;
    assert_eq!(audio.voice_app.as_deref(), Some("Discord"));
    assert!(audio.only_chosen_apps);
    assert_eq!(audio.chosen_apps, ["My Game"]);
    assert_eq!(controller.status().state, State::Paused);
    drop(harness);
    controller.stop();
}

/// Not a real one, so Google would refuse it.
fn google_account(service: &str) -> slipstream_publish::google::Account {
    let account = serde_json::json!({
        "client_id": "123-abc.apps.googleusercontent.com",
        "client_secret": "secret",
        "refresh_token": "none",
        "service": service,
    });
    serde_json::from_value(account).unwrap()
}

/// Nothing is sent anywhere, as only a clip would be.
#[test]
#[ignore = "needs a GPU"]
fn socials_are_set_up_without_a_clip() {
    let setup = Setup::new();
    let controller = &setup.controller;
    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 900.0));
    harness.run_steps(4);
    click(&mut harness, "Socials");
    harness.get_by_label_contains("No channels yet");
    picture(&mut harness, "socials-first.png");

    click(&mut harness, "Add a channel");
    click(&mut harness, "Add channel");
    harness.get_by_label_contains("That is not a webhook URL");
    let address = |n: u32| {
        let token = "x".repeat(40);
        format!("https://discord.com/api/webhooks/12345678{n}/{token}")
    };
    let field = harness.get_by_role(Role::PasswordInput);
    field.focus();
    harness.run_steps(2);
    harness
        .get_by_role(Role::PasswordInput)
        .type_text(&address(0));
    harness.run_steps(2);
    picture(&mut harness, "socials-add.png");
    click(&mut harness, "Add channel");
    harness.run_steps(4);
    assert_eq!(controller.accounts().channels.len(), 1);
    assert!(harness.query_by_label("Add channel").is_none());

    controller
        .change_accounts(|a| {
            for (n, server, name) in [(1, "Raid team", "#clips"), (2, "Friends", "#gaming")] {
                let webhook = slipstream_publish::discord::Webhook::parse(&address(n)).unwrap();
                a.channels
                    .push(crate::accounts::Channel::new(server, name, &webhook, 50));
            }
        })
        .unwrap();
    harness.run_steps(4);
    picture(&mut harness, "socials.png");
    click(&mut harness, "Edit #clips on Raid team");
    click(&mut harness, "Cancel");
    assert_eq!(controller.accounts().channels.len(), 3);
    click(&mut harness, "Edit #clips on Raid team");
    click(&mut harness, "Remove channel");
    harness.run_steps(4);
    assert!(harness.query_by_label("Edit #clips on Raid team").is_none());
    assert_eq!(controller.accounts().channels.len(), 2);

    click(&mut harness, "Set up direct upload, YouTube");
    click(&mut harness, "Connect YouTube");
    harness.get_by_label_contains("A client ID ends with");
    picture(&mut harness, "socials-youtube.png");
    click(&mut harness, "Cancel");
    assert!(harness.query_by_label("Connect YouTube").is_none());

    // The app that was registered for one Google service does for the other.
    click(&mut harness, "Set up direct upload, Google Drive");
    harness.get_by_label_contains("turn on the Google Drive API");
    picture(&mut harness, "socials-drive.png");
    click(&mut harness, "Cancel");
    controller
        .change_accounts(|a| a.youtube = Some(google_account("YouTube")))
        .unwrap();
    harness.run_steps(4);
    click(&mut harness, "Set up direct upload, Google Drive");
    harness.get_by_label_contains("already, and that will do here too");
    picture(&mut harness, "socials-drive-again.png");
    click(&mut harness, "Cancel");
    controller
        .change_accounts(|a| a.drive = Some(google_account("Drive")))
        .unwrap();
    harness.run_steps(4);
    picture(&mut harness, "socials-connected.png");
    click(&mut harness, "Disconnect account, Google Drive");
    assert!(controller.accounts().drive.is_none());
    assert!(controller.accounts().youtube.is_some());
    drop(harness);
    controller.stop();
}

#[test]
#[ignore = "needs ffmpeg and a GPU"]
fn clips_are_filtered() {
    let setup = Setup::new();
    setup.controller.toggle_pause();
    let clips = setup.clips();
    for (name, seconds, app) in [
        ("Short fight", 5, "RuneLite"),
        ("Long fight", 45, "RuneLite"),
        ("Talk", 6, "Discord"),
        ("Old one", 7, ""),
    ] {
        let path = clips.join(name).with_extension("mp4");
        let source = format!(
            "-f lavfi -i testsrc2=s=640x360:r=10:d={seconds} -pix_fmt yuv420p -c:v libx264 -g 10"
        );
        ffmpeg(&source, &path);
        let mut file = std::fs::File::options().append(true).open(&path).unwrap();
        slipstream_mp4::append_app_name(&mut file, app).unwrap();
        if name == "Old one" {
            let before = std::time::SystemTime::now() - Duration::from_secs(40 * 86_400);
            file.set_modified(before).unwrap();
        }
    }
    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 860.0));
    click(&mut harness, "Clips");
    settle(&mut harness, 1_500);
    picture(&mut harness, "filters.png");
    let shown = |h: &Harness<'_>| {
        let all = ["Short fight", "Long fight", "Talk", "Old one"];
        let shown = all.into_iter().filter(|n| h.query_by_label(n).is_some());
        shown.collect::<Vec<_>>()
    };
    let choose = |h: &mut Harness<'_>, menu: &str, entry: &str| {
        h.get_by_role_and_label(Role::ComboBox, menu).click();
        h.run_steps(4);
        h.get_all_by_label(entry).last().unwrap().click();
        h.run_steps(4);
    };
    assert_eq!(shown(&harness).len(), 4);
    choose(&mut harness, "Application", "RuneLite");
    assert_eq!(shown(&harness), ["Short fight", "Long fight"]);
    choose(&mut harness, "Length", "Under 30 s");
    assert_eq!(shown(&harness), ["Short fight"]);
    picture(&mut harness, "filtered.png");
    choose(&mut harness, "Date", "Older");
    assert!(shown(&harness).is_empty());
    harness.get_by_label_contains("No clip matches");
    click(&mut harness, "Clear");
    assert_eq!(shown(&harness).len(), 4);
    choose(&mut harness, "Date", "Older");
    assert_eq!(shown(&harness), ["Old one"]);
    click(&mut harness, "Clear");
    choose(&mut harness, "Application", "Unknown application");
    assert_eq!(shown(&harness), ["Old one"]);
    drop(harness);
    setup.controller.stop();
}

#[test]
#[ignore = "records the screen for a few seconds, and needs a GPU"]
fn recording_can_wait_for_the_charger() {
    let setup = Setup::new();
    let controller = &setup.controller;
    let power = |has_battery, on_battery| slipstream_shell::PowerSource {
        has_battery,
        on_battery,
    };
    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 1300.0));
    let is = |state: State| move |_: &Harness<'_>| controller.status().state == state;

    // Without a battery there is nothing to choose.
    controller.power_changed(power(false, false));
    click(&mut harness, "Settings");
    let menu = "On battery";
    assert!(harness.query_by_label(menu).is_none());
    controller.power_changed(power(true, false));
    harness.run_steps(3);
    harness.get_by_role_and_label(Role::ComboBox, menu).click();
    harness.run_steps(4);
    click(&mut harness, "Pause until plugged in");
    settle(&mut harness, 200);
    picture(&mut harness, "power.png");
    click(&mut harness, "Apply changes");
    assert!(Config::load(&setup.config).unwrap().power.only_plugged_in);
    wait_for(&mut harness, "replay", is(State::Recording));

    // Unplugging finishes a recording, and nothing starts until plugged in.
    let recorded = clips::list(&setup.clips()).len();
    controller.toggle_recording_now();
    settle(&mut harness, 1_500);
    controller.power_changed(power(true, true));
    wait_for(&mut harness, "pause", is(State::Paused));
    wait_for(&mut harness, "recording", |_| {
        clips::list(&setup.clips()).len() == recorded + 1
    });
    controller.toggle_pause();
    controller.toggle_recording_now();
    settle(&mut harness, 500);
    assert_eq!(controller.status().state, State::Paused);
    let replay = harness.get_by_role_and_label(Role::Button, "Replay");
    replay.click();
    harness.run_steps(4);
    harness.get_by_label_contains("runs on battery");
    assert!(harness.query_by_label("Resume").is_none());
    picture(&mut harness, "on-battery.png");
    controller.power_changed(power(true, false));
    wait_for(&mut harness, "replay", is(State::Recording));

    // A pause of the user's own is respected.
    controller.toggle_pause();
    wait_for(&mut harness, "pause", is(State::Paused));
    controller.power_changed(power(true, true));
    controller.power_changed(power(true, false));
    settle(&mut harness, 500);
    assert_eq!(controller.status().state, State::Paused);
    drop(harness);
    controller.stop();
}

#[test]
#[ignore = "needs a GPU and ffmpeg"]
fn clips_are_starred() {
    let setup = Setup::new();
    let controller = &setup.controller;
    controller.toggle_pause();
    let clips = setup.clips();
    let first = clips.join("First.mp4");
    let source = "-f lavfi -i testsrc2=s=640x360:r=10:d=5 -pix_fmt yuv420p -c:v libx264";
    ffmpeg(source, &first);
    std::fs::copy(&first, clips.join("Second.mp4")).unwrap();
    let modified = first.metadata().unwrap().modified().unwrap();
    // Listed second.
    let file = std::fs::File::options()
        .write(true)
        .open(clips.join("Second.mp4"));
    file.unwrap()
        .set_modified(modified + Duration::from_secs(1))
        .unwrap();
    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 860.0));
    click(&mut harness, "Clips");
    wait_for(&mut harness, "both cards", |h| {
        h.query_all_by_label("Star").count() == 2
    });
    settle(&mut harness, 500);
    let star = harness.get_all_by_label("Star").last().unwrap();
    star.click();
    harness.run_steps(4);
    let starred = || {
        let is_starred = |f: &clips::SavedFile| {
            let mut file = std::fs::File::open(&f.path).unwrap();
            slipstream_mp4::read_facts(&mut file).unwrap().is_starred
        };
        let mut all = clips::list(&clips);
        all.retain(is_starred);
        all
    };
    wait_for(&mut harness, "a star", |_| starred().len() == 1);
    assert_eq!(starred()[0].name, "First");
    assert_eq!(first.metadata().unwrap().modified().unwrap(), modified);
    settle(&mut harness, 500);
    picture(&mut harness, "stars.png");
    harness.get_by_label_contains("without a star");
    // It keeps its star, and its date, while the list is read again.
    for _ in 0..40 {
        settle(&mut harness, 90);
        assert!(harness.query_by_label("Remove star").is_some());
    }
    // It plays as before.
    let log = Command::new("ffmpeg")
        .args(["-v", "warning", "-xerror", "-i"])
        .arg(&first)
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    assert!(log.status.success() && log.stderr.is_empty(), "{log:?}");
    click(&mut harness, "Starred");
    assert!(harness.query_by_label("Play Second").is_none());
    click(&mut harness, "Remove star");
    wait_for(&mut harness, "no star", |_| starred().is_empty());

    // Off until asked for, and then it says what it would do.
    assert_eq!(controller.config().output.tidy_after_days, None);
    click(&mut harness, "Settings");
    let tidy = harness.get_by_label("Move to the Recycle Bin after");
    tidy.scroll_to_me();
    harness.run_steps(6);
    click(&mut harness, "Move to the Recycle Bin after");
    wait_for(&mut harness, "the count", |h| {
        h.query_by_label("None are that old yet").is_some()
    });
    picture(&mut harness, "tidy.png");
    click(&mut harness, "Apply changes");
    let days = Config::load(&setup.config).unwrap().output.tidy_after_days;
    assert_eq!(days, Some(30));
    settle(&mut harness, 300);
    assert_eq!(clips::list(&clips).len(), 2);
    drop(harness);
    controller.stop();
}

#[test]
#[ignore = "needs a GPU and ffmpeg"]
fn clips_are_grouped_by_tags() {
    let setup = Setup::new();
    let controller = &setup.controller;
    controller.toggle_pause();
    let clips = setup.clips();
    let source = "-f lavfi -i testsrc2=s=640x360:r=10:d=5 -pix_fmt yuv420p -c:v libx264";
    ffmpeg(source, &clips.join("First.mp4"));
    for name in ["Second.mp4", "Third.mp4"] {
        std::fs::copy(clips.join("First.mp4"), clips.join(name)).unwrap();
    }
    let date = || clips.join("First.mp4").metadata().unwrap().modified();
    let modified = date().unwrap();
    let tags = |name: &str| {
        let mut file = std::fs::File::open(clips.join(name)).unwrap();
        slipstream_mp4::read_facts(&mut file).unwrap().tags
    };
    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 860.0));
    click(&mut harness, "Clips");
    wait_for(&mut harness, "all cards", |h| {
        h.query_all_by_label("Star").count() == 3
    });
    settle(&mut harness, 500);

    // Two at once, with a new tag.
    click(&mut harness, "Select clips");
    click(&mut harness, "Select First");
    click(&mut harness, "Select Second");
    harness.get_by_label("2 clips selected");
    picture(&mut harness, "selecting.png");
    click(&mut harness, "Tag selected");
    // The other one is the search.
    let new = |h: &Harness<'_>| h.get_all_by_role(Role::TextInput).last().unwrap().rect();
    let place = new(&harness).center();
    harness.drag_at(place);
    harness.run_steps(1);
    harness.drop_at(place);
    harness.run_steps(2);
    harness.event(egui::Event::Text("Zulrah".into()));
    harness.run_steps(2);
    click(&mut harness, "Add tag");
    picture(&mut harness, "tagging.png");
    click(&mut harness, "Save tags");
    wait_for(&mut harness, "both tags", |_| {
        tags("First.mp4") == ["Zulrah"] && tags("Second.mp4") == ["Zulrah"]
    });
    assert_eq!(date().unwrap(), modified);
    click(&mut harness, "Done");

    // The collection has just those two.
    click(&mut harness, "Zulrah (2)");
    harness.get_by_label("Play First");
    harness.get_by_label("Play Second");
    assert!(harness.query_by_label("Play Third").is_none());
    picture(&mut harness, "collection.png");

    // One of them alone loses it, from its own menu.
    harness.get_all_by_label("More").next().unwrap().click();
    harness.run_steps(3);
    click(&mut harness, "Tags");
    click(&mut harness, "Zulrah");
    click(&mut harness, "Save tags");
    wait_for(&mut harness, "one tag", |h| {
        h.query_by_label("Zulrah (1)").is_some()
    });
    click(&mut harness, "Remove tag");
    click(&mut harness, "Remove");
    wait_for(&mut harness, "no tags", |_| {
        tags("First.mp4").is_empty() && tags("Second.mp4").is_empty()
    });
    settle(&mut harness, 200);
    harness.get_by_label("Play Third");
    drop(harness);
    controller.stop();
}

#[test]
#[ignore = "needs a GPU and ffmpeg"]
fn a_clip_is_trimmed() {
    let setup = Setup::new();
    let controller = &setup.controller;
    controller.toggle_pause();
    let path = setup.clips().join("Fight.mp4");
    let source = "-f lavfi -i testsrc2=s=640x360:r=30:d=20 -f lavfi -i sine=d=20 -pix_fmt yuv420p -c:v libx264 -bf 0 -g 30 -c:a aac";
    ffmpeg(source, &path);
    let mut file = std::fs::File::options().append(true).open(&path).unwrap();
    slipstream_mp4::append_app_name(&mut file, "RuneLite").unwrap();
    slipstream_mp4::append_bookmarks(&mut file, &[Ticks::from_secs(12)]).unwrap();
    drop(file);
    let mut file = std::fs::File::options().read(true).write(true).open(&path);
    slipstream_mp4::set_tags(file.as_mut().unwrap(), &["Boss".into()]).unwrap();
    drop(file);
    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 860.0));
    click(&mut harness, "Clips");
    wait_for(&mut harness, "the card", |h| {
        h.query_by_label("Trim").is_some()
    });
    click(&mut harness, "Trim");
    wait_for(&mut harness, "the clip", |h| {
        h.query_by_label("Start").is_some()
    });
    let place = |h: &Harness<'_>, name: &str| h.get_by_label(name).rect().center();
    let (left, right) = (place(&harness, "Start"), place(&harness, "End"));
    let at = |seconds: f32| {
        let (from, to) = (left.x + 6.0, right.x - 6.0);
        egui::pos2(from + (to - from) * seconds / 20.0, left.y)
    };
    drag(&mut harness, left, at(10.2) - vec2(6.0, 0.0));
    drag(&mut harness, right, at(15.0) + vec2(6.0, 0.0));
    harness.key_press(Key::ArrowLeft);
    harness.run_steps(2);
    settle(&mut harness, 1_000);
    picture(&mut harness, "trim.png");
    click(&mut harness, "Save as new clip");
    wait_for(&mut harness, "the new clip", |_| {
        clips::list(&setup.clips()).len() == 2
    });
    let read = |name: &str| {
        let mut file = std::fs::File::open(setup.clips().join(name)).unwrap();
        slipstream_mp4::read_facts(&mut file).unwrap()
    };
    let facts = read("Fight trimmed.mp4");
    let length = facts.length.unwrap().as_secs_f64();
    assert!((length - 4.97).abs() < 0.05, "{length}");
    assert_eq!(facts.app.as_deref(), Some("RuneLite"));
    assert_eq!(facts.bookmarks, [Ticks::from_secs(2)]);
    assert_eq!(facts.tags, ["Boss"]);
    wait_for(&mut harness, "the end", |h| {
        h.query_by_label("End").is_none()
    });
    // The original is as it was.
    assert_eq!(read("Fight.mp4").length, Some(Ticks::from_secs(20)));

    // Replacing it. What cannot be deleted stays, and so does the new one.
    let source = std::fs::File::open(&path).unwrap();
    let modified = source.metadata().unwrap().modified().unwrap();
    let source = slipstream_mp4::Cuttable::read(&mut &source)
        .unwrap()
        .unwrap();
    let (from, to) = (Ticks::from_secs(3), Ticks::from_secs(7));
    let shorten = |remove| crate::trim::write(&source, &path, from, to, Some(remove));
    let problem = shorten(|_| Err("it is in use".into())).unwrap_err();
    assert!(problem.contains("Fight trimmed (2)"), "{problem}");
    assert_eq!(read("Fight.mp4").length, Some(Ticks::from_secs(20)));
    shorten(|p| std::fs::remove_file(p).map_err(|e| e.to_string())).unwrap();
    assert_eq!(read("Fight.mp4").length, Some(Ticks::from_secs(4)));
    assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);
    assert_eq!(clips::list(&setup.clips()).len(), 3);
    drop(harness);
    controller.stop();
}

#[test]
#[ignore = "records the screen for a few seconds, and needs a GPU"]
fn moments_are_bookmarked() {
    let setup = Setup::new();
    let controller = &setup.controller;
    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 860.0));
    wait_for(&mut harness, "footage", |_| {
        controller.status().held() > Ticks::from_secs(2)
    });
    controller.toggle_recording_now();
    settle(&mut harness, 1_000);
    click(&mut harness, "Bookmark");
    let marked = slipstream_win::now();
    settle(&mut harness, 1_500);
    assert_eq!(controller.status().bookmarks.len(), 1);
    picture(&mut harness, "bookmark.png");
    let passed = (slipstream_win::now() - marked).as_secs_f64();
    controller.toggle_recording_now();
    controller.save_now(None);
    wait_for(&mut harness, "both files", |_| controller.saves() == 2);
    // The moment itself, wherever each file starts.
    let clips = clips::list(&setup.clips());
    assert_eq!(clips.len(), 2);
    for clip in &clips {
        let mut file = std::fs::File::open(&clip.path).unwrap();
        let facts = slipstream_mp4::read_facts(&mut file).unwrap();
        let [mark] = facts.bookmarks[..] else {
            panic!("{facts:?}");
        };
        let after = (facts.length.unwrap() - mark).as_secs_f64();
        // The click itself takes a few frames, before and after.
        assert!((after - passed).abs() < 0.4, "{after} {passed}");
    }
    click(&mut harness, "Clips");
    settle(&mut harness, 1_500);
    picture(&mut harness, "bookmark-clips.png");
    harness.get_all_by_label("Edit").next().unwrap().click();
    settle(&mut harness, 1_500);
    harness.key_press(Key::B);
    settle(&mut harness, 500);
    picture(&mut harness, "bookmark-editor.png");
    drop(harness);
    controller.stop();
}

#[test]
#[ignore = "records a window for a few seconds, and needs a GPU"]
fn installed_games_are_recorded_and_windows_can_start_it() {
    use crate::games::{Game, Games, Store};
    use slipstream_shell::StartupState;
    let setup = Setup::new();
    let controller = &setup.controller;
    let game = |name: &str, store, folder: &str| {
        let folder = setup.dir.path().join(folder);
        std::fs::create_dir(&folder).unwrap();
        Game {
            name: name.into(),
            store,
            folder,
            program: None,
        }
    };
    let games = vec![
        game("Space Farm", Store::Steam, "farm"),
        game("Castle Builder Deluxe Edition", Store::Epic, "castle"),
        game("Old Dungeon", Store::Gog, "dungeon"),
    ];
    let mut windows = slipstream_capture::open_apps(&mut Default::default());
    windows.retain(|a| !a.is_minimised);
    let mut open = windows.into_iter().max_by_key(|a| a.area).unwrap();
    (open.name, open.file) = ("UE Shipping".into(), Some("shipping".into()));
    open.program = games[0].folder.join("shipping.exe");
    controller.pretend_games(Games::new(games));
    controller.pretend_open(vec![open.clone()]);
    controller.power_changed(slipstream_shell::PowerSource::default());

    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 1300.0));
    let is = |state: State| move |_: &Harness<'_>| controller.status().state == state;
    click(&mut harness, "Settings");
    let starts = "Start in the tray when you sign in";
    assert_eq!(controller.startup_state(), StartupState::Off);
    click(&mut harness, starts);
    assert_eq!(controller.startup_state(), StartupState::On);
    // It needs no applying.
    assert!(harness.query_by_label("Apply changes").is_none());
    picture(&mut harness, "startup.png");
    click(&mut harness, starts);
    assert_eq!(controller.startup_state(), StartupState::Off);
    let key = format!(r"Software\Slipstream test {}", std::process::id());
    slipstream_shell::unregister(&key).unwrap();

    harness
        .get_by_role_and_label(Role::ComboBox, "Apps")
        .click();
    harness.run_steps(4);
    let entry = "Only for chosen apps";
    harness.get_all_by_label(entry).last().unwrap().click();
    harness.run_steps(4);
    let ticked = |h: &Harness<'_>, name: &str| {
        let tile = h.get_by_role_and_label(Role::CheckBox, name);
        tile.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    };
    harness.get_by_label("3 found");
    // The program is not there a second time.
    assert!(harness.query_by_label("UE Shipping").is_none());
    // On from the start, and can be turned off.
    let adds = "Add them by themselves, and record when one starts";
    assert!(ticked(&harness, "Space Farm") && ticked(&harness, adds));
    click(&mut harness, adds);
    assert!(!ticked(&harness, "Space Farm"));
    click(&mut harness, adds);
    assert!(ticked(&harness, "Space Farm"));
    click(&mut harness, "Old Dungeon");
    assert!(!ticked(&harness, "Old Dungeon"));
    settle(&mut harness, 200);
    picture(&mut harness, "games.png");
    click(&mut harness, "Apply changes");
    wait_for(&mut harness, "replay", is(State::Recording));
    let source = slipstream_engine::Source::Window(open.window);
    assert_eq!(controller.source(), source);
    let saved = Config::load(&setup.config).unwrap().apps;
    assert!(saved.add_games && saved.only.is_empty());
    assert_eq!(saved.skipped_games, ["Old Dungeon"]);

    // One that starts later takes over.
    let mut later = open.clone();
    later.name = "Later".into();
    later.program = setup.dir.path().join("castle").join("castle.exe");
    controller.pretend_open(vec![open.clone(), later]);
    wait_for(&mut harness, "later game", |_| {
        controller.followed_app().as_deref() == Some("Later")
    });
    controller.pretend_open(vec![open.clone()]);

    click(&mut harness, "Space Farm");
    click(&mut harness, "Apply changes");
    wait_for(&mut harness, "pause", is(State::Paused));

    // The other list has the same choice, and ticks of its own.
    harness
        .get_by_role_and_label(Role::ComboBox, "Apps")
        .click();
    harness.run_steps(4);
    let entry = "Except for chosen apps";
    harness.get_all_by_label(entry).last().unwrap().click();
    harness.run_steps(4);
    let only_games = "Only record games from Steam, Epic and GOG";
    assert!(!ticked(&harness, only_games));
    click(&mut harness, only_games);
    assert!(!ticked(&harness, "Space Farm") && !ticked(&harness, "Old Dungeon"));
    click(&mut harness, "Old Dungeon");
    settle(&mut harness, 200);
    picture(&mut harness, "games-except.png");
    click(&mut harness, "Apply changes");
    wait_for(&mut harness, "replay", is(State::Recording));
    assert_eq!(controller.source(), source);
    let mut other = open.clone();
    other.program = setup.dir.path().join("dungeon").join("old.exe");
    controller.pretend_open(vec![open, other]);
    wait_for(&mut harness, "pause", is(State::Paused));
    controller.pretend_open(vec![]);
    wait_for(&mut harness, "no game", |_| {
        controller.hold() == Some(crate::watch::Hold::NoApp)
    });
    drop(harness);
    controller.stop();
}

#[test]
#[ignore = "records a window for a few seconds, and needs a GPU"]
fn recording_follows_the_chosen_apps() {
    let setup = Setup::new();
    let controller = &setup.controller;
    // Stands in for a game. Any window will do, as nothing is kept.
    let mut windows = slipstream_capture::open_apps(&mut Default::default());
    windows.retain(|a| !a.is_minimised);
    let mut game = windows.into_iter().max_by_key(|a| a.area).unwrap();
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    (game.name, game.file) = ("Test Game 2".into(), Some("testgame".into()));
    game.program = windows.join("explorer.exe");
    let mut bank = game.clone();
    (bank.name, bank.file) = ("My Bank".into(), Some("bank".into()));
    bank.program = windows.join("System32").join("notepad.exe");
    let mut beta = bank.clone();
    beta.name = "Test Game 2 Launcher".into();
    // All were open once, and are remembered.
    controller.pretend_open(vec![game.clone(), bank.clone(), beta]);
    controller.app_choices();
    controller.pretend_open(vec![bank.clone()]);
    controller.power_changed(slipstream_shell::PowerSource::default());

    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 1300.0));
    let is = |state: State| move |_: &Harness<'_>| controller.status().state == state;
    let choose = |h: &mut Harness<'_>, entry: &str| {
        h.get_by_role_and_label(Role::ComboBox, "Apps").click();
        h.run_steps(4);
        h.get_all_by_label(entry).last().unwrap().click();
        h.run_steps(4);
    };
    let add = |h: &mut Harness<'_>, name: &str| {
        let field = h.get_all_by_role(Role::TextInput).next().unwrap();
        field.focus();
        h.run_steps(2);
        let field = h.get_all_by_role(Role::TextInput).next().unwrap();
        field.type_text(name);
        h.run_steps(2);
        click(h, "Add by name");
    };
    click(&mut harness, "Settings");
    choose(&mut harness, "Only for chosen apps");
    let ticked = |h: &Harness<'_>, name: &str| {
        let tile = h.get_by_role_and_label(Role::CheckBox, name);
        tile.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    };
    add(&mut harness, "Typed app");
    assert!(ticked(&harness, "Typed app"));
    click(&mut harness, "Typed app");
    assert!(harness.query_by_label("Typed app").is_none());
    assert!(!ticked(&harness, "Test Game 2"));
    click(&mut harness, "Test Game 2");
    assert!(ticked(&harness, "Test Game 2"));
    assert!(!ticked(&harness, "Test Game 2 Launcher"));
    settle(&mut harness, 200);
    picture(&mut harness, "apps-only.png");
    click(&mut harness, "Apply changes");
    wait_for(&mut harness, "pause", is(State::Paused));
    // Nothing can be recorded, also not by hand.
    controller.toggle_recording_now();
    controller.toggle_pause();
    settle(&mut harness, 300);
    assert_eq!(controller.status().state, State::Paused);

    // Noticed without being told, as it would be in real use.
    controller.pretend_open(vec![game.clone()]);
    wait_for(&mut harness, "replay", is(State::Recording));
    assert_eq!(
        controller.source(),
        slipstream_engine::Source::Window(game.window)
    );
    let replay = harness.get_by_role_and_label(Role::Button, "Replay");
    replay.click();
    harness.run_steps(4);
    harness.get_by_label("Test Game 2");
    controller.pretend_open(vec![]);
    wait_for(&mut harness, "pause", is(State::Paused));
    harness.get_by_label_contains("No game or app that you chose is open");
    settle(&mut harness, 300);
    picture(&mut harness, "apps-waiting.png");

    // Everything but one application, which ends a recording.
    click(&mut harness, "Settings");
    choose(&mut harness, "Except for chosen apps");
    settle(&mut harness, 200);
    click(&mut harness, "My Bank");
    settle(&mut harness, 200);
    picture(&mut harness, "apps-except.png");
    click(&mut harness, "Apply changes");
    wait_for(&mut harness, "replay", is(State::Recording));
    assert!(matches!(
        controller.source(),
        slipstream_engine::Source::Screen(_)
    ));
    let before = clips::list(&setup.clips()).len();
    controller.toggle_recording_now();
    settle(&mut harness, 1_500);
    controller.pretend_open(vec![game, bank]);
    wait_for(&mut harness, "pause", is(State::Paused));
    wait_for(&mut harness, "recording", |_| {
        clips::list(&setup.clips()).len() == before + 1
    });
    choose(&mut harness, "All the time");
    click(&mut harness, "Apply changes");
    wait_for(&mut harness, "replay", is(State::Recording));
    let saved = Config::load(&setup.config).unwrap().apps;
    assert_eq!(
        (saved.only, saved.except),
        (vec!["Test Game 2".into()], vec!["My Bank".into()])
    );
    drop(harness);
    controller.stop();
}

#[test]
#[ignore = "needs a GPU and ffmpeg"]
fn pictures_freeze_repeat_move_and_take_over() {
    let setup = Setup::new();
    setup.controller.toggle_pause();
    ffmpeg(
        "-f lavfi -i testsrc2=s=1280x720:r=60:d=8 -f lavfi -i sine=f=300:d=8 -pix_fmt yuv420p -c:v libx264 -g 60 -c:a aac",
        &setup.clips().join("Boss fight.mp4"),
    );
    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1360.0, 860.0));
    click(&mut harness, "Clips");
    settle(&mut harness, 1_000);
    click(&mut harness, "Edit");
    let name = "Boss fight on the timeline";
    wait_for(&mut harness, "clip on the timeline", |h| {
        h.query_by_label(name).is_some()
    });
    settle(&mut harness, 500);
    let file = setup.dir.path().join("projects").join("Boss fight.toml");
    let load = |harness: &mut Harness<'_>| {
        settle(harness, 2_300);
        Project::load(&file).unwrap()
    };
    let ruler = harness.get_by_label("Ruler").rect().center().y;
    let whole = harness.get_by_label(name).rect();
    let go = |harness: &mut Harness<'_>, x: f32| {
        harness.drag_at(Pos2::new(x, ruler));
        harness.run_steps(1);
        harness.drop_at(Pos2::new(x, ruler));
        settle(harness, 300);
    };

    // Freeze it in the middle, and then repeat what came before that.
    go(&mut harness, whole.center().x);
    harness.key_press(Key::F);
    harness.run_steps(3);
    harness.get_by_label_contains("A frozen picture");
    harness.key_press(Key::R);
    harness.run_steps(3);
    let project = load(&mut harness);
    let clips = &project.layers[0].clips;
    assert_eq!(clips.len(), 4);
    assert_eq!(clips.iter().filter(|c| c.frozen.is_some()).count(), 1);
    let again = clips.iter().find(|c| c.speed == 0.5).unwrap();
    assert_eq!(again.length(), Ticks::from_secs(6));
    assert_eq!(project.length(), Ticks::from_secs(16));

    // It is selected. Let it take over with a wipe.
    harness
        .get_by_role_and_label(Role::ComboBox, "Transition")
        .click();
    harness.run_steps(4);
    click(&mut harness, "Wipe");
    settle(&mut harness, 200);
    // One step, and another by making it larger elsewhere.
    harness.get_by_label("Add step").scroll_to_me();
    harness.run_steps(8);
    click(&mut harness, "Add step");
    harness.get_by_label("Remove step");
    let scale = whole.width() / 8.0;
    go(&mut harness, whole.center().x + scale * 2.0);
    let size = harness.get_by_role_and_label(Role::Slider, "Size").rect();
    let handle = Pos2::new(size.left() + 30.0, size.center().y);
    drag(&mut harness, handle, handle + vec2(30.0, 0.0));
    settle(&mut harness, 500);
    picture(&mut harness, "motion.png");
    let project = load(&mut harness);
    let again = project.clips().find(|c| c.speed == 0.5).unwrap();
    assert_eq!(
        again.enter.unwrap().kind,
        slipstream_project::TransitionKind::Wipe
    );
    assert_eq!(again.steps.len(), 2);
    assert_eq!(again.steps[0].scale, 1.0);
    assert!(again.steps[1].scale != 1.0);

    // Captions say what they need before anything is downloaded.
    click(&mut harness, "Captions");
    settle(&mut harness, 200);
    picture(&mut harness, "captions.png");
    harness.get_by_label_contains("downloaded once from huggingface.co");
    harness.get_by_label("Download and make captions");
    click(&mut harness, "Cancel");
    assert!(!setup.dir.path().join("speech").exists());

    click(&mut harness, "Ready-made");
    settle(&mut harness, 200);
    picture(&mut harness, "ready-made.png");
    click(&mut harness, "Slow zoom in");
    let project = load(&mut harness);
    let again = project.clips().find(|c| c.speed == 0.5).unwrap();
    assert_eq!(again.steps.len(), 2);
    assert!(again.steps[1].scale > again.steps[0].scale);
    drop(harness);
    setup.controller.stop();
}

#[test]
#[ignore = "needs a GPU"]
fn text_is_added_and_typed() {
    let setup = Setup::new();
    let mut closed = Closed::Dismissed;
    let mut harness = setup.harness(&mut closed, vec2(1280.0, 900.0));
    click(&mut harness, "Editor");
    click(&mut harness, "New project");
    settle(&mut harness, 300);
    // With the key, which must not end up in the text.
    harness.event(egui::Event::Text("t".into()));
    harness.key_press(egui::Key::T);
    harness.run_steps(4);
    let field = || egui_kittest::kittest::By::new().role(Role::MultilineTextInput);
    harness.get(field()).type_text("GG WP\nwhat a drop");
    settle(&mut harness, 600);
    harness.get_by_label("GG WP what a drop on the timeline");
    picture(&mut harness, "text.png");
    settle(&mut harness, 2_300);
    let folder = setup.dir.path().join("projects");
    let file = std::fs::read_dir(folder).unwrap().next().unwrap().unwrap();
    let project = Project::load(&file.path()).unwrap();
    let clip = project.clips().next().unwrap();
    let text = clip.text.as_ref().unwrap();
    assert_eq!(text.content, "GG WP\nwhat a drop");
    // Above the footage, which there is none of yet.
    assert_eq!(project.layer_of(clip.id), Some(1));
    drop(harness);
    setup.controller.stop();
}
