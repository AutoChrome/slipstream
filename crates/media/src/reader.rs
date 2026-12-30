//! What reading video and sound have in common.

use std::path::Path;

use slipstream_core::Ticks;
use slipstream_mp4::{TrackFacts, track_facts};
use slipstream_project::is_local;
use slipstream_win::Device;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{GUID, HSTRING, Result};

use crate::MediaError;

const ALL: u32 = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
const SOURCE: u32 = MF_SOURCE_READER_MEDIASOURCE.0 as u32;

/// Reads one stream of a file.
pub(crate) struct Reader {
    raw: IMFSourceReader,
    stream: u32,
    /// How much earlier everything belongs than Windows says.
    shift: Ticks,
    length: Ticks,
}

// SAFETY: source readers may be used from any thread, and this type has no
// methods that share it between threads at the same time. COM stays loaded, as
// `MediaRuntime` guarantees.
unsafe impl Send for Reader {}

/// Opens a file. With a device, video is decoded on it if possible.
pub(crate) fn open(
    path: &Path,
    device: Option<&Device>,
) -> std::result::Result<IMFSourceReader, MediaError> {
    if !is_local(path) {
        return Err(MediaError::NotLocal);
    }
    // For a clear message, as Media Foundation's are not.
    std::fs::File::open(path)?;
    let open = || -> Result<IMFSourceReader> {
        let mut attributes = None;
        // SAFETY: all interfaces are created here and valid. Opening the file
        // directly, not by address, means that no network code is involved.
        unsafe {
            MFCreateAttributes(&mut attributes, 4)?;
            let attributes: IMFAttributes = attributes.ok_or_else(windows::core::Error::empty)?;
            attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            if let Some(device) = device {
                attributes.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &device.manager()?)?;
                // Converts unusual formats to the one asked for.
                attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            }
            let file = MFCreateFile(
                MF_ACCESSMODE_READ,
                MF_OPENMODE_FAIL_IF_NOT_EXIST,
                MF_FILEFLAGS_NONE,
                &HSTRING::from(path),
            )?;
            MFCreateSourceReaderFromByteStream(&file, &attributes)
        }
    };
    open().map_err(MediaError::Unsupported)
}

/// A video or sound track.
#[derive(Debug, Clone, Default)]
pub(crate) struct Track {
    /// Number by which Windows' reader knows it.
    pub stream: u32,
    pub name: String,
    pub shift: Ticks,
}

/// All tracks of a kind, in the order the file has them.
pub(crate) fn tracks(path: &Path, reader: &IMFSourceReader, kind: &GUID) -> Vec<Track> {
    let mut numbered = streams(reader, kind);
    let mut facts = facts(path);
    // Windows numbers the tracks of an MP4 backwards, and offers no way to ask
    // which is which. `tracks_are_not_mixed_up` in the tests checks this.
    if !facts.is_empty() {
        numbered.reverse();
    }
    facts.retain(|f| f.is_video == (*kind == MFMediaType_Video));
    if facts.len() != numbered.len() {
        // Some of the tracks are of a kind that Windows does not know.
        facts.clear();
    }
    let mut facts = facts.into_iter();
    let describe = |stream| {
        let facts = facts.next();
        Track {
            stream,
            shift: facts.as_ref().map_or(Ticks::ZERO, |f| f.shift),
            name: facts.map_or(String::new(), |f| f.name),
        }
    };
    numbered.into_iter().map(describe).collect()
}

/// What the file itself says about its tracks. Empty if it is not an MP4.
fn facts(path: &Path) -> Vec<TrackFacts> {
    let read = || {
        let mut file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
        track_facts(&mut file).ok()
    };
    read().unwrap_or_default()
}

/// The numbers of all streams of a kind.
fn streams(reader: &IMFSourceReader, kind: &GUID) -> Vec<u32> {
    // SAFETY: only asks for values. Numbers past the last stream are errors.
    let major = |n| unsafe { reader.GetNativeMediaType(n, 0)?.GetMajorType() };
    (0..64)
        .take_while(|n| {
            // SAFETY: as above.
            unsafe { reader.GetStreamSelection(*n) }.is_ok()
        })
        .filter(|n| major(*n).is_ok_and(|m| m == *kind))
        .collect()
}

pub(crate) fn length(reader: &IMFSourceReader) -> Ticks {
    // SAFETY: only asks for a value.
    let value = unsafe { reader.GetPresentationAttribute(SOURCE, &MF_PD_DURATION) };
    let units = value.ok().and_then(|v| u64::try_from(&v).ok());
    Ticks(units.and_then(|u| i64::try_from(u).ok()).unwrap_or(0))
}

impl Reader {
    /// Delivers a track in the given format.
    pub fn new(raw: IMFSourceReader, track: &Track, format: &IMFMediaType) -> Result<Self> {
        let stream = track.stream;
        // SAFETY: the stream exists, as `streams` listed it.
        unsafe {
            raw.SetStreamSelection(ALL, false)?;
            raw.SetStreamSelection(stream, true)?;
            raw.SetCurrentMediaType(stream, None, format)?;
        }
        Ok(Self {
            length: length(&raw),
            raw,
            stream,
            shift: track.shift,
        })
    }

    pub fn format(&self) -> Result<IMFMediaType> {
        // SAFETY: the stream exists.
        unsafe { self.raw.GetCurrentMediaType(self.stream) }
    }

    /// Continues from the last place before `time` that can be decoded alone.
    pub fn seek(&self, time: Ticks) -> Result<()> {
        // Places at or after the end are refused.
        let last = (self.length.0 - 1).max(0);
        let time = PROPVARIANT::from((time + self.shift).0.clamp(0, last));
        // SAFETY: the null GUID means that the position is a time, and `time`
        // has the type that goes with it.
        unsafe { self.raw.SetCurrentPosition(&GUID::zeroed(), &time) }
    }

    /// The next piece, or `None` at the end. The flag says that the format has
    /// changed.
    pub fn next(&self) -> Result<Option<(Ticks, IMFSample, bool)>> {
        let mut has_changed = false;
        loop {
            let (mut flags, mut time, mut sample) = (0, 0, None);
            // SAFETY: the outputs are live locals.
            unsafe {
                self.raw.ReadSample(
                    self.stream,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut time),
                    Some(&mut sample),
                )?;
            }
            let is = |flag: MF_SOURCE_READER_FLAG| flags & flag.0 as u32 != 0;
            has_changed |= is(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED);
            if let Some(sample) = sample {
                return Ok(Some((Ticks(time) - self.shift, sample, has_changed)));
            }
            if is(MF_SOURCE_READERF_ENDOFSTREAM) || is(MF_SOURCE_READERF_ERROR) {
                return Ok(None);
            }
        }
    }
}

/// Copies out a sample's bytes.
pub(crate) fn with_bytes<R>(sample: &IMFSample, f: impl FnOnce(&[u8]) -> R) -> Result<R> {
    // SAFETY: after a successful `Lock`, `data` points to `length` initialised
    // bytes until `Unlock`, and `f` cannot keep the slice.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut data, mut length) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut data, None, Some(&mut length))?;
        let result = if data.is_null() {
            f(&[])
        } else {
            f(std::slice::from_raw_parts(data, length as usize))
        };
        buffer.Unlock()?;
        Ok(result)
    }
}
