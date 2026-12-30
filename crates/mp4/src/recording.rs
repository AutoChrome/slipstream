use std::io::{Seek, SeekFrom, Write};

use mp4_atom::{
    FourCC, Ftyp, Mfhd, Moof, Mvex, Tfdt, Tfhd, Traf, Trex, Trun, TrunEntry, TrunSamples,
};
use slipstream_core::Ticks;

use crate::writer::{Chunk, VIDEO_TIMESCALE, build_moov, encode, layout};
use crate::{AudioTrack, Clip, Mp4Error, Sample, VideoTrack};

const KEYFRAME: u32 = 0x0200_0000;
/// Depends on others, and is not a place to start playing from.
const DELTA_FRAME: u32 = 0x0101_0000;
/// Room for the header that later turns all fragments into one block of media.
const PLACEHOLDER: [u8; 16] = *b"\0\0\0\x10free\0\0\0\0\0\0\0\0";

/// Writes footage as it arrives, a few seconds at a time.
///
/// Until [`Self::finish`], the file is a fragmented MP4: each part describes
/// itself, so everything written so far can be played. `finish` appends one
/// index for the whole file, which every player and editor understands, and
/// hides the fragments' own. Nothing is written twice.
pub struct Recording<W> {
    out: W,
    placeholder: u64,
    position: u64,
    sequence: u32,
    /// Everything but the media itself, whose size is kept in its place.
    clip: Clip<usize>,
    /// For each track, the position and length of its part of each fragment.
    runs: Vec<Vec<(u64, Chunk)>>,
}

impl<W: Write + Seek> Recording<W> {
    /// The tracks must have no samples yet. `clip.start` is time zero.
    pub fn new(mut out: W, clip: Clip<usize>) -> Result<Self, Mp4Error> {
        let ftyp = encode(&Ftyp {
            major_brand: FourCC::new(b"isom"),
            minor_version: 0x200,
            compatible_brands: [b"isom", b"iso2", b"iso5", b"iso6", b"mp41"]
                .map(FourCC::new)
                .to_vec(),
        })?;
        let moov = encode(&opening_index(&clip)?)?;
        out.write_all(&ftyp)?;
        out.write_all(&PLACEHOLDER)?;
        out.write_all(&moov)?;
        let placeholder = ftyp.len() as u64;
        Ok(Self {
            out,
            placeholder,
            position: placeholder + (PLACEHOLDER.len() + moov.len()) as u64,
            sequence: 0,
            runs: (0..=clip.audio.len()).map(|_| vec![]).collect(),
            clip,
        })
    }

    /// Bytes written so far.
    pub fn bytes(&self) -> u64 {
        self.position
    }

    /// Adds samples that follow the previous ones on each track. Audio is given
    /// in the order the tracks were. Sound from before the start is left out.
    pub fn write<D: AsRef<[u8]>>(
        &mut self,
        video: Vec<Sample<D>>,
        audio: Vec<Vec<Sample<D>>>,
    ) -> Result<(), Mp4Error> {
        let start = self.clip.start;
        let mut tracks: Vec<_> = std::iter::once(video).chain(audio).collect();
        for track in &mut tracks {
            track.retain(|s| s.pts >= start);
        }
        if tracks.iter().all(Vec::is_empty) {
            return Ok(());
        }
        self.sequence += 1;

        let rates: Vec<u32> = std::iter::once(VIDEO_TIMESCALE)
            .chain(self.clip.audio.iter().map(|t| t.sample_rate))
            .collect();
        // Offsets count from the start of the index, whose size does not depend
        // on their values.
        let index = |mut offset: usize| -> Result<Vec<u8>, Mp4Error> {
            let mut traf = vec![];
            for ((n, samples), rate) in (1u32..).zip(&tracks).zip(&rates) {
                if !samples.is_empty() {
                    traf.push(fragment(n, samples, *rate, start, offset)?);
                }
                offset += total(samples);
            }
            encode(&Moof {
                mfhd: Mfhd {
                    sequence_number: self.sequence,
                },
                traf,
            })
        };
        let media: usize = tracks.iter().map(|t| total(t)).sum();
        let header = index(0)?.len() + 8;
        let mut block = index(header)?;
        block.reserve(media + 8);
        let size = u32::try_from(media + 8).map_err(|_| Mp4Error::TooLarge)?;
        block.extend(size.to_be_bytes());
        block.extend(b"mdat");
        for (samples, runs) in tracks.iter().zip(&mut self.runs) {
            if samples.is_empty() {
                continue;
            }
            runs.push((
                self.position + block.len() as u64,
                Chunk {
                    slot: 0,
                    samples: samples.len() as u32,
                    bytes: total(samples) as u64,
                },
            ));
            for sample in samples {
                block.extend_from_slice(sample.data.as_ref());
            }
        }
        // In one go, so an interruption is unlikely to leave half a fragment.
        self.out.write_all(&block)?;
        self.position += block.len() as u64;

        let mut tracks = tracks.into_iter().map(|t| {
            t.into_iter().map(|s| Sample {
                pts: s.pts,
                duration: s.duration,
                keyframe: s.keyframe,
                data: s.data.as_ref().len(),
            })
        });
        self.clip
            .video
            .samples
            .extend(tracks.next().into_iter().flatten());
        for (track, new) in self.clip.audio.iter_mut().zip(tracks) {
            track.samples.extend(new);
        }
        Ok(())
    }

