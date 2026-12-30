//! Checks the encoder's delay, which sync depends on, by decoding with FFmpeg:
//! `cargo test -p slipstream-audio --test aac -- --ignored`

use std::io::Write;
use std::process::{Command, Stdio};

use slipstream_audio::{AacEncoder, SAMPLE_RATE};
use slipstream_core::Ticks;
use slipstream_win::MediaRuntime;

/// Wraps a raw packet so that FFmpeg can read it without a container.
fn adts(data: &[u8]) -> Vec<u8> {
    let n = data.len() + 7;
    let mut out = vec![
        0xFF,
        0xF1,
        0x4C, // AAC-LC at 48 kHz.
        0x80 | (n >> 11) as u8,
        (n >> 3) as u8,
        ((n as u8) << 5) | 0x1F,
        0xFC,
    ];
    out.extend_from_slice(data);
    out
}

#[test]
#[ignore = "needs ffmpeg"]
fn packet_times_allow_for_the_encoder_delay() {
    let _runtime = MediaRuntime::new().unwrap();
    // A second of silence with a short burst that starts at a known frame.
    const BURST: usize = 24_000;
    let mut sound = vec![0i16; SAMPLE_RATE as usize * 2];
    for n in 0..480 {
        let v = (f64::from(n) * 0.13).sin() * 20_000.0;
        sound[(BURST + n as usize) * 2] = v as i16;
        sound[(BURST + n as usize) * 2 + 1] = v as i16;
    }
    for kbps in [96, 160, 192] {
        let start = Ticks::from_secs(50);
        let mut encoder = AacEncoder::new(start, kbps).unwrap();
        let (mut stream, mut first, mut end) = (vec![], None, None);
        let mut packets = 0;
        // In uneven pieces, as sound cards deliver it.
        for piece in sound.chunks(2 * 441) {
            encoder
                .push(piece, |pts, duration, data| {
                    first.get_or_insert(pts);
                    assert!(end.is_none_or(|e| e == pts), "packets must join up");
                    end = Some(pts + duration);
                    packets += 1;
                    stream.extend(adts(&data));
                })
                .unwrap();
        }

        let mut ffmpeg = Command::new("ffmpeg")
            .args(["-v", "error", "-f", "aac", "-i", "-", "-f", "s16le", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = ffmpeg.stdin.take().unwrap();
        let writer = std::thread::spawn(move || input.write_all(&stream).unwrap());
        let decoded = ffmpeg.wait_with_output().unwrap().stdout;
        writer.join().unwrap();
        let left: Vec<f64> = decoded
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f64::from(i16::from_le_bytes([c[0], c[1]])))
            .collect();

        // If FFmpeg trimmed the start, it would hide a delay.
        assert_eq!(left.len(), packets * 1024);

        // The shift at which the decoded burst matches the original best.
        let original: Vec<f64> = (0..480)
            .map(|n| f64::from(sound[(BURST + n) * 2]))
            .collect();
        let score =
            |at: usize| -> f64 { original.iter().zip(&left[at..]).map(|(a, b)| a * b).sum() };
        let found = (0..left.len() - 480)
            .max_by(|a, b| score(*a).total_cmp(&score(*b)))
            .unwrap();
        let heard = first.unwrap() + Ticks::from_units(found as i64, SAMPLE_RATE);
        let expected = start + Ticks::from_units(BURST as i64, SAMPLE_RATE);
        let error = (heard - expected).to_units(SAMPLE_RATE);
        assert_eq!(error, 0, "{kbps} kbit/s is out by this many frames");
    }
}
