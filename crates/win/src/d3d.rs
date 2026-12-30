use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, IDXGIAdapter1,
    IDXGIFactory1,
};
use windows::Win32::Media::MediaFoundation::{IMFDXGIDeviceManager, MFCreateDXGIDeviceManager};
use windows::core::{Error, Interface, Result};

/// A physical GPU.
#[derive(Debug, Clone)]
pub struct Adapter {
    raw: IDXGIAdapter1,
    pub name: String,
    pub vendor_id: u32,
    pub luid: LUID,
    /// Screens driven by this GPU. Capturing one of them and encoding on the
    /// same GPU avoids copying frames between GPUs.
    pub outputs: Vec<OutputInfo>,
}

/// Identifies a connected screen (an `HMONITOR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MonitorId(pub isize);

#[derive(Debug, Clone)]
pub struct OutputInfo {
    pub monitor: MonitorId,
    pub device_name: String,
    pub width: u32,
    pub height: u32,
}

fn from_wide(s: &[u16]) -> String {
    let len = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..len])
}

/// Turns "no more items" into `None`.
fn until_not_found<T>(r: Result<T>) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => Ok(None),
        Err(e) => Err(e),
    }
}

/// Lists the hardware GPUs.
pub fn adapters() -> Result<Vec<Adapter>> {
    // SAFETY: no arguments; the returned interface is reference counted.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let mut found = vec![];
    for i in 0.. {
        // SAFETY: any index is allowed; one past the end gives NOT_FOUND.
        let Some(raw) = until_not_found(unsafe { factory.EnumAdapters1(i) })? else {
            break;
        };
        // SAFETY: `raw` is a valid adapter.
        let desc = unsafe { raw.GetDesc1()? };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let mut outputs = vec![];
        for j in 0.. {
            // SAFETY: as for `EnumAdapters1`.
            let Some(output) = until_not_found(unsafe { raw.EnumOutputs(j) })? else {
                break;
            };
            // SAFETY: `output` is a valid output.
            let o = unsafe { output.GetDesc()? };
            let r = o.DesktopCoordinates;
            outputs.push(OutputInfo {
                monitor: MonitorId(o.Monitor.0 as isize),
                device_name: from_wide(&o.DeviceName),
                width: r.right.abs_diff(r.left),
                height: r.bottom.abs_diff(r.top),
            });
        }
        found.push(Adapter {
            raw,
            name: from_wide(&desc.Description),
            vendor_id: desc.VendorId,
            luid: desc.AdapterLuid,
            outputs,
        });
    }
    Ok(found)
}

/// A Direct3D 11 device that Media Foundation may use from its own threads.
#[derive(Debug, Clone)]
pub struct Device {
    raw: ID3D11Device,
    luid: LUID,
}

