//! The windows of the setup program: one to install, one to uninstall.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use eframe::egui::{
    self, Align2, CentralPanel, Frame, Label, Margin, Panel, RichText, Role, Sense, Stroke,
    StrokeKind, TextEdit, Ui, ViewportBuilder, ViewportCommand, WidgetInfo, vec2,
};
use slipstream_update::Version;

use crate::AnyError;
use crate::install::{
    Extras, Kind, Places, folder_within, install, is_installed_copy, suggested_folder, uninstall,
};
use crate::settings::ask_for_folder;
use crate::theme::{self, SIGN_BLUE, WHITE, bold, regular};
use crate::widgets::main_button;

pub const SIZE: [f32; 2] = [640.0, 540.0];

/// Asks how and where to install the program at `setup`, and does it.
pub fn run(setup: &Path) -> Result<(), AnyError> {
    let program = std::fs::read(setup)?;
    let page = InstallPage::new(Places::of_this_user()?, program);
    show(
        "Slipstream setup",
        move |ui, page: &mut InstallPage| page.show(ui),
        page,
    )
}

/// Asks whether to uninstall, and does it. A program cannot delete itself
/// while it runs, so the installed one hands over to a copy of itself.
pub fn run_uninstall(program: &Path) -> Result<(), AnyError> {
    let places = Places::of_this_user()?;
    if is_installed_copy(&places, program) {
        let temp = std::env::temp_dir();
        let copy = temp.join("slipstream-uninstall.exe");
        // Fails if that copy is running, and then its window is open already.
        std::fs::copy(program, &copy)?;
        Command::new(copy)
            .arg("--uninstall")
            .current_dir(temp)
            .spawn()?;
        return Ok(());
    }
    let page = UninstallPage::new(places);
    show(
        "Uninstall Slipstream",
        |ui, page: &mut UninstallPage| page.show(ui),
        page,
    )
}

struct SetupWindow<P, F>(P, F);

impl<P, F: Fn(&mut Ui, &mut P)> eframe::App for SetupWindow<P, F> {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        (self.1)(ui, &mut self.0);
    }
}

fn show<P>(title: &str, draw: impl Fn(&mut Ui, &mut P), page: P) -> Result<(), AnyError> {
    let mut viewport = ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(SIZE)
        .with_resizable(false)
        .with_maximize_button(false);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/window.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        title,
        options,
        Box::new(|creation| {
            theme::install(&creation.egui_ctx);
            Ok(Box::new(SetupWindow(page, draw)))
        }),
    )?;
    Ok(())
}

pub struct InstallPage {
    places: Places,
    /// This program, which is what gets installed.
    program: Vec<u8>,
    installed: Option<PathBuf>,
    kind: Kind,
    /// For the installed and the portable kind.
    folders: [String; 2],
    extras: Extras,
    picked: Option<Receiver<Option<PathBuf>>>,
    error: Option<String>,
    /// The new program, once it is there.
    done: Option<PathBuf>,
}

