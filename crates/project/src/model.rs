use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use slipstream_core::Ticks;

use crate::{Step, Transition};

/// Shortest clip on the timeline.
pub const SHORTEST: Ticks = Ticks::from_millis(50);
pub const SPEEDS: std::ops::RangeInclusive<f64> = 0.1..=16.0;
pub const VOLUMES: std::ops::RangeInclusive<f32> = 0.0..=2.0;
pub const MAX_LAYERS: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    next_id: u64,
    /// Later layers are drawn over earlier ones. Never empty.
    #[serde(rename = "layer", default)]
    pub layers: Vec<Layer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Layer {
    pub hidden: bool,
    pub muted: bool,
    /// For sound only. Shown below the layers with pictures.
    pub is_audio: bool,
    /// Of everything on it, on top of each clip's own volume.
    pub volume: f32,
    /// In time order, and never overlapping.
    #[serde(rename = "clip")]
    pub clips: Vec<Clip>,
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            hidden: false,
            muted: false,
            is_audio: false,
            volume: 1.0,
            clips: vec![],
        }
    }
}

impl Layer {
    pub fn audio() -> Self {
        Self {
            is_audio: true,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClipId(pub u64);

/// Part of a source file, placed on the timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    pub id: ClipId,
    pub media: Media,
    /// Where it begins on the timeline.
    #[serde(with = "ticks")]
    pub start: Ticks,
    /// The part of the source that is used.
    #[serde(with = "ticks")]
    pub from: Ticks,
    #[serde(with = "ticks")]
    pub to: Ticks,
    /// 2 is twice as fast.
    pub speed: f64,
    /// For each sound track in the source.
    #[serde(rename = "sound", default)]
    pub sounds: Vec<Sound>,
    /// Only this sound track is used, and no picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<usize>,
    #[serde(default)]
    pub look: Look,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<ChromaKey>,
    /// Shown instead of a file, which it does not have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<Text>,
    #[serde(with = "ticks", default)]
    pub fade_in: Ticks,
    #[serde(with = "ticks", default)]
    pub fade_out: Ticks,
    /// This moment of the source is shown all the time, without sound. `from`
    /// and `to` then only say for how long.
    #[serde(
        default,
        with = "optional_ticks",
        skip_serializing_if = "Option::is_none"
    )]
    pub frozen: Option<Ticks>,
    /// Places the picture moves between, in time order. They replace the place,
    /// size and opacity in `look`.
    #[serde(rename = "step", default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    /// How it takes over from the clip before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Transition>,
}

/// Words written over the picture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Text {
    pub content: String,
    /// Name of a font family of Windows.
    pub font: String,
    pub is_bold: bool,
    /// Height of a line, as a part of the frame's height.
    pub size: f32,
    pub colour: [u8; 3],
    /// Width, from 0 to 1.
    pub outline: f32,
    pub outline_colour: [u8; 3],
}

impl Text {
    pub const MAX_CHARS: usize = 500;
    pub const SIZES: std::ops::RangeInclusive<f32> = 0.02..=0.5;
}

impl Default for Text {
    fn default() -> Self {
        Self {
            content: "Your text".into(),
            font: "Impact".into(),
            is_bold: false,
            size: 0.12,
            colour: [255; 3],
            outline: 0.5,
            outline_colour: [0; 3],
        }
    }
}

/// A source file, and what was found in it when it was added.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Media {
    pub path: PathBuf,
    #[serde(with = "ticks")]
    pub length: Ticks,
    /// `None` for sound only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Picture>,
    #[serde(default)]
    pub sounds: Vec<String>,
    /// For images, which have no length of their own: how long one is shown at
    /// first, or one round of an animation.
    #[serde(
        default,
        with = "optional_ticks",
        skip_serializing_if = "Option::is_none"
    )]
    pub shown_for: Option<Ticks>,
    /// Moments the user marked while recording.
    #[serde(default, with = "all_ticks", skip_serializing_if = "Vec::is_empty")]
    pub bookmarks: Vec<Ticks>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Images per second, rounded.
    pub fps: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sound {
    /// 1 is unchanged.
    pub volume: f32,
    pub muted: bool,
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
        }
    }
}