impl Device {
    pub fn new(adapter: &Adapter) -> Result<Self> {
        let mut raw: Option<ID3D11Device> = None;
        // SAFETY: `raw` outlives the call, and UNKNOWN is the required driver
        // type when an adapter is given.
        unsafe {
            D3D11CreateDevice(
                &adapter.raw,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut raw),
                None,
                None,
            )?;
        }
        let raw = raw.ok_or_else(Error::empty)?;
        // Encoders call into the device from driver threads.
        // SAFETY: `raw` is a valid device; the previous setting is not needed.
        let _ = unsafe {
            raw.cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true)
        };
        Ok(Self {
            raw,
            luid: adapter.luid,
        })
    }

    pub fn raw(&self) -> &ID3D11Device {
        &self.raw
    }

    /// Lets Media Foundation use this device for decoding and encoding.
    pub fn manager(&self) -> Result<IMFDXGIDeviceManager> {
        let (mut token, mut manager) = (0, None);
        // SAFETY: both out-pointers are live locals, and `token` came from the
        // manager being reset.
        unsafe {
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager: IMFDXGIDeviceManager = manager.ok_or_else(Error::empty)?;
            manager.ResetDevice(&self.raw, token)?;
            Ok(manager)
        }
    }

    pub fn luid(&self) -> LUID {
        self.luid
    }

    /// Creates an empty texture for [`crate::Scaler`] to draw into.
    ///
    /// # Panics
    /// If the dimensions are odd.
    pub fn nv12_target(&self, width: u32, height: u32) -> Result<Nv12Texture> {
        assert!(
            width.is_multiple_of(2) && height.is_multiple_of(2),
            "NV12 needs even dimensions"
        );
        let raw = self.texture(width, height, DXGI_FORMAT_NV12, None)?;
        Ok(Nv12Texture { raw, width, height })
    }

    /// Creates a BGRA texture like the ones screen capture produces.
    ///
    /// # Panics
    /// If `pixels` is not `width * height * 4` bytes.
    pub fn bgra_texture(&self, width: u32, height: u32, pixels: &[u8]) -> Result<BgraTexture> {
        assert_eq!(pixels.len(), width as usize * height as usize * 4);
        let raw = self.texture(
            width,
            height,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            Some((pixels, width * 4)),
        )?;
        Ok(BgraTexture::from_raw(raw))
    }

    /// Creates an empty texture for [`crate::Shrinker`] to draw into.
    pub(crate) fn bgra_target(&self, width: u32, height: u32) -> Result<BgraTexture> {
        let raw = self.texture(width, height, DXGI_FORMAT_B8G8R8A8_UNORM, None)?;
        Ok(BgraTexture::from_raw(raw))
    }

    /// Creates a texture that can only be copied to, and read by the CPU.
    pub(crate) fn bgra_readable(&self, width: u32, height: u32) -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut raw = None;
        // SAFETY: `desc` and `raw` live through the call.
        unsafe { self.raw.CreateTexture2D(&desc, None, Some(&mut raw))? };
        raw.ok_or_else(Error::empty)
    }

    /// Creates a texture in the format encoders accept. `pixels` is the Y plane
    /// followed by the interleaved UV plane, with no padding.
    ///
    /// # Panics
    /// If the dimensions are odd or `pixels` has the wrong length.
    pub fn nv12_texture(&self, width: u32, height: u32, pixels: &[u8]) -> Result<Nv12Texture> {
        assert!(
            width.is_multiple_of(2) && height.is_multiple_of(2),
            "NV12 needs even dimensions"
        );
        assert_eq!(pixels.len(), width as usize * height as usize * 3 / 2);
        let raw = self.texture(width, height, DXGI_FORMAT_NV12, Some((pixels, width)))?;
        Ok(Nv12Texture { raw, width, height })
    }

    /// Callers must pass initial data that covers the whole texture at the
    /// given row pitch, which is why this is private.
    fn texture(
        &self,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        initial: Option<(&[u8], u32)>,
    ) -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let data = initial.map(|(pixels, pitch)| D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: pitch,
            SysMemSlicePitch: 0,
        });
        let mut raw = None;
        // SAFETY: `desc`, `data` and the pixels live through the call, and the
        // public callers have checked that the pixels cover the texture.
        unsafe {
            self.raw.CreateTexture2D(
                &desc,
                data.as_ref().map(std::ptr::from_ref),
                Some(&mut raw),
            )?
        };
        raw.ok_or_else(Error::empty)
    }
}

/// A captured image on the GPU.
#[derive(Debug, Clone)]
pub struct BgraTexture {
    raw: ID3D11Texture2D,
    width: u32,
    height: u32,
}

impl BgraTexture {
    pub fn from_raw(raw: ID3D11Texture2D) -> Self {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `raw` is valid and `desc` is writable.
        unsafe { raw.GetDesc(&mut desc) };
        Self {
            raw,
            width: desc.Width,
            height: desc.Height,
        }
    }

    pub fn raw(&self) -> &ID3D11Texture2D {
        &self.raw
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

#[derive(Debug, Clone)]
pub struct Nv12Texture {
    raw: ID3D11Texture2D,
    width: u32,
    height: u32,
}

impl Nv12Texture {
    pub fn raw(&self) -> &ID3D11Texture2D {
        &self.raw
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}
