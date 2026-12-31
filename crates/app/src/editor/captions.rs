//! Turns what is said on the timeline into text on the video.

use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use eframe::egui::{self, Grid, Label, ProgressBar, RichText, Ui};
use slipstream_core::Ticks;
use slipstream_editor::{EditorError, listen, sound_names};
use slipstream_project::{Edge, Project, Text};
use slipstream_speech::{Caption, LANGUAGES, Model, Sound, SpeechError, Watch, captions};

use super::{Open, free_layer};
use crate::format;
use crate::widgets::{choice, main_button, modal, row};

/// Of the frame's height.
const SIZE: f32 = 0.055;
/// Nobody can read faster.
const SHORTEST: Ticks = Ticks::from_millis(700);

pub struct CaptionsDialog {
    /// Names of sounds. None at all is everything that can be heard.
    sound: Vec<String>,
    sounds: Vec<Vec<String>>,
    language: &'static str,
    model: Model,
    folder: PathBuf,
    job: Option<Job>,
    problem: Option<String>,
}

impl CaptionsDialog {
    pub fn new(project: &Project, folder: PathBuf) -> Self {
        let names = sound_names(project);
        // People, without the sounds of a game.
        let is_person = |n: &&String| matches!(n.as_str(), "Microphone" | "Voice chat");
        let people: Vec<_> = names.iter().filter(is_person).cloned().collect();
        let mut sounds = vec![vec![]];
        if people.len() > 1 {
            sounds.push(people.clone());
        }
        sounds.extend(names.into_iter().map(|n| vec![n]));
        let model = Model::ALL.into_iter().find(|m| m.is_here(&folder));
        Self {
            sound: people,
            sounds,
            language: "auto",
            model: model.unwrap_or(Model::Accurate),
            folder,
            job: None,
            problem: None,
        }
    }
}

#[derive(Default)]
enum Stage {
    #[default]
    Starting,
    Downloading(f32),
    Listening(f32),
    Recognising,
    Done(Result<Vec<Caption>, String>),
}

/// Runs in the background, and stops when it is dropped.
struct Job {
    watch: Arc<Watch>,
    stage: Arc<Mutex<Stage>>,
}

struct Order {
    project: Arc<Project>,
    sound: Vec<String>,
    language: &'static str,
    model: Model,
    folder: PathBuf,
}

impl Job {
    fn start(order: Order, ctx: egui::Context) -> Self {
        let job = Self {
            watch: Arc::default(),
            stage: Arc::default(),
        };
        let (watch, stage) = (job.watch.clone(), job.stage.clone());
        std::thread::spawn(move || {
            let set = |new: Stage| {
                *stage.lock().unwrap_or_else(PoisonError::into_inner) = new;
                ctx.request_repaint();
            };
            let result = order.run(&watch, &set);
            set(Stage::Done(result));
        });
        job
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.watch.stop();
    }
}

impl Order {
    fn run(&self, watch: &Watch, set: &dyn Fn(Stage)) -> Result<Vec<Caption>, String> {
        let goes_on = || match watch.is_stopped() {
            true => ControlFlow::Break(()),
            false => ControlFlow::Continue(()),
        };
        let failed = |e: SpeechError| e.to_string();
        if !self.model.is_here(&self.folder) {
            let size = self.model.size() as f32;
            let progress = |bytes: u64| {
                set(Stage::Downloading(bytes as f32 / size));
                goes_on()
            };
            self.model
                .download(&self.folder, progress)
                .map_err(failed)?;
        }
        let model = self.model.load(&self.folder).map_err(failed)?;
        let mut sound = Sound::default();
        listen(&self.project, &self.sound, |piece, done| {
            sound.add(piece);
            set(Stage::Listening(done));
            goes_on()
        })
        .map_err(|e: EditorError| e.to_string())?;
        set(Stage::Recognising);
        captions((&model, self.model), &sound, self.language, watch).map_err(failed)
    }
}

impl Open {
    pub(super) fn ask_captions(&mut self, folder: PathBuf) {
        if let Some(player) = &self.player {
            player.pause();
        }
        self.captions = Some(CaptionsDialog::new(self.history.project(), folder));
    }

