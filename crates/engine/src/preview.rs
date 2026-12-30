//! Small pictures of what is being recorded, for showing it live. Made only
//! while somebody asks for them, and never at the cost of the recording.

use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use slipstream_core::Ticks;
use slipstream_win::{Device, Nv12Texture, Shrinker, now};

const HEIGHT: u32 = 360;
const MOST_WIDTH: u32 = 960;
/// Pictures stop this long after somebody last asked for one.
const PATIENCE: Ticks = Ticks::from_millis(1_500);

pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Red, green, blue and opaque alpha.
    pub pixels: Vec<u8>,
}

/// Passes pictures from the video thread to whoever shows them.
pub struct PreviewFeed {
    wanted_until: AtomicI64,
    interval: AtomicI64,
    newest: Mutex<Option<Arc<Picture>>>,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl PreviewFeed {
    /// `changed` is called on the video thread, and must return quickly.
    pub fn new(changed: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            wanted_until: AtomicI64::new(i64::MIN),
            interval: AtomicI64::new(0),
            newest: Mutex::default(),
            changed: Box::new(changed),
        }
    }

    /// The newest picture. Asking keeps them coming for a moment, at most
    /// `per_second`.
    pub fn picture(&self, per_second: u32) -> Option<Arc<Picture>> {
        let time = now();
        let interval = Ticks::from_units(1, per_second.max(1)).0;
        self.interval.store(interval, Relaxed);
        let was_wanted = self.wanted_until.swap((time + PATIENCE).0, Relaxed) >= time.0;
        let mut newest = self.newest();
        if !was_wanted {
            // From long ago.
            *newest = None;
        }
        newest.clone()
    }

    fn is_wanted(&self) -> bool {
        self.wanted_until.load(Relaxed) >= now().0
    }

    fn newest(&self) -> MutexGuard<'_, Option<Arc<Picture>>> {
        self.newest.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, picture: Option<Picture>) {
        let is_some = picture.is_some();
        let old = std::mem::replace(&mut *self.newest(), picture.map(Arc::new));
        if is_some || old.is_some() {
            (self.changed)();
        }
    }
}

/// Makes the pictures, on the video thread.
pub(crate) struct Previewer {
    feed: Arc<PreviewFeed>,
    device: Device,
    size: (u32, u32),
    /// Only there while pictures are wanted.
    shrinker: Option<Shrinker>,
    /// Which image was used last, and when.
    last: Option<(Ticks, Ticks)>,
    has_failed: bool,
}

impl Previewer {
    pub fn new(device: &Device, feed: Arc<PreviewFeed>, (width, height): (u32, u32)) -> Self {
        let wide = (HEIGHT * width / height.max(1)).clamp(2, MOST_WIDTH);
        // Very wide ones are less tall instead.
        let high = (wide * height / width.max(1)).clamp(2, HEIGHT);
        Self {
            feed,
            device: device.clone(),
            size: (wide & !1, high & !1),
            shrinker: None,
            last: None,
            has_failed: false,
        }
    }

    /// Whether a picture will be ready in a moment.
    pub fn is_busy(&self) -> bool {
        self.shrinker.as_ref().is_some_and(Shrinker::is_busy)
    }

    /// `image` is the newest that was recorded, from `time`. It may be the
    /// same as before.
    pub fn update(&mut self, image: &Nv12Texture, time: Ticks) {
        if self.has_failed {
            return;
        }
        if !self.feed.is_wanted() {
            self.shrinker = None;
            self.last = None;
            return;
        }
        if self.try_update(image, time).is_err() {
            // A preview is not worth disturbing the recording for.
            self.has_failed = true;
            self.shrinker = None;
        }
    }

    fn try_update(&mut self, image: &Nv12Texture, time: Ticks) -> slipstream_win::Result<()> {
        let shrinker = match &mut self.shrinker {
            Some(shrinker) => shrinker,
            None => {
                let new = Shrinker::new(&self.device, self.size.0, self.size.1)?;
                self.shrinker.insert(new)
            }
        };
        if let Some(pixels) = shrinker.read()? {
            let (width, height) = self.size;
            self.feed.set(Some(Picture {
                width,
                height,
                pixels,
            }));
        }
        let interval = Ticks(self.feed.interval.load(Relaxed));
        let is_due = self
            .last
            .is_none_or(|(image, at)| image != time && now() - at >= interval);
        if is_due && !shrinker.is_busy() {
            shrinker.start(image)?;
            self.last = Some((time, now()));
        }
        Ok(())
    }
}

impl Drop for Previewer {
    /// What was recorded before is not live any more.
    fn drop(&mut self) {
        self.feed.set(None);
    }
}
