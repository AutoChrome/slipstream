//! The page where Discord channels and Google accounts are set up. The
//! forms are also used by the window that shares a clip.

use std::path::PathBuf;

use eframe::egui::{
    Align, Frame, Grid, Label, Layout, Margin, RichText, Role, ScrollArea, TextEdit, Ui, WidgetInfo,
};
use slipstream_publish::discord::{LIMITS_MB, Webhook};
use slipstream_publish::google::{Service, disconnect, is_client_id};

use crate::accounts::{Accounts, Channel, MOST_CHANNELS};
use crate::controller::Controller;
use crate::sharing::{Task, page};
use crate::theme::bold;
use crate::widgets::{choice, main_button, modal, row};
use crate::window::{App, Go};

const WIDTH: f32 = 640.0;

#[derive(Default)]
pub struct SocialsPage {
    channel: Option<ChannelForm>,
    google: Option<GoogleForm>,
    problem: Option<String>,
}

impl SocialsPage {
    pub fn show(&mut self, ui: &mut Ui, app: &mut App<'_>) {
        ui.label(RichText::new("Socials").font(bold(26.0)));
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.set_max_width(WIDTH);
            explain(
                ui,
                "Set up where your clips can go. Nothing is posted until you press Share on a clip.",
            );
            if let Some(problem) = &self.problem {
                ui.colored_label(ui.visuals().error_fg_color, problem);
            }
            let accounts = app.controller.accounts();
            self.discord(ui, &accounts.channels);
            for service in [Service::YouTube, Service::Drive] {
                self.google(ui, app.controller, service, &accounts);
            }
            heading(ui, "TikTok");
            explain(
                ui,
                "There is nothing to set up. When you share a clip to TikTok, its upload page opens in your browser and you drag the clip onto it.",
            );
            ui.add_space(20.0);
        });
        self.forms(ui, app);
    }

    fn discord(&mut self, ui: &mut Ui, channels: &[Channel]) {
        heading(ui, "Discord");
        if channels.is_empty() {
            explain(
                ui,
                "No channels yet. Add every channel that you want to post clips to, on any of your servers.",
            );
        }
        for (server, channels) in by_server(channels) {
            if !server.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(server).font(bold(14.0)));
            }
            for channel in channels {
                let frame = Frame::group(ui.style()).inner_margin(Margin::symmetric(14, 8));
                frame.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(&channel.name);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if edit_button(ui, channel) {
                                self.channel = Some(ChannelForm::of(channel));
                            }
                            let limit = format!("Files up to {} MB", channel.limit_mb);
                            ui.label(RichText::new(limit).weak());
                        });
                    });
                });
            }
        }
        ui.add_space(4.0);
        if ui.button("Add a channel").clicked() {
            self.channel = Some(ChannelForm::default());
        }
        ui.add_space(12.0);
    }

    fn google(
        &mut self,
        ui: &mut Ui,
        controller: &Controller,
        service: Service,
        accounts: &Accounts,
    ) {
        let name = service.name();
        heading(ui, name);
        if accounts.google(service).is_some() {
            if self.google.as_ref().is_some_and(|f| f.service == service) {
                // It has done its job.
                self.google = None;
            }
            explain(
                ui,
                match service {
                    Service::YouTube => {
                        "Your account is connected, so Slipstream uploads your clips by itself."
                    }
                    Service::Drive => {
                        "Your account is connected. Clips go into a folder called Slipstream, and only you can open them unless you choose otherwise."
                    }
                },
            );
            if disconnect_button(ui, service) {
                self.problem = forget_google(controller, service).err();
            }
        } else {
            explain(
                ui,
                match service {
                    Service::YouTube => {
                        "Works without any setup: YouTube's upload page opens in your browser and you drag the clip onto it. Slipstream can also upload by itself, which takes a one-time setup with Google."
                    }
                    Service::Drive => {
                        "Works without any setup: your Drive opens in your browser and you drag the clip onto it. Slipstream can also upload by itself and give you a link, which takes a one-time setup with Google."
                    }
                },
            );
            if named_button(ui, "Set up direct upload", name) {
                self.google = Some(GoogleForm::new(service, accounts));
            }
        }
        ui.add_space(12.0);
    }

    fn forms(&mut self, ui: &Ui, app: &mut App<'_>) {
        let controller = app.controller;
        if let Some(form) = &mut self.channel {
            let mut done = None;
            let shown = modal(ui, "channel-setup").show(ui.ctx(), |ui| {
                ui.set_width(500.0);
                ui.heading(form.title());
                let channels = controller.accounts().channels;
                done = form.show(ui, controller, &channels, "Cancel");
            });
            if done.is_some() || shown.should_close() {
                self.channel = None;
            }
        }
        if let Some(form) = &mut self.google {
            let mut done = None;
            let shown = modal(ui, "google-setup").show(ui.ctx(), |ui| {
                ui.set_width(500.0);
                ui.heading(format!("Set up {}", form.service.name()));
                done = form.show(ui, "Cancel");
            });
            match done {
                Some(GoogleDone::Connect(task)) => {
                    // No clip is needed for this.
                    match controller.start_share(PathBuf::new(), task) {
                        // The share window shows how it goes.
                        Ok(()) => app.go = Some(Go::Share(PathBuf::new())),
                        Err(problem) => form.problem = Some(problem),
                    }
                }
                Some(GoogleDone::Left) => self.google = None,
                None if shown.should_close() && app.go.is_none() => self.google = None,
                None => {}
            }
        }
    }
}