    pub(super) fn captions_dialog(&mut self, ui: &Ui) {
        let Some(mut dialog) = self.captions.take() else {
            return;
        };
        let mut is_open = true;
        let modal = modal(ui, "captions").show(ui.ctx(), |ui| {
            ui.set_width(440.0);
            is_open = match &dialog.job {
                Some(job) => show_job(ui, job),
                None => self.ask_what(ui, &mut dialog),
            };
        });
        // Clicking beside it does not throw away what takes so long.
        let closes = modal.should_close() && dialog.job.is_none();
        if !is_open || closes {
            return;
        }
        if let Some(job) = &dialog.job {
            let mut stage = job.stage.lock().unwrap_or_else(PoisonError::into_inner);
            let result = match &mut *stage {
                Stage::Done(result) => Some(std::mem::replace(result, Ok(vec![]))),
                _ => None,
            };
            drop(stage);
            if let Some(result) = result {
                dialog.job = None;
                dialog.problem = match result {
                    Ok(found) if found.is_empty() => Some("No speech was found.".into()),
                    Ok(found) => {
                        let mut is_placed = false;
                        self.history.edit(|p| is_placed = place(p, &found));
                        if is_placed {
                            return;
                        }
                        Some("There is no room for another layer.".into())
                    }
                    Err(problem) => Some(problem),
                };
            }
        }
        self.captions = Some(dialog);
    }

    fn ask_what(&self, ui: &mut Ui, dialog: &mut CaptionsDialog) -> bool {
        ui.heading("Captions");
        ui.label("Writes what is said on the video. The speech never leaves this PC.");
        ui.add_space(4.0);
        Grid::new("captions")
            .num_columns(2)
            .spacing([20.0, 8.0])
            .show(ui, |ui| {
                row(ui, "Listen to", |ui| {
                    choice(
                        ui,
                        "Listen to",
                        &mut dialog.sound,
                        &dialog.sounds,
                        |s| match &s[..] {
                            [] => "Everything".into(),
                            names => names.join(" and "),
                        },
                    );
                });
                row(ui, "Language", |ui| {
                    let codes = LANGUAGES.map(|(code, _)| code);
                    choice(ui, "Language", &mut dialog.language, &codes, |code| {
                        let known = LANGUAGES.iter().find(|(c, _)| c == code);
                        known.map_or(*code, |(_, name)| name).into()
                    });
                });
                row(ui, "Recognition", |ui| {
                    choice(
                        ui,
                        "Recognition",
                        &mut dialog.model,
                        &Model::ALL,
                        |m| match m {
                            Model::Quick => "Quick".into(),
                            Model::Accurate => "Accurate, but slower".into(),
                        },
                    );
                });
            });
        let is_here = dialog.model.is_here(&dialog.folder);
        let size = format::size(dialog.model.size());
        if is_here {
            ui.horizontal(|ui| {
                let text = format!("Its speech model takes up {size}.");
                ui.label(RichText::new(text).small().weak());
                if ui.small_button("Delete model").clicked() {
                    let deleted = dialog.model.delete(&dialog.folder);
                    dialog.problem = deleted
                        .err()
                        .map(|e| format!("The model could not be deleted: {e}"));
                }
            });
        } else {
            let text = format!(
                "This needs a speech model of {size}, which is downloaded once from huggingface.co."
            );
            ui.add(Label::new(text).wrap());
        }
        if let Some(problem) = &dialog.problem {
            ui.colored_label(ui.visuals().error_fg_color, problem);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let text = if is_here {
                "Make captions"
            } else {
                "Download and make captions"
            };
            if main_button(ui, text).clicked() {
                dialog.problem = None;
                let order = Order {
                    project: self.history.project().clone(),
                    sound: dialog.sound.clone(),
                    language: dialog.language,
                    model: dialog.model,
                    folder: dialog.folder.clone(),
                };
                dialog.job = Some(Job::start(order, ui.ctx().clone()));
            }
            !ui.button("Cancel").clicked()
        })
        .inner
    }
}

