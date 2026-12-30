use std::path::Path;

use slipstream_core::Ticks;
use slipstream_win::{BgraTexture, Device, Nv12Texture};
use windows::Win32::Graphics::Direct3D11::{D3D11_BOX, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{Interface, Result};

use crate::MediaError;
use crate::image::{StillReader, is_image};
use crate::reader::{Reader, open, tracks, with_bytes};

/// Further ahead than this, it is quicker to jump than to decode on.
const JUMP: Ticks = Ticks::from_millis(1_500);

/// How the pixels of a format are laid out and coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shape {
    /// Size in memory. Decoders round it up.
    coded: (u32, u32),
    /// The part that is meant to be seen.
    x: u32,
    y: u32,
    pub width: u32,
    pub height: u32,
    /// Quarter turns clockwise that make it upright.
    pub turns: u32,
    pub is_601: bool,
    pub is_full_range: bool,
}

impl Shape {
    /// Of an image without any of the peculiarities of video.
    pub fn plain(width: u32, height: u32) -> Self {
        Self {
            coded: (width, height),
            x: 0,
            y: 0,
            width,
            height,
            turns: 0,
            is_601: false,
            is_full_range: true,
        }
    }

    pub fn upright_size(self) -> (u32, u32) {
        if self.turns % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

pub(crate) fn shape(format: &IMFMediaType) -> Result<Shape> {
    // SAFETY: only reads values. The area is a plain structure of numbers, so
    // any bytes are valid, and its size is passed along.
    unsafe {
        let size = format.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let coded = ((size >> 32) as u32, size as u32);
        let mut area = MFVideoArea::default();
        let bytes =
            std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size_of::<MFVideoArea>());
        let has_area = format
            .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None)
            .is_ok();
        let (mut x, mut y, mut width, mut height) = (0, 0, coded.0, coded.1);
        if has_area && area.Area.cx > 0 && area.Area.cy > 0 {
            x = u32::try_from(area.OffsetX.value).unwrap_or(0) & !1;
            y = u32::try_from(area.OffsetY.value).unwrap_or(0) & !1;
            width = (area.Area.cx as u32).min(coded.0.saturating_sub(x));
            height = (area.Area.cy as u32).min(coded.1.saturating_sub(y));
        }
        let matrix = format.GetUINT32(&MF_MT_YUV_MATRIX).unwrap_or(0) as i32;
        let range = format.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).unwrap_or(0) as i32;
        let rotation = format.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0);
        Ok(Shape {
            coded,
            x,
            y,
            width: (width & !1).max(2),
            height: (height & !1).max(2),
            turns: rotation / 90 % 4,
            // Small videos without a label follow the older standard.
            is_601: match matrix {
                0 => height < 720,
                m => m == MFVideoTransferMatrix_BT601.0,
            },
            is_full_range: range == MFNominalRange_0_255.0,
        })
    }
}

pub(crate) enum Pixels {
    Nv12(Nv12Texture),
    /// With its colours multiplied by its alpha.
    Bgra(BgraTexture),
}

/// One image, on the GPU. Valid until the reader moves on.
pub struct VideoFrame {
    pub(crate) texture: Pixels,
    pub(crate) shape: Shape,
    pub pts: Ticks,
}

impl VideoFrame {
    /// Size as it should be seen, upright.
    pub fn size(&self) -> (u32, u32) {
        self.shape.upright_size()
    }
}

/// Shows videos, images and animations.
pub enum PictureReader {
    Video(Box<VideoReader>),
    Still(StillReader),
}

impl PictureReader {
    pub fn open(path: &Path, device: &Device) -> std::result::Result<Self, MediaError> {
        if is_image(path) {
            return StillReader::open(path, device).map(Self::Still);
        }
        VideoReader::open(path, device).map(|r| Self::Video(Box::new(r)))
    }

    /// The image shown at `time`.
    pub fn frame_at(&mut self, time: Ticks) -> Result<Option<&VideoFrame>> {
        match self {
            Self::Video(reader) => reader.frame_at(time),
            Self::Still(reader) => reader.frame_at(time),
        }
    }

    /// Some image near `time`, which is quicker.
    pub fn frame_near(&mut self, time: Ticks) -> Result<Option<&VideoFrame>> {
        match self {
            Self::Video(reader) => reader.frame_near(time),
            Self::Still(reader) => reader.frame_at(time),
        }
    }
}

/// Finds the image shown at any time in a file. Quickest when moving forward.
pub struct VideoReader {
    reader: Reader,
    device: Device,
    shape: Shape,
    /// Decoded but not due yet.
    next: Option<(Ticks, IMFSample)>,
    at_end: bool,
    shown: Option<VideoFrame>,
}

// SAFETY: Media Foundation samples and Direct3D 11 objects are free-threaded,
// and `Device` turns on Direct3D's own locking. As with `Reader`, no method
// shares them between threads at the same time.
unsafe impl Send for VideoReader {}

impl VideoReader {
    /// `device` also does the decoding.
    pub fn open(path: &Path, device: &Device) -> std::result::Result<Self, MediaError> {
        let raw = open(path, Some(device))?;
        let tracks = tracks(path, &raw, &MFMediaType_Video);
        let track = tracks.first().ok_or(MediaError::Empty)?;
        let start = || -> Result<(Reader, Shape)> {
            // SAFETY: only sets constants on a new object.
            let (format, turns) = unsafe {
                let format = MFCreateMediaType()?;
                format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                format.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                (
                    format,
                    shape(&raw.GetNativeMediaType(track.stream, 0)?)?.turns,
                )
            };
            let reader = Reader::new(raw.clone(), track, &format)?;
            let mut shape = shape(&reader.format()?)?;
            shape.turns = turns;
            Ok((reader, shape))
        };
        let (reader, shape) = start().map_err(MediaError::Unsupported)?;
        Ok(Self {
            reader,
            device: device.clone(),
            shape,
            next: None,
            at_end: false,
            shown: None,
        })
    }

