use std::path::Path;

use slipstream_core::Ticks;
use slipstream_mp4::read_facts;
use slipstream_project::{Media, Picture};
use windows::Win32::Media::MediaFoundation::{
    MF_MT_FRAME_RATE, MFMediaType_Audio, MFMediaType_Video,
};

use crate::MediaError;
use crate::image::{Images, is_image};
use crate::reader::{length, open, tracks};
use crate::video::shape;

/// Finds out what is in a file. Needs a running `MediaRuntime`.
pub fn probe(path: &Path) -> Result<Media, MediaError> {
    if is_image(path) {
        return probe_image(path);
    }
    let reader = open(path, None)?;
    let picture = tracks(path, &reader, &MFMediaType_Video)
        .first()
        .and_then(|t| {
            // SAFETY: the stream was just listed, and only values are read.
            unsafe {
                let format = reader.GetNativeMediaType(t.stream, 0).ok()?;
                let shape = shape(&format).ok()?;
                let rate = format.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(30 << 32 | 1);
                let (count, per) = ((rate >> 32) as f64, (rate as u32).max(1));
                let (width, height) = shape.upright_size();
                Some(Picture {
                    width,
                    height,
                    fps: (count / f64::from(per)).round().clamp(1.0, 1000.0) as u32,
                })
            }
        });
    let sounds = tracks(path, &reader, &MFMediaType_Audio);
    let count = sounds.len();
    if picture.is_none() && count == 0 {
        return Err(MediaError::Empty);
    }
    let sounds = sounds.iter().enumerate().map(|(n, track)| {
        let own = track.name.trim();
        // What most programs write says nothing useful.
        let is_real =
            !own.is_empty() && !own.ends_with("Handler") && !own.starts_with("Core Media");
        match (is_real, count) {
            (true, _) => own.chars().take(40).collect(),
            (false, 1) => "Sound".into(),
            (false, _) => format!("Sound {}", n + 1),
        }
    });
    Ok(Media {
        path: path.into(),
        length: length(&reader).max(Ticks(1)),
        picture,
        sounds: sounds.collect(),
        shown_for: None,
        bookmarks: bookmarks(path),
    })
}

/// Only Slipstream's own files have any.
fn bookmarks(path: &Path) -> Vec<Ticks> {
    let facts = std::fs::File::open(path).and_then(|mut f| read_facts(&mut f));
    facts.map(|f| f.bookmarks).unwrap_or_default()
}

/// Images can be shown for as long as anyone likes.
fn probe_image(path: &Path) -> Result<Media, MediaError> {
    const LONGEST: Ticks = Ticks::from_secs(3600);
    const STILL: Ticks = Ticks::from_secs(3);
    let images = Images::load(path)?;
    Ok(Media {
        path: path.into(),
        length: LONGEST,
        picture: Some(Picture {
            width: images.size.0,
            height: images.size.1,
            fps: 30,
        }),
        sounds: vec![],
        shown_for: Some(images.round.unwrap_or(STILL).min(LONGEST)),
        bookmarks: vec![],
    })
}
