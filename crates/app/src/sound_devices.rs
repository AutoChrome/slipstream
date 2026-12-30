//! The menus in the settings that choose what to listen to.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{ComboBox, Ui};
use slipstream_audio::{AudioSource, devices, pick};
use slipstream_core::config::AudioDevice;
use slipstream_win::MediaRuntime;

use crate::widgets::{describe_menu, shorten};

/// How often to look for devices that came or went.
const REFRESH: Duration = Duration::from_secs(3);
const LONGEST: usize = 46;

#[derive(Default)]
struct Found {
    speakers: Vec<AudioDevice>,
    microphones: Vec<AudioDevice>,
}

#[derive(Default)]
pub struct SoundDevices {
    /// `None` until Windows has answered for the first time.
    found: Arc<Mutex<Option<Found>>>,
    asked: Option<Instant>,
}

impl SoundDevices {
    /// Windows can take a while, so it is asked on another thread.
    pub fn refresh(&mut self, ui: &Ui) {
        // While one is still waiting, there is no use in another.
        let is_waiting = Arc::strong_count(&self.found) > 1;
        if is_waiting || self.asked.is_some_and(|at| at.elapsed() < REFRESH) {
            return;
        }
        self.asked = Some(Instant::now());
        let (found, ctx) = (Arc::clone(&self.found), ui.ctx().clone());
        // If it cannot start, the next one may.
        let _ = std::thread::Builder::new()
            .name("sound devices".into())
            .spawn(move || {
                let Ok(_runtime) = MediaRuntime::new() else {
                    return;
                };
                let new = Found {
                    speakers: devices(AudioSource::System).unwrap_or_default(),
                    microphones: devices(AudioSource::Microphone).unwrap_or_default(),
                };
                *found.lock().unwrap_or_else(PoisonError::into_inner) = Some(new);
                ctx.request_repaint();
            });
    }

    pub fn menu(&self, ui: &mut Ui, source: AudioSource, chosen: &mut Option<AudioDevice>) {
        let found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        let list = found.as_ref().map(|f| match source {
            AudioSource::System | AudioSource::VoiceChat => f.speakers.as_slice(),
            AudioSource::Microphone => f.microphones.as_slice(),
        });
        let label = match source {
            AudioSource::System | AudioSource::VoiceChat => "System sound device",
            AudioSource::Microphone => "Microphone device",
        };
        let used = chosen.as_ref().map(|c| list.and_then(|l| pick(l, c)));
        let missing = match (&chosen, used, list) {
            (Some(chosen), Some(None), Some(_)) => Some(format!(
                "{} (not connected)",
                shorten(&chosen.name, LONGEST)
            )),
            _ => None,
        };
        let text = match (&missing, &chosen) {
            (Some(missing), _) => missing.clone(),
            (None, Some(chosen)) => shorten(&chosen.name, LONGEST),
            (None, None) => "Windows default".into(),
        };
        let used = used.flatten().cloned();
        let menu = ComboBox::from_id_salt(label)
            .selected_text(text)
            .width(300.0)
            .height(400.0)
            .show_ui(ui, |ui| {
                let is_default = chosen.is_none();
                if ui
                    .selectable_label(is_default, "Windows default")
                    .on_hover_text("Follows the device that is chosen in Windows")
                    .clicked()
                {
                    *chosen = None;
                }
                if let Some(missing) = missing {
                    // Already chosen, so there is nothing to do.
                    let _ = ui.selectable_label(true, missing);
                }
                for device in list.unwrap_or_default() {
                    let is_used = used.as_ref().is_some_and(|u| u.id == device.id);
                    let name = shorten(&device.name, LONGEST);
                    if ui.selectable_label(is_used, name).clicked() {
                        *chosen = Some(device.clone());
                    }
                }
            });
        describe_menu(&menu.response, label);
        if chosen.is_some() {
            menu.response
                .on_hover_text("While it is not connected, this track is silent");
        }
    }
}