    /// The image shown at `time`. After the last one, that stays. `None` means
    /// that nothing could be decoded.
    pub fn frame_at(&mut self, time: Ticks) -> Result<Option<&VideoFrame>> {
        let shown = self.shown.as_ref().map(|f| f.pts);
        let is_behind = shown.is_some_and(|s| time < s);
        let is_far = match (&self.next, shown) {
            (Some((next, _)), _) => time - *next > JUMP,
            (None, None) => time > JUMP,
            _ => false,
        };
        if is_behind || is_far {
            self.seek(time)?;
        }
        let mut due = None;
        loop {
            if self.next.is_none() && !self.at_end {
                self.next = self.read()?;
                self.at_end = self.next.is_none();
            }
            match &self.next {
                Some((pts, _)) if *pts <= time => due = self.next.take(),
                _ => break,
            }
        }
        // Before the first image, that is the best there is.
        if due.is_none() && self.shown.is_none() {
            due = self.next.take();
        }
        if let Some((pts, sample)) = due {
            self.show(pts, &sample)?;
        }
        Ok(self.shown.as_ref())
    }

    /// Some image near `time`: the closest before it that decodes alone. Much
    /// quicker than [`Self::frame_at`].
    pub fn frame_near(&mut self, time: Ticks) -> Result<Option<&VideoFrame>> {
        self.seek(time)?;
        if let Some((pts, sample)) = self.read()? {
            self.show(pts, &sample)?;
        }
        Ok(self.shown.as_ref())
    }

    fn seek(&mut self, time: Ticks) -> Result<()> {
        self.next = None;
        self.shown = None;
        self.at_end = false;
        self.reader.seek(time)
    }

    fn read(&mut self) -> Result<Option<(Ticks, IMFSample)>> {
        let Some((pts, sample, has_changed)) = self.reader.next()? else {
            return Ok(None);
        };
        if has_changed {
            let turns = self.shape.turns;
            self.shape = shape(&self.reader.format()?)?;
            self.shape.turns = turns;
        }
        Ok(Some((pts, sample)))
    }

    /// Copies the image out of the decoder, which has few places for them.
    fn show(&mut self, pts: Ticks, sample: &IMFSample) -> Result<()> {
        let shape = self.shape;
        let size = (shape.width, shape.height);
        // SAFETY: asks for the first buffer, which every sample has.
        let buffer = unsafe { sample.GetBufferByIndex(0)? };
        let texture = if let Ok(buffer) = buffer.cast::<IMFDXGIBuffer>() {
            let target = match self.shown.take().map(|f| f.texture) {
                Some(Pixels::Nv12(texture)) if texture.size() == size => texture,
                _ => self.device.nv12_target(size.0, size.1)?,
            };
            let area = D3D11_BOX {
                left: shape.x,
                top: shape.y,
                front: 0,
                right: shape.x + shape.width,
                bottom: shape.y + shape.height,
                back: 1,
            };
            let mut source = std::ptr::null_mut();
            // SAFETY: on success `source` is a texture we own a reference to,
            // which `from_raw` takes over. Both textures are NV12 on the same
            // device, and the area is even and inside both.
            unsafe {
                buffer.GetResource(&ID3D11Texture2D::IID, &mut source)?;
                let source = ID3D11Texture2D::from_raw(source);
                let index = buffer.GetSubresourceIndex()?;
                let context = self.device.raw().GetImmediateContext()?;
                context.CopySubresourceRegion(
                    target.raw(),
                    0,
                    0,
                    0,
                    0,
                    &source,
                    index,
                    Some(&area),
                );
            }
            target
        } else {
            // Decoded by the CPU.
            let pixels = with_bytes(sample, |bytes| crop(bytes, shape))?;
            let pixels = pixels.ok_or_else(windows::core::Error::empty)?;
            self.device.nv12_texture(size.0, size.1, &pixels)?
        };
        self.shown = Some(VideoFrame {
            texture: Pixels::Nv12(texture),
            shape,
            pts,
        });
        Ok(())
    }
}

/// Cuts the visible part out of an NV12 image. `None` if it is too short.
fn crop(bytes: &[u8], s: Shape) -> Option<Vec<u8>> {
    let (stride, rows) = (s.coded.0 as usize, s.coded.1 as usize);
    let (x, y) = (s.x as usize, s.y as usize);
    let (width, height) = (s.width as usize, s.height as usize);
    let mut out = Vec::with_capacity(width * height * 3 / 2);
    let chroma = rows + y / 2;
    for row in (y..y + height).chain(chroma..chroma + height / 2) {
        let start = row * stride + x;
        out.extend_from_slice(bytes.get(start..start + width)?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_both_planes() {
        let shape = Shape {
            coded: (6, 4),
            x: 2,
            y: 2,
            width: 4,
            height: 2,
            turns: 0,
            is_601: false,
            is_full_range: false,
        };
        let bytes: Vec<u8> = (0..36).collect();
        let expected = [14, 15, 16, 17, 20, 21, 22, 23, 32, 33, 34, 35];
        assert_eq!(crop(&bytes, shape).unwrap(), expected);
        assert_eq!(crop(&bytes[..30], shape), None);
    }
}
