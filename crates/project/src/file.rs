//! Saving and loading. A project file could come from anywhere, so everything
//! in it is checked before use.

use std::io;
use std::path::{Component, Path, Prefix};

use slipstream_core::Ticks;
use slipstream_core::output::replace_file;

use crate::{Clip, MAX_LAYERS, Media, Project, SPEEDS, Text, Transition, VOLUMES};

const MAX_BYTES: u64 = 16 << 20;
const MAX_CLIPS: usize = 10_000;

#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    #[error("could not read or write the project: {0}")]
    Io(#[from] io::Error),
    #[error("the project file is too large")]
    TooLarge,
    #[error("the project file is not valid: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("could not encode the project: {0}")]
    Encode(#[from] toml::ser::Error),
    #[error("the project file is not valid: {0}")]
    Invalid(&'static str),
}

impl Project {
    pub fn load(path: &Path) -> Result<Self, ProjectError> {
        if std::fs::metadata(path)?.len() > MAX_BYTES {
            return Err(ProjectError::TooLarge);
        }
        let mut project: Self = toml::from_str(&std::fs::read_to_string(path)?)?;
        project.repair_ids();
        project.validate()?;
        Ok(project)
    }

    /// Replaces the file in one step, so a crash cannot damage it.
    pub fn save(&self, path: &Path) -> Result<(), ProjectError> {
        self.validate()?;
        replace_file(path, toml::to_string(self)?.as_bytes())?;
        Ok(())
    }

    pub fn validate(&self) -> Result<(), ProjectError> {
        let check = |ok: bool, reason| {
            if ok {
                Ok(())
            } else {
                Err(ProjectError::Invalid(reason))
            }
        };
        let is_size = |n: u32, max| (128..=max).contains(&n) && n.is_multiple_of(2);
        check(
            is_size(self.width, 7680) && is_size(self.height, 7680),
            "the frame size is out of range",
        )?;
        check(
            (10..=240).contains(&self.fps),
            "the frame rate is out of range",
        )?;
        check(
            (1..=MAX_LAYERS).contains(&self.layers.len()),
            "the number of layers is out of range",
        )?;
        check(
            self.clips().count() <= MAX_CLIPS,
            "there are too many clips",
        )?;
        check(
            self.layers.iter().any(|l| !l.is_audio),
            "there is no layer for pictures",
        )?;
        for layer in &self.layers {
            check(VOLUMES.contains(&layer.volume), "a volume is out of range")?;
            check(
                !layer.is_audio || layer.clips.iter().all(|c| c.picture().is_none()),
                "there is a picture on an audio track",
            )?;
            let mut end = Ticks::ZERO;
            for clip in &layer.clips {
                check_clip(clip)?;
                // Times are stored in decimal, which may round by a fraction.
                check(clip.start + Ticks(20) >= end, "clips overlap")?;
                end = clip.end();
            }
        }
        let mut ids: Vec<_> = self.clips().map(|c| c.id).collect();
        ids.sort_unstable();
        check(
            ids.windows(2).all(|w| w[0] != w[1]),
            "two clips share a number",
        )
    }
}

fn is_text(text: &Text, media: &Media) -> bool {
    let is_plain = |t: &str| t.chars().all(|c| c == '\n' || !c.is_control());
    media.path.as_os_str().is_empty()
        && media.picture.is_some()
        && media.is_image()
        && media.sounds.is_empty()
        && text.content.chars().count() <= Text::MAX_CHARS
        && text.font.len() <= 64
        && is_plain(&text.content)
        && is_plain(&text.font)
        && Text::SIZES.contains(&text.size)
        && (0.0..=1.0).contains(&text.outline)
}

fn check_clip(clip: &Clip) -> Result<(), ProjectError> {
    let is_within = |v: f32, low: f32, high: f32| (low..=high).contains(&v);
    let l = &clip.look;
    let c = &l.crop;
    let media = &clip.media;
    let problems = [
        (
            clip.text.is_none() && !is_local(&media.path),
            "a source is not on a local drive",
        ),
        (
            clip.text.as_ref().is_some_and(|t| !is_text(t, media)),
            "a text is not valid",
        ),
        (!(SPEEDS.contains(&clip.speed)), "a speed is out of range"),
        (
            clip.from < Ticks::ZERO || clip.from >= clip.to || clip.start < Ticks::ZERO,
            "a clip has no length",
        ),
        (
            clip.sounds.len() != media.sounds.len() || clip.sounds.len() > 64,
            "the sound tracks do not match",
        ),
        (
            clip.track.is_some_and(|n| n >= clip.sounds.len()),
            "a sound track is missing",
        ),
        (
            clip.sounds.iter().any(|s| !VOLUMES.contains(&s.volume)),
            "a volume is out of range",
        ),
        (
            !(is_within(l.x, -3.0, 3.0)
                && is_within(l.y, -3.0, 3.0)
                && is_within(l.scale, 0.01, 10.0)
                && is_within(l.opacity, 0.0, 1.0)),
            "a position is out of range",
        ),
        (
            ![l.brightness, l.contrast, l.saturation]
                .iter()
                .all(|v| is_within(*v, -1.0, 1.0)),
            "a colour setting is out of range",
        ),
        (
            ![c.left, c.right, c.top, c.bottom]
                .iter()
                .all(|v| is_within(*v, 0.0, 0.95))
                || c.left + c.right > 0.96
                || c.top + c.bottom > 0.96,
            "a crop is out of range",
        ),
        (
            clip.key.is_some_and(|k| {
                ![k.tolerance, k.softness, k.spill]
                    .iter()
                    .all(|v| is_within(*v, 0.0, 1.0))
            }),
            "a chroma key is out of range",
        ),
        (
            clip.frozen.is_some_and(|t| t > media.length) || clip.steps.len() > Clip::MAX_STEPS,
            "a still image or a movement is out of range",
        ),
        (
            !clip.steps.is_sorted_by_key(|s| s.at)
                || !clip.steps.iter().all(|s| {
                    is_within(s.x, -3.0, 3.0)
                        && is_within(s.y, -3.0, 3.0)
                        && is_within(s.scale, 0.01, 10.0)
                        && is_within(s.opacity, 0.0, 1.0)
                }),
            "a movement is out of range",
        ),
        (
            clip.enter
                .is_some_and(|t| !(Ticks::ZERO..=Transition::LONGEST).contains(&t.length)),
            "a transition is out of range",
        ),
        (
            media.picture.is_some_and(|p| {
                !(1..=16_384).contains(&p.width) || !(1..=16_384).contains(&p.height)
            }),
            "a source has an impossible size",
        ),
    ];
    match problems.iter().find(|(is_wrong, _)| *is_wrong) {
        Some((_, reason)) => Err(ProjectError::Invalid(reason)),
        None => Ok(()),
    }
}

/// Files on network shares are refused, because Slipstream is offline-only.
pub fn is_local(path: &Path) -> bool {
    let mut parts = path.components();
    let on_drive = matches!(
        parts.next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    );
    on_drive
        && parts.next() == Some(Component::RootDir)
        && parts.all(|c| matches!(c, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChromaKey, Picture};

    fn example() -> Project {
        let mut p = Project::new(1920, 1080, 60);
        let id = p.add(
            Media {
                path: "D:\\Clips\\a \"quoted\" näme.mp4".into(),
                length: Ticks(123_456_789),
                picture: Some(Picture {
                    width: 1920,
                    height: 1200,
                    fps: 165,
                }),
                sounds: vec!["System audio".into()],
                shown_for: None,
                bookmarks: vec![Ticks(5_000_000), Ticks(120_000_000)],
            },
            1,
            Ticks(3_333_333),
        );
        p.set_speed(id, 1.7);
        p.split(id, Ticks(33_333_333)).unwrap();
        let clip = p.clip_mut(id).unwrap();
        clip.key = Some(ChromaKey::default());
        clip.animate(crate::Movement::SlowZoom, clip.start, Ticks(100_000));
        p.freeze(id, Ticks(20_000_000), Ticks(20_000_000)).unwrap();
        for clip in &mut p.layers[1].clips {
            clip.enter = Some(Transition::default());
        }
        p
    }

    #[test]
    fn projects_survive_saving() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.toml");
        let project = example();
        project.save(&path).unwrap();
        assert_eq!(Project::load(&path).unwrap(), project);

        let mut project = project;
        let id = project.clips().next().unwrap().id;
        project.separate_sound(id);
        project.layers.last_mut().unwrap().volume = 0.25;
        let mut image = project.clip(id).unwrap().media.clone();
        image.shown_for = Some(Ticks::from_secs(2));
        project.add(image, 0, Ticks::ZERO);
        let text = Text {
            content: "Two \"lines\"\nof text 🎉".into(),
            ..Text::default()
        };
        project.add_text(text, 3, Ticks::ZERO);
        project.save(&path).unwrap();
        assert_eq!(Project::load(&path).unwrap(), project);
    }

    #[test]
    fn projects_of_the_first_version_still_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.toml");
        example().save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let old: String = text
            .lines()
            .filter(|l| !l.starts_with("is_audio") && *l != "volume = 1.0")
            .map(|l| format!("{l}\n"))
            .collect();
        // Sounds always had a volume, unlike layers.
        let old = old.replace("muted = false\n\n", "muted = false\n");
        let old = old.replace(".sound]]\n", ".sound]]\nvolume = 1.0\n");
        std::fs::write(&path, old).unwrap();
        assert_eq!(Project::load(&path).unwrap(), example());
    }

    #[test]
    fn dangerous_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.toml");
        example().save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        for (from, to) in [
            ("speed = 1.7", "speed = 0.0"),
            ("speed = 1.7", "speed = nan"),
            ("volume = 1.0", "volume = 1e30"),
            ("start = 0.3333333", "start = -5.0"),
            ("start = 0.3333333", "start = 1e300"),
            ("width = 1920", "width = 100000"),
            ("fps = 60", "fps = 0"),
            ("D:\\", "\\\\server\\"),
            ("D:\\", "D:\\..\\"),
            ("id = 2", "id = 1"),
        ] {
            assert!(text.contains(from), "{from} is not in {text}");
            std::fs::write(&path, text.replacen(from, to, 1)).unwrap();
            assert!(Project::load(&path).is_err(), "{to} was accepted");
        }
        for change in [
            |t: &mut Text| t.size = 9.0,
            |t: &mut Text| t.outline = f32::NAN,
            |t: &mut Text| t.content = "x".repeat(Text::MAX_CHARS + 1),
            |t: &mut Text| t.font = "a\0b".into(),
        ] {
            let mut project = example();
            let mut text = Text::default();
            change(&mut text);
            project.add_text(text, 1, Ticks::ZERO);
            assert!(project.validate().is_err());
        }
    }
}
