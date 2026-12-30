//! Turns a clip into a file that a site takes and plays as intended.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use slipstream_core::Ticks;
use slipstream_core::config::Codec;
use slipstream_mp4::{VideoConfig, read_index};
use slipstream_project::{Media, Project};

use crate::{ExportSettings, copy_start};

/// Beside the video there are 192 kbit/s of sound.
const SOUND_KBPS: f64 = 192.0;
/// Room for the index, and for encoders that do not quite keep to their rate.
const MARGIN: f64 = 0.92;
/// Below this, there is nothing left worth watching.
const LEAST_KBPS: f64 = 350.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// The file is fine.
    AsIs,
    /// Its sounds are mixed into one track, because sites play only the first.
    /// The picture stays the same.
    Mix,
    /// Encoded again.
    Encode {
        width: u32,
        height: u32,
        fps: u32,
        kbps: u32,
    },
}

/// What has to be done to a clip. `most_bytes` is the largest file allowed, and
/// `everywhere` asks for a format that every program can play.
pub fn plan(
    path: &Path,
    media: &Media,
    most_bytes: Option<u64>,
    everywhere: bool,
) -> Result<Plan, String> {
    let bytes = std::fs::metadata(path).map_or(0, |m| m.len());
    let index = File::open(path)
        .ok()
        .and_then(|mut f| read_index(&mut f).ok()?);
    let is_h264 = matches!(index.map(|i| i.config), Some(VideoConfig::H264(_)));
    let fits = most_bytes.is_none_or(|most| bytes <= most);
    if fits && (is_h264 || !everywhere) {
        return Ok(if media.sounds.len() > 1 {
            Plan::Mix
        } else {
            Plan::AsIs
        });
    }
    let picture = media.picture.ok_or("it has no picture")?;
    let seconds = media.length.as_secs_f64().max(0.1);
    // A copy larger than the original would be pointless.
    let most = most_bytes.map_or(bytes, |m| m.min(bytes.max(1 << 20)));
    let kbps = most as f64 * 8.0 * MARGIN / 1000.0 / seconds - SOUND_KBPS;
    if kbps < LEAST_KBPS {
        let longest = most as f64 * 8.0 * MARGIN / 1000.0 / (LEAST_KBPS + SOUND_KBPS);
        return Err(format!(
            "it is too long to fit into {} MB. Cut it to less than {}",
            most >> 20,
            match longest as u32 {
                s @ 0..120 => format!("{s} s"),
                s => format!("{} min", s / 60),
            }
        ));
    }
    let (short, fps) = match kbps as u32 {
        0..900 => (360, 30),
        900..2_000 => (480, 30),
        2_000..4_500 => (720, 30),
        4_500..9_000 => (720, 60),
        9_000..18_000 => (1080, 60),
        _ => (1440, 60),
    };
    let own = picture.width.min(picture.height).max(1);
    let scale = f64::from(short.min(own)) / f64::from(own);
    let side = |n: u32| ((f64::from(n) * scale / 2.0).round() as u32 * 2).max(128);
    Ok(Plan::Encode {
        width: side(picture.width),
        height: side(picture.height),
        fps: fps.min(picture.fps).max(10),
        kbps: (kbps as u32).min(60_000),
    })
}

impl Plan {
    /// Everything [`crate::Export`] needs to carry it out. `None` if there is
    /// nothing to do.
    pub fn export(
        self,
        media: &Media,
        dir: PathBuf,
        name: &str,
    ) -> Option<(Arc<Project>, ExportSettings)> {
        let picture = media.picture?;
        let even = |n: u32| (n / 2 * 2).clamp(128, 7680);
        let own = (even(picture.width), even(picture.height));
        let own_fps = picture.fps.clamp(10, 240);
        let (width, height, fps, kbps) = match self {
            Self::AsIs => return None,
            // The rate only matters if the picture cannot be copied after all.
            Self::Mix => (own.0, own.1, own_fps, 40_000),
            Self::Encode {
                width,
                height,
                fps,
                kbps,
            } => (width, height, fps, kbps),
        };
        let mut project = Project::new(own.0, own.1, own_fps);
        project.add(media.clone(), 0, Ticks::ZERO);
        let copies = self == Self::Mix && copy_start(&project).is_some();
        let settings = ExportSettings {
            dir,
            name: name.into(),
            codec: Codec::H264,
            width,
            height,
            fps,
            bitrate_kbps: kbps,
            copy_video: copies,
        };
        Some((Arc::new(project), settings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slipstream_project::Picture;

    #[test]
    fn long_clips_are_made_to_fit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        std::fs::write(&path, vec![0; 30 << 20]).unwrap();
        let media = |seconds| Media {
            path: path.clone(),
            length: Ticks::from_secs(seconds),
            picture: Some(Picture {
                width: 2560,
                height: 1440,
                fps: 165,
            }),
            sounds: vec!["a".into(), "b".into()],
            shown_for: None,
            bookmarks: vec![],
        };
        let most = Some(20 << 20);
        for (seconds, size, frames) in [
            (12, (1920, 1080), 60),
            (30, (1280, 720), 60),
            (60, (1280, 720), 30),
            (200, (640, 360), 30),
        ] {
            let Ok(Plan::Encode {
                width,
                height,
                fps,
                kbps,
            }) = plan(&path, &media(seconds), most, true)
            else {
                panic!("{seconds}");
            };
            assert_eq!(((width, height), fps), (size, frames), "{seconds}");
            let bytes = (f64::from(kbps) + SOUND_KBPS) * 125.0 * seconds as f64;
            assert!(bytes < 20.0 * 1048576.0 * 0.93);
        }
        let problem = plan(&path, &media(900), most, true).unwrap_err();
        assert!(problem.ends_with("Cut it to less than 4 min"), "{problem}");
        // Without a limit, only the sound needs attention.
        assert_eq!(plan(&path, &media(900), None, false), Ok(Plan::Mix));
        let mut single = media(900);
        single.sounds.pop();
        assert_eq!(plan(&path, &single, None, false), Ok(Plan::AsIs));
    }
}
