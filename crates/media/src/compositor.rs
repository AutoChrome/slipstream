//! Draws images over one another on the GPU.

use slipstream_project::{ChromaKey, Look};
use slipstream_win::{BgraTexture, Device};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, D3D_SRV_DIMENSION_TEXTURE2D, ID3DBlob, ID3DInclude,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM,
    DXGI_SAMPLE_DESC,
};
use windows::core::{Error, PCSTR, Result, s};

use crate::VideoFrame;
use crate::video::{Pixels, Shape};

const SHADER: &str = include_str!("compositor.hlsl");

/// An image and how to draw it.
pub struct Sprite<'a> {
    pub frame: &'a VideoFrame,
    pub look: Look,
    pub key: Option<ChromaKey>,
    /// On top of the look's own opacity, for fades.
    pub opacity: f32,
    /// Only this part of the canvas is drawn on: left, top, right and bottom,
    /// from 0 to 1.
    pub window: [f32; 4],
}

/// The layout the shader expects.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Settings {
    target: [f32; 4],
    source: [f32; 4],
    key: [f32; 4],
    look: [f32; 4],
    options: [f32; 4],
    /// Whether the image has colours of its own rather than those of video.
    kind: [f32; 4],
}

/// Draws into an image of fixed size. Uses its device's state, so nothing else
/// may draw with the same device.
pub struct Compositor {
    device: Device,
    context: ID3D11DeviceContext,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    settings: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    /// Leaves out what is outside a window.
    raster: ID3D11RasterizerState,
    target: BgraTexture,
    view: ID3D11RenderTargetView,
    copy: ID3D11Texture2D,
}

fn compile(entry: PCSTR, kind: PCSTR) -> Result<Vec<u8>> {
    let mut code: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call. On success `code` is
    // a block of the length it gives, which is copied.
    unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            None,
            None,
            None::<&ID3DInclude>,
            entry,
            kind,
            0,
            0,
            &mut code,
            None,
        )?;
        let code = code.ok_or_else(Error::empty)?;
        let start = code.GetBufferPointer().cast::<u8>();
        Ok(std::slice::from_raw_parts(start, code.GetBufferSize()).to_vec())
    }
}

fn made<T>(result: Option<T>) -> Result<T> {
    result.ok_or_else(Error::empty)
}