fn show_job(ui: &mut Ui, job: &Job) -> bool {
    let stage = job.stage.lock().unwrap_or_else(PoisonError::into_inner);
    let (text, done) = match &*stage {
        Stage::Starting | Stage::Done(_) => ("One moment", 0.0),
        Stage::Downloading(done) => ("Downloading the speech model", *done),
        Stage::Listening(done) => ("Collecting the sound", *done),
        Stage::Recognising => {
            // It tells nobody how far it is.
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(200));
            ("Recognising the speech", job.watch.done())
        }
    };
    ui.heading(text);
    ui.add(ProgressBar::new(done).show_percentage());
    !ui.button("Stop").clicked()
}

/// Puts the captions on a layer of their own. False if there is no room.
fn place(project: &mut Project, captions: &[Caption]) -> bool {
    let (Some(first), Some(last)) = (captions.first(), captions.last()) else {
        return true;
    };
    let layer = free_layer(project, first.from, last.to + SHORTEST);
    if layer == project.layers.len() && !project.add_layer() {
        return false;
    }
    let shape = project.width as f32 / project.height as f32;
    // A letter is about half as wide as it is high.
    let letters = (0.9 * shape / (SIZE * 0.55)) as usize;
    for (n, caption) in captions.iter().enumerate() {
        let next = captions.get(n + 1).map_or(Ticks(i64::MAX), |c| c.from);
        let to = caption.to.max(caption.from + SHORTEST).min(next);
        let text = Text {
            content: broken(&caption.words, letters.max(8)),
            font: "Segoe UI".into(),
            is_bold: true,
            size: SIZE,
            ..Text::default()
        };
        let id = project.add_text(text, layer, caption.from);
        project.trim(id, Edge::End, to);
        if let Some(clip) = project.clip_mut(id) {
            clip.look.y = 0.78;
        }
    }
    true
}