/// How the picture is placed and coloured.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Look {
    /// Centre of the picture, from -1 to 1 across the frame. 0 is the middle.
    pub x: f32,
    pub y: f32,
    /// 1 just fits inside the frame.
    pub scale: f32,
    pub opacity: f32,
    /// Parts cut off each side, from 0 to 0.9 of the source.
    pub crop: Crop,
    /// From -1 to 1. 0 is unchanged.
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Crop {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            opacity: 1.0,
            crop: Crop::default(),
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
        }
    }
}

/// Makes one colour see-through, such as a green screen.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChromaKey {
    pub colour: [u8; 3],
    /// How different from `colour` something may be and still disappear, 0 to 1.
    pub tolerance: f32,
    /// Width of the soft edge, 0 to 1.
    pub softness: f32,
    /// How strongly the key colour is taken out of what remains, 0 to 1.
    pub spill: f32,
}

impl Default for ChromaKey {
    fn default() -> Self {
        Self {
            colour: [0, 200, 0],
            tolerance: 0.35,
            softness: 0.1,
            spill: 0.5,
        }
    }
}

impl Media {
    /// Stands in for a file, for text.
    pub fn of_text(width: u32, height: u32) -> Self {
        Self {
            path: PathBuf::new(),
            length: Ticks::from_secs(3600),
            picture: Some(Picture {
                width,
                height,
                fps: 30,
            }),
            sounds: vec![],
            shown_for: Some(Ticks::from_secs(3)),
            bookmarks: vec![],
        }
    }

    pub fn is_image(&self) -> bool {
        self.shown_for.is_some()
    }

    /// How long it plays when nothing is changed.
    pub fn natural_length(&self) -> Ticks {
        self.shown_for.unwrap_or(self.length)
    }
}

impl Clip {
    pub const MAX_STEPS: usize = 1_000;
    /// Of a still image.
    pub const LONGEST_STILL: Ticks = Ticks::from_secs(3600);

    /// What to call it: the file's name, or the text itself.
    pub fn name(&self) -> String {
        match &self.text {
            Some(text) => text
                .content
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            None => {
                let name = self.media.path.file_stem().unwrap_or_default();
                name.to_string_lossy().into_owned()
            }
        }
    }

    /// Whether it plays images from a file one after the other.
    pub fn is_footage(&self) -> bool {
        self.picture().is_some() && !self.media.is_image() && self.frozen.is_none()
    }

    /// The picture, unless only a sound track is used.
    pub fn picture(&self) -> Option<Picture> {
        self.media.picture.filter(|_| self.track.is_none())
    }

    /// The sound tracks that are used, with their numbers.
    pub fn used_sounds(&self) -> impl Iterator<Item = (usize, &Sound)> {
        let only = self.track;
        let sounds = self.sounds.iter().enumerate();
        let is_still = self.frozen.is_some();
        sounds.filter(move |(n, _)| !is_still && only.is_none_or(|only| only == *n))
    }

    /// How long it takes on the timeline.
    pub fn length(&self) -> Ticks {
        Ticks(((self.to - self.from).0 as f64 / self.speed).round() as i64)
    }

    pub fn end(&self) -> Ticks {
        self.start + self.length()
    }

    pub fn contains(&self, time: Ticks) -> bool {
        self.start <= time && time < self.end()
    }

    /// The moment in the source that is shown at `time` on the timeline.
    pub fn source_time(&self, time: Ticks) -> Ticks {
        self.frozen.unwrap_or_else(|| self.position(time))
    }

    /// The same, but it goes on while the picture is frozen.
    pub fn position(&self, time: Ticks) -> Ticks {
        self.from + Ticks(((time - self.start).0 as f64 * self.speed).round() as i64)
    }

    /// When a position is reached on the timeline.
    pub fn time_of(&self, position: Ticks) -> Ticks {
        self.start + Ticks(((position - self.from).0 as f64 / self.speed).round() as i64)
    }

    /// The most that `to` can be.
    pub fn longest(&self) -> Ticks {
        match self.frozen {
            Some(_) => Self::LONGEST_STILL,
            None => self.media.length,
        }
    }