impl Compositor {
    pub fn new(device: &Device, width: u32, height: u32) -> Result<Self> {
        let raw = device.raw();
        let (vertex_code, pixel_code) = (
            compile(s!("vertex"), s!("vs_5_0"))?,
            compile(s!("pixel"), s!("ps_5_0"))?,
        );
        let (mut vertex, mut pixel) = (None, None);
        let (mut settings, mut sampler, mut blend) = (None, None, None);
        let mut raster = None;
        let rasterizing = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: true.into(),
            ScissorEnable: true.into(),
            ..Default::default()
        };
        let mut blending = D3D11_BLEND_DESC::default();
        blending.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let sampling = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let constants = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<Settings>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        // SAFETY: every description and output lives through its call, and the
        // shader code comes from the compiler.
        let context = unsafe {
            raw.CreateVertexShader(&vertex_code, None, Some(&mut vertex))?;
            raw.CreatePixelShader(&pixel_code, None, Some(&mut pixel))?;
            raw.CreateBuffer(&constants, None, Some(&mut settings))?;
            raw.CreateSamplerState(&sampling, Some(&mut sampler))?;
            raw.CreateBlendState(&blending, Some(&mut blend))?;
            raw.CreateRasterizerState(&rasterizing, Some(&mut raster))?;
            raw.GetImmediateContext()?
        };
        let (target, view, copy) = canvas(raw, width, height)?;
        Ok(Self {
            device: device.clone(),
            context,
            vertex: made(vertex)?,
            pixel: made(pixel)?,
            settings: made(settings)?,
            sampler: made(sampler)?,
            blend: made(blend)?,
            raster: made(raster)?,
            target,
            view,
            copy,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.target.size()
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        if self.size() != (width, height) {
            (self.target, self.view, self.copy) = canvas(self.device.raw(), width, height)?;
        }
        Ok(())
    }

    /// Starts a new, black image.
    pub fn clear(&mut self) {
        // SAFETY: the view belongs to this device.
        unsafe {
            self.context
                .ClearRenderTargetView(&self.view, &[0.0, 0.0, 0.0, 1.0]);
        }
    }

    /// Starts a new image that is see-through.
    pub fn clear_all(&mut self) {
        // SAFETY: the view belongs to this device.
        unsafe {
            self.context.ClearRenderTargetView(&self.view, &[0.0; 4]);
        }
    }

    /// Draws over what is there.
    pub fn draw(&mut self, sprite: &Sprite<'_>) -> Result<()> {
        let size = self.size();
        let mut settings = settings(
            sprite.frame.shape,
            &sprite.look,
            sprite.key,
            sprite.opacity,
            size,
        );
        let c = &self.context;
        let planes = match &sprite.frame.texture {
            Pixels::Nv12(texture) => [
                Some(self.plane(texture.raw(), DXGI_FORMAT_R8_UNORM)?),
                Some(self.plane(texture.raw(), DXGI_FORMAT_R8G8_UNORM)?),
                None,
            ],
            Pixels::Bgra(texture) => {
                settings.kind[0] = 1.0;
                let picture = self.plane(texture.raw(), DXGI_FORMAT_B8G8R8A8_UNORM)?;
                [None, None, Some(picture)]
            }
        };
        let viewport = D3D11_VIEWPORT {
            Width: size.0 as f32,
            Height: size.1 as f32,
            MaxDepth: 1.0,
            ..Default::default()
        };
        let [left, top, right, bottom] = sprite.window;
        let pixel = |part: f32, whole: u32| (part.clamp(0.0, 1.0) * whole as f32).round() as i32;
        let window = RECT {
            left: pixel(left, size.0),
            top: pixel(top, size.1),
            right: pixel(right, size.0),
            bottom: pixel(bottom, size.1),
        };
        // SAFETY: every object belongs to this device, `settings` has the size
        // of its buffer, and four vertices need no vertex buffer. The planes
        // are released again, so that the texture can be written to.
        unsafe {
            c.UpdateSubresource(&self.settings, 0, None, (&raw const settings).cast(), 0, 0);
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            c.VSSetShader(&self.vertex, None);
            c.VSSetConstantBuffers(0, Some(&[Some(self.settings.clone())]));
            c.PSSetShader(&self.pixel, None);
            c.PSSetConstantBuffers(0, Some(&[Some(self.settings.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.PSSetShaderResources(0, Some(&planes));
            c.RSSetState(&self.raster);
            c.RSSetScissorRects(Some(&[window]));
            c.RSSetViewports(Some(&[viewport]));
            c.OMSetBlendState(&self.blend, None, u32::MAX);
            c.OMSetRenderTargets(Some(&[Some(self.view.clone())]), None);
            c.Draw(4, 0);
            c.PSSetShaderResources(0, Some(&[None, None, None]));
            c.OMSetRenderTargets(None, None);
        }
        Ok(())
    }

    fn plane(
        &self,
        texture: &ID3D11Texture2D,
        format: DXGI_FORMAT,
    ) -> Result<ID3D11ShaderResourceView> {
        let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                },
            },
        };
        let mut view = None;
        // SAFETY: the texture belongs to this device and can be read by
        // shaders. The first two formats select the planes of NV12.
        unsafe {
            self.device
                .raw()
                .CreateShaderResourceView(texture, Some(&desc), Some(&mut view))?;
        }
        made(view)
    }

    /// The image drawn so far.
    pub fn image(&self) -> &BgraTexture {
        &self.target
    }

    /// Copies the image to RAM, as red, green, blue and opaque alpha. Waits for
    /// the GPU to finish it.
    pub fn read(&self) -> Result<Vec<u8>> {
        self.read_as(|[b, g, r, _]| [r, g, b, 255])
    }

    /// The same, with alpha that the colours are not multiplied by.
    pub fn read_see_through(&self) -> Result<Vec<u8>> {
        self.read_as(|[b, g, r, a]| {
            let own = |c: u8| (u32::from(c) * 255 / u32::from(a).max(1)).min(255) as u8;
            [own(r), own(g), own(b), a]
        })
    }

    fn read_as(&self, convert: impl Fn([u8; 4]) -> [u8; 4]) -> Result<Vec<u8>> {
        let (width, height) = (self.size().0 as usize, self.size().1 as usize);
        let mut out = Vec::with_capacity(width * height * 4);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: both textures have one size and format. While mapped, each of
        // the `height` rows is `width * 4` readable bytes, `RowPitch` apart.
        unsafe {
            self.context.CopyResource(&self.copy, self.target.raw());
            self.context
                .Map(&self.copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            for row in 0..height {
                let start = mapped
                    .pData
                    .cast::<u8>()
                    .add(row * mapped.RowPitch as usize);
                let pixels = std::slice::from_raw_parts(start, width * 4);
                for pixel in pixels.as_chunks::<4>().0 {
                    out.extend_from_slice(&convert(*pixel));
                }
            }
            self.context.Unmap(&self.copy, 0);
        }
        Ok(out)
    }
}

/// An image to draw on, and one the CPU can read.
fn canvas(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<(BgraTexture, ID3D11RenderTargetView, ID3D11Texture2D)> {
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
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        ..Default::default()
    };
    let readable = D3D11_TEXTURE2D_DESC {
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..desc
    };
    let (mut target, mut copy, mut view) = (None, None, None);
    // SAFETY: the descriptions and outputs live through the calls.
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut target))?;
        device.CreateTexture2D(&readable, None, Some(&mut copy))?;
        let target = made(target)?;
        device.CreateRenderTargetView(&target, None, Some(&mut view))?;
        Ok((BgraTexture::from_raw(target), made(view)?, made(copy)?))
    }
}

