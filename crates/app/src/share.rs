//! The window that sends a clip to Discord, YouTube or TikTok.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{
    Align, Grid, Label, Layout, ProgressBar, RichText, Role, ScrollArea, TextEdit, Ui, WidgetInfo,
};
use slipstream_editor::{Plan, plan};
use slipstream_publish::discord::{LIMITS_MB, MOST_CHARS, Webhook};
use slipstream_publish::youtube::{
    Audience, Details, MOST_DESCRIPTION, MOST_TITLE, disconnect, is_client_id,
};
use slipstream_shell::show_in_folder;

use crate::accounts::{Accounts, Channel, MOST_CHANNELS};
use crate::controller::Controller;
use crate::format;
use crate::sharing::{Delivery, Outcome, Progress, Site, Target, Task, page};
use crate::theme::bold;
use crate::widgets::{choice, main_button, modal, row};
use crate::window::App;

const GOOGLE_CONSOLE: &str = "https://console.cloud.google.com/apis/library/youtube.googleapis.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Discord,
    YouTube,
    TikTok,
}

pub struct ShareDialog {
    file: PathBuf,
    place: Place,
    message: String,
    /// See [`Self::ticked`].
    ticked: Option<Vec<String>>,
    /// Only the channels that did not get the clip are ticked.
    is_retry: bool,
    /// While adding or changing a Discord channel.
    form: Option<ChannelForm>,
    details: Details,
    client_id: String,
    client_secret: String,
    is_connecting: bool,
    /// What Discord needs, for every limit in MiB.
    plans: HashMap<u32, Result<Plan, String>>,
    problem: Option<String>,
}

struct ChannelForm {
    /// The address of the channel being changed.
    old: Option<String>,
    address: String,
    server: String,
    name: String,
    limit_mb: u32,
}

impl Default for ChannelForm {
    fn default() -> Self {
        Self {
            old: None,
            address: String::new(),
            server: String::new(),
            name: String::new(),
            limit_mb: LIMITS_MB[0],
        }
    }
}

impl ChannelForm {
    fn of(channel: &Channel) -> Self {
        Self {
            old: Some(channel.address().into()),
            address: String::new(),
            server: channel.server.clone(),
            name: channel.name.clone(),
            limit_mb: channel.limit_mb,
        }
    }
}

impl ShareDialog {
    pub fn new(file: PathBuf) -> Self {
        let name = file.file_stem().unwrap_or_default().to_string_lossy();
        Self {
            details: Details {
                title: name.chars().take(MOST_TITLE).collect(),
                description: String::new(),
                audience: Audience::Private,
                for_children: false,
            },
            file,
            place: Place::Discord,
            message: String::new(),
            ticked: None,
            is_retry: false,
            form: None,
            client_id: String::new(),
            client_secret: String::new(),
            is_connecting: false,
            plans: HashMap::new(),
            problem: None,
        }
    }

    /// Returns false once the user is done with it.
    pub fn show(&mut self, ui: &Ui, app: &App<'_>) -> bool {
        let controller = app.controller;
        let mut is_open = true;
        let modal = modal(ui, "share").show(ui.ctx(), |ui| {
            ui.set_width(500.0);
            is_open = match controller.share_progress() {
                Some(progress) => self.progress(ui, controller, &progress),
                // The window was closed meanwhile, so the clip is not known.
                None if self.file.as_os_str().is_empty() => false,
                None => self.ask(ui, app),
            };
        });
        let stays = is_open && !modal.should_close();
        if !stays {
            // One still running goes on, and shows in the navigation.
            controller.dismiss_share();
        }
        stays
    }

