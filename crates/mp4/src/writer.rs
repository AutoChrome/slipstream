use std::io::Write;

use mp4_atom::esds::{DecoderConfig, DecoderSpecific, EsDescriptor, SLConfig};
use mp4_atom::{
    Atom, Audio, Avc1, Co64, Codec, Colr, Dinf, Dref, DrefEntry, Edts, Elst, ElstEntry, Encode,
    Esds, FourCC, Ftyp, Hdlr, Hvc1, Mdhd, Mdia, Minf, Moov, Mp4a, Mvhd, Smhd, Stbl, Stco, Stsc,
    StscEntry, Stsd, Stss, Stsz, StszSamples, Stts, SttsEntry, Tkhd, Trak, Url, Visual, Vmhd,
};
use slipstream_core::Ticks;

use crate::{Mp4Error, VideoConfig};

/// Divisible by every common frame rate. Also used for the movie header, so
/// edit list durations are precise.
pub(crate) const VIDEO_TIMESCALE: u32 = 90_000;
/// Media is interleaved in chunks of about this long, which keeps players from
/// seeking between tracks.
const CHUNK: Ticks = Ticks::from_secs(1);

/// One encoded frame. `data` is dropped as soon as it has been written, so RAM
/// is released during a long save.
#[derive(Debug, Clone)]
pub struct Sample<D> {
    pub pts: Ticks,
    pub duration: Ticks,
    pub keyframe: bool,
    pub data: D,
}

#[derive(Debug)]
pub struct VideoTrack<D> {
    pub config: VideoConfig,
    pub width: u16,
    pub height: u16,
    /// Length-prefixed NAL units in presentation order (no B-frames).
    pub samples: Vec<Sample<D>>,
}

#[derive(Debug)]
pub struct AudioTrack<D> {
    /// Shown by editors and players, for example "System Audio".
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// The AAC `AudioSpecificConfig`.
    pub config: Vec<u8>,
    /// May begin before the clip does; the excess is hidden by an edit list.
    pub samples: Vec<Sample<D>>,
}

#[derive(Debug)]
pub struct Clip<D> {
    /// Must equal the time of the first video sample.
    pub start: Ticks,
    pub end: Ticks,
    pub video: VideoTrack<D>,
    /// Tracks without samples are left out of the file.
    pub audio: Vec<AudioTrack<D>>,
}

/// Timing and chunk layout of one track, before file offsets are known.
pub(crate) struct Layout {
    pub timescale: u32,
    /// Media duration, in `timescale` units.
    duration: u64,
    stts: Vec<SttsEntry>,
    sizes: Vec<u32>,
    pub chunks: Vec<Chunk>,
}

pub(crate) struct Chunk {
    pub slot: i64,
    pub samples: u32,
    pub bytes: u64,
}

pub(crate) fn layout<D>(
    samples: &[Sample<D>],
    size: impl Fn(&D) -> usize,
    origin: Ticks,
    end: Ticks,
    timescale: u32,
) -> Result<Layout, Mp4Error> {
    let mut stts: Vec<SttsEntry> = Vec::new();
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut sizes = Vec::with_capacity(samples.len());
    for (i, s) in samples.iter().enumerate() {
        // Each time is converted from the shared clock, never by summing
        // durations, so rounding cannot build up into drift between tracks.
        let next = samples.get(i + 1).map_or(end, |n| n.pts);
        let delta = next.to_units(timescale) - s.pts.to_units(timescale);
        if delta <= 0 {
            return Err(Mp4Error::OutOfOrder);
        }
        let delta = u32::try_from(delta).map_err(|_| Mp4Error::TooLarge)?;
        match stts.last_mut() {
            Some(e) if e.sample_delta == delta => e.sample_count += 1,
            _ => stts.push(SttsEntry {
                sample_count: 1,
                sample_delta: delta,
            }),
        }

        let size = u32::try_from(size(&s.data)).map_err(|_| Mp4Error::TooLarge)?;
        sizes.push(size);
        let slot = (s.pts - origin).0.div_euclid(CHUNK.0);
        match chunks.last_mut() {
            Some(c) if c.slot == slot => {
                c.samples += 1;
                c.bytes += u64::from(size);
            }
            _ => chunks.push(Chunk {
                slot,
                samples: 1,
                bytes: u64::from(size),
            }),
        }
    }
    let duration = stts
        .iter()
        .map(|e| u64::from(e.sample_count) * u64::from(e.sample_delta))
        .sum();
    Ok(Layout {
        timescale,
        duration,
        stts,
        sizes,
        chunks,
    })
}

