use std::io::{Read, Seek, SeekFrom};

use mp4_atom::{Codec, Decode, FourCC, Moov, StszSamples, Trak};
use slipstream_core::Ticks;

use crate::{Mp4Error, VideoConfig};

/// Far more than an index for a day of video needs.
const MAX_INDEX: u64 = 1 << 28;

/// Where to find each frame of a file's video, so that it can be copied into a
/// new file without encoding it again.
#[derive(Debug, Clone)]
pub struct Index {
    pub config: VideoConfig,
    pub width: u16,
    pub height: u16,
    pub samples: Vec<IndexedSample>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedSample {
    pub offset: u64,
    pub size: u32,
    pub pts: Ticks,
    pub duration: Ticks,
    pub keyframe: bool,
}

/// Where the data of a frame is in a file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place {
    pub offset: u64,
    pub size: u32,
}

/// Reads the index of an MP4. Gives `None` for files that are valid but cannot
/// simply be copied, such as those from other programs with reordered frames.
pub fn read_index(file: &mut (impl Read + Seek)) -> Result<Option<Index>, Mp4Error> {
    let moov = read_moov(file)?;
    Ok(moov.and_then(|(moov, length)| index_of(&moov, length)))
}

/// What Windows does not say about a track of an MP4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackFacts {
    pub is_video: bool,
    pub name: String,
    /// The edit list moves the track earlier by this much. Windows ignores it,
    /// but sound and picture only match once it is applied.
    pub shift: Ticks,
}

/// Lists the video and sound tracks of an MP4, in order.
pub fn track_facts(file: &mut (impl Read + Seek)) -> Result<Vec<TrackFacts>, Mp4Error> {
    let Some((moov, _)) = read_moov(file)? else {
        return Ok(vec![]);
    };
    let is = |t: &Trak, kind| t.mdia.hdlr.handler == FourCC::new(kind);
    Ok(moov
        .trak
        .iter()
        .filter(|t| is(t, b"vide") || is(t, b"soun"))
        .map(|t| TrackFacts {
            is_video: is(t, b"vide"),
            name: t.mdia.hdlr.name.clone(),
            shift: shift(t, moov.mvhd.timescale),
        })
        .collect())
}

pub(crate) fn shift(trak: &Trak, movie_rate: u32) -> Ticks {
    let list = trak.edts.as_ref().and_then(|e| e.elst.as_ref());
    let time = |n: u64, rate: u32| match (i64::try_from(n), rate) {
        (Err(_), _) | (_, 0) => Ticks::ZERO,
        (Ok(n), rate) => Ticks::from_units(n, rate),
    };
    let mut gap = Ticks::ZERO;
    for entry in list.map_or(&[][..], |l| &l.entries) {
        match entry.media_time {
            None => gap = gap + time(entry.segment_duration, movie_rate),
            Some(start) => return time(start, trak.mdia.mdhd.timescale) - gap,
        }
    }
    Ticks::ZERO - gap
}

/// Finds and reads the index. Also gives the length of the file.
pub(crate) fn read_moov(file: &mut (impl Read + Seek)) -> Result<Option<(Moov, u64)>, Mp4Error> {
    let length = file.seek(SeekFrom::End(0))?;
    let mut at = 0;
    while at + 8 <= length {
        file.seek(SeekFrom::Start(at))?;
        let mut header = [0u8; 16];
        file.read_exact(&mut header[..8])?;
        let size = match u32::from_be_bytes([header[0], header[1], header[2], header[3]]) {
            0 => length - at,
            1 => {
                file.read_exact(&mut header[8..])?;
                u64::from_be_bytes(header[8..].try_into().map_err(|_| Mp4Error::BadHeader)?)
            }
            n => n.into(),
        };
        if size < 8 || size > length - at {
            return Err(Mp4Error::BadHeader);
        }
        if &header[4..8] == b"moov" {
            if size > MAX_INDEX {
                return Err(Mp4Error::TooLarge);
            }
            let mut body = vec![0; size as usize];
            file.seek(SeekFrom::Start(at))?;
            file.read_exact(&mut body)?;
            let moov = Moov::decode(&mut body.as_slice())?;
            return Ok(Some((moov, length)));
        }
        at += size;
    }
    Ok(None)
}

pub(crate) fn index_of(moov: &Moov, file_length: u64) -> Option<Index> {
    let mut videos = moov
        .trak
        .iter()
        .filter(|t| t.mdia.hdlr.handler == FourCC::new(b"vide"));
    let trak = videos.next()?;
    let edited = |t: &Trak| {
        let list = t.edts.as_ref().and_then(|e| e.elst.as_ref());
        list.is_some_and(|l| l.entries.iter().any(|e| e.media_time != Some(0)))
    };
    let stbl = &trak.mdia.minf.stbl;
    // Phones film sideways, and only say so here.
    let m = &trak.tkhd.matrix;
    let is_turned = (m.a, m.b, m.c, m.d) != (1 << 16, 0, 0, 1 << 16);
    if videos.next().is_some()
        || is_turned
        || edited(trak)
        || stbl.ctts.is_some()
        || moov.mvex.is_some()
    {
        return None;
    }
    let (config, visual) = match stbl.stsd.codecs.as_slice() {
        [Codec::Avc1(c)] => (VideoConfig::H264(c.avcc.clone()), &c.visual),
        [Codec::Hvc1(c)] => (VideoConfig::Hevc(c.hvcc.clone()), &c.visual),
        _ => return None,
    };
    let samples = samples_of(trak, file_length)?;
    samples
        .first()
        .is_some_and(|s| s.keyframe)
        .then_some(Index {
            config,
            width: visual.width,
            height: visual.height,
            samples,
        })
}

/// Where to find each frame of any track. `None` if the index makes no sense.
pub(crate) fn samples_of(trak: &Trak, file_length: u64) -> Option<Vec<IndexedSample>> {
    let stbl = &trak.mdia.minf.stbl;
    let offsets: Vec<u64> = match (&stbl.stco, &stbl.co64) {
        (Some(s), _) => s.entries.iter().map(|o| (*o).into()).collect(),
        (None, Some(c)) => c.entries.clone(),
        _ => return None,
    };
    let StszSamples::Different { sizes } = &stbl.stsz.samples else {
        return None;
    };
    let keyframes = stbl.stss.as_ref().map(|s| s.entries.as_slice());
    let rate = trak.mdia.mdhd.timescale;
    if rate == 0 {
        return None;
    }
    let mut deltas = stbl
        .stts
        .entries
        .iter()
        .flat_map(|e| std::iter::repeat_n(e.sample_delta, e.sample_count as usize));
    let mut sizes = sizes.iter();
    let mut samples = Vec::with_capacity(sizes.len());
    let mut time = 0i64;
    for (chunk, mut offset) in (1u32..).zip(offsets) {
        let runs = &stbl.stsc.entries;
        let run = runs.partition_point(|e| e.first_chunk <= chunk);
        for _ in 0..runs.get(run.checked_sub(1)?)?.samples_per_chunk {
            let size = *sizes.next()?;
            if offset.checked_add(size.into())? > file_length {
                return None;
            }
            let next = time + i64::from(deltas.next()?);
            let pts = Ticks::from_units(time, rate);
            let number = samples.len() as u32 + 1;
            samples.push(IndexedSample {
                offset,
                size,
                pts,
                duration: Ticks::from_units(next, rate) - pts,
                keyframe: keyframes.is_none_or(|k| k.binary_search(&number).is_ok()),
            });
            offset += u64::from(size);
            time = next;
        }
    }
    sizes.next().is_none().then_some(samples)
}
