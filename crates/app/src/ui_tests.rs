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
use egui_kittest::{Harness, kittest::Queryable};
use slipstream_core::Ticks;
use slipstream_core::config::Config;
use slipstream_engine::State;
use slipstream_project::Project;
use slipstream_update::Release;

use crate::clips;
use crate::controller::{Controller, UiMessage};
use crate::install::{Kind, install, tests::TestPlaces};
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
        .with_size(vec2(640.0, 500.0))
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
    install(&test.places, Kind::Installed, &old, false, b"old").unwrap();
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
    click(&mut harness, "Install");
    harness.get_by_label("Slipstream is installed");
    drop(harness);
    assert_eq!(std::fs::read(old.join("slipstream.exe")).unwrap(), b"new");
    let shortcut = test.places.start_menu.join("Slipstream.lnk");
    assert!(shortcut.exists());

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
    harness.get_by_label("Slipstream 9.8.7 is available");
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

    // Pause and start again.
    let replay = harness.get_by_role_and_label(Role::Button, "Replay");
    replay.click();
    harness.run_steps(4);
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