    /// Completes the file. If this fails, for example because the disk is full,
    /// what was written before can still be played.
    pub fn finish(mut self, end: Ticks) -> Result<W, Mp4Error> {
        let first = self.clip.video.samples.first().ok_or(Mp4Error::NoVideo)?;
        if !first.keyframe {
            return Err(Mp4Error::BadStart);
        }
        // The first image is shown from the start.
        self.clip.start = first.pts;
        let last = &self.clip.video.samples[self.clip.video.samples.len() - 1];
        self.clip.end = end.max(last.pts + Ticks::from_millis(1));

        let clip = &mut self.clip;
        let mut layouts = vec![layout(
            &clip.video.samples,
            |n| *n,
            clip.start,
            clip.end,
            VIDEO_TIMESCALE,
        )?];
        let mut has_samples = clip.audio.iter().map(|t| !t.samples.is_empty());
        let mut kept: Vec<bool> = vec![true];
        kept.extend(&mut has_samples);
        clip.audio.retain(|t| !t.samples.is_empty());
        for track in &clip.audio {
            let last = &track.samples[track.samples.len() - 1];
            layouts.push(layout(
                &track.samples,
                |n| *n,
                clip.start,
                last.pts + last.duration,
                track.sample_rate,
            )?);
        }
        let mut offsets = vec![];
        let runs = std::mem::take(&mut self.runs).into_iter().zip(kept);
        for (layout, (runs, _)) in layouts.iter_mut().zip(runs.filter(|(_, kept)| *kept)) {
            let (at, chunks) = runs.into_iter().unzip();
            offsets.push(at);
            layout.chunks = chunks;
        }
        let wide = self.position > u64::from(u32::MAX);
        let moov = encode(&build_moov(&self.clip, &layouts, &offsets, wide)?)?;
        self.out.write_all(&moov)?;
        self.out.flush()?;

        // Only now, with the new index in place, are the fragments hidden.
        let mut header = [0u8; 16];
        header[..4].copy_from_slice(&1u32.to_be_bytes()); // A 64-bit size follows.
        header[4..8].copy_from_slice(b"mdat");
        header[8..].copy_from_slice(&(self.position - self.placeholder).to_be_bytes());
        self.out.seek(SeekFrom::Start(self.placeholder))?;
        self.out.write_all(&header)?;
        self.out.seek(SeekFrom::End(0))?;
        self.out.flush()?;
        Ok(self.out)
    }
}

fn total<D: AsRef<[u8]>>(samples: &[Sample<D>]) -> usize {
    samples.iter().map(|s| s.data.as_ref().len()).sum()
}

/// Describes tracks whose samples are all in fragments that follow.
fn opening_index(clip: &Clip<usize>) -> Result<mp4_atom::Moov, Mp4Error> {
    let empty =
        |samples: &[Sample<usize>], rate| layout(samples, |n| *n, clip.start, clip.start, rate);
    // `build_moov` needs a first sample to place each audio track in time.
    let marker = || {
        vec![Sample {
            pts: clip.start,
            duration: Ticks::ZERO,
            keyframe: true,
            data: 0,
        }]
    };
    let described = Clip {
        start: clip.start,
        end: clip.start,
        video: VideoTrack {
            config: clip.video.config.clone(),
            width: clip.video.width,
            height: clip.video.height,
            samples: vec![],
        },
        audio: clip
            .audio
            .iter()
            .map(|t| AudioTrack {
                name: t.name.clone(),
                sample_rate: t.sample_rate,
                channels: t.channels,
                config: t.config.clone(),
                samples: marker(),
            })
            .collect(),
    };
    let mut layouts = vec![empty(&[], VIDEO_TIMESCALE)?];
    for track in &clip.audio {
        layouts.push(empty(&[], track.sample_rate)?);
    }
    let offsets = vec![vec![]; layouts.len()];
    let mut moov = build_moov(&described, &layouts, &offsets, false)?;
    for trak in &mut moov.trak {
        trak.edts = None;
    }
    moov.mvex = Some(Mvex {
        mehd: None,
        trex: (1..=moov.trak.len() as u32)
            .map(|track_id| Trex {
                track_id,
                default_sample_description_index: 1,
                ..Default::default()
            })
            .collect(),
    });
    Ok(moov)
}

fn fragment<D: AsRef<[u8]>>(
    track_id: u32,
    samples: &[Sample<D>],
    rate: u32,
    start: Ticks,
    offset: usize,
) -> Result<Traf, Mp4Error> {
    let units = |t: Ticks| t.to_units(rate);
    let small = |n: i64| u32::try_from(n).map_err(|_| Mp4Error::OutOfOrder);
    let mut entries = Vec::with_capacity(samples.len());
    for (n, sample) in samples.iter().enumerate() {
        let next = match samples.get(n + 1) {
            Some(next) => next.pts,
            None => sample.pts + sample.duration,
        };
        entries.push(TrunEntry {
            duration: Some(small(units(next) - units(sample.pts))?),
            size: Some(small(sample.data.as_ref().len() as i64)?),
            flags: Some(if sample.keyframe {
                KEYFRAME
            } else {
                DELTA_FRAME
            }),
            cts: None,
        });
    }
    let first = units(samples[0].pts) - units(start);
    Ok(Traf {
        tfhd: Tfhd {
            track_id,
            default_base_is_moof: true,
            ..Default::default()
        },
        tfdt: Some(Tfdt {
            // Samples from before `start` were left out, so it is not negative.
            base_media_decode_time: first.max(0) as u64,
        }),
        trun: vec![Trun {
            data_offset: Some(i32::try_from(offset).map_err(|_| Mp4Error::TooLarge)?),
            samples: TrunSamples::Explicit(entries),
        }],
        ..Default::default()
    })
}
