use std::path::PathBuf;

use slipstream_core::Ticks;
use slipstream_media::{Compositor, Sprite, VideoReader};
use slipstream_project::{Clip, ClipId, Project};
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
    readers: Loader<Key, VideoReader>,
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
            let Some(clip) = layer.clips.iter().find(|c| c.contains(time)) else {
                continue;
            };
            if clip.media.picture.is_none() {
                continue;
            }
            let key = key(clip);
            let Some(reader) = self.readers.get(&key) else {
                continue;
            };
            // The end of the range belongs to what comes next.
            let source = clip.source_time(time).min(clip.to - Ticks(1));
            match reader.frame_at(source) {
                Ok(Some(frame)) => self.compositor.draw(&Sprite {
                    frame,
                    look: clip.look,
                    key: clip.key,
                    opacity: clip.fade(time),
                })?,
                Ok(None) => {}
                Err(e) => self.readers.fail(&key, e.to_string()),
            }
        }
        Ok(self.compositor.image())
    }

    fn manage(&mut self, project: &Project, time: Ticks) {
        let shown = || project.clips().filter(|c| c.media.picture.is_some());
        let is_near = |c: &Clip| c.start - AHEAD <= time && time < c.end() + BEHIND;
        for clip in shown().filter(|c| c.start - AHEAD <= time && time < c.end()) {
            let new = key(clip);
            // At a cut, the reader is already in the right place.
            let previous = shown().find(|c| {
                c.end() == clip.start
                    && c.media.path == clip.media.path
                    && (c.to - clip.from).0.abs() < Ticks::PER_SECOND
                    && time >= c.end()
            });
            if let Some(previous) = previous {
                self.readers.rename(&key(previous), new.clone());
            }
            let (path, device) = (clip.media.path.clone(), self.device.clone());
            self.readers
                .prepare(&new, move || VideoReader::open(&path, &device));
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
