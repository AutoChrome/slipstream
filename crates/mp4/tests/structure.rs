//! Checks the file structure by reading it back.

use std::io::{self, Cursor, Write};

use mp4_atom::{Atom, Buf, Decode, FourCC, Header, Moov, StszSamples, Trak};
use slipstream_core::Ticks;
use slipstream_mp4::{
    AudioTrack, Clip, Cuttable, Mp4Error, Recording, Sample, VideoConfig, VideoTrack,
    append_app_name, append_bookmarks, read_facts, read_index, track_facts, write_clip,
};

const H264_HEADER: &[u8] = &[
    0, 0, 0, 1, 0x67, 100, 0, 40, 0xac, 0, 0, 0, 1, 0x68, 0xee, 0x3c,
];

fn video<D: Clone>(start: Ticks, frames: i64, data: impl Fn(i64) -> D) -> VideoTrack<D> {
    let at = |n| start + Ticks::from_units(n, 60);
    VideoTrack {
        config: VideoConfig::h264(H264_HEADER).unwrap(),
        width: 1920,
        height: 1080,
        samples: (0..frames)
            .map(|n| Sample {
                pts: at(n),
                duration: at(n + 1) - at(n),
                keyframe: n % 60 == 0,
                data: data(n),
            })
            .collect(),
    }
}

fn audio<D>(name: &str, first: Ticks, frames: i64, data: impl Fn(i64) -> D) -> AudioTrack<D> {
    let at = |n| first + Ticks::from_units(n * 1024, 48_000);
    AudioTrack {
        name: name.into(),
        sample_rate: 48_000,
        channels: 2,
        config: vec![0x11, 0x90],
        samples: (0..frames)
            .map(|n| Sample {
                pts: at(n),
                duration: at(n + 1) - at(n),
                keyframe: true,
                data: data(n),
            })
            .collect(),
    }
}

/// Returns the index, and the position and size of the media data.
fn parse(file: &[u8]) -> (Moov, usize, u64) {
    let mut buf = file;
    let ftyp = Header::decode(&mut buf).unwrap();
    assert_eq!(ftyp.kind, FourCC::new(b"ftyp"));
    buf.advance(ftyp.size.unwrap());
    let moov = Moov::decode(&mut buf).unwrap();
    let mdat = Header::decode(&mut buf).unwrap();
    assert_eq!(mdat.kind, FourCC::new(b"mdat"));
    (moov, file.len() - buf.len(), mdat.size.unwrap() as u64)
}

/// Resolves every sample's position the way a player does.
fn sample_ranges(trak: &Trak) -> Vec<(u64, u32)> {
    let stbl = &trak.mdia.minf.stbl;
    let offsets: Vec<u64> = match (&stbl.stco, &stbl.co64) {
        (Some(s), None) => s.entries.iter().map(|&o| o.into()).collect(),
        (None, Some(c)) => c.entries.clone(),
        _ => panic!("exactly one offset table is needed"),
    };
    let StszSamples::Different { sizes } = &stbl.stsz.samples else {
        panic!()
    };
    let mut sizes = sizes.iter();
    let mut out = vec![];
    for (i, mut at) in offsets.into_iter().enumerate() {
        let run = stbl
            .stsc
            .entries
            .iter()
            .rev()
            .find(|e| e.first_chunk as usize <= i + 1)
            .unwrap();
        for _ in 0..run.samples_per_chunk {
            let size = *sizes.next().unwrap();
            out.push((at, size));
            at += u64::from(size);
        }
    }
    assert!(sizes.next().is_none());
    out
}