pub struct ChannelForm {
    /// The address of the channel being changed.
    old: Option<String>,
    address: String,
    server: String,
    name: String,
    limit_mb: u32,
    problem: Option<String>,
}

/// How a form for a channel ended. With the channel's address.
pub enum ChannelDone {
    Left,
    Added(String),
    Changed,
    Removed(String),
}

impl Default for ChannelForm {
    fn default() -> Self {
        Self {
            old: None,
            address: String::new(),
            server: String::new(),
            name: String::new(),
            limit_mb: LIMITS_MB[0],
            problem: None,
        }
    }
}

impl ChannelForm {
    pub fn of(channel: &Channel) -> Self {
        Self {
            old: Some(channel.address().into()),
            server: channel.server.clone(),
            name: channel.name.clone(),
            limit_mb: channel.limit_mb,
            ..Self::default()
        }
    }

    fn title(&self) -> &'static str {
        match self.old {
            Some(_) => "Edit channel",
            None => "Add a Discord channel",
        }
    }

    /// `leave` is on the button that changes nothing.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        controller: &Controller,
        channels: &[Channel],
        leave: &str,
    ) -> Option<ChannelDone> {
        let is_new = self.old.is_none();
        if is_new {
            explain(
                ui,
                "Slipstream posts to a channel through a webhook. In Discord, open the channel's settings, then Integrations, Webhooks, New Webhook, and press Copy Webhook URL. You need permission to manage webhooks on that server.",
            );
        }
        Grid::new("channel")
            .num_columns(2)
            .spacing([20.0, 8.0])
            .show(ui, |ui| {
                if is_new {
                    row(ui, "Webhook URL", |ui| {
                        // Whoever sees it could post, so it is not shown.
                        let edit = TextEdit::singleline(&mut self.address).password(true);
                        ui.add(edit.desired_width(340.0));
                    });
                }
                row(ui, "Server", |ui| {
                    let edit = TextEdit::singleline(&mut self.server).char_limit(40);
                    ui.add(edit.hint_text("Such as Raid team").desired_width(340.0));
                });
                row(ui, "Channel", |ui| {
                    let edit = TextEdit::singleline(&mut self.name).char_limit(40);
                    ui.add(edit.hint_text("Such as #clips").desired_width(340.0));
                });
                row(ui, "Largest file", |ui| {
                    choice(
                        ui,
                        "Largest file",
                        &mut self.limit_mb,
                        &LIMITS_MB,
                        |mb| match mb {
                            20 => "20 MB, any server".into(),
                            50 => "50 MB, boosted to level 2".into(),
                            mb => format!("{mb} MB, boosted to level 3"),
                        },
                    );
                });
            });
        if is_new {
            explain(
                ui,
                "The URL is stored encrypted on this PC, and only sent to Discord. The names are for you, so call them what you like.",
            );
        }
        let mut done = None;
        ui.horizontal(|ui| {
            let text = if is_new { "Add channel" } else { "Save" };
            if main_button(ui, text).clicked() {
                match self.store(controller, channels) {
                    Ok(address) if is_new => done = Some(ChannelDone::Added(address)),
                    Ok(_) => done = Some(ChannelDone::Changed),
                    Err(problem) => self.problem = Some(problem),
                }
            }
            if ui.button(leave).clicked() {
                done = Some(ChannelDone::Left);
            }
            if let Some(address) = &self.old
                && ui.button("Remove channel").clicked()
            {
                let removed =
                    controller.change_accounts(|a| a.channels.retain(|c| c.address() != address));
                match removed {
                    Ok(()) => done = Some(ChannelDone::Removed(address.clone())),
                    Err(problem) => self.problem = Some(problem),
                }
            }
        });
        if let Some(problem) = &self.problem {
            ui.colored_label(ui.visuals().error_fg_color, problem);
        }
        done
    }

    /// Returns the channel's address.
    fn store(&self, controller: &Controller, channels: &[Channel]) -> Result<String, String> {
        let address = self.old.as_ref().unwrap_or(&self.address);
        let webhook = Webhook::parse(address)
            .ok_or("That is not a webhook URL. It starts with https://discord.com/api/webhooks/")?;
        let known = channels.iter().find(|c| c.address() == webhook.address());
        if self.old.is_none() {
            if let Some(known) = known {
                return Err(format!(
                    "You have that one already, as {}.",
                    known.full_name()
                ));
            }
            if channels.len() >= MOST_CHANNELS {
                return Err(format!(
                    "There is room for {MOST_CHANNELS} channels. Remove one first."
                ));
            }
        }
        let name = match self.name.trim() {
            "" => format!("Channel {}", channels.len() + 1),
            name => name.into(),
        };
        let mut channel = Channel::new(&self.server, &name, &webhook, self.limit_mb);
        if let Some(known) = known {
            channel.is_ticked = known.is_ticked;
        }
        let address = channel.address().to_owned();
        controller.change_accounts(|a| {
            match a.channels.iter_mut().find(|c| c.address() == address) {
                Some(old) => *old = channel,
                None => a.channels.push(channel),
            }
        })?;
        Ok(address)
    }
}

