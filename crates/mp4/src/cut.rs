//! Takes a part out of a file without encoding it again. That is quick, and
//! the picture and sound stay exactly as they were.

use std::io::{BufReader, Read, Seek, SeekFrom, Write};

use mp4_atom::{Codec, FourCC, Moov};
use slipstream_core::Ticks;

use crate::reader::{Place, index_of, read_moov, samples_of, shift};
use crate::writer::write_clip_from;
use crate::{
    AudioTrack, Clip, Facts, Mp4Error, Sample, VideoTrack, append_app_name, append_bookmarks,
    read_facts,
};

/// A file that parts can be taken out of.
pub struct Cuttable {
    clip: Clip<Place>,
    facts: Facts,
}

impl Cuttable {
    /// Gives `None` for files that are valid but would lose something, such as
    /// those from other programs with reordered frames.
    pub fn read(file: &mut (impl Read + Seek)) -> Result<Option<Self>, Mp4Error> {
        let Some((moov, length)) = read_moov(file)? else {
            return Ok(None);
        };
        let Some(clip) = whole(&moov, length) else {
            return Ok(None);
        };
        let facts = read_facts(file)?;
        Ok(Some(Self { clip, facts }))
    }

    pub fn facts(&self) -> &Facts {
        &self.facts
    }

    pub fn length(&self) -> Ticks {
        self.clip.end
    }

    /// The only times at which a part can start, because every other frame
    /// builds upon earlier ones. In order, and about a second apart in
    /// Slipstream's own files.
    pub fn starts(&self) -> impl Iterator<Item = Ticks> {
        let frames = self.clip.video.samples.iter();
        frames.filter(|s| s.keyframe).map(|s| s.pts)
    }

    /// Writes the part from the last possible start at or before `from`, up to
    /// `to`. `file` must be the one this was read from.
    pub fn write(
        &self,
        file: &mut (impl Read + Seek),
        out: &mut impl Write,
        from: Ticks,
        to: Ticks,
    ) -> Result<(), Mp4Error> {
        let start = self.starts().take_while(|t| *t <= from).last();
        let start = start.unwrap_or(Ticks::ZERO);
        let end = to.min(self.clip.end);
        let video = &self.clip.video;
        let inside = |s: &&Sample<Place>| (start..end).contains(&s.pts);
        let audio = self.clip.audio.iter().map(|track| {
            let samples = &track.samples;
            // Each frame of sound can only be decoded after the one before it.
            let first = samples.partition_point(|s| s.pts + s.duration <= start);
            let last = samples.partition_point(|s| s.pts < end);
            AudioTrack {
                name: track.name.clone(),
                sample_rate: track.sample_rate,
                channels: track.channels,
                config: track.config.clone(),
                samples: samples[first.saturating_sub(1).min(last)..last].to_vec(),
            }
        });
        let clip = Clip {
            start,
            end,
            video: VideoTrack {
                config: video.config.clone(),
                width: video.width,
                height: video.height,
                samples: video.samples.iter().filter(inside).cloned().collect(),
            },
            audio: audio.collect(),
        };

        let mut file = BufReader::with_capacity(1 << 20, file);
        let mut at = file.seek(SeekFrom::Start(0))?;
        write_clip_from(
            out,
            clip,
            |place| place.size as usize,
            |place, block| {
                // Keeps what was read ahead, unlike a plain seek.
                file.seek_relative(place.offset as i64 - at as i64)?;
                let read = (&mut file).take(place.size.into()).read_to_end(block)?;
                at = place.offset + read as u64;
                if read < place.size as usize {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                Ok(())
            },
        )?;
        append_app_name(out, self.facts.app.as_deref().unwrap_or_default())?;
        let marks = self.facts.bookmarks.iter();
        let marks = marks.filter(|t| (start..end).contains(t));
        append_bookmarks(out, &marks.map(|t| *t - start).collect::<Vec<_>>())?;
        Ok(())
    }
}

fn whole(moov: &Moov, file_length: u64) -> Option<Clip<Place>> {
    let index = index_of(moov, file_length)?;
    let last = index.samples.last()?;
    let end = last.pts + last.duration;
    let mut audio = vec![];
    for trak in &moov.trak {
        if trak.mdia.hdlr.handler != FourCC::new(b"soun") {
            continue;
        }
        let edits = trak.edts.as_ref().and_then(|e| e.elst.as_ref());
        let parts = edits.map_or(0, |l| {
            l.entries.iter().filter(|e| e.media_time.is_some()).count()
        });
        let [Codec::Mp4a(codec)] = trak.mdia.minf.stbl.stsd.codecs.as_slice() else {
            return None;
        };
        if parts > 1 {
            return None;
        }
        let shift = shift(trak, moov.mvhd.timescale);
        let samples = samples_of(trak, file_length)?.into_iter().map(|s| Sample {
            pts: s.pts - shift,
            duration: s.duration,
            keyframe: true,
            data: Place {
                offset: s.offset,
                size: s.size,
            },
        });
        let config = &codec.esds.es_desc.dec_config.dec_specific;
        audio.push(AudioTrack {
            name: trak.mdia.hdlr.name.clone(),
            sample_rate: trak.mdia.mdhd.timescale,
            channels: codec.audio.channel_count,
            config: config.as_ref()?.raw.clone(),
            samples: samples.collect(),
        });
    }
    let samples = index.samples.iter().map(|s| Sample {
        pts: s.pts,
        duration: s.duration,
        keyframe: s.keyframe,
        data: Place {
            offset: s.offset,
            size: s.size,
        },
    });
    Some(Clip {
        start: Ticks::ZERO,
        end,
        video: VideoTrack {
            config: index.config,
            width: index.width,
            height: index.height,
            samples: samples.collect(),
        },
        audio,
    })
}