impl Layout {
    fn stbl(&self, codec: Codec, keyframes: Option<Vec<u32>>, offsets: &[u64], wide: bool) -> Stbl {
        let mut stsc: Vec<StscEntry> = Vec::new();
        for (i, c) in self.chunks.iter().enumerate() {
            if stsc.last().is_none_or(|e| e.samples_per_chunk != c.samples) {
                stsc.push(StscEntry {
                    first_chunk: i as u32 + 1,
                    samples_per_chunk: c.samples,
                    sample_description_index: 1,
                });
            }
        }
        Stbl {
            stsd: Stsd {
                codecs: vec![codec],
            },
            stts: Stts {
                entries: self.stts.clone(),
            },
            stss: keyframes.map(|entries| Stss { entries }),
            stsc: Stsc { entries: stsc },
            stsz: Stsz {
                samples: StszSamples::Different {
                    sizes: self.sizes.clone(),
                },
            },
            // `wide` is chosen so that offsets always fit in 32 bits otherwise.
            stco: (!wide).then(|| Stco {
                entries: offsets.iter().map(|&o| o as u32).collect(),
            }),
            co64: wide.then(|| Co64 {
                entries: offsets.to_vec(),
            }),
            ..Default::default()
        }
    }
}

/// Writes a complete, immediately playable MP4.
///
/// `out` only ever receives forward sequential writes, in blocks of a whole
/// chunk where possible.
pub fn write_clip<D: AsRef<[u8]>, W: Write>(out: &mut W, clip: Clip<D>) -> Result<(), Mp4Error> {
    let size = |data: &D| data.as_ref().len();
    write_clip_from(out, clip, size, |data, block| {
        block.extend_from_slice(data.as_ref());
        Ok(())
    })
}

/// The same, for data that is not in memory. `read` adds the data to a block,
/// and must give as much as `size` said.
pub(crate) fn write_clip_from<D, W: Write>(
    out: &mut W,
    mut clip: Clip<D>,
    size: impl Fn(&D) -> usize,
    mut read: impl FnMut(D, &mut Vec<u8>) -> std::io::Result<()>,
) -> Result<(), Mp4Error> {
    clip.audio.retain(|t| !t.samples.is_empty());
    let first = clip.video.samples.first().ok_or(Mp4Error::NoVideo)?;
    if !first.keyframe || first.pts != clip.start {
        return Err(Mp4Error::BadStart);
    }

    let mut layouts = vec![layout(
        &clip.video.samples,
        &size,
        clip.start,
        clip.end,
        VIDEO_TIMESCALE,
    )?];
    for track in &clip.audio {
        let last = track.samples.last().expect("empty tracks were removed");
        layouts.push(layout(
            &track.samples,
            &size,
            clip.start,
            last.pts + last.duration,
            track.sample_rate,
        )?);
    }

    let media_bytes: u64 = layouts
        .iter()
        .flat_map(|l| &l.chunks)
        .map(|c| c.bytes)
        .sum();
    let ftyp = encode(&Ftyp {
        major_brand: FourCC::new(b"isom"),
        minor_version: 0x200,
        compatible_brands: [b"isom", b"iso2", b"mp41"].map(FourCC::new).to_vec(),
    })?;

    // The index sits before the media, so its size shifts every offset. Its
    // size does not depend on the offset values, only on their width.
    let build = |base: u64, wide: bool| {
        encode(&build_moov(
            &clip,
            &layouts,
            &offsets(&layouts, base),
            wide,
        )?)
    };
    let narrow_len = build(0, false)?.len() as u64;
    let wide = ftyp.len() as u64 + narrow_len + 16 + media_bytes > u64::from(u32::MAX);
    let moov_len = if wide {
        build(0, true)?.len() as u64
    } else {
        narrow_len
    };
    let mdat_header = mdat_header(media_bytes);
    let base = ftyp.len() as u64 + moov_len + mdat_header.len() as u64;
    let moov = build(base, wide)?;
    debug_assert_eq!(moov.len() as u64, moov_len);

    out.write_all(&ftyp)?;
    out.write_all(&moov)?;
    out.write_all(&mdat_header)?;

    let mut sources: Vec<_> = std::iter::once(clip.video.samples)
        .chain(clip.audio.into_iter().map(|t| t.samples))
        .map(Vec::into_iter)
        .collect();
    let mut block = Vec::new();
    for (track, chunk) in file_order(&layouts) {
        block.clear();
        for sample in sources[track]
            .by_ref()
            .take(layouts[track].chunks[chunk].samples as usize)
        {
            read(sample.data, &mut block)?;
        }
        out.write_all(&block)?;
    }
    out.flush()?;
    Ok(())
}