pub struct GoogleForm {
    pub service: Service,
    client_id: String,
    client_secret: String,
    /// Whether those came from the other service.
    is_known: bool,
    pub problem: Option<String>,
}

pub enum GoogleDone {
    Left,
    Connect(Task),
}

impl GoogleForm {
    /// For an account that has to be connected again.
    pub fn again(service: Service, accounts: &Accounts) -> Self {
        let (id, secret) = accounts.google(service).map_or(("", ""), |a| a.app());
        Self {
            client_id: id.into(),
            client_secret: secret.into(),
            ..Self::new(service, accounts)
        }
    }

    /// One registered app will do for both services.
    pub fn new(service: Service, accounts: &Accounts) -> Self {
        let other = accounts.google(other(service));
        let (id, secret) = other.map_or(("", ""), |a| a.app());
        Self {
            service,
            client_id: id.into(),
            client_secret: secret.into(),
            is_known: other.is_some(),
            problem: None,
        }
    }

    /// `leave` is on the button that changes nothing.
    pub fn show(&mut self, ui: &mut Ui, leave: &str) -> Option<GoogleDone> {
        let (api, address) = match self.service {
            Service::YouTube => ("YouTube Data API v3", "youtube.googleapis.com"),
            Service::Drive => ("Google Drive API", "drive.googleapis.com"),
        };
        if self.is_known {
            let known = other(self.service).name();
            explain(
                ui,
                &format!(
                    "You have registered Slipstream with Google for {known} already, and that will do here too. Open the same project in the Google Cloud console, turn on the {api}, and connect."
                ),
            );
        } else {
            explain(
                ui,
                "Google wants every program that uploads to be registered. You do that once, for yourself, in the Google Cloud console:",
            );
            for step in [
                &format!("1. Create a project and turn on the {api}."),
                "2. Set up the consent screen for external users, and add your own Google account as a test user.",
                "3. Under Credentials, create an OAuth client ID of the type Desktop app, and copy its ID and secret to here.",
            ] {
                ui.add(Label::new(step).wrap());
            }
        }
        if ui.button("Open the Google Cloud console").clicked() {
            let _ = page(&format!(
                "https://console.cloud.google.com/apis/library/{address}"
            ));
        }
        Grid::new("client")
            .num_columns(2)
            .spacing([20.0, 8.0])
            .show(ui, |ui| {
                row(ui, "Client ID", |ui| {
                    let edit = TextEdit::singleline(&mut self.client_id);
                    ui.add(edit.desired_width(340.0));
                });
                row(ui, "Client secret", |ui| {
                    let edit = TextEdit::singleline(&mut self.client_secret).password(true);
                    ui.add(edit.desired_width(340.0));
                });
            });
        explain(
            ui,
            match self.service {
                Service::YouTube => {
                    "Slipstream can then upload videos, but not see or change anything else. While your project is a test, Google asks you to connect again every 7 days, and YouTube may keep the videos private until it has checked the project."
                }
                Service::Drive => {
                    "Slipstream can then add clips to your Drive, but not see or change any other files. While your project is a test, Google asks you to connect again every 7 days."
                }
            },
        );
        let mut done = None;
        ui.horizontal(|ui| {
            if main_button(ui, &format!("Connect {}", self.service.name())).clicked() {
                let client_id = self.client_id.trim().to_owned();
                if is_client_id(&client_id) {
                    self.problem = None;
                    done = Some(GoogleDone::Connect(Task::Connect {
                        service: self.service,
                        client_id,
                        client_secret: self.client_secret.trim().into(),
                    }));
                } else {
                    let text = "A client ID ends with .apps.googleusercontent.com";
                    self.problem = Some(text.into());
                }
            }
            if ui.button(leave).clicked() {
                done = Some(GoogleDone::Left);
            }
        });
        if let Some(problem) = &self.problem {
            ui.colored_label(ui.visuals().error_fg_color, problem);
        }
        done
    }
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.heading(text);
}