#[test]
fn a_part_keeps_its_frames_sound_and_marks() {
    let ms = Ticks::from_millis;
    let body = |tag: u8| move |n: i64| vec![tag, n as u8, (n >> 8) as u8, tag];
    let clip = Clip {
        start: Ticks::ZERO,
        end: ms(10_000),
        video: video(Ticks::ZERO, 600, body(1)),
        audio: vec![
            audio("System audio", ms(-30), 471, body(2)),
            audio("Microphone", ms(4_500), 200, body(3)),
        ],
    };
    let mut file = vec![];
    write_clip(&mut file, clip).unwrap();
    append_app_name(&mut file, "Game").unwrap();
    append_bookmarks(&mut file, &[ms(1_000), ms(4_000), ms(9_000)]).unwrap();

    let mut file = Cursor::new(file);
    let source = Cuttable::read(&mut file).unwrap().unwrap();
    assert_eq!(source.length(), ms(10_000));
    assert_eq!(source.starts().nth(3), Some(ms(3_000)));
    let mut part = vec![];
    // From the keyframe before.
    source
        .write(&mut file, &mut part, ms(3_700), ms(6_250))
        .unwrap();

    let facts = read_facts(&mut Cursor::new(&part)).unwrap();
    assert_eq!(facts.length, Some(ms(3_250)));
    assert_eq!(facts.app.as_deref(), Some("Game"));
    assert_eq!(facts.bookmarks, [ms(1_000)]);
    let (moov, _, _) = parse(&part);
    let first = |n: usize| {
        let (at, size) = sample_ranges(&moov.trak[n])[0];
        part[at as usize..][..size as usize].to_vec()
    };
    assert_eq!(sample_ranges(&moov.trak[0]).len(), 195);
    assert_eq!(first(0), body(1)(180));
    // The frame that covers 3 s began at 2.991 s, and needs the one before.
    let frame = 3_030 * 48 / 1024;
    assert_eq!(first(1), body(2)(frame - 1));
    assert_eq!(first(2), body(3)(0));
    // Both tracks are where they were.
    let shifts = track_facts(&mut Cursor::new(&part)).unwrap();
    let near = |a: Ticks, b: Ticks| (a - b).0.abs() < 1_000;
    let heard = Ticks::from_units((frame - 1) * 1024, 48_000) - ms(3_030);
    assert!(near(shifts[1].shift, Ticks::ZERO - heard), "{shifts:?}");
    assert!(near(shifts[2].shift, ms(-1_500)), "{shifts:?}");
    assert_eq!(shifts[2].name, "Microphone");
}

#[test]
fn every_sample_is_found_where_the_index_says() {
    let start = Ticks(123_456_789_012);
    let body = |tag: u8| move |n: i64| vec![tag ^ n as u8; 10 + (n as usize * 7) % 50];
    let clip = Clip {
        start,
        end: start + Ticks::from_millis(2_510),
        video: video(start, 150, body(1)),
        audio: vec![
            audio("System Audio", start - Ticks::from_millis(30), 118, body(2)),
            audio("Microphone", start + Ticks::from_millis(500), 90, body(3)),
        ],
    };
    let mut file = vec![];
    write_clip(&mut file, clip).unwrap();

    let (moov, _, _) = parse(&file);
    assert_eq!(moov.trak.len(), 3);
    for (trak, tag, count) in [
        (&moov.trak[0], 1, 150),
        (&moov.trak[1], 2, 118),
        (&moov.trak[2], 3, 90),
    ] {
        let ranges = sample_ranges(trak);
        assert_eq!(ranges.len(), count);
        for (n, (at, size)) in ranges.into_iter().enumerate() {
            assert_eq!(
                file[at as usize..][..size as usize],
                body(tag)(n as i64),
                "track {tag} sample {n}"
            );
        }
    }

    let names: Vec<_> = moov
        .trak
        .iter()
        .map(|t| t.mdia.hdlr.name.as_str())
        .collect();
    assert_eq!(names, ["Screen", "System Audio", "Microphone"]);
    assert_eq!(
        moov.trak[0].mdia.minf.stbl.stss.as_ref().unwrap().entries,
        [1, 61, 121]
    );
    assert_eq!(moov.mvhd.duration, Some(225_900)); // 2.51 s

    let edits = |i: usize| {
        &moov.trak[i]
            .edts
            .as_ref()
            .unwrap()
            .elst
            .as_ref()
            .unwrap()
            .entries
    };
    // Early audio is skipped: 30 ms is 1440 samples.
    assert_eq!(edits(1)[0].media_time, Some(1440));
    // Late audio is preceded by a 500 ms gap.
    assert_eq!(
        (edits(2)[0].media_time, edits(2)[0].segment_duration),
        (None, 45_000)
    );
    assert_eq!(edits(2)[1].media_time, Some(0));
}

