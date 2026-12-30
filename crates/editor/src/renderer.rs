use std::collections::HashMap;
use std::path::PathBuf;

use slipstream_core::Ticks;
use slipstream_media::{Compositor, PictureReader, Sprite, VideoFrame, text_frame};
use slipstream_project::{Clip, ClipId, Project, Shown, Text, Transition};
use slipstream_win::{BgraTexture, Device};

use crate::loader::Loader;
use crate::{EditorError, open_device};

/// Files are opened this long before they are needed.
const AHEAD: Ticks = Ticks::from_millis(1_500);
/// And kept open this long afterwards, for stepping back.
const BEHIND: Ticks = Ticks::from_secs(3);

/// Pixels as red, green, blue and alpha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// A reader belongs to one clip, so clips from the same file do not make each
/// other jump back and forth.
type Key = (ClipId, PathBuf);

/// Draws any moment of a project.
pub struct Renderer {
    device: Device,
    compositor: Compositor,
    readers: Loader<Key, PictureReader>,
    /// Drawn once for each size of the canvas.
    texts: HashMap<ClipId, Written>,
}

struct Written {
    text: Text,
    size: (u32, u32),
    frame: VideoFrame,
}

fn key(clip: &Clip) -> Key {
    (clip.id, clip.media.path.clone())
}

impl Renderer {
    /// The calling thread needs a running `MediaRuntime`.
    pub fn new(width: u32, height: u32) -> Result<Self, EditorError> {
        let device = open_device()?;
        Ok(Self {
            compositor: Compositor::new(&device, width, height)?,
            readers: Loader::new(),
            texts: HashMap::new(),
            device,
        })
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), EditorError> {
        Ok(self.compositor.resize(width, height)?)
    }

    /// Draws the project as it is at `time`. Clips whose files cannot be read
    /// are left out, and [`Self::problem`] says why.
    pub fn draw(&mut self, project: &Project, time: Ticks) -> Result<&BgraTexture, EditorError> {
        self.manage(project, time);
        self.compositor.clear();
        for layer in project.layers.iter().filter(|l| !l.hidden) {
            for shown in layer.shown(time) {
                self.draw_clip(&shown)?;
            }
        }
        Ok(self.compositor.image())
    }

    fn draw_clip(&mut self, shown: &Shown<'_>) -> Result<(), EditorError> {
        let clip = shown.clip;
        if clip.picture().is_none() || shown.opacity <= 0.0 {
            return Ok(());
        }
        let sprite = |frame, key| Sprite {
            frame,
            look: shown.look,
            key,
            opacity: shown.opacity,
            window: shown.window,
        };
        if let Some(text) = &clip.text {
            let size = self.compositor.size();
            let written = self.texts.get(&clip.id);
            if written.is_none_or(|w| w.text != *text || w.size != size) {
                let frame = text_frame(text, size.0, size.1, &self.device)?;
                let text = text.clone();
                self.texts.insert(clip.id, Written { text, size, frame });
            }
            let frame = &self.texts[&clip.id].frame;
            self.compositor.draw(&sprite(frame, None))?;
            return Ok(());
        }
        let key = key(clip);
        let Some(reader) = self.readers.get(&key) else {
            return Ok(());
        };
        match reader.frame_at(shown.source) {
            Ok(Some(frame)) => self.compositor.draw(&sprite(frame, clip.key))?,
            Ok(None) => {}
            Err(e) => self.readers.fail(&key, e.to_string()),
        }
        Ok(())
    }

    fn manage(&mut self, project: &Project, time: Ticks) {
        let is_near = |c: &Clip| c.start - AHEAD <= time && time < c.end() + BEHIND;
        self.texts
            .retain(|id, _| project.clip(*id).is_some_and(is_near));
        let has_file = |c: &&Clip| c.picture().is_some() && c.text.is_none();
        let shown = || project.clips().filter(has_file);
        // The one before may still be needed, for a transition.
        let ends = |c: &Clip| c.end() + Transition::LONGEST;
        for clip in shown().filter(|c| c.start - AHEAD <= time && time < ends(c)) {
            let new = key(clip);
            // At a cut, the reader is already in the right place.
            let previous = shown().find(|c| {
                let gap = clip.source_time(clip.start) - c.source_time(c.end());
                c.end() == clip.start
                    && clip.enter.is_none()
                    && c.media.path == clip.media.path
                    && gap.0.abs() < Ticks::PER_SECOND
                    && (c.end()..clip.end()).contains(&time)
            });
            if let Some(previous) = previous {
                self.readers.rename(&key(previous), new.clone());
            }
            let (path, device) = (clip.media.path.clone(), self.device.clone());
            self.readers
                .prepare(&new, move || PictureReader::open(&path, &device));
        }
        self.readers
            .retain(|k| shown().any(|c| is_near(c) && key(c) == *k));
    }

    /// Copies out what was last drawn.
    pub fn read(&self) -> Result<Image, EditorError> {
        let (width, height) = self.compositor.size();
        Ok(Image {
            width,
            height,
            pixels: self.compositor.read()?,
        })
    }

    pub fn problem(&self) -> Option<&str> {
        self.readers.problem()
    }
}
