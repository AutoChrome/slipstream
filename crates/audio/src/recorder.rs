use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use slipstream_core::config::AudioDevice;
use slipstream_core::{Packet, Ticks};
use slipstream_win::{MediaRuntime, now};

use crate::wasapi::Stream;
use crate::{AacEncoder, AudioError, AudioSource, Timeline};

/// Longest sleep, so that silence is filled in and `stop` is noticed.
const WAIT_MS: u32 = 100;
/// If nothing arrives for this long, nothing is playing.
const QUIET: Ticks = Ticks::from_millis(200);
/// Silence stops this short of the present, as sound may still be on its way.
const MARGIN: Ticks = Ticks::from_millis(100);
/// How often to look for a new default device, or for a missing one to return.
const DEVICE_CHECK: Ticks = Ticks::from_secs(1);

#[derive(Debug)]
pub enum AudioEvent {
    Packet(Packet),
    /// Why there is only silence at present, or `None` once sound is back.
    Problem(Option<String>),
}

/// Records one source on its own thread until dropped.
///
/// The packets never have gaps: silence stands in while nothing plays or the
/// device is missing. Without a chosen device it follows the default one. A
/// chosen one is never replaced by another, which might hear something private.
pub struct AudioRecorder {
    source: AudioSource,
    device: Option<AudioDevice>,
    kbps: u32,
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioRecorder {
    /// `sink` is called on the audio thread, and must return quickly.
    pub fn start(
        source: AudioSource,
        device: Option<AudioDevice>,
        kbps: u32,
        mut sink: impl FnMut(AudioEvent) + Send + 'static,
    ) -> Result<Self, AudioError> {
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        let name = match source {
            AudioSource::System => "system audio",
            AudioSource::Microphone => "microphone",
        };
        let wanted = device.clone();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                if let Err(e) = record(source, wanted.as_ref(), kbps, &stop, &mut sink) {
                    let reason = AudioError::Encoder(e).to_string();
                    sink(AudioEvent::Problem(Some(reason)));
                }
            })?;
        Ok(Self {
            source,
            device,
            kbps,
            stopping,
            thread: Some(thread),
        })
    }

    pub fn source(&self) -> AudioSource {
        self.source
    }

    /// `None` if it follows the default.
    pub fn device(&self) -> Option<&AudioDevice> {
        self.device.as_ref()
    }

    pub fn kbps(&self) -> u32 {
        self.kbps
    }
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Only fails if there is no encoder. Trouble with devices is reported, and
/// tried again.
fn record(
    source: AudioSource,
    wanted: Option<&AudioDevice>,
    kbps: u32,
    stop: &AtomicBool,
    sink: &mut impl FnMut(AudioEvent),
) -> slipstream_win::Result<()> {
    // Declared first, so it is dropped after everything that needs it.
    let _runtime = MediaRuntime::new()?;
    let start = now();
    let mut timeline = Timeline::new(start);
    let mut encoder = AacEncoder::new(start, kbps)?;
    let mut sound = vec![];
    let mut stream: Option<Stream> = None;
    let mut problem = None;
    let mut next_check = start;
    let mut last_heard = start;

    while !stop.load(Ordering::Acquire) {
        if now() >= next_check {
            next_check = now() + DEVICE_CHECK;
            if stream
                .as_ref()
                .is_none_or(|s| wanted.is_none() && s.is_outdated(source))
            {
                // The old one goes first, in case the device allows only one.
                stream = None;
                let found = match Stream::open(source, wanted) {
                    Ok(s) => {
                        stream = Some(s);
                        None
                    }
                    Err(e) => Some(source.explain(wanted, &e)),
                };
                if found != problem {
                    sink(AudioEvent::Problem(found.clone()));
                    problem = found;
                }
            }
        }

        match &stream {
            Some(s) => {
                s.wait(WAIT_MS);
                let result = s.read(|time, samples| {
                    timeline.push(time, samples, &mut sound);
                    last_heard = now();
                });
                if result.is_err() {
                    // Usually unplugged. Look for another device straight away.
                    stream = None;
                    next_check = now();
                }
            }
            None => std::thread::sleep(Duration::from_millis(WAIT_MS.into())),
        }
        let time = now();
        if time - last_heard > QUIET {
            timeline.fill_until(time - MARGIN, &mut sound);
        }

        encoder.push(&sound, |pts, duration, data| {
            sink(AudioEvent::Packet(Packet {
                track: source.track(),
                pts,
                duration,
                keyframe: true,
                data,
            }));
        })?;
        sound.clear();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::{default_device, devices, id_of};
    use std::sync::mpsc::channel;

    /// What happens within a second and a half. Nothing is kept.
    fn listen(source: AudioSource, device: AudioDevice) -> (usize, Vec<Option<String>>) {
        let (sender, events) = channel();
        let recorder = AudioRecorder::start(source, Some(device), 96, move |event| {
            let _ = sender.send(event);
        });
        std::thread::sleep(Duration::from_millis(1_500));
        drop(recorder.unwrap());
        let (mut packets, mut problems) = (0, vec![]);
        for event in events {
            match event {
                AudioEvent::Packet(_) => packets += 1,
                AudioEvent::Problem(problem) => problems.push(problem),
            }
        }
        (packets, problems)
    }

    #[test]
    #[ignore = "listens to the default devices for a moment"]
    fn a_chosen_device_is_used_and_a_missing_one_is_silent() {
        let _runtime = MediaRuntime::new().unwrap();
        for source in [AudioSource::System, AudioSource::Microphone] {
            let Ok(default) = default_device(source) else {
                continue;
            };
            let id = id_of(&default).unwrap();
            let mut all = devices(source).unwrap();
            all.retain(|d| d.id == id);
            let (packets, problems) = listen(source, all.remove(0));
            assert!(packets > 40, "{packets}");
            assert!(problems.is_empty(), "{problems:?}");
        }
        let gone = AudioDevice {
            id: "gone".into(),
            name: "Old headset".into(),
        };
        let (packets, problems) = listen(AudioSource::Microphone, gone);
        assert!(packets > 40, "{packets}");
        let expected = "Old headset is not connected, so it is not recorded.";
        assert_eq!(problems, [Some(expected.to_owned())]);
    }
}
