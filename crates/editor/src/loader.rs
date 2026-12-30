//! Opens files in the background, so that playback does not pause for it.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use slipstream_media::MediaError;
use slipstream_win::MediaRuntime;

enum Slot<T> {
    Opening(Receiver<Result<T, MediaError>>),
    Open(T),
    Failed(String),
}

/// Keeps readers by key, opening them when first wanted.
pub(crate) struct Loader<K, T>(HashMap<K, Slot<T>>);

impl<K: Eq + Hash + Clone, T: Send + 'static> Loader<K, T> {
    pub fn new() -> Self {
        Self(HashMap::new())
    }

    /// Starts opening, unless that has happened already.
    pub fn prepare(
        &mut self,
        key: &K,
        open: impl FnOnce() -> Result<T, MediaError> + Send + 'static,
    ) {
        if self.0.contains_key(key) {
            return;
        }
        let (sender, receiver) = channel();
        let spawned = std::thread::Builder::new()
            .name("open media".into())
            .spawn(move || {
                let _runtime = MediaRuntime::new();
                let _ = sender.send(open());
            });
        let slot = match spawned {
            Ok(_) => Slot::Opening(receiver),
            Err(e) => Slot::Failed(e.to_string()),
        };
        self.0.insert(key.clone(), slot);
    }

    /// The reader, waiting for it if it is still being opened. `None` if it
    /// could not be.
    pub fn get(&mut self, key: &K) -> Option<&mut T> {
        let slot = self.0.get_mut(key)?;
        if let Slot::Opening(receiver) = slot {
            *slot = settled(receiver.recv().ok());
        }
        match slot {
            Slot::Open(reader) => Some(reader),
            _ => None,
        }
    }

    /// Like [`Self::get`], but does not wait.
    pub fn get_ready(&mut self, key: &K) -> Option<&mut T> {
        let slot = self.0.get_mut(key)?;
        if let Slot::Opening(receiver) = slot {
            match receiver.try_recv() {
                Ok(result) => *slot = settled(Some(result)),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => *slot = settled(None),
            }
        }
        match slot {
            Slot::Open(reader) => Some(reader),
            _ => None,
        }
    }

    pub fn fail(&mut self, key: &K, reason: String) {
        self.0.insert(key.clone(), Slot::Failed(reason));
    }

    pub fn problem(&self) -> Option<&str> {
        self.0.values().find_map(|s| match s {
            Slot::Failed(reason) => Some(reason.as_str()),
            _ => None,
        })
    }

    /// Closes everything that is no longer needed.
    pub fn retain(&mut self, mut is_needed: impl FnMut(&K) -> bool) {
        self.0.retain(|key, _| is_needed(key));
    }

    /// Gives a reader to another key, as when a clip continues where the last
    /// one was cut.
    pub fn rename(&mut self, from: &K, to: K) {
        if !self.0.contains_key(&to)
            && let Some(slot) = self.0.remove(from)
        {
            self.0.insert(to, slot);
        }
    }
}

fn settled<T>(result: Option<Result<T, MediaError>>) -> Slot<T> {
    match result {
        Some(Ok(reader)) => Slot::Open(reader),
        Some(Err(e)) => Slot::Failed(e.to_string()),
        None => Slot::Failed("a thread stopped unexpectedly".into()),
    }
}