/// Stores the first megabyte or so and counts the rest.
#[derive(Default)]
struct Head {
    head: Vec<u8>,
    len: u64,
}

impl Write for Head {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let room = (4usize << 20).saturating_sub(self.head.len());
        self.head.extend(&data[..data.len().min(room)]);
        self.len += data.len() as u64;
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn thirty_minute_clip_over_4_gb() {
    static BYTES: [u8; 45_000] = [7; 45_000];
    let start = Ticks::from_secs(100_000);
    let aac = 1800 * 48_000 / 1024 + 2;
    let clip = Clip {
        start,
        end: start + Ticks::from_secs(1800),
        video: video(start, 1800 * 60, |_| &BYTES[..]),
        audio: vec![
            audio("System Audio", start, aac, |_| &BYTES[..400]),
            audio("Microphone", start, aac, |_| &BYTES[..400]),
        ],
    };
    let mut out = Head::default();
    write_clip(&mut out, clip).unwrap();

    let mut buf = &out.head[..];
    let ftyp = Header::decode(&mut buf).unwrap();
    buf.advance(ftyp.size.unwrap());
    let moov = Moov::decode(&mut buf).unwrap();
    assert_eq!(moov.mvhd.duration, Some(1800 * 90_000));
    assert!(out.len > u64::from(u32::MAX));
    let ends: Vec<u64> = moov
        .trak
        .iter()
        .map(|t| {
            sample_ranges(t)
                .last()
                .map(|&(at, n)| at + u64::from(n))
                .unwrap()
        })
        .collect();
    assert_eq!(ends.into_iter().max(), Some(out.len));
    // No drift: each audio frame is exactly 1024 samples for the whole clip.
    for t in &moov.trak[1..] {
        assert_eq!(t.mdia.minf.stbl.stts.entries.len(), 1);
        assert_eq!(t.mdia.minf.stbl.stts.entries[0].sample_delta, 1024);
    }
}

#[test]
fn invalid_clips_are_errors() {
    let start = Ticks::from_secs(5);
    let clip = |edit: fn(&mut Clip<Vec<u8>>)| {
        let mut c = Clip {
            start,
            end: start + Ticks::from_secs(1),
            video: video(start, 60, |_| vec![1]),
            audio: vec![],
        };
        edit(&mut c);
        write_clip(&mut Vec::new(), c)
    };
    assert!(clip(|_| ()).is_ok());
    assert!(matches!(
        clip(|c| c.video.samples.clear()),
        Err(Mp4Error::NoVideo)
    ));
    assert!(matches!(
        clip(|c| c.video.samples[0].keyframe = false),
        Err(Mp4Error::BadStart)
    ));
    assert!(matches!(
        clip(|c| c.video.samples.swap(3, 4)),
        Err(Mp4Error::OutOfOrder)
    ));
    assert!(matches!(
        clip(|c| c.end = c.start),
        Err(Mp4Error::OutOfOrder)
    ));
}

#[test]
fn a_full_disk_is_reported() {
    struct Full;
    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::StorageFull.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let start = Ticks::ZERO;
    let c = Clip {
        start,
        end: Ticks::from_secs(1),
        video: video(start, 60, |_| vec![1]),
        audio: vec![],
    };
    assert!(
        matches!(write_clip(&mut Full, c), Err(Mp4Error::Io(e)) if e.kind() == io::ErrorKind::StorageFull)
    );
    let _ = Moov::KIND;
}

/// Writes one-second fragments with uneven sound, as a recording does.
fn recording(start: Ticks) -> (Vec<u8>, u64, Vec<u8>) {
    let body = |tag: u8| move |n: i64| vec![tag ^ n as u8; 10 + (n as usize * 7) % 50];
    let video = video(start, 150, body(1));
    let sound = audio("System audio", start - Ticks::from_millis(30), 118, body(2));
    let empty = |name: &str| AudioTrack {
        samples: vec![],
        ..audio(name, start, 0, |_| 0)
    };
    let clip = Clip {
        start,
        end: start,
        video: VideoTrack {
            samples: vec![],
            config: video.config.clone(),
            width: video.width,
            height: video.height,
        },
        // The microphone never delivers anything.
        audio: vec![empty("System audio"), empty("Microphone")],
    };
    let mut recording = Recording::new(Cursor::new(vec![]), clip).unwrap();
    let mut interrupted = vec![];
    for second in 0..3 {
        let part = |s: &Sample<Vec<u8>>| (s.pts - start).0.max(0) / Ticks::PER_SECOND == second;
        let of = |all: &[Sample<Vec<u8>>]| all.iter().filter(|s| part(s)).cloned().collect();
        recording
            .write(of(&video.samples), vec![of(&sound.samples), vec![]])
            .unwrap();
        if second == 1 {
            interrupted = vec![0; recording.bytes() as usize];
        }
    }
    let bytes = recording.bytes();
    let file = recording
        .finish(start + Ticks::from_millis(2_510))
        .unwrap()
        .into_inner();
    let length = interrupted.len();
    interrupted.copy_from_slice(&file[..length]);
    (file, bytes, interrupted)
}

#[test]
fn a_finished_recording_is_an_ordinary_file() {
    let start = Ticks(123_456_789_012);
    let (file, media_end, _) = recording(start);
    let moov = Moov::decode(&mut &file[media_end as usize..]).unwrap();
    assert!(moov.mvex.is_none());
    assert_eq!(moov.trak.len(), 2, "the empty track is left out");
    let body = |tag: u8, n: usize| vec![tag ^ n as u8; 10 + (n * 7) % 50];
    // Two sound packets begin before the picture, and are left out.
    for (trak, tag, first, count) in [(&moov.trak[0], 1, 0, 150), (&moov.trak[1], 2, 2, 116)] {
        let ranges = sample_ranges(trak);
        assert_eq!(ranges.len(), count);
        for (n, (at, size)) in ranges.into_iter().enumerate() {
            assert_eq!(file[at as usize..][..size as usize], body(tag, n + first));
        }
    }
    // The header must cover everything up to the new index.
    let mut buf = file.as_slice();
    let ftyp = Header::decode(&mut buf).unwrap();
    let at = 8 + ftyp.size.unwrap();
    assert_eq!(&file[at + 4..at + 8], b"mdat");
    let size = u64::from_be_bytes(file[at + 8..at + 16].try_into().unwrap());
    assert_eq!(at as u64 + size, media_end);

    let index = read_index(&mut Cursor::new(&file)).unwrap().unwrap();
    assert_eq!(index.samples.len(), 150);
    assert_eq!(index.samples[0].pts, Ticks::ZERO);
    let sample = index.samples[75];
    assert_eq!(
        file[sample.offset as usize..][..sample.size as usize],
        body(1, 75)
    );
}

#[test]
fn the_index_of_a_clip_can_be_read_back() {
    let start = Ticks::from_secs(9);
    let clip = Clip {
        start,
        end: start + Ticks::from_millis(2_500),
        video: video(start, 150, |n| vec![n as u8; 5 + n as usize]),
        audio: vec![audio("Microphone", start, 90, |n| vec![n as u8; 9])],
    };
    let times: Vec<_> = clip
        .video
        .samples
        .iter()
        .map(|s| (s.pts - start, s.keyframe))
        .collect();
    let mut file = vec![];
    write_clip(&mut file, clip).unwrap();
    let index = read_index(&mut Cursor::new(&file)).unwrap().unwrap();
    for (n, (s, (pts, keyframe))) in index.samples.iter().zip(times).enumerate() {
        assert!((s.pts - pts).0.abs() < 100 && s.keyframe == keyframe);
        assert_eq!(
            file[s.offset as usize..][..s.size as usize],
            vec![n as u8; 5 + n]
        );
    }
    // Damaged files are errors or refusals, never crashes.
    for cut in [0, 7, 20, 200, file.len() - 1] {
        let _ = read_index(&mut Cursor::new(&file[..cut]));
    }
    for n in (0..2_000).step_by(3) {
        let mut damaged = file.clone();
        damaged[n] ^= 0x55;
        let _ = read_index(&mut Cursor::new(&damaged));
    }
}
