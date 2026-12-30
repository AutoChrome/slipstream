use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use slipstream_core::config::AudioDevice;
use slipstream_core::{Packet, Ticks};
use slipstream_win::{MediaRuntime, is_key_down, now};

use crate::polish::{Cleaner, Gate};
use crate::wasapi::{MAX_PARTS, Part, Stream};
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

/// The processes to listen to, or `None` while they are being looked for. Asked
/// about once a second, and must return at once.
pub type Processes = Box<dyn FnMut() -> Option<Vec<u32>> + Send>;

pub enum Listen {
    /// Without a chosen device it follows the default one. A chosen one is never
    /// replaced by another, which might hear something private.
    Device(Option<AudioDevice>),
    /// Only these processes and those they have started.
    Only(Processes),
    /// Everything but the first of these. Windows can leave out only one.
    Except(Processes),
}

/// What is done to the sound before it is stored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Polish {
    pub removes_noise: bool,
    /// Silent unless this key is held, given by its Windows code.
    pub push_to_talk: Option<u16>,
}

/// Records one source on its own thread until dropped.
///
/// The packets never have gaps: silence stands in while nothing plays or the
/// device is missing.
pub struct AudioRecorder {
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioRecorder {
    /// `sink` is called on the audio thread, and must return quickly.
    pub fn start(
        source: AudioSource,
        listen: Listen,
        polish: Polish,
        kbps: u32,
        mut sink: impl FnMut(AudioEvent) + Send + 'static,
    ) -> Result<Self, AudioError> {
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        let name = match source {
            AudioSource::System => "system audio",
            AudioSource::Microphone => "microphone",
            AudioSource::VoiceChat => "voice chat",
        };
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                if let Err(e) = record(source, listen, polish, kbps, &stop, &mut sink) {
                    let reason = AudioError::Encoder(e).to_string();
                    sink(AudioEvent::Problem(Some(reason)));
                }
            })?;
        Ok(Self {
            stopping,
            thread: Some(thread),
        })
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

/// One of the things being heard, with its own clock.
struct Voice {
    part: Part,
    stream: Stream,
    timeline: Timeline,
    /// Not mixed yet, because others are behind.
    waiting: Vec<i16>,
    last_heard: Ticks,
}

impl Listen {
    fn device(&self) -> Option<&AudioDevice> {
        match self {
            Self::Device(device) => device.as_ref(),
            _ => None,
        }
    }

