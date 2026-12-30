use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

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
/// device is missing. If the default device changes, recording follows it.
pub struct AudioRecorder {
    source: AudioSource,
    kbps: u32,
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioRecorder {
    /// `sink` is called on the audio thread, and must return quickly.
    pub fn start(
        source: AudioSource,
        kbps: u32,
        mut sink: impl FnMut(AudioEvent) + Send + 'static,
    ) -> Result<Self, AudioError> {
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        let name = match source {
            AudioSource::System => "system audio",
            AudioSource::Microphone => "microphone",
        };
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                if let Err(e) = record(source, kbps, &stop, &mut sink) {
                    let reason = AudioError::Encoder(e).to_string();
                    sink(AudioEvent::Problem(Some(reason)));
                }
            })?;
        Ok(Self {
            source,
            kbps,
            stopping,
            thread: Some(thread),
        })
    }

    pub fn source(&self) -> AudioSource {
        self.source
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
            if stream.as_ref().is_none_or(|s| s.is_outdated(source)) {
                // The old one goes first, in case the device allows only one.
                stream = None;
                let found = match Stream::open(source) {
                    Ok(s) => {
                        stream = Some(s);
                        None
                    }
                    Err(e) => Some(source.explain(&e)),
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