impl InstallPage {
    pub fn new(places: Places, program: Vec<u8>) -> Self {
        let folder = |kind| suggested_folder(kind, &places).display().to_string();
        Self {
            installed: places.installed(),
            extras: Extras {
                in_start_menu: true,
                starts_with_windows: places.starts_with_windows(),
            },
            folders: [folder(Kind::Installed), folder(Kind::Portable)],
            places,
            program,
            kind: Kind::Installed,
            picked: None,
            error: None,
            done: None,
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        if let Some(Ok(answer)) = self.picked.as_ref().map(Receiver::try_recv) {
            self.picked = None;
            if let Some(folder) = answer {
                *self.folder() = folder_within(folder).display().to_string();
                self.error = None;
            }
        }
        header(ui, &format!("Slipstream {}", Version::current()));
        match self.done.clone() {
            Some(program) => self.finished(ui, &program),
            None => self.choices(ui),
        }
    }

    fn folder(&mut self) -> &mut String {
        &mut self.folders[usize::from(self.kind == Kind::Portable)]
    }

    fn choices(&mut self, ui: &mut Ui) {
        let is_running = (self.places.is_running)();
        footer(ui, |ui| {
            let name = match self.kind {
                Kind::Installed => "Install",
                Kind::Portable => "Create portable copy",
            };
            let go = ui.add_enabled_ui(!is_running, |ui| main_button(ui, name));
            if go.inner.clicked() {
                self.go();
            }
            if ui.button("Cancel").clicked() {
                close(ui);
            }
            if is_running {
                // Looks again, to go on once it was closed.
                ui.ctx().request_repaint_after(Duration::from_millis(500));
                problem(
                    ui,
                    "Slipstream is running. Quit it from its tray icon first.",
                );
            } else if let Some(error) = &self.error {
                problem(ui, error);
            }
        });
        body(ui, |ui| {
            for (kind, title, text) in [
                (
                    Kind::Installed,
                    "Install on this PC",
                    "Windows lists it with your other apps, where you can uninstall it",
                ),
                (
                    Kind::Portable,
                    "Portable",
                    "One folder with the program, its settings and projects, to keep anywhere",
                ),
            ] {
                if option(ui, title, text, self.kind == kind).clicked() && self.kind != kind {
                    self.kind = kind;
                    self.error = None;
                    // It belongs to the other folder.
                    self.picked = None;
                }
                ui.add_space(4.0);
            }
            ui.add_space(12.0);
            let label = ui.label("Folder");
            ui.horizontal(|ui| {
                let edit = TextEdit::singleline(self.folder()).desired_width(460.0);
                if ui.add(edit).labelled_by(label.id).changed() {
                    self.error = None;
                }
                if ui.button("Choose").clicked() && self.picked.is_none() {
                    let title = "Choose where to put Slipstream";
                    self.picked = Some(ask_for_folder(ui.ctx().clone(), title));
                }
            });
            if self.kind == Kind::Installed {
                ui.add_space(8.0);
                ui.checkbox(&mut self.extras.in_start_menu, "Add to the Start menu");
                let starts = &mut self.extras.starts_with_windows;
                ui.checkbox(starts, "Start with Windows, in the tray");
                if let Some(old) = &self.installed {
                    let text = format!("Replaces the copy in {}", old.display());
                    ui.add(Label::new(RichText::new(text).weak()).truncate());
                }
            }
        });
    }

    fn go(&mut self) {
        let folder = PathBuf::from(self.folder().trim());
        let result = install(&self.places, self.kind, &folder, self.extras, &self.program);
        match result {
            Ok(program) => self.done = Some(program),
            Err(e) => self.error = Some(e),
        }
    }

    fn finished(&mut self, ui: &mut Ui, program: &Path) {
        footer(ui, |ui| {
            if main_button(ui, "Start Slipstream").clicked() {
                let folder = program.parent().unwrap_or(program);
                match Command::new(program).current_dir(folder).spawn() {
                    Ok(_) => close(ui),
                    Err(e) => self.error = Some(format!("It could not be started: {e}")),
                }
            }
            if ui.button("Close").clicked() {
                close(ui);
            }
            if let Some(error) = &self.error {
                problem(ui, error);
            }
        });
        body(ui, |ui| {
            let title = match self.kind {
                Kind::Installed => "Slipstream is installed",
                Kind::Portable => "Your portable copy is ready",
            };
            ui.label(RichText::new(title).font(bold(20.0)));
            ui.add_space(6.0);
            ui.add(Label::new(program.display().to_string()).wrap());
            ui.add_space(6.0);
            let text = match self.kind {
                Kind::Installed if self.extras.in_start_menu => {
                    "You can find it in the Start menu. The setup file is no longer needed."
                }
                Kind::Installed => "The setup file is no longer needed.",
                Kind::Portable => {
                    "To move it, quit Slipstream and move the whole folder. To remove it, \
                     delete the folder. Clips are saved in your Videos folder unless you \
                     choose another one in Settings."
                }
            };
            ui.add(Label::new(text).wrap());
        });
    }
}

pub struct UninstallPage {
    places: Places,
    installed: Option<PathBuf>,
    with_settings: bool,
    error: Option<String>,
    is_done: bool,
}

impl UninstallPage {
    pub fn new(places: Places) -> Self {
        Self {
            installed: places.installed(),
            places,
            with_settings: false,
            error: None,
            is_done: false,
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        header(ui, "Uninstall Slipstream");
        let Some(folder) = self.installed.clone().filter(|_| !self.is_done) else {
            footer(ui, |ui| {
                if main_button(ui, "Close").clicked() {
                    close(ui);
                }
            });
            body(ui, |ui| {
                let text = if self.is_done {
                    "Slipstream is uninstalled. Your clips are still there."
                } else {
                    "Slipstream is not installed. To remove a portable copy, delete its folder."
                };
                ui.add(Label::new(text).wrap());
            });
            return;
        };
        let is_running = (self.places.is_running)();
        footer(ui, |ui| {
            let go = ui.add_enabled_ui(!is_running, |ui| main_button(ui, "Uninstall"));
            if go.inner.clicked() {
                match uninstall(&self.places, self.with_settings) {
                    Ok(()) => self.is_done = true,
                    Err(e) => self.error = Some(e),
                }
            }
            if ui.button("Cancel").clicked() {
                close(ui);
            }
            if is_running {
                ui.ctx().request_repaint_after(Duration::from_millis(500));
                problem(
                    ui,
                    "Slipstream is running. Quit it from its tray icon first.",
                );
            } else if let Some(error) = &self.error {
                problem(ui, error);
            }
        });
        body(ui, |ui| {
            let text = format!("This removes Slipstream from {}.", folder.display());
            ui.add(Label::new(text).wrap());
            ui.label("Your clips are kept.");
            ui.add_space(12.0);
            let text = "Also delete my settings and editor projects";
            ui.checkbox(&mut self.with_settings, text);
        });
    }
}

fn header(ui: &mut Ui, title: &str) {
    let frame = Frame::new()
        .fill(SIGN_BLUE)
        .inner_margin(Margin::symmetric(28, 20));
    Panel::top("header")
        .show_separator_line(false)
        .frame(frame)
        .show(ui, |ui| {
            ui.label(RichText::new(title).font(bold(24.0)).color(WHITE));
        });
}

fn footer(ui: &mut Ui, buttons: impl FnOnce(&mut Ui)) {
    let frame = Frame::new()
        .fill(ui.visuals().panel_fill)
        .inner_margin(Margin::symmetric(28, 18));
    Panel::bottom("footer")
        .show_separator_line(false)
        .frame(frame)
        .show(ui, |ui| ui.horizontal(buttons));
}

fn body(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    let frame = Frame::new()
        .fill(ui.visuals().panel_fill)
        .inner_margin(Margin::symmetric(28, 22));
    CentralPanel::default().frame(frame).show(ui, contents);
}

fn problem(ui: &mut Ui, text: &str) {
    let colour = ui.visuals().error_fg_color;
    ui.add(Label::new(RichText::new(text).color(colour)).wrap());
}

fn close(ui: &Ui) {
    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
}

/// One of a few choices, with an explanation.
fn option(ui: &mut Ui, title: &str, text: &str, is_chosen: bool) -> egui::Response {
    let size = vec2(ui.available_width(), 64.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, is_chosen, title));
    let visuals = ui.visuals();
    let (ink, weak) = (visuals.strong_text_color(), visuals.weak_text_color());
    let line = if is_chosen || response.has_focus() {
        Stroke::new(2.0, visuals.selection.stroke.color)
    } else {
        visuals.widgets.inactive.bg_stroke
    };
    let fill = if response.hovered() {
        visuals.widgets.hovered.weak_bg_fill
    } else {
        visuals.widgets.inactive.weak_bg_fill
    };
    let painter = ui.painter();
    painter.rect(rect, 8.0, fill, line, StrokeKind::Inside);
    let dot = rect.left_center() + vec2(24.0, 0.0);
    painter.circle_stroke(dot, 8.0, Stroke::new(2.0, ink));
    if is_chosen {
        painter.circle_filled(dot, 4.0, ink);
    }
    let at = rect.left_top() + vec2(48.0, 11.0);
    painter.text(at, Align2::LEFT_TOP, title, bold(16.0), ink);
    let at = at + vec2(0.0, 23.0);
    painter.text(at, Align2::LEFT_TOP, text, regular(14.0), weak);
    response
}
