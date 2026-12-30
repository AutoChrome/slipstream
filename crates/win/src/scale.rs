//! Scaling and colour conversion on the GPU's video processor.

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_RATIONAL,
};
use windows::core::{Error, Interface, Result};

use crate::{BgraTexture, Device, Nv12Texture};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl From<Rect> for RECT {
    fn from(r: Rect) -> Self {
        Self {
            left: r.x as i32,
            top: r.y as i32,
            right: (r.x + r.width) as i32,
            bottom: (r.y + r.height) as i32,
        }
    }
}

/// The largest centred area of `target` with the shape of `source`.
///
/// Normally this is the whole target. It differs when a window is resized or a
/// screen changes mode during a recording, whose size cannot change.
pub fn fit_inside(source: (u32, u32), target: (u32, u32)) -> Rect {
    let (sw, sh) = (u64::from(source.0.max(1)), u64::from(source.1.max(1)));
    let (tw, th) = (u64::from(target.0), u64::from(target.1));
    // NV12 stores colour for 2x2 blocks, so edges must be on even pixels.
    let even = |v: u64| (v & !1).max(2);
    let (width, height) = if sw * th >= sh * tw {
        (tw, even(sh * tw / sw))
    } else {
        (even(sw * th / sh), th)
    };
    // Output sizes are rounded down to even, which must not leave a thin border.
    let width = if tw - width.min(tw) <= 2 { tw } else { width };
    let height = if th - height.min(th) <= 2 { th } else { height };
    Rect {
        x: (((tw - width) / 2) & !1) as u32,
        y: (((th - height) / 2) & !1) as u32,
        width: width as u32,
        height: height as u32,
    }
}

/// Scales images and converts their colours in one GPU operation: from BGRA to
/// NV12 for encoding, or back for showing them.
#[derive(Debug)]
pub struct Scaler {
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    output: (u32, u32),
    makes_bgra: bool,
    /// Rebuilt when the source size changes.
    processor: Option<Processor>,
}

#[derive(Debug)]
struct Processor {
    source: (u32, u32),
    enumerator: ID3D11VideoProcessorEnumerator,
    raw: ID3D11VideoProcessor,
}

impl Scaler {
    pub fn new(device: &Device, width: u32, height: u32) -> Result<Self> {
        // SAFETY: the device is valid and was created with video support.
        let context = unsafe { device.raw().GetImmediateContext()? };
        Ok(Self {
            device: device.raw().cast()?,
            context: context.cast()?,
            output: (width, height),
            makes_bgra: false,
            processor: None,
        })
    }

    /// For [`Self::shrink`].
    pub(crate) fn to_bgra(device: &Device, width: u32, height: u32) -> Result<Self> {
        Ok(Self {
            makes_bgra: true,
            ..Self::new(device, width, height)?
        })
    }

    /// Draws the top-left `content` area of `source` into `target`. Areas not
    /// covered, if the shapes differ, are black.
    ///
    /// # Panics
    /// If `target` is not the size this scaler was created for.
    pub fn convert(
        &mut self,
        source: &BgraTexture,
        content: (u32, u32),
        target: &Nv12Texture,
    ) -> Result<()> {
        assert!(target.size() == self.output && !self.makes_bgra);
        let texture = source.size();
        // Capture textures can be briefly larger or smaller than the content.
        let content = (content.0.clamp(1, texture.0), content.1.clamp(1, texture.1));
        let to = fit_inside(content, self.output);
        self.draw(source.raw(), texture, content, target.raw(), to)
    }

    /// Draws the whole of `source` over the whole of `target`.
    ///
    /// # Panics
    /// If `target` is not the size this scaler was created for.
    pub(crate) fn shrink(&mut self, source: &Nv12Texture, target: &BgraTexture) -> Result<()> {
        assert!(target.size() == self.output && self.makes_bgra);
        let to = Rect {
            x: 0,
            y: 0,
            width: self.output.0,
            height: self.output.1,
        };
        self.draw(source.raw(), source.size(), source.size(), target.raw(), to)
    }

