//! The window that sends a clip to Discord, YouTube or TikTok.

use std::path::{Path, PathBuf};

use eframe::egui::{Grid, Label, ProgressBar, RichText, TextEdit, Ui};
use slipstream_editor::{Plan, plan};
use slipstream_publish::discord::{LIMITS_MB, MOST_CHARS, Webhook};
use slipstream_publish::youtube::{
    Audience, Details, MOST_DESCRIPTION, MOST_TITLE, disconnect, is_client_id,
};
use slipstream_shell::show_in_folder;

use crate::accounts::{Accounts, Channel};
use crate::controller::Controller;
use crate::format;
use crate::sharing::{Outcome, Progress, Site, Task, page};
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
    /// Filled in when adding a Discord channel.
    new_name: String,
    new_address: String,
    is_adding: bool,
    details: Details,
    client_id: String,
    client_secret: String,
    is_connecting: bool,
    /// What Discord needs, for the limit it was worked out for.
    plan: Option<(u32, Result<Plan, String>)>,
    problem: Option<String>,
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
            new_name: String::new(),
            new_address: String::new(),
            is_adding: false,
            client_id: String::new(),
            client_secret: String::new(),
            is_connecting: false,
            plan: None,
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
            Place::Discord if accounts.channels.is_empty() || self.is_adding => {
                self.add_channel(ui, app.controller, &accounts)
            }
            Place::Discord => self.discord(ui, app, &accounts),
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

    fn add_channel(&mut self, ui: &mut Ui, controller: &Controller, accounts: &Accounts) -> bool {
        explain(
            ui,
            "Slipstream posts to a channel through a webhook. In Discord, open the channel's settings, then Integrations, Webhooks, New Webhook, and press Copy Webhook URL. You need permission to manage webhooks on that server.",
        );
        Grid::new("channel")
            .num_columns(2)
            .spacing([20.0, 8.0])
            .show(ui, |ui| {
                row(ui, "Webhook URL", |ui| {
                    // Whoever sees it could post, so it is not shown.
                    let edit = TextEdit::singleline(&mut self.new_address).password(true);
                    ui.add(edit.desired_width(340.0));
                });
                row(ui, "Call it", |ui| {
                    let edit = TextEdit::singleline(&mut self.new_name).char_limit(40);
                    ui.add(edit.hint_text("Such as #clips").desired_width(340.0));
                });
            });
        explain(
            ui,
            "It is stored encrypted on this PC, and only sent to Discord.",
        );
        ui.horizontal(|ui| {
            if main_button(ui, "Add channel").clicked() {
                self.problem = match Webhook::parse(&self.new_address) {
                    Some(webhook) => {
                        let count = accounts.channels.len() + 1;
                        let name = match self.new_name.trim() {
                            "" => format!("Channel {count}"),
                            name => name.into(),
                        };
                        let channel = Channel::new(&name, &webhook);
                        self.is_adding = false;
                        self.new_address.clear();
                        self.new_name.clear();
                        controller
                            .change_accounts(|a| a.channels.insert(0, channel))
                            .err()
                    }
                    None => Some(
                        "That is not a webhook URL. It starts with https://discord.com/api/webhooks/"
                            .into(),
                    ),
                };
            }
            if !accounts.channels.is_empty() {
                self.is_adding = !ui.button("Back").clicked() && self.is_adding;
                return true;
            }
            !ui.button("Cancel").clicked()
        })
        .inner
    }

    fn discord(&mut self, ui: &mut Ui, app: &App<'_>, accounts: &Accounts) -> bool {
        let controller = app.controller;
        let mut chosen = 0;
        let mut limit = accounts.discord_limit_mb;
        let mut removes = false;
        Grid::new("discord")
            .num_columns(2)
            .spacing([20.0, 8.0])
            .show(ui, |ui| {
                row(ui, "Channel", |ui| {
                    let all: Vec<usize> = (0..accounts.channels.len()).collect();
                    choice(ui, "Channel", &mut chosen, &all, |n| {
                        accounts.channels[*n].name.clone()
                    });
                    self.is_adding = ui.button("Add another").clicked();
                    removes = ui.button("Remove").clicked();
                });
                row(ui, "Message", |ui| {
                    let edit = TextEdit::multiline(&mut self.message).char_limit(MOST_CHARS);
                    ui.add(edit.desired_rows(2).desired_width(340.0));
                });
                row(ui, "Largest file", |ui| {
                    choice(ui, "Largest file", &mut limit, &LIMITS_MB, |mb| match mb {
                        20 => "20 MB, any server".into(),
                        50 => "50 MB, boosted to level 2".into(),
                        mb => format!("{mb} MB, boosted to level 3"),
                    });
                });
            });
        let mut result = Ok(());
        if removes {
            result = controller.change_accounts(|a| drop(a.channels.remove(0)));
        } else if chosen != 0 {
            result = controller.change_accounts(|a| a.channels[..=chosen].rotate_right(1));
        } else if limit != accounts.discord_limit_mb {
            result = controller.change_accounts(|a| a.discord_limit_mb = limit);
        }
        if let Err(problem) = result {
            self.problem = Some(problem);
        }

        if self.plan.as_ref().is_none_or(|(l, _)| *l != limit)
            && let Some(media) = app.thumbnails.media(&self.file)
        {
            let most = Some(u64::from(limit) << 20);
            let new = media.and_then(|m| plan(&self.file, &m, most, true));
            self.plan = Some((limit, new));
        }
        let mut can_post = false;
        match &self.plan {
            None => explain(ui, "Looking at the clip"),
            Some((_, Err(problem))) => {
                let text = format!("The clip cannot be posted, because {problem}.");
                ui.colored_label(ui.visuals().error_fg_color, text);
            }
            Some((_, Ok(plan))) => {
                can_post = true;
                let bytes = std::fs::metadata(&self.file).map_or(0, |m| m.len());
                explain(ui, &describe(*plan, bytes));
            }
        }
        ui.horizontal(|ui| {
            let posts = ui.add_enabled_ui(can_post, |ui| main_button(ui, "Post to Discord"));
            if posts.inner.clicked()
                && let Some(webhook) = accounts.channels.first().and_then(Channel::webhook)
            {
                let message = self.message.clone();
                self.start(
                    controller,
                    Task::Discord {
                        webhook,
                        message,
                        limit_mb: limit,
                    },
                );
            }
            !ui.button("Cancel").clicked()
        })
        .inner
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
                ui.label(progress.stage);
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

    pub fn is_for(&self, file: &Path) -> bool {
        self.file == file
    }
}

fn explain(ui: &mut Ui, text: &str) {
    ui.add(Label::new(text).wrap());
    ui.add_space(4.0);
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