pub fn explain(ui: &mut Ui, text: &str) {
    ui.add(Label::new(text).wrap());
    ui.add_space(4.0);
}

/// Returns whether it was pressed.
pub fn edit_button(ui: &mut Ui, channel: &Channel) -> bool {
    let edit = ui.button("Edit");
    edit.widget_info(|| {
        let text = format!("Edit {}", channel.full_name());
        WidgetInfo::labeled(Role::Button, true, text)
    });
    edit.clicked()
}

/// Returns whether it was pressed.
pub fn disconnect_button(ui: &mut Ui, service: Service) -> bool {
    named_button(ui, "Disconnect account", service.name())
}

/// A button that is there for several sites, so screen readers get the site's
/// name too. Returns whether it was pressed.
fn named_button(ui: &mut Ui, text: &str, site: &str) -> bool {
    let button = ui.button(text);
    button.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{text}, {site}")));
    button.clicked()
}

fn other(service: Service) -> Service {
    match service {
        Service::YouTube => Service::Drive,
        Service::Drive => Service::YouTube,
    }
}

/// Forgets the account, and tells Google to end the access.
pub fn forget_google(controller: &Controller, service: Service) -> Result<(), String> {
    let accounts = controller.accounts();
    controller.change_accounts(|a| a.set_google(service, None))?;
    let Some(account) = accounts.google(service).cloned() else {
        return Ok(());
    };
    let other = accounts.google(other(service));
    // Google would end the access of both.
    if !other.is_some_and(|o| o.shares_project(&account)) && !cfg!(test) {
        std::thread::spawn(move || disconnect(&account));
    }
    Ok(())
}

/// Servers in the order in which they were added, with their channels.
pub fn by_server(channels: &[Channel]) -> Vec<(&str, Vec<&Channel>)> {
    let mut servers: Vec<(&str, Vec<&Channel>)> = vec![];
    for channel in channels {
        match servers.iter_mut().find(|(s, _)| *s == channel.server) {
            Some((_, channels)) => channels.push(channel),
            None => servers.push((&channel.server, vec![channel])),
        }
    }
    // Those without a server would look like part of the one before.
    servers.sort_by_key(|(server, _)| !server.is_empty());
    servers
}