    /// Where the source's bookmarks are on the timeline, if the clip shows them.
    pub fn bookmarks(&self) -> impl Iterator<Item = Ticks> {
        let shown = self.media.bookmarks.iter();
        shown
            .filter(|t| self.frozen.is_none() && (self.from..self.to).contains(t))
            .map(|t| self.time_of(*t))
    }

    /// Strength of the fades at `time`, from 0 to 1.
    pub fn fade(&self, time: Ticks) -> f32 {
        let part = |done: Ticks, whole: Ticks| {
            if whole <= Ticks::ZERO {
                1.0
            } else {
                (done.0 as f64 / whole.0 as f64).clamp(0.0, 1.0) as f32
            }
        };
        part(time - self.start, self.fade_in) * part(self.end() - time, self.fade_out)
    }
}

impl Project {
    pub fn new(width: u32, height: u32, fps: u32) -> Self {
        Self {
            width,
            height,
            fps,
            next_id: 1,
            layers: vec![Layer::default()],
        }
    }

    pub fn clips(&self) -> impl Iterator<Item = &Clip> {
        self.layers.iter().flat_map(|l| &l.clips)
    }

    pub fn is_empty(&self) -> bool {
        self.clips().next().is_none()
    }

    pub fn length(&self) -> Ticks {
        self.clips().map(Clip::end).max().unwrap_or(Ticks::ZERO)
    }

    pub fn clip(&self, id: ClipId) -> Option<&Clip> {
        self.clips().find(|c| c.id == id)
    }

    /// For changes that do not affect when the clip plays. Use the methods for
    /// those, as they keep clips from overlapping.
    pub fn clip_mut(&mut self, id: ClipId) -> Option<&mut Clip> {
        self.layers
            .iter_mut()
            .flat_map(|l| &mut l.clips)
            .find(|c| c.id == id)
    }

    /// The layer that holds a clip.
    pub fn layer_of(&self, id: ClipId) -> Option<usize> {
        self.layers
            .iter()
            .position(|l| l.clips.iter().any(|c| c.id == id))
    }

    pub(crate) fn new_id(&mut self) -> ClipId {
        let id = ClipId(self.next_id);
        self.next_id += 1;
        id
    }

    /// Used after loading, when `next_id` cannot be trusted.
    pub(crate) fn repair_ids(&mut self) {
        let highest = self.clips().map(|c| c.id.0).max().unwrap_or(0);
        self.next_id = self.next_id.max(highest.saturating_add(1));
    }
}

mod all_ticks {
    use serde::{Deserialize, Deserializer, Serializer};
    use slipstream_core::Ticks;

    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Time(#[serde(with = "super::ticks")] Ticks);

    pub fn serialize<S: Serializer>(all: &[Ticks], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(all.iter().map(|t| t.as_secs_f64()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Ticks>, D::Error> {
        let all = Vec::<Time>::deserialize(d)?;
        Ok(all.into_iter().map(|t| t.0).collect())
    }
}

mod optional_ticks {
    use serde::{Deserialize, Deserializer, Serializer};
    use slipstream_core::Ticks;

    #[derive(Deserialize)]
    struct Time(#[serde(with = "super::ticks")] Ticks);

    pub fn serialize<S: Serializer>(t: &Option<Ticks>, s: S) -> Result<S::Ok, S::Error> {
        super::ticks::serialize(&t.unwrap_or_default(), s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Ticks>, D::Error> {
        Time::deserialize(d).map(|t| Some(t.0))
    }
}

/// Times are stored as seconds, so that project files can be read by people.
pub(crate) mod ticks {
    use serde::{Deserialize, Deserializer, Serializer};
    use slipstream_core::Ticks;

    pub fn serialize<S: Serializer>(t: &Ticks, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f64(t.as_secs_f64())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Ticks, D::Error> {
        let seconds = f64::deserialize(d)?;
        // Also refuses "not a number". A year is far more than anyone needs.
        if (0.0..=31_536_000.0).contains(&seconds) {
            Ok(Ticks((seconds * Ticks::PER_SECOND as f64).round() as i64))
        } else {
            Err(serde::de::Error::custom("a time is out of range"))
        }
    }
}
