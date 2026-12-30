//! The main window: side navigation, and the page it leads to.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use eframe::egui::{
    self, Align2, CentralPanel, Color32, Frame, Margin, Panel, Rect, RichText, Role, Sense, Stroke,
    StrokeKind, Ui, ViewportBuilder, ViewportCommand, WidgetInfo, pos2, vec2,
};
use slipstream_editor::Thumbnails;
use slipstream_engine::{State, Status};
use slipstream_win::now;

use crate::clips::{Cards, ClipsPage, Library};
use crate::controller::{Controller, UiMessage};
use crate::editor::EditorPage;
use crate::icons::{self, Icon};
use crate::replay::ReplayPage;
use crate::settings::SettingsPage;
use crate::share::ShareDialog;
use crate::socials::SocialsPage;
use crate::textures::Textures;
use crate::theme::{DEEP_BLUE, INK, PALE_BLUE, RED, SIGN_BLUE, WHITE, YELLOW, bold, regular};
use crate::trim::TrimDialog;
use crate::widgets::{on_blue, sign_line, wide_button};
use crate::{format, theme};

const NAV_WIDTH: f32 = 216.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// Recording goes on in the background.
    Dismissed,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Replay,
    Clips,
    Editor,
    Socials,
    Settings,
}

/// Where to go once the current page has been drawn.
pub enum Go {
    Page(Page),
    /// Open a clip in the editor.
    Edit(PathBuf),
    Share(PathBuf),
    Trim(PathBuf),
}

/// What every page needs.
pub struct App<'a> {
    pub controller: &'a Controller,
    pub thumbnails: Thumbnails,
    pub textures: Textures,
    pub go: Option<Go>,
}

/// Shows the window until the user closes it.
pub fn run(controller: &Controller, messages: &Receiver<UiMessage>) -> eframe::Result<Closed> {
    let mut viewport = ViewportBuilder::default()
        .with_title("Slipstream")
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([940.0, 600.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/window.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        centered: true,
        ..Default::default()
    };
    let mut closed = Closed::Dismissed;
    let result = eframe::run_native(
        "Slipstream",
        options,
        Box::new(|creation| {
            theme::install(&creation.egui_ctx);
            controller.set_window(Some(creation.egui_ctx.clone()));
            Ok(Box::new(Window::new(
                &creation.egui_ctx,
                controller,
                messages,
                &mut closed,
            )?))
        }),
    );
    controller.set_window(None);
    result.map(|()| closed)
}

pub(crate) struct Window<'a> {
    messages: &'a Receiver<UiMessage>,
    closed: &'a mut Closed,
    app: App<'a>,
    page: Page,
    library: Library,
    cards: Cards,
    replay: ReplayPage,
    clips: ClipsPage,
    pub(crate) editor: EditorPage,
    socials: SocialsPage,
    settings: SettingsPage,
    trim: Option<TrimDialog>,
    share: Option<ShareDialog>,
    /// Closed while its upload goes on.
    hidden_share: Option<ShareDialog>,
}

impl<'a> Window<'a> {
    pub(crate) fn new(
        ctx: &egui::Context,
        controller: &'a Controller,
        messages: &'a Receiver<UiMessage>,
        closed: &'a mut Closed,
    ) -> std::io::Result<Self> {
        let config = controller.config();
        let repaint = ctx.clone();
        Ok(Self {
            messages,
            closed,
            app: App {
                controller,
                thumbnails: Thumbnails::new(move || repaint.request_repaint())?,
                textures: Textures::default(),
                go: None,
            },
            page: Page::Replay,
            library: Library::default(),
            cards: Cards::default(),
            replay: ReplayPage::new(&config),
            clips: ClipsPage::default(),
            editor: EditorPage::new(controller.projects_folder(), controller.library_folder()),
            socials: SocialsPage::default(),
            settings: SettingsPage::new(config),
            trim: None,
            share: None,
            hidden_share: None,
        })
    }
}