    fn ask(&mut self, ui: &mut Ui, app: &App<'_>) -> bool {
        ui.heading("Share clip");
        let name = self.file.file_name().unwrap_or_default().to_string_lossy();
        ui.add(Label::new(RichText::new(name).weak()).truncate());
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            for (place, name) in [
                (Place::Discord, "Discord"),
                (Place::YouTube, "YouTube"),
                (Place::TikTok, "TikTok"),
            ] {
                let text = RichText::new(name).font(bold(16.0));
                if ui.selectable_value(&mut self.place, place, text).clicked() {
                    self.problem = None;
                }
            }
        });
        ui.separator();
        let accounts = app.controller.accounts();
        let stays = match self.place {
            Place::Discord if accounts.channels.is_empty() || self.form.is_some() => {
                self.channel_form(ui, app.controller, &accounts.channels)
            }
            Place::Discord => self.discord(ui, app, &accounts.channels),
            Place::YouTube => self.youtube(ui, app.controller, &accounts),
            Place::TikTok => {
                explain(
                    ui,
                    "TikTok only lets approved companies upload for you, so you finish this one in your browser. Slipstream gets the clip ready, opens TikTok's upload page and shows you the file. Drag it onto the page.",
                );
                self.hand_over(ui, app.controller, Site::TikTok)
            }
        };
        if let Some(problem) = &self.problem {
            ui.colored_label(ui.visuals().error_fg_color, problem);
        }
        stays
    }

    fn start(&mut self, controller: &Controller, task: Task) {
        self.problem = controller.start_share(self.file.clone(), task).err();
    }

    fn hand_over(&mut self, ui: &mut Ui, controller: &Controller, site: Site) -> bool {
        ui.horizontal(|ui| {
            let text = format!("Open {}'s upload page", site.name());
            if main_button(ui, &text).clicked() {
                self.start(controller, Task::Page(site));
            }
            !ui.button("Cancel").clicked()
        })
        .inner
    }

    /// For a new channel, or for changing one.
    fn channel_form(&mut self, ui: &mut Ui, controller: &Controller, channels: &[Channel]) -> bool {
        let mut form = self.form.take().unwrap_or_default();
        let old = form.old.clone();
        if old.is_none() {
            explain(
                ui,
                "Slipstream posts to a channel through a webhook. In Discord, open the channel's settings, then Integrations, Webhooks, New Webhook, and press Copy Webhook URL. You need permission to manage webhooks on that server.",
            );
        }
        Grid::new("channel")
            .num_columns(2)
            .spacing([20.0, 8.0])
            .show(ui, |ui| {
                if old.is_none() {
                    row(ui, "Webhook URL", |ui| {
                        // Whoever sees it could post, so it is not shown.
                        let edit = TextEdit::singleline(&mut form.address).password(true);
                        ui.add(edit.desired_width(340.0));
                    });
                }
                row(ui, "Server", |ui| {
                    let edit = TextEdit::singleline(&mut form.server).char_limit(40);
                    ui.add(edit.hint_text("Such as Raid team").desired_width(340.0));
                });
                row(ui, "Channel", |ui| {
                    let edit = TextEdit::singleline(&mut form.name).char_limit(40);
                    ui.add(edit.hint_text("Such as #clips").desired_width(340.0));
                });
                row(ui, "Largest file", |ui| {
                    choice(
                        ui,
                        "Largest file",
                        &mut form.limit_mb,
                        &LIMITS_MB,
                        |mb| match mb {
                            20 => "20 MB, any server".into(),
                            50 => "50 MB, boosted to level 2".into(),
                            mb => format!("{mb} MB, boosted to level 3"),
                        },
                    );
                });
            });
        if old.is_none() {
            explain(
                ui,
                "The URL is stored encrypted on this PC, and only sent to Discord. The names are for you, so call them what you like.",
            );
        }
        let mut stays = true;
        let mut is_done = false;
        ui.horizontal(|ui| {
            let text = if old.is_some() { "Save" } else { "Add channel" };
            if main_button(ui, text).clicked() {
                self.problem = self.store(controller, channels, &form).err();
                is_done = self.problem.is_none();
            }
            if channels.is_empty() {
                stays = !ui.button("Cancel").clicked();
            } else if ui.button("Back").clicked() {
                self.problem = None;
                is_done = true;
            }
            if let Some(address) = &old
                && ui.button("Remove channel").clicked()
            {
                let removed =
                    controller.change_accounts(|a| a.channels.retain(|c| c.address() != address));
                self.ticked(channels).retain(|t| t != address);
                self.problem = removed.err();
                is_done = true;
            }
        });
        if !is_done {
            self.form = Some(form);
        }
        stays
    }

    fn store(
        &mut self,
        controller: &Controller,
        channels: &[Channel],
        form: &ChannelForm,
    ) -> Result<(), String> {
        let address = form.old.as_ref().unwrap_or(&form.address);
        let webhook = Webhook::parse(address)
            .ok_or("That is not a webhook URL. It starts with https://discord.com/api/webhooks/")?;
        let known = channels.iter().find(|c| c.address() == webhook.address());
        if form.old.is_none() {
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
        let name = match form.name.trim() {
            "" => format!("Channel {}", channels.len() + 1),
            name => name.into(),
        };
        let mut channel = Channel::new(&form.server, &name, &webhook, form.limit_mb);
        if let Some(known) = known {
            channel.is_ticked = known.is_ticked;
        } else {
            self.ticked(channels).push(webhook.address().into());
        }
        controller.change_accounts(|a| {
            match a
                .channels
                .iter_mut()
                .find(|c| c.address() == channel.address())
            {
                Some(old) => *old = channel,
                None => a.channels.push(channel),
            }
        })
    }

    /// Addresses of the channels to post to. At first those of last time.
    fn ticked(&mut self, channels: &[Channel]) -> &mut Vec<String> {
        self.ticked.get_or_insert_with(|| {
            let last = channels.iter().filter(|c| c.is_ticked);
            last.map(|c| c.address().to_owned()).collect()
        })
    }

    fn discord(&mut self, ui: &mut Ui, app: &App<'_>, channels: &[Channel]) -> bool {
        let controller = app.controller;
        let mut ticked = self.ticked(channels).clone();
        ui.horizontal(|ui| {
            ui.label("Post to");
            if ui.button("Add another").clicked() {
                self.form = Some(ChannelForm::default());
            }
            if channels.len() > 1 {
                let is_all = channels
                    .iter()
                    .all(|c| ticked.iter().any(|t| t == c.address()));
                if ui
                    .button(if is_all { "Untick all" } else { "Tick all" })
                    .clicked()
                {
                    ticked.clear();
                    if !is_all {
                        ticked.extend(channels.iter().map(|c| c.address().to_owned()));
                    }
                }
            }
        });
        ScrollArea::vertical()
            .max_height(230.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (server, channels) in by_server(channels) {
                    if !server.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(server).font(bold(14.0)));
                    }
                    for channel in channels {
                        ui.horizontal(|ui| {
                            let mut is_ticked = ticked.iter().any(|t| t == channel.address());
                            if ui.checkbox(&mut is_ticked, &channel.name).changed() {
                                ticked.retain(|t| t != channel.address());
                                if is_ticked {
                                    ticked.push(channel.address().into());
                                }
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add_space(12.0);
                                let edit = ui.button("Edit");
                                edit.widget_info(|| {
                                    let text = format!("Edit {}", channel.full_name());
                                    WidgetInfo::labeled(Role::Button, true, text)
                                });
                                if edit.clicked() {
                                    self.form = Some(ChannelForm::of(channel));
                                }
                                ui.label(RichText::new(format!("{} MB", channel.limit_mb)).weak());
                            });
                        });
                    }
                }
            });
        ui.add_space(6.0);
        let targets: Vec<Target> = channels
            .iter()
            .filter(|c| ticked.iter().any(|t| t == c.address()))
            .filter_map(|c| {
                Some(Target {
                    webhook: c.webhook()?,
                    name: c.full_name(),
                    limit_mb: c.limit_mb,
                })
            })
            .collect();
        self.ticked = Some(ticked);
        ui.label("Message");
        let edit = TextEdit::multiline(&mut self.message).char_limit(MOST_CHARS);
        let edit = ui.add(edit.desired_rows(2).desired_width(f32::INFINITY));
        edit.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, "Message"));
        ui.add_space(4.0);

        let can_post = self.describe_plans(ui, app, &targets);
        ui.horizontal(|ui| {
            let text = match targets.len() {
                0 | 1 => "Post to Discord".into(),
                count => format!("Post to {count} channels"),
            };
            let posts = ui.add_enabled_ui(can_post, |ui| main_button(ui, &text));
            if posts.inner.clicked() {
                // What is left after a failure is not what the user wants
                // ticked for the next clip.
                if !self.is_retry {
                    let ticked = self.ticked.clone().unwrap_or_default();
                    // If this fails, only the ticks are not remembered.
                    let _ = controller.change_accounts(|a| {
                        for channel in &mut a.channels {
                            channel.is_ticked = ticked.iter().any(|t| t == channel.address());
                        }
                    });
                }
                let message = self.message.clone();
                self.start(controller, Task::Discord { targets, message });
            }
            !ui.button("Cancel").clicked()
        })
        .inner
    }

    /// Says what is posted where. Returns whether that is possible.
    fn describe_plans(&mut self, ui: &mut Ui, app: &App<'_>, targets: &[Target]) -> bool {
        if targets.is_empty() {
            explain(ui, "Tick at least one channel.");
            return false;
        }
        let media = app.thumbnails.media(&self.file);
        // Channels that get the same are named together.
        let mut plans: Vec<(&Result<Plan, String>, Vec<&str>)> = vec![];
        for target in targets {
            let limit = target.limit_mb;
            if !self.plans.contains_key(&limit)
                && let Some(media) = media.clone()
            {
                let most = Some(u64::from(limit) << 20);
                let new = media.and_then(|m| plan(&self.file, &m, most, true));
                self.plans.insert(limit, new);
            }
        }
        for target in targets {
            let Some(plan) = self.plans.get(&target.limit_mb) else {
                explain(ui, "Looking at the clip");
                return false;
            };
            match plans.iter_mut().find(|(p, _)| *p == plan) {
                Some((_, names)) => names.push(&target.name),
                None => plans.push((plan, vec![&target.name])),
            }
        }
        let bytes = std::fs::metadata(&self.file).map_or(0, |m| m.len());
        let is_split = plans.len() > 1;
        for (plan, names) in &plans {
            if is_split {
                ui.add(Label::new(RichText::new(names.join(", ")).font(bold(14.0))).wrap());
            }
            match plan {
                Ok(plan) => explain(ui, &describe(*plan, bytes)),
                Err(problem) => {
                    let text = format!("The clip cannot be posted, because {problem}.");
                    let text = RichText::new(text).color(ui.visuals().error_fg_color);
                    ui.add(Label::new(text).wrap());
                }
            }
        }
        plans.iter().any(|(plan, _)| plan.is_ok())
    }

    fn youtube(&mut self, ui: &mut Ui, controller: &Controller, accounts: &Accounts) -> bool {
        let Some(account) = &accounts.youtube else {
            if self.is_connecting {
                return self.connect(ui, controller);
            }
            explain(
                ui,
                "The quick way: Slipstream gets the clip ready, opens YouTube's upload page and shows you the file. Drag it onto the page.",
            );
            let stays = self.hand_over(ui, controller, Site::YouTube);
            ui.add_space(8.0);
            ui.separator();
            explain(
                ui,
                "Slipstream can also upload by itself. That takes a one-time setup with Google.",
            );
            self.is_connecting = ui.button("Set up direct upload").clicked();
            return stays;
        };
        Grid::new("youtube")
            .num_columns(2)
            .spacing([20.0, 8.0])
            .show(ui, |ui| {
                row(ui, "Title", |ui| {
                    let edit = TextEdit::singleline(&mut self.details.title);
                    ui.add(edit.char_limit(MOST_TITLE).desired_width(340.0));
                });
                row(ui, "Description", |ui| {
                    let edit = TextEdit::multiline(&mut self.details.description);
                    let edit = edit.char_limit(MOST_DESCRIPTION).desired_rows(3);
                    ui.add(edit.desired_width(340.0));
                });
                row(ui, "Who can watch", |ui| {
                    let audience = &mut self.details.audience;
                    choice(ui, "Who can watch", audience, &Audience::ALL, |a| match a {
                        Audience::Private => "Only me".into(),
                        Audience::Unlisted => "Anyone with the link".into(),
                        Audience::Public => "Everyone".into(),
                    });
                });
                row(ui, "", |ui| {
                    ui.checkbox(&mut self.details.for_children, "Made for children");
                });
            });
        ui.horizontal(|ui| {
            let has_title = !self.details.title.trim().is_empty();
            let uploads = ui.add_enabled_ui(has_title, |ui| main_button(ui, "Upload to YouTube"));
            if uploads.inner.clicked() {
                let task = Task::YouTube {
                    account: account.clone(),
                    details: self.details.clone(),
                };
                self.start(controller, task);
            }
            let stays = !ui.button("Cancel").clicked();
            if ui
                .button("Disconnect account")
                .on_hover_text("Forgets the account, and tells Google to end the access")
                .clicked()
            {
                self.problem = controller.change_accounts(|a| a.youtube = None).err();
                let account = account.clone();
                std::thread::spawn(move || disconnect(&account));
            }
            stays
        })
        .inner
    }

    fn connect(&mut self, ui: &mut Ui, controller: &Controller) -> bool {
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
        ui.horizontal(|ui| {
            if main_button(ui, "Connect YouTube").clicked() {
                let id = self.client_id.trim().to_owned();
                if is_client_id(&id) {
                    let task = Task::Connect {
                        client_id: id,
                        client_secret: self.client_secret.trim().into(),
                    };
                    self.start(controller, task);
                } else {
                    let text = "A client ID ends with .apps.googleusercontent.com";
                    self.problem = Some(text.into());
                }
            }
            self.is_connecting = !ui.button("Back").clicked();
            true
        })
        .inner
    }

    fn progress(&mut self, ui: &mut Ui, controller: &Controller, progress: &Progress) -> bool {
        match &progress.result {
            None => {
                ui.heading("Sharing");
                ui.add(Label::new(&progress.stage).wrap());
                match progress.done {
                    Some(done) => ui.add(ProgressBar::new(done).show_percentage()),
                    None => ui.spinner(),
                };
                explain(ui, "You can close this, and even the window. It goes on.");
                ui.horizontal(|ui| {
                    if ui.button("Stop").clicked() {
                        controller.cancel_share();
                    }
                    !ui.button("Close").clicked()
                })
                .inner
            }
            Some(Ok(Outcome::Connected(_))) => {
                self.client_id.clear();
                self.client_secret.clear();
                self.is_connecting = false;
                ui.heading("YouTube is connected");
                if main_button(ui, "Go on").clicked() {
                    controller.dismiss_share();
                }
                true
            }
            Some(Ok(Outcome::Handed(site, file))) => {
                ui.heading(format!("Over to {}", site.name()));
                explain(
                    ui,
                    "The upload page is open in your browser. Drag this file onto it:",
                );
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                ui.add(Label::new(name).truncate());
                ui.horizontal(|ui| {
                    if ui.button("Show in folder").clicked() {
                        let _ = show_in_folder(file);
                    }
                    !main_button(ui, "Done").clicked()
                })
                .inner
            }
            Some(Ok(Outcome::Published(text, link))) => {
                ui.heading("Shared");
                explain(ui, text);
                ui.horizontal(|ui| {
                    if let Some(link) = link {
                        if ui.button("Open video").clicked() {
                            let _ = page(link);
                        }
                        if ui.button("Copy link").clicked() {
                            ui.ctx().copy_text(link.clone());
                        }
                    }
                    !main_button(ui, "Done").clicked()
                })
                .inner
            }
            Some(Ok(Outcome::Posted(deliveries))) => self.posted(ui, controller, deliveries),
            Some(Err(_)) if progress.is_cancelled => {
                controller.dismiss_share();
                true
            }
            Some(Err(reason)) => {
                ui.heading("Not shared");
                let text = format!("{}.", first_upper(reason.trim_end_matches('.')));
                ui.colored_label(ui.visuals().error_fg_color, text);
                ui.horizontal(|ui| {
                    if main_button(ui, "Back").clicked() {
                        if progress.needs_sign_in {
                            self.problem = controller.change_accounts(|a| a.youtube = None).err();
                            self.is_connecting = true;
                        }
                        controller.dismiss_share();
                    }
                    !ui.button("Close").clicked()
                })
                .inner
            }
        }
    }

    fn posted(&mut self, ui: &mut Ui, controller: &Controller, all: &[Delivery]) -> bool {
        let failed: Vec<_> = all.iter().filter(|d| d.result.is_err()).collect();
        let posted = all.len() - failed.len();
        ui.heading(match failed.len() {
            0 => "Posted to Discord".into(),
            _ => format!("Posted to {posted} of {} channels", all.len()),
        });
        ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            for Delivery { target, result } in all {
                match result {
                    Ok(()) => ui.add(Label::new(&target.name).wrap()),
                    Err(reason) => {
                        let text = format!("{}: {}.", target.name, reason.trim_end_matches('.'));
                        let text = RichText::new(text).color(ui.visuals().error_fg_color);
                        ui.add(Label::new(text).wrap())
                    }
                };
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            // Without a file, the window was closed and opened meanwhile.
            if !failed.is_empty() && !self.file.as_os_str().is_empty() {
                let again = ui.button("Try the rest again");
                let again = again.on_hover_text("Ticks only the channels that did not get it");
                if again.clicked() {
                    let left = failed.iter().map(|d| d.target.webhook.address().to_owned());
                    self.ticked = Some(left.collect());
                    self.is_retry = true;
                    controller.dismiss_share();
                }
            }
            !main_button(ui, "Done").clicked()
        })
        .inner
    }

    pub fn is_for(&self, file: &Path) -> bool {
        self.file == file
    }
}

fn explain(ui: &mut Ui, text: &str) {
    ui.add(Label::new(text).wrap());
    ui.add_space(4.0);
}

/// Servers in the order in which they were added, with their channels.
fn by_server(channels: &[Channel]) -> Vec<(&str, Vec<&Channel>)> {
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

fn describe(plan: Plan, bytes: u64) -> String {
    let size = format::size(bytes);
    match plan {
        Plan::AsIs => format!("The clip is posted as it is, {size}."),
        Plan::Mix => {
            format!("The clip is posted in full quality, {size}, with its sounds mixed into one.")
        }
        Plan::Encode {
            width, height, fps, ..
        } => format!(
            "The clip is {size}, so a smaller copy is posted: {width} × {height}, {fps} frames per second. Your own file stays as it is."
        ),
    }
}

fn first_upper(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|c| c.to_uppercase().to_string());
    first.unwrap_or_default() + letters.as_str()
}