/// Starts a new line where another word would not fit.
fn broken(words: &str, letters: usize) -> String {
    let mut lines = String::new();
    let mut length = 0;
    for word in words.split_whitespace() {
        let more = word.chars().count();
        if length > 0 {
            let fits = length + 1 + more <= letters;
            lines.push(if fits { ' ' } else { '\n' });
            length = if fits { length + 1 } else { 0 };
        }
        lines.push_str(word);
        length += more;
    }
    lines.chars().take(Text::MAX_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn captions_get_a_layer_of_their_own() {
        let ms = Ticks::from_millis;
        let caption = |words: &str, from, to| Caption {
            words: words.into(),
            from: ms(from),
            to: ms(to),
        };
        let captions = [
            caption("Go go go", 500, 900),
            caption("Behind you", 1_000, 2_500),
            caption("Nice", 2_500, 2_600),
        ];
        let mut project = Project::new(1920, 1080, 60);
        project.add_text(Text::default(), 0, Ticks::ZERO);
        project.add_text(Text::default(), 1, Ticks::ZERO);
        assert!(place(&mut project, &captions));
        let clips = &project.layers[2].clips;
        let times: Vec<_> = clips.iter().map(|c| (c.start, c.end())).collect();
        // Long enough to read, but not into the next.
        assert_eq!(
            times,
            [
                (ms(500), ms(1_000)),
                (ms(1_000), ms(2_500)),
                (ms(2_500), ms(3_200)),
            ]
        );
        assert_eq!(clips[1].text.as_ref().unwrap().content, "Behind you");
        project.validate().unwrap();

        while project.add_layer() {}
        for layer in 1..project.layers.len() {
            if project.layers[layer].clips.is_empty() {
                project.add_text(Text::default(), layer, Ticks::ZERO);
            }
        }
        let before = project.clone();
        assert!(!place(&mut project, &captions));
        assert_eq!(project, before);
    }

    #[test]
    fn long_captions_are_broken_between_words() {
        assert_eq!(broken("a short one", 42), "a short one");
        assert_eq!(broken("watch out behind you", 9), "watch out\nbehind\nyou");
        assert_eq!(broken("unbelievable", 5), "unbelievable");
    }

    /// Needs a model that was downloaded before, whose folder is given.
    #[test]
    #[ignore = "needs a speech model in the folder SLIPSTREAM_SPEECH, and takes a while"]
    fn spoken_words_are_recognised() {
        let folder = PathBuf::from(std::env::var("SLIPSTREAM_SPEECH").unwrap());
        let dir = tempfile::tempdir().unwrap();
        // After long and short pauses, and short sentences, which are harder.
        let said = [
            (2.0, "Watch out, the dragon is behind you."),
            (9.0, "I went under the bridge."),
            (12.0, "Come back."),
            (20.0, "Can you open the door as well?"),
            (31.0, "What about this key?"),
        ];
        let mut project = Project::new(1920, 1080, 60);
        let mut times = vec![];
        for (n, (start, words)) in said.iter().enumerate() {
            let wave = dir.path().join(format!("{n}.wav"));
            speak(words, &wave);
            let _runtime = slipstream_win::MediaRuntime::new().unwrap();
            let media = slipstream_editor::probe(&wave).unwrap();
            let id = project.add(media, 0, Ticks::from_millis((start * 1_000.0) as i64));
            times.push((*start, project.clip(id).unwrap().end().as_secs_f64()));
        }
        let plain = |words: &str| -> String {
            let letters = words.chars().filter(|c| c.is_alphanumeric() || *c == ' ');
            letters.collect::<String>().to_lowercase()
        };
        for model in Model::ALL.into_iter().filter(|m| m.is_here(&folder)) {
            let order = Order {
                project: Arc::new(project.clone()),
                sound: vec![],
                language: "auto",
                model,
                folder: folder.clone(),
            };
            let found = order.run(&Watch::default(), &|_| {}).unwrap();
            for c in &found {
                let (from, to) = (c.from.as_secs_f64(), c.to.as_secs_f64());
                println!("{model:?} {from:6.2} to {to:6.2}  {}", c.words);
            }
            for ((_, words), (start, end)) in said.iter().zip(&times) {
                // All of it, and nothing else, while it is said.
                let here = found.iter().filter(|c| {
                    let middle = (c.from.as_secs_f64() + c.to.as_secs_f64()) / 2.0;
                    (*start..*end).contains(&middle)
                });
                let here: Vec<_> = here.collect();
                let text: Vec<_> = here.iter().map(|c| plain(&c.words)).collect();
                assert_eq!(text.join(" "), plain(words));
                let late = here[0].from.as_secs_f64() - start;
                assert!((-0.1..0.4).contains(&late), "{late:.2} s late: {words}");
            }

            let watch = Watch::default();
            watch.stop();
            assert!(order.run(&watch, &|_| {}).is_err());
        }
    }

    /// Downloads the accurate model to `SLIPSTREAM_SPEECH` if it is not there,
    /// and shows what is said in the video `SLIPSTREAM_CLIP`.
    #[test]
    #[ignore = "downloads 190 MB, and needs a video of your own"]
    fn a_video_gets_captions() {
        let folder = PathBuf::from(std::env::var("SLIPSTREAM_SPEECH").unwrap());
        let clip = PathBuf::from(std::env::var("SLIPSTREAM_CLIP").unwrap());
        let media = {
            let _runtime = slipstream_win::MediaRuntime::new().unwrap();
            slipstream_editor::probe(&clip).unwrap()
        };
        let mut project = Project::new(1920, 1080, 60);
        project.add(media, 0, Ticks::ZERO);
        for sound in CaptionsDialog::new(&project, folder.clone()).sounds {
            let order = Order {
                project: Arc::new(project.clone()),
                sound,
                language: "auto",
                model: Model::Accurate,
                folder: folder.clone(),
            };
            let started = std::time::Instant::now();
            let found = order.run(&Watch::default(), &|_| {}).unwrap();
            println!("{:?} in {:.1?}", order.sound, started.elapsed());
            for c in &found {
                let (from, to) = (c.from.as_secs_f64(), c.to.as_secs_f64());
                println!("  {from:6.2} to {to:6.2}  {}", c.words);
            }
            assert!(place(&mut project.clone(), &found));
        }
    }

    /// With a voice of Windows, into a file and not aloud.
    fn speak(words: &str, wave: &Path) {
        let script = "Add-Type -AssemblyName System.Speech; \
            $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
            $s.SetOutputToWaveFile($env:WAVE); $s.Speak($env:WORDS); $s.Dispose()";
        let done = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("WAVE", wave)
            .env("WORDS", words)
            .status();
        assert!(done.unwrap().success());
    }
}
