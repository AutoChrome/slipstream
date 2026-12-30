//! Still images and short animations, with see-through parts.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, RgbaImage};
use slipstream_core::Ticks;
use slipstream_project::is_local;
use slipstream_win::Device;

use crate::MediaError;
use crate::video::{Pixels, Shape, VideoFrame};

const EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];
const MAX_FILE_BYTES: u64 = 100 << 20;
/// Of all images of an animation, unpacked.
const MAX_BYTES: usize = 400 << 20;
const MAX_SIDE: u32 = 4096;

/// Whether a file is handled here, going by its name.
pub fn is_image(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        let e = e.to_string_lossy().to_lowercase();
        EXTENSIONS.contains(&e.as_str())
    })
}

/// The images of a file, ready for the GPU: blue, green, red and alpha, with
/// the colours multiplied by alpha.
pub(crate) struct Images {
    /// With the time at which each begins.
    frames: Vec<(Ticks, Vec<u8>)>,
    pub size: (u32, u32),
    /// Length of one round. `None` for a still.
    pub round: Option<Ticks>,
}

impl Images {
    pub fn load(path: &Path) -> Result<Self, MediaError> {
        if !is_local(path) {
            return Err(MediaError::NotLocal);
        }
        if std::fs::metadata(path)?.len() > MAX_FILE_BYTES {
            return Err(MediaError::TooLarge);
        }
        let format = image::ImageReader::open(path)?
            .with_guessed_format()?
            .format();
        let file = || Ok::<_, MediaError>(BufReader::new(File::open(path)?));
        match format {
            Some(ImageFormat::Gif) => Self::animation(GifDecoder::new(file()?)?),
            Some(ImageFormat::WebP) => {
                let decoder = WebPDecoder::new(file()?)?;
                if decoder.has_animation() {
                    Self::animation(decoder)
                } else {
                    Self::still(decoder)
                }
            }
            _ => {
                let reader = image::ImageReader::open(path)?.with_guessed_format()?;
                Self::still(reader.into_decoder()?)
            }
        }
    }

    fn still(mut decoder: impl ImageDecoder) -> Result<Self, MediaError> {
        if decoder.total_bytes() > MAX_BYTES as u64 {
            return Err(MediaError::TooLarge);
        }
        let turned = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(turned);
        if image.width().max(image.height()) > MAX_SIDE {
            image = image.thumbnail(MAX_SIDE, MAX_SIDE);
        }
        let image = image.into_rgba8();
        Ok(Self {
            size: image.dimensions(),
            frames: vec![(Ticks::ZERO, multiplied(image))],
            round: None,
        })
    }

    fn animation<'a>(decoder: impl AnimationDecoder<'a>) -> Result<Self, MediaError> {
        let mut frames = vec![];
        let mut size = (0, 0);
        let (mut time, mut bytes) = (Ticks::ZERO, 0);
        for frame in decoder.into_frames() {
            let frame = frame?;
            let (count, per) = frame.delay().numer_denom_ms();
            // As browsers do, since many files ask for no delay at all.
            let delay = match count / per.max(1) {
                0..=10 => 100,
                n => n.min(60_000),
            };
            let image = frame.into_buffer();
            size = image.dimensions();
            bytes += image.len();
            if bytes > MAX_BYTES {
                return Err(MediaError::TooLarge);
            }
            frames.push((time, multiplied(image)));
            time = time + Ticks::from_millis(delay.into());
        }
        if frames.is_empty() || size.0 == 0 || size.1 == 0 {
            return Err(MediaError::Empty);
        }
        let round = (frames.len() > 1).then_some(time);
        Ok(Self {
            frames,
            size,
            round,
        })
    }

    /// The number of the image shown at `time`. Animations start over.
    fn at(&self, time: Ticks) -> usize {
        let time = self
            .round
            .map_or(Ticks::ZERO, |r| Ticks(time.0.rem_euclid(r.0.max(1))));
        self.frames
            .partition_point(|(start, _)| *start <= time)
            .saturating_sub(1)
    }
}

fn multiplied(image: RgbaImage) -> Vec<u8> {
    let mut pixels = image.into_raw();
    for pixel in pixels.chunks_mut(4) {
        let alpha = u16::from(pixel[3]);
        for part in &mut pixel[..3] {
            *part = ((u16::from(*part) * alpha + 127) / 255) as u8;
        }
        pixel.swap(0, 2);
    }
    pixels
}

pub struct StillReader {
    images: Images,
    device: Device,
    shown: Option<(usize, VideoFrame)>,
}

impl StillReader {
    pub fn open(path: &Path, device: &Device) -> Result<Self, MediaError> {
        Ok(Self {
            images: Images::load(path)?,
            device: device.clone(),
            shown: None,
        })
    }

    pub fn frame_at(&mut self, time: Ticks) -> windows::core::Result<Option<&VideoFrame>> {
        let n = self.images.at(time);
        if self.shown.as_ref().is_none_or(|(shown, _)| *shown != n) {
            let (width, height) = self.images.size;
            let (start, pixels) = &self.images.frames[n];
            let texture = self.device.bgra_texture(width, height, pixels)?;
            let frame = VideoFrame {
                texture: Pixels::Bgra(texture),
                shape: Shape::plain(width, height),
                pts: *start,
            };
            self.shown = Some((n, frame));
        }
        Ok(self.shown.as_ref().map(|(_, frame)| frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, Rgba};

    #[test]
    fn stills_and_animations_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.PNG");
        let half = RgbaImage::from_pixel(3, 5, Rgba([200, 100, 0, 128]));
        half.save_with_format(&png, ImageFormat::Png).unwrap();
        assert!(is_image(&png) && !is_image(Path::new("a.mp4")));
        let images = Images::load(&png).unwrap();
        assert_eq!((images.size, images.round), ((3, 5), None));
        assert_eq!(images.frames[0].1[..4], [0, 50, 100, 128]);

        let gif = dir.path().join("a.gif");
        let mut encoder = GifEncoder::new(File::create(&gif).unwrap());
        for (colour, delay) in [
            ([255, 0, 0, 255], 200),
            ([0, 0, 0, 0], 0),
            ([0, 0, 255, 255], 50),
        ] {
            let image = RgbaImage::from_pixel(4, 4, Rgba(colour));
            let delay = Delay::from_numer_denom_ms(delay, 1);
            encoder
                .encode_frame(Frame::from_parts(image, 0, 0, delay))
                .unwrap();
        }
        drop(encoder);
        let images = Images::load(&gif).unwrap();
        assert_eq!(images.round, Some(Ticks::from_millis(350)));
        let at = |ms| images.at(Ticks::from_millis(ms));
        assert_eq!([at(0), at(199), at(200), at(300), at(349)], [0, 0, 1, 2, 2]);
        assert_eq!([at(350), at(560)], [0, 1]);
    }

    #[test]
    fn broken_files_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            ("a.png", &b"\x89PNG\r\n\x1a\nxx"[..]),
            ("b.gif", b"GIF89a"),
            ("c.jpg", b""),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            assert!(Images::load(&path).is_err(), "{name}");
        }
    }
}