pub(crate) fn encode<A: Atom>(atom: &A) -> Result<Vec<u8>, Mp4Error> {
    let mut buf = Vec::new();
    atom.encode(&mut buf)?;
    Ok(buf)
}

fn mdat_header(media_bytes: u64) -> Vec<u8> {
    let mut h = Vec::with_capacity(16);
    if let Ok(size) = u32::try_from(media_bytes + 8) {
        h.extend(size.to_be_bytes());
        h.extend(b"mdat");
    } else {
        h.extend(1u32.to_be_bytes()); // Means a 64-bit size follows.
        h.extend(b"mdat");
        h.extend((media_bytes + 16).to_be_bytes());
    }
    h
}

/// `(track, chunk)` pairs by time slot, then track.
fn file_order(layouts: &[Layout]) -> Vec<(usize, usize)> {
    let mut order: Vec<_> = layouts
        .iter()
        .enumerate()
        .flat_map(|(t, l)| {
            l.chunks
                .iter()
                .enumerate()
                .map(move |(c, chunk)| (chunk.slot, t, c))
        })
        .collect();
    order.sort_unstable();
    order.into_iter().map(|(_, t, c)| (t, c)).collect()
}

fn offsets(layouts: &[Layout], base: u64) -> Vec<Vec<u64>> {
    let mut result: Vec<Vec<u64>> = layouts
        .iter()
        .map(|l| Vec::with_capacity(l.chunks.len()))
        .collect();
    let mut at = base;
    for (track, chunk) in file_order(layouts) {
        // Chunks of one track stay in order, so pushing keeps the index right.
        result[track].push(at);
        at += layouts[track].chunks[chunk].bytes;
    }
    result
}