    fn parts(&mut self) -> Option<Vec<Part>> {
        Some(match self {
            Self::Device(_) => vec![Part::Device],
            Self::Only(find) => {
                let mut found = find()?;
                found.truncate(MAX_PARTS);
                found.into_iter().map(Part::Process).collect()
            }
            // Without one to leave out, this program itself will do. The way of
            // listening then stays the same when a call begins.
            Self::Except(find) => {
                let first = find()?.first().copied();
                vec![Part::AllExcept(first.unwrap_or_else(std::process::id))]
            }
        })
    }
}

/// Only fails if there is no encoder. Trouble with devices is reported, and
/// tried again.
fn record(
    source: AudioSource,
    mut listen: Listen,
    polish: Polish,
    kbps: u32,
    stop: &AtomicBool,
    sink: &mut impl FnMut(AudioEvent),
) -> slipstream_win::Result<()> {
    // Declared first, so it is dropped after everything that needs it.
    let _runtime = MediaRuntime::new()?;
    let start = now();
    // Where the mixed sound ends. Whatever joins begins here.
    let mut mixed = Timeline::new(start);
    let mut encoder = AacEncoder::new(start, kbps)?;
    let mut sound = vec![];
    let mut voices: Vec<Voice> = vec![];
    let mut problem = None;
    let mut next_check = start;
    let mut cleaner = polish.removes_noise.then(Cleaner::new);
    let mut gate = polish.push_to_talk.map(|key| (key, Gate::new(start)));

    while !stop.load(Ordering::Acquire) {
        if now() >= next_check {
            next_check = now() + DEVICE_CHECK;
            if let Some(parts) = listen.parts() {
                let wanted = listen.device();
                // The old ones go first, in case a device allows only one.
                voices.retain(|v| {
                    let is_outdated = wanted.is_none() && v.stream.is_outdated(source);
                    parts.contains(&v.part) && !is_outdated
                });
                let mut found = None;
                for part in parts {
                    if voices.iter().any(|v| v.part == part) {
                        continue;
                    }
                    match Stream::open(source, part, wanted) {
                        Ok(stream) => voices.push(Voice {
                            part,
                            stream,
                            timeline: Timeline::new(mixed.end()),
                            waiting: vec![],
                            last_heard: now(),
                        }),
                        Err(e) if part == Part::Device => found = Some(source.explain(wanted, &e)),
                        Err(e) => found = Some(source.explain_app(&e)),
                    }
                }
                if found != problem {
                    sink(AudioEvent::Problem(found.clone()));
                    problem = found;
                }
            }
        }

        if voices.is_empty() {
            std::thread::sleep(Duration::from_millis(WAIT_MS.into()));
        } else {
            Stream::wait(voices.iter().map(|v| &v.stream), WAIT_MS);
        }
        voices.retain_mut(|voice| {
            let is_open = voice.listen().is_ok();
            if !is_open {
                // Usually unplugged. Look for another device straight away.
                next_check = now();
            }
            is_open
        });
        if voices.is_empty() {
            mixed.fill_until(now() - MARGIN, &mut sound);
        } else {
            mix(&mut voices, &mut mixed, &mut sound);
        }

        if let Some(cleaner) = &mut cleaner {
            cleaner.run(&mut sound);
        }
        if let Some((key, gate)) = &mut gate {
            let time = now();
            gate.note(time, is_key_down(*key));
            gate.run(time, &mut sound);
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

impl Voice {
    /// Takes what has arrived, and fills in silence if nothing does.
    fn listen(&mut self) -> slipstream_win::Result<()> {
        let Self {
            stream,
            timeline,
            waiting,
            last_heard,
            ..
        } = self;
        stream.read(|time, samples| {
            timeline.push(time, samples, waiting);
            *last_heard = now();
        })?;
        let time = now();
        if time - *last_heard > QUIET {
            timeline.fill_until(time - MARGIN, waiting);
        }
        Ok(())
    }
}

/// Adds up the sound that has arrived from all of them.
fn mix(voices: &mut [Voice], mixed: &mut Timeline, sound: &mut Vec<i16>) {
    let ready = voices.iter().map(|v| v.waiting.len()).min().unwrap_or(0);
    let start = sound.len();
    for voice in voices {
        let part = voice.waiting.drain(..ready);
        if sound.len() == start {
            sound.extend(part);
        } else {
            for (sum, sample) in sound[start..].iter_mut().zip(part) {
                *sum = sum.saturating_add(sample);
            }
        }
    }
    mixed.advance(ready);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SAMPLE_RATE;
    use crate::devices::{default_device, devices, id_of};
    use std::sync::mpsc::channel;

    /// What happens within a second and a half. Nothing is kept.
    fn listen(source: AudioSource, device: AudioDevice) -> (usize, Vec<Option<String>>) {
        let (sender, events) = channel();
        let recorder = AudioRecorder::start(
            source,
            Listen::Device(Some(device)),
            Polish::default(),
            96,
            move |event| {
                let _ = sender.send(event);
            },
        );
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

    /// Plays a tone in a process of its own. It is too high and far too quiet
    /// for anyone to hear.
    struct Player(std::process::Child, std::path::PathBuf);

    impl Player {
        fn start(frequency: f64) -> Self {
            const SECONDS: u32 = 20;
            let bytes = SAMPLE_RATE * SECONDS * 2;
            let mut wav = vec![];
            wav.extend(b"RIFF");
            wav.extend((bytes + 36).to_le_bytes());
            wav.extend(b"WAVEfmt ");
            wav.extend(16u32.to_le_bytes());
            wav.extend([1, 0, 1, 0]);
            wav.extend(SAMPLE_RATE.to_le_bytes());
            wav.extend((SAMPLE_RATE * 2).to_le_bytes());
            wav.extend([2, 0, 16, 0]);
            wav.extend(b"data");
            wav.extend(bytes.to_le_bytes());
            for n in 0..SAMPLE_RATE * SECONDS {
                let turn = f64::from(n) * frequency / f64::from(SAMPLE_RATE);
                let sample = (turn * std::f64::consts::TAU).sin() * 24.0;
                wav.extend((sample.round() as i16).to_le_bytes());
            }
            let name = format!("slipstream-{}-{frequency}.wav", std::process::id());
            let path = std::env::temp_dir().join(name);
            std::fs::write(&path, wav).unwrap();
            let play = format!(
                "(New-Object Media.SoundPlayer '{}').PlaySync()",
                path.display()
            );
            let child = std::process::Command::new("powershell")
                .args(["-NoProfile", "-Command", &play])
                .spawn()
                .unwrap();
            Self(child, path)
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            let _ = std::fs::remove_file(&self.1);
        }
    }

    /// How loud one frequency is, in units of a sample. Measured over short
    /// stretches, as no two clocks agree exactly.
    fn loudness(sound: &[i16], frequency: f64) -> f64 {
        const FRAMES: usize = 960;
        let stretches = sound.as_chunks::<{ FRAMES * 2 }>().0.iter();
        let count = stretches.len() as f64;
        let of_one = |stretch: &[i16; FRAMES * 2]| {
            let (mut x, mut y) = (0.0, 0.0);
            for (n, sample) in stretch.iter().step_by(2).enumerate() {
                let turn = n as f64 * frequency / f64::from(SAMPLE_RATE) * std::f64::consts::TAU;
                x += f64::from(*sample) * turn.cos();
                y += f64::from(*sample) * turn.sin();
            }
            2.0 * f64::hypot(x, y) / FRAMES as f64
        };
        stretches.map(of_one).sum::<f64>() / count
    }

    /// The mixed sound of a second, before it is encoded.
    fn hear(parts: &[Part]) -> Vec<i16> {
        let start = now();
        let mut mixed = Timeline::new(start);
        let mut voices: Vec<_> = parts
            .iter()
            .map(|part| Voice {
                part: *part,
                stream: Stream::open(AudioSource::System, *part, None).unwrap(),
                timeline: Timeline::new(start),
                waiting: vec![],
                last_heard: start,
            })
            .collect();
        let mut sound = vec![];
        while now() - start < Ticks::from_millis(1_500) {
            Stream::wait(voices.iter().map(|v| &v.stream), WAIT_MS);
            for voice in &mut voices {
                voice.listen().unwrap();
            }
            mix(&mut voices, &mut mixed, &mut sound);
        }
        let late = now() - mixed.end();
        assert!(late < Ticks::from_millis(400), "{late:?}");
        assert_eq!(
            mixed.end(),
            start + Ticks::from_units(sound.len() as i64 / 2, SAMPLE_RATE)
        );
        // The beginning is silent until the first sound arrives.
        sound.split_off(SAMPLE_RATE as usize)
    }

    #[test]
    #[ignore = "plays tones that nobody can hear"]
    fn apps_can_be_heard_alone_together_or_not_at_all() {
        const A: f64 = 19_000.0;
        const B: f64 = 20_000.0;
        let _runtime = MediaRuntime::new().unwrap();
        let (a, b) = (Player::start(A), Player::start(B));
        std::thread::sleep(Duration::from_secs(4));
        let (a, b) = (a.0.id(), b.0.id());
        for (parts, has_a, has_b) in [
            (vec![Part::Process(a)], true, false),
            (vec![Part::Process(b)], false, true),
            (vec![Part::Process(a), Part::Process(b)], true, true),
            (vec![Part::AllExcept(a)], false, true),
            // Both were started by this one.
            (vec![Part::AllExcept(std::process::id())], false, false),
        ] {
            let sound = hear(&parts);
            let (is_a, is_b) = (loudness(&sound, A), loudness(&sound, B));
            // Whatever else the computer plays is heard too, but not as a tone.
            let others = loudness(&sound, (A + B) / 2.0);
            println!("{parts:?}: {is_a:.1}, {is_b:.1}, others {others:.1}");
            let limit = 1.0 + others * 2.0;
            assert_eq!((is_a > 8.0, is_b > 8.0), (has_a, has_b), "{parts:?}");
            assert!(
                (has_a || is_a < limit) && (has_b || is_b < limit),
                "{parts:?}"
            );
        }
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