    /// `content` lies inside `texture`, the size of `source`, and `to` inside
    /// `target`.
    fn draw(
        &mut self,
        source: &ID3D11Texture2D,
        texture: (u32, u32),
        content: (u32, u32),
        target: &ID3D11Texture2D,
        to: Rect,
    ) -> Result<()> {
        if self.processor.as_ref().is_none_or(|p| p.source != texture) {
            self.processor = None;
            self.processor = Some(self.create_processor(texture)?);
        }
        let processor = self.processor.as_ref().ok_or_else(Error::empty)?;

        let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let from: RECT = Rect {
            x: 0,
            y: 0,
            width: content.0,
            height: content.1,
        }
        .into();
        let to: RECT = to.into();
        let (mut input, mut output) = (None, None);
        // SAFETY: the textures and processor belong to one device, all pointers
        // are to live locals, and both rectangles lie inside their textures. The
        // view is moved out of `stream` afterwards, so its reference is released.
        unsafe {
            self.device.CreateVideoProcessorInputView(
                source,
                &processor.enumerator,
                &input_desc,
                Some(&mut input),
            )?;
            self.device.CreateVideoProcessorOutputView(
                target,
                &processor.enumerator,
                &output_desc,
                Some(&mut output),
            )?;
            let output: ID3D11VideoProcessorOutputView = output.ok_or_else(Error::empty)?;
            self.context
                .VideoProcessorSetStreamSourceRect(&processor.raw, 0, true, Some(&from));
            self.context
                .VideoProcessorSetStreamDestRect(&processor.raw, 0, true, Some(&to));
            let mut stream = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(input),
                ..Default::default()
            }];
            let result = self
                .context
                .VideoProcessorBlt(&processor.raw, &output, 0, &stream);
            ManuallyDrop::drop(&mut stream[0].pInputSurface);
            result
        }
    }

    fn create_processor(&self, source: (u32, u32)) -> Result<Processor> {
        // Rates only matter for frame rate conversion, which is not used.
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: source.0,
            InputHeight: source.1,
            OutputFrameRate: rate,
            OutputWidth: self.output.0,
            OutputHeight: self.output.1,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        // Video black is 16, not 0. Given as YCbCr because NVIDIA's driver writes
        // an RGB background without converting it.
        let black = D3D11_VIDEO_COLOR {
            Anonymous: D3D11_VIDEO_COLOR_0 {
                YCbCr: D3D11_VIDEO_COLOR_YCbCrA {
                    Y: 16.0 / 255.0,
                    Cb: 128.0 / 255.0,
                    Cr: 128.0 / 255.0,
                    A: 1.0,
                },
            },
        };
        // SAFETY: all interfaces belong to one device, `desc` and `black` live
        // through the calls, and stream 0 always exists.
        unsafe {
            let enumerator = self.device.CreateVideoProcessorEnumerator(&desc)?;
            let raw = self.device.CreateVideoProcessor(&enumerator, 0)?;
            let c = &self.context;
            c.VideoProcessorSetStreamFrameFormat(&raw, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            // Otherwise drivers may "enhance" the picture.
            c.VideoProcessorSetStreamAutoProcessingMode(&raw, 0, false);
            let (bgra, nv12) = (
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            let (from, to) = match self.makes_bgra {
                true => (nv12, bgra),
                false => (bgra, nv12),
            };
            c.VideoProcessorSetStreamColorSpace1(&raw, 0, from);
            c.VideoProcessorSetOutputColorSpace1(&raw, to);
            if !self.makes_bgra {
                c.VideoProcessorSetOutputBackgroundColor(&raw, true, &black);
            }
            Ok(Processor {
                source,
                enumerator,
                raw,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MediaRuntime, adapters};
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};

    #[test]
    fn fits_without_distortion() {
        let r = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        assert_eq!(fit_inside((1920, 1200), (1728, 1080)), r(0, 0, 1728, 1080));
        assert_eq!(fit_inside((1367, 769), (1366, 768)), r(0, 0, 1366, 768));
        assert_eq!(fit_inside((800, 600), (1920, 1080)), r(240, 0, 1440, 1080));
        assert_eq!(fit_inside((3440, 1440), (1920, 1080)), r(0, 138, 1920, 802));
        assert_eq!(fit_inside((1, 5000), (1920, 1080)), r(958, 0, 2, 1080));
    }

    /// Copies a texture to the CPU. Only tests ever do this.
    fn read_back(device: &Device, t: &Nv12Texture) -> Vec<u8> {
        let (width, height) = t.size();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging = None;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: a mapped NV12 texture has `height * 3 / 2` rows of `RowPitch`
        // bytes, and is read before it is unmapped.
        unsafe {
            device
                .raw()
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .unwrap();
            let staging: ID3D11Texture2D = staging.unwrap();
            let context = device.raw().GetImmediateContext().unwrap();
            context.CopyResource(&staging, t.raw());
            context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .unwrap();
            let out = (0..height as usize * 3 / 2)
                .flat_map(|row| {
                    let start = mapped
                        .pData
                        .cast::<u8>()
                        .add(row * mapped.RowPitch as usize);
                    std::slice::from_raw_parts(start, width as usize)
                })
                .copied()
                .collect();
            context.Unmap(&staging, 0);
            out
        }
    }

    #[test]
    #[ignore = "needs a GPU"]
    fn colours_and_letterbox_are_correct() {
        let _runtime = MediaRuntime::new().unwrap();
        let device = Device::new(&adapters().unwrap()[0]).unwrap();
        // RGB, then the BT.709 limited-range values from the standard.
        for ([r, g, b], [y, u, v]) in [
            ([255, 255, 255], [235, 128, 128]),
            ([0, 0, 0], [16, 128, 128]),
            ([255, 0, 0], [63, 102, 240]),
            ([0, 255, 0], [173, 42, 26]),
            ([0, 0, 255], [32, 240, 118]),
            ([128, 128, 128], [126, 128, 128]),
        ] {
            // A 4:3 image in a 16:9 frame leaves black bars at the sides.
            let source = device
                .bgra_texture(800, 600, &[b, g, r, 255].repeat(800 * 600))
                .unwrap();
            let target = device.nv12_target(640, 360).unwrap();
            Scaler::new(&device, 640, 360)
                .unwrap()
                .convert(&source, (800, 600), &target)
                .unwrap();
            let out = read_back(&device, &target);
            let luma = |x: usize, y: usize| out[y * 640 + x];
            let uv = 640 * 360 + 90 * 640 + 320;
            let bar_uv = uv - 300;
            let checks = [
                (luma(320, 180), y),
                (out[uv], u),
                (out[uv + 1], v),
                (luma(20, 180), 16),
                (out[bar_uv], 128),
                (out[bar_uv + 1], 128),
            ];
            for (got, want) in checks {
                assert!(
                    got.abs_diff(want) <= 2,
                    "RGB {r},{g},{b}: got {got}, wanted {want}"
                );
            }
        }
    }
}