pub(crate) fn build_moov<D>(
    clip: &Clip<D>,
    layouts: &[Layout],
    offsets: &[Vec<u64>],
    wide: bool,
) -> Result<Moov, Mp4Error> {
    let to_movie = |t: Ticks| t.to_units(VIDEO_TIMESCALE).max(0) as u64;
    let clip_duration = to_movie(clip.end - clip.start);

    let keyframes = (1u32..)
        .zip(&clip.video.samples)
        .filter(|(_, s)| s.keyframe)
        .map(|(n, _)| n)
        .collect();
    let mut trak = vec![Trak {
        tkhd: Tkhd {
            width: clip.video.width.into(),
            height: clip.video.height.into(),
            ..tkhd(1, clip_duration)
        },
        mdia: Mdia {
            mdhd: mdhd(&layouts[0]),
            hdlr: hdlr(b"vide", "Screen"),
            minf: Minf {
                vmhd: Some(Vmhd::default()),
                dinf: dinf(),
                stbl: layouts[0].stbl(video_codec(&clip.video), Some(keyframes), &offsets[0], wide),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    }];

    for ((track, layout), (offsets, id)) in clip
        .audio
        .iter()
        .zip(&layouts[1..])
        .zip(offsets[1..].iter().zip(2..))
    {
        let first = track.samples[0].pts;
        let last = &track.samples[track.samples.len() - 1];
        let visible_from = first.max(clip.start);
        let visible_to = (last.pts + last.duration).min(clip.end).max(visible_from);

        let mut entries = Vec::new();
        if first > clip.start {
            // Audio began after the clip did, so start with a silent gap.
            entries.push(ElstEntry {
                segment_duration: to_movie(first - clip.start),
                media_time: None,
                media_rate: 1.into(),
            });
        }
        entries.push(ElstEntry {
            segment_duration: to_movie(visible_to - visible_from),
            // Subtract after converting, to stay on the same grid as `stts`.
            media_time: Some(
                (visible_from.to_units(track.sample_rate) - first.to_units(track.sample_rate))
                    as u64,
            ),
            media_rate: 1.into(),
        });

        trak.push(Trak {
            tkhd: Tkhd {
                volume: 1.into(),
                ..tkhd(id, to_movie(visible_to - clip.start))
            },
            edts: Some(Edts {
                elst: Some(Elst { entries }),
            }),
            mdia: Mdia {
                mdhd: mdhd(layout),
                hdlr: hdlr(b"soun", &track.name),
                minf: Minf {
                    smhd: Some(Smhd::default()),
                    dinf: dinf(),
                    stbl: layout.stbl(audio_codec(track)?, None, offsets, wide),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        });
    }

    Ok(Moov {
        mvhd: Mvhd {
            timescale: VIDEO_TIMESCALE,
            duration: Some(clip_duration),
            rate: 1.into(),
            volume: 1.into(),
            next_track_id: trak.len() as u32 + 1,
            ..Default::default()
        },
        trak,
        ..Default::default()
    })
}

fn tkhd(track_id: u32, duration: u64) -> Tkhd {
    Tkhd {
        track_id,
        duration: Some(duration),
        enabled: true,
        in_movie: true,
        ..Default::default()
    }
}

fn mdhd(layout: &Layout) -> Mdhd {
    Mdhd {
        timescale: layout.timescale,
        duration: Some(layout.duration),
        language: "und".into(),
        ..Default::default()
    }
}

fn hdlr(kind: &[u8; 4], name: &str) -> Hdlr {
    Hdlr {
        handler: FourCC::new(kind),
        name: name.replace('\0', ""),
    }
}

/// States that the media is in this same file.
fn dinf() -> Dinf {
    Dinf {
        dref: Dref {
            entries: vec![DrefEntry::Url(Url::default())],
        },
    }
}

fn video_codec<D>(track: &VideoTrack<D>) -> Codec {
    let visual = Visual {
        data_reference_index: 1,
        width: track.width,
        height: track.height,
        ..Default::default()
    };
    // BT.709, limited range: the same values the encoder writes in the stream.
    let colr = vec![Colr::Nclx {
        colour_primaries: 1,
        transfer_characteristics: 1,
        matrix_coefficients: 1,
        full_range_flag: false,
    }];
    match &track.config {
        VideoConfig::H264(avcc) => Codec::Avc1(Avc1 {
            visual,
            avcc: avcc.clone(),
            colr,
            ..Default::default()
        }),
        VideoConfig::Hevc(hvcc) => Codec::Hvc1(Hvc1 {
            visual,
            hvcc: hvcc.clone(),
            colr,
            ..Default::default()
        }),
    }
}

fn audio_codec<D>(track: &AudioTrack<D>) -> Result<Codec, Mp4Error> {
    const AAC: u8 = 0x40;
    const AUDIO_STREAM: u8 = 5;
    let rate = u16::try_from(track.sample_rate).map_err(|_| Mp4Error::BadHeader)?;
    if track.config.len() < 2 {
        return Err(Mp4Error::BadHeader);
    }
    Ok(Codec::Mp4a(Mp4a {
        audio: Audio {
            data_reference_index: 1,
            channel_count: track.channels,
            sample_size: 16,
            sample_rate: rate.into(),
        },
        esds: Esds {
            es_desc: EsDescriptor {
                dec_config: DecoderConfig {
                    object_type_indication: AAC,
                    stream_type: AUDIO_STREAM,
                    dec_specific: Some(DecoderSpecific {
                        raw: track.config.clone(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                sl_config: SLConfig::default(),
                ..Default::default()
            },
        },
        btrt: None,
        taic: None,
    }))
}