/// Works out where the image goes and what to do to it.
fn settings(
    shape: Shape,
    look: &Look,
    key: Option<ChromaKey>,
    opacity: f32,
    canvas: (u32, u32),
) -> Settings {
    let crop = look.crop;
    let (width, height) = shape.upright_size();
    let seen = (
        width as f32 * (1.0 - crop.left - crop.right).max(0.01),
        height as f32 * (1.0 - crop.top - crop.bottom).max(0.01),
    );
    let (cw, ch) = (canvas.0 as f32, canvas.1 as f32);
    let fit = (cw / seen.0).min(ch / seen.1);
    // Sizes are rounded to whole, even numbers. A gap of only that is closed.
    let part = |size: f32, canvas: f32| match size * fit {
        fitted if canvas - fitted < 2.5 => look.scale,
        fitted => fitted / canvas * look.scale,
    };
    // Half the size, and the centre, as parts of the canvas.
    let (hw, hh) = (part(seen.0, cw) / 2.0, part(seen.1, ch) / 2.0);
    let (cx, cy) = (0.5 + look.x / 2.0, 0.5 + look.y / 2.0);
    let bit = |b: bool| f32::from(u8::from(b));
    Settings {
        target: [cx - hw, cy - hh, cx + hw, cy + hh],
        source: [crop.left, crop.top, 1.0 - crop.right, 1.0 - crop.bottom],
        key: key.map_or([0.0; 4], |k| {
            let [cb, cr] = colour_difference(k.colour, shape.is_601);
            // The strongest colours are about 0.6 from grey.
            let inner = k.tolerance * 0.6;
            [cb, cr, inner, inner + (k.softness * 0.4).max(0.004)]
        }),
        look: [
            look.brightness,
            look.contrast,
            look.saturation,
            look.opacity * opacity,
        ],
        options: [
            key.map_or(0.0, |k| k.spill),
            bit(shape.is_601),
            bit(shape.is_full_range),
            shape.turns as f32,
        ],
        kind: [0.0; 4],
    }
}

/// Cb and Cr of a colour, from -0.5 to 0.5.
fn colour_difference(colour: [u8; 3], is_601: bool) -> [f32; 2] {
    let [r, g, b] = colour.map(|v| f32::from(v) / 255.0);
    let (kr, kb) = if is_601 {
        (0.299, 0.114)
    } else {
        (0.2126, 0.0722)
    };
    let y = kr * r + (1.0 - kr - kb) * g + kb * b;
    [(b - y) / (2.0 * (1.0 - kb)), (r - y) / (2.0 * (1.0 - kr))]
}
