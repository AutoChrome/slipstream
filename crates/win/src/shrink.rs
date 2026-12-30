//! Small copies of images on the GPU, for the CPU to read.

use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;
use windows::core::Result;

use crate::{BgraTexture, Device, Nv12Texture, Scaler};

/// Shrinks one image at a time, without ever waiting for the GPU.
pub struct Shrinker {
    context: ID3D11DeviceContext,
    scaler: Scaler,
    small: BgraTexture,
    readable: ID3D11Texture2D,
    is_busy: bool,
}

impl Shrinker {
    pub fn new(device: &Device, width: u32, height: u32) -> Result<Self> {
        Ok(Self {
            // SAFETY: the device is valid.
            context: unsafe { device.raw().GetImmediateContext()? },
            scaler: Scaler::to_bgra(device, width, height)?,
            small: device.bgra_target(width, height)?,
            readable: device.bgra_readable(width, height)?,
            is_busy: false,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.small.size()
    }

    /// Whether an image has been started but not read yet.
    pub fn is_busy(&self) -> bool {
        self.is_busy
    }

    /// Starts on an image. One that was not read yet is lost.
    pub fn start(&mut self, image: &Nv12Texture) -> Result<()> {
        self.scaler.shrink(image, &self.small)?;
        // SAFETY: both textures belong to this device, and have one size and
        // format. Without the flush, the GPU might not begin for a while.
        unsafe {
            self.context.CopyResource(&self.readable, self.small.raw());
            self.context.Flush();
        }
        self.is_busy = true;
        Ok(())
    }

    /// The image as red, green, blue and opaque alpha, once it is ready.
    pub fn read(&mut self) -> Result<Option<Vec<u8>>> {
        if !self.is_busy {
            return Ok(None);
        }
        let (width, height) = (self.size().0 as usize, self.size().1 as usize);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let mut out = Vec::with_capacity(width * height * 4);
        let flags = D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32;
        // SAFETY: the texture was made for reading. While mapped, each of the
        // `height` rows is `width * 4` readable bytes, `RowPitch` apart.
        unsafe {
            match self
                .context
                .Map(&self.readable, 0, D3D11_MAP_READ, flags, Some(&mut mapped))
            {
                Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
                result => result?,
            }
            for row in 0..height {
                let start = mapped
                    .pData
                    .cast::<u8>()
                    .add(row * mapped.RowPitch as usize);
                let pixels = std::slice::from_raw_parts(start, width * 4);
                for [b, g, r, _] in pixels.as_chunks::<4>().0 {
                    out.extend_from_slice(&[*r, *g, *b, 255]);
                }
            }
            self.context.Unmap(&self.readable, 0);
        }
        self.is_busy = false;
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MediaRuntime, adapters};

    #[test]
    #[ignore = "needs a GPU"]
    fn colours_survive_shrinking() {
        let _runtime = MediaRuntime::new().unwrap();
        for adapter in adapters().unwrap() {
            let Ok(device) = Device::new(&adapter) else {
                continue;
            };
            // Red on the left and blue on the right.
            let pixels: Vec<u8> = (0..1920 * 1080)
                .flat_map(|i| match i % 1920 < 960 {
                    true => [20, 30, 220, 255],
                    false => [210, 40, 25, 255],
                })
                .collect();
            let image = device.bgra_texture(1920, 1080, &pixels).unwrap();
            let encoded = device.nv12_target(1920, 1080).unwrap();
            let Ok(mut scaler) = Scaler::new(&device, 1920, 1080) else {
                continue;
            };
            if scaler.convert(&image, (1920, 1080), &encoded).is_err() {
                // Such as Windows' own software adapter.
                continue;
            }
            let mut shrinker = Shrinker::new(&device, 640, 360).unwrap();
            assert!(shrinker.read().unwrap().is_none());
            shrinker.start(&encoded).unwrap();
            let started = std::time::Instant::now();
            let small = loop {
                if let Some(small) = shrinker.read().unwrap() {
                    break small;
                }
                assert!(started.elapsed().as_secs() < 5);
                std::thread::sleep(std::time::Duration::from_millis(1));
            };
            assert!(!shrinker.is_busy());
            assert_eq!(small.len(), 640 * 360 * 4);
            for (x, wanted) in [(100, [220u8, 30, 20]), (540, [25, 40, 210])] {
                for y in [2, 180, 357] {
                    let at = (y * 640 + x) * 4;
                    let near = (0..3).all(|n| small[at + n].abs_diff(wanted[n]) <= 6);
                    assert!(near, "{:?} is not {wanted:?}", &small[at..at + 3]);
                }
            }
        }
    }
}