impl eframe::App for Window<'_> {
    /// Also runs while the window is minimised.
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        while let Ok(message) = self.messages.try_recv() {
            match message {
                UiMessage::Show => {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                UiMessage::Quit => self.quit(ctx),
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.draw(ui);
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.settings.stop_listening(self.app.controller);
        self.editor.save();
    }
}

impl Window<'_> {
    fn quit(&mut self, ctx: &egui::Context) {
        *self.closed = Closed::Quit;
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    pub(crate) fn draw(&mut self, ui: &mut Ui) {
        self.app.textures.tidy();
        self.library.refresh(self.app.controller);
        let status = self.app.controller.status();
        Panel::left("navigation")
            .exact_size(NAV_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(SIGN_BLUE)
                    .inner_margin(Margin::symmetric(18, 22)),
            )
            .show(ui, |ui| self.navigation(ui, &status));

        let margin = match self.page {
            Page::Editor => Margin::same(0),
            _ => Margin {
                left: 28,
                right: 20,
                top: 22,
                bottom: 0,
            },
        };
        let paper = Frame::new().fill(ui.visuals().panel_fill);
        CentralPanel::default()
            .frame(paper.inner_margin(margin))
            .show(ui, |ui| {
                let (app, library, cards) = (&mut self.app, &mut self.library, &mut self.cards);
                // Otherwise all pages would share one scroll position.
                ui.push_id(self.page, |ui| match self.page {
                    Page::Replay => self.replay.show(ui, app, library, cards),
                    Page::Clips => self.clips.show(ui, app, library, cards),
                    Page::Editor => self.editor.show(ui, app, library),
                    Page::Socials => self.socials.show(ui, app),
                    Page::Settings => self.settings.show(ui, app.controller),
                });
                cards.questions(ui, app, library);
                if let Some(mut trim) = self.trim.take() {
                    if trim.show(ui, app) {
                        self.trim = Some(trim);
                    } else {
                        library.read_again();
                    }
                }
                if let Some(mut share) = self.share.take() {
                    if share.show(ui, app) {
                        self.share = Some(share);
                    } else if app.controller.share_progress().is_some() {
                        self.hidden_share = Some(share);
                    }
                }
            });
        match self.app.go.take() {
            Some(Go::Page(page)) => self.open(page),
            Some(Go::Edit(path)) => {
                self.open(Page::Editor);
                self.editor.edit_clip(path);
            }
            Some(Go::Trim(path)) => self.trim = Some(TrimDialog::new(ui.ctx(), path)),
            Some(Go::Share(path)) => {
                let is_same = self.hidden_share.as_ref().is_some_and(|s| s.is_for(&path));
                self.share = match self.hidden_share.take().filter(|_| is_same) {
                    Some(share) => Some(share),
                    None => {
                        self.app.controller.dismiss_share();
                        Some(ShareDialog::new(path))
                    }
                };
            }
            None => {}
        }
        // For the clock of a recording, and ages of clips.
        let wait = if status.recording.is_some() {
            250
        } else {
            1_000
        };
        ui.ctx().request_repaint_after(Duration::from_millis(wait));
    }

    fn open(&mut self, page: Page) {
        if self.page == Page::Settings {
            self.settings.stop_listening(self.app.controller);
        }
        if page == Page::Settings {
            let screen = self.app.controller.config().capture.screen;
            self.settings.open(screen);
        }
        if self.page == Page::Editor && page != Page::Editor {
            self.editor.rest();
        }
        self.page = page;
        self.library.read_again();
    }

    fn navigation(&mut self, ui: &mut Ui, status: &Status) {
        let whole = ui.max_rect().expand2(vec2(18.0, 22.0));
        sign_line(ui, whole);
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new("Slipstream").font(bold(24.0)).color(WHITE));
        });
        ui.add_space(14.0);
        for (page, icon, name) in [
            (Page::Replay, Icon::Replay, "Replay"),
            (Page::Clips, Icon::Clips, "Clips"),
            (Page::Editor, Icon::Editor, "Editor"),
            (Page::Socials, Icon::Socials, "Socials"),
            (Page::Settings, Icon::Settings, "Settings"),
        ] {
            if nav_item(ui, icon, name, self.page == page).clicked() && self.page != page {
                self.open(page);
            }
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add_space(4.0);
            let quit = on_blue(ui, "Quit Slipstream", 14.0, false)
                .on_hover_text("Stops everything. Closing the window does not.");
            if quit.clicked() {
                self.quit(ui.ctx());
            }
            self.recording(ui, status);
            let held = status.held().as_secs_f64() as u32;
            let (dot, text) = match status.state {
                State::Starting => (PALE_BLUE, "Replay starting".into()),
                State::Recording => (WHITE, format!("Replay on, {}", format::clock(held))),
                State::Paused => match self.app.controller.hold() {
                    Some(hold) => (YELLOW, hold.status()),
                    None => (PALE_BLUE, "Replay paused".into()),
                },
                State::Retrying(_) | State::WindowClosed => (YELLOW, "Replay off".into()),
            };
            state_line(ui, dot, &text);
            if self.share.is_none()
                && let Some(progress) = self.app.controller.share_progress()
            {
                let text = match (&progress.result, progress.done) {
                    (Some(Ok(_)), _) => "Clip shared".into(),
                    (Some(Err(_)), _) => "Clip not shared".into(),
                    (None, Some(done)) => format!("Sharing, {:.0}%", done * 100.0),
                    (None, None) => "Sharing".into(),
                };
                if on_blue(ui, &text, 14.0, false).clicked() {
                    let hidden = self.hidden_share.take();
                    self.share = Some(hidden.unwrap_or_else(|| ShareDialog::new(PathBuf::new())));
                }
            }
            if let Some(release) = self.app.controller.update_state().release() {
                let text = format!("Update to {}", release.version);
                if on_blue(ui, &text, 14.0, false).clicked() {
                    self.open(Page::Settings);
                }
            }
        });
    }

    fn recording(&self, ui: &mut Ui, status: &Status) {
        let controller = self.app.controller;
        let keys = controller.config().hotkeys.toggle_recording;
        if let Some(recording) = &status.recording {
            let length = recording.start.map_or(0.0, |s| (now() - s).as_secs_f64());
            let text = format!("Stop {}", format::clock(length as u32));
            let colours = (YELLOW, INK, INK);
            let stop = wide_button(ui, Icon::Stop, &text, colours);
            if stop.on_hover_text(keys.to_string()).clicked() {
                controller.toggle_recording_now();
            }
            let size = format!("Recording, {}", format::size(recording.bytes));
            state_line(ui, RED, &size);
            return;
        }
        let record = wide_button(ui, Icon::Record, "Record", (WHITE, DEEP_BLUE, RED));
        let hint = format!("Records to a file until you stop it ({keys})");
        if record.on_hover_text(hint).clicked() {
            controller.toggle_recording_now();
        }
    }
}

fn state_line(ui: &mut Ui, dot: Color32, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        let (rect, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.5, dot);
        ui.label(RichText::new(text).font(regular(14.0)).color(WHITE));
    });
}

fn nav_item(ui: &mut Ui, icon: Icon, name: &str, is_open: bool) -> egui::Response {
    let size = vec2(ui.available_width(), 42.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, is_open, name));
    let painter = ui.painter();
    let ink = if is_open {
        painter.rect_filled(rect, 6.0, WHITE);
        DEEP_BLUE
    } else {
        if response.hovered() {
            painter.rect_filled(rect, 6.0, DEEP_BLUE);
        }
        WHITE
    };
    if response.has_focus() {
        let ring: Rect = rect.expand(1.0);
        painter.rect_stroke(ring, 7.0, Stroke::new(2.0, YELLOW), StrokeKind::Outside);
    }
    icons::paint(painter, icons::beside(rect, 12.0, 21.0), icon, ink);
    let at = pos2(rect.left() + 44.0, rect.center().y);
    painter.text(at, Align2::LEFT_CENTER, name, bold(16.0), ink);
    response
}
