//! The page where Discord channels and the YouTube account are set up. The
//! forms are also used by the window that shares a clip.

use std::path::PathBuf;

use eframe::egui::{
    Align, Frame, Grid, Label, Layout, Margin, RichText, Role, ScrollArea, TextEdit, Ui, WidgetInfo,
};
use slipstream_publish::discord::{LIMITS_MB, Webhook};
use slipstream_publish::youtube::{Account, disconnect, is_client_id};

use crate::accounts::{Channel, MOST_CHANNELS};
use crate::controller::Controller;
use crate::sharing::{Task, page};
use crate::theme::bold;
use crate::widgets::{choice, main_button, modal, row};
use crate::window::{App, Go};

const GOOGLE_CONSOLE: &str = "https://console.cloud.google.com/apis/library/youtube.googleapis.com";
const WIDTH: f32 = 640.0;

#[derive(Default)]
pub struct SocialsPage {
    channel: Option<ChannelForm>,
    youtube: Option<YouTubeForm>,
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
            self.youtube(ui, app.controller, accounts.youtube.as_ref());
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

    fn youtube(&mut self, ui: &mut Ui, controller: &Controller, account: Option<&Account>) {
        heading(ui, "YouTube");
        if let Some(account) = account {
            // It has done its job.
            self.youtube = None;
            explain(
                ui,
                "Your account is connected, so Slipstream uploads your clips by itself.",
            );
            if disconnect_button(ui) {
                self.problem = forget_youtube(controller, account).err();
            }
        } else {
            explain(
                ui,
                "Works without any setup: YouTube's upload page opens in your browser and you drag the clip onto it. Slipstream can also upload by itself, which takes a one-time setup with Google.",
            );
            if ui.button("Set up direct upload").clicked() {
                self.youtube = Some(YouTubeForm::default());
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
        if let Some(form) = &mut self.youtube {
            let mut done = None;
            let shown = modal(ui, "youtube-setup").show(ui.ctx(), |ui| {
                ui.set_width(500.0);
                ui.heading("Set up direct upload");
                done = form.show(ui, "Cancel");
            });
            match done {
                Some(YouTubeDone::Connect(task)) => {
                    // No clip is needed for this.
                    match controller.start_share(PathBuf::new(), task) {
                        // The share window shows how it goes.
                        Ok(()) => app.go = Some(Go::Share(PathBuf::new())),
                        Err(problem) => form.problem = Some(problem),
                    }
                }
                Some(YouTubeDone::Left) => self.youtube = None,
                None if shown.should_close() && app.go.is_none() => self.youtube = None,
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

#[derive(Default)]
pub struct YouTubeForm {
    client_id: String,
    client_secret: String,
    pub problem: Option<String>,
}

pub enum YouTubeDone {
    Left,
    Connect(Task),
}

impl YouTubeForm {
    /// `leave` is on the button that changes nothing.
    pub fn show(&mut self, ui: &mut Ui, leave: &str) -> Option<YouTubeDone> {
        explain(
            ui,
            "Google wants every program that uploads to be registered. You do that once, for yourself, in the Google Cloud console:",
        );
        for step in [
            "1. Create a project and turn on the YouTube Data API v3.",
            "2. Set up the consent screen for external users, and add your own Google account as a test user.",
            "3. Under Credentials, create an OAuth client ID of the type Desktop app, and copy its ID and secret to here.",
        ] {
            ui.add(Label::new(step).wrap());
        }
        if ui.button("Open the Google Cloud console").clicked() {
            let _ = page(GOOGLE_CONSOLE);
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
            "Slipstream can then upload videos, but not see or change anything else. While your project is a test, Google asks you to connect again every 7 days, and YouTube may keep the videos private until it has checked the project.",
        );
        let mut done = None;
        ui.horizontal(|ui| {
            if main_button(ui, "Connect YouTube").clicked() {
                let client_id = self.client_id.trim().to_owned();
                if is_client_id(&client_id) {
                    self.problem = None;
                    done = Some(YouTubeDone::Connect(Task::Connect {
                        client_id,
                        client_secret: self.client_secret.trim().into(),
                    }));
                } else {
                    let text = "A client ID ends with .apps.googleusercontent.com";
                    self.problem = Some(text.into());
                }
            }
            if ui.button(leave).clicked() {
                done = Some(YouTubeDone::Left);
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
pub fn disconnect_button(ui: &mut Ui) -> bool {
    ui.button("Disconnect account")
        .on_hover_text("Forgets the account, and tells Google to end the access")
        .clicked()
}

pub fn forget_youtube(controller: &Controller, account: &Account) -> Result<(), String> {
    let result = controller.change_accounts(|a| a.youtube = None);
    let account = account.clone();
    std::thread::spawn(move || disconnect(&account));
    result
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
