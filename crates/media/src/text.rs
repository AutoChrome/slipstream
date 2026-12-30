//! Writes text onto a see-through image, with the fonts of Windows.

use slipstream_core::Ticks;
use slipstream_project::Text;
use slipstream_win::Device;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Factory,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWriteCreateFactory,
    IDWriteFactory,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapCacheOnLoad,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{HSTRING, Result, w};

use crate::VideoFrame;
use crate::video::{Pixels, Shape};

/// The widest outline, as a part of the text's size.
const WIDEST: f32 = 0.12;
/// Text keeps this far from the sides, as a part of the width.
const MARGIN: f32 = 0.03;

/// An image of the whole frame with the text in the middle. COM has to run on
/// this thread.
pub fn text_frame(text: &Text, width: u32, height: u32, device: &Device) -> Result<VideoFrame> {
    let pixels = draw(text, width, height)?;
    Ok(VideoFrame {
        texture: Pixels::Bgra(device.bgra_texture(width, height, &pixels)?),
        shape: Shape::plain(width, height),
        pts: Ticks::ZERO,
    })
}

fn draw(text: &Text, width: u32, height: u32) -> Result<Vec<u8>> {
    let size = text.size * height as f32;
    let stride = width * 4;
    let mut pixels = vec![0; stride as usize * height as usize];
    let colour = |[r, g, b]: [u8; 3]| D2D1_COLOR_F {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: 1.0,
    };
    let content: Vec<u16> = text.content.encode_utf16().collect();
    // SAFETY: every description, string and output lives through its call, and
    // the buffer has room for `height` rows of `stride` bytes.
    unsafe {
        let imaging: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bitmap = imaging.CreateBitmap(
            width,
            height,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapCacheOnLoad,
        )?;
        let drawing: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let target = drawing.CreateWicBitmapRenderTarget(
            &bitmap,
            &D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                // One unit is one pixel.
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            },
        )?;
        let writing: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let weight = if text.is_bold {
            DWRITE_FONT_WEIGHT_BOLD
        } else {
            DWRITE_FONT_WEIGHT_NORMAL
        };
        // Windows takes another font if this one is not installed.
        let format = writing.CreateTextFormat(
            &HSTRING::from(&text.font),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size.max(1.0),
            w!(""),
        )?;
        format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        let ink = target.CreateSolidColorBrush(&colour(text.colour), None)?;
        let edge = target.CreateSolidColorBrush(&colour(text.outline_colour), None)?;
        let place = |x: f32, y: f32| D2D_RECT_F {
            left: width as f32 * MARGIN + x,
            top: y,
            right: width as f32 * (1.0 - MARGIN) + x,
            bottom: height as f32 + y,
        };
        target.BeginDraw();
        target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        for (x, y) in around(text.outline * WIDEST * size) {
            target.DrawText(
                &content,
                &format,
                &place(x, y),
                &edge,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
        target.DrawText(
            &content,
            &format,
            &place(0.0, 0.0),
            &ink,
            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            DWRITE_MEASURING_MODE_NATURAL,
        );
        target.EndDraw(None, None)?;
        bitmap.CopyPixels(std::ptr::null(), stride, &mut pixels)?;
    }
    Ok(pixels)
}

/// Points on a circle, close enough together to look like a smooth outline.
fn around(radius: f32) -> impl Iterator<Item = (f32, f32)> {
    let count = if radius < 0.25 {
        0
    } else {
        ((radius * std::f32::consts::TAU / 1.5).ceil() as usize).clamp(8, 48)
    };
    (0..count).map(move |n| {
        let turn = n as f32 / count as f32 * std::f32::consts::TAU;
        (turn.cos() * radius, turn.sin() * radius)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use slipstream_win::MediaRuntime;

    #[test]
    fn text_is_drawn_in_its_colours() {
        let _runtime = MediaRuntime::new().unwrap();
        let mut text = Text {
            content: "Hello\nthere".into(),
            colour: [255, 0, 0],
            outline_colour: [0, 0, 255],
            size: 0.3,
            ..Text::default()
        };
        // Blue, green, red and alpha.
        let count = |pixels: &[u8], wanted: [u8; 4]| {
            let pixels = pixels.as_chunks::<4>().0;
            pixels.iter().filter(|p| **p == wanted).count()
        };
        let drawn = draw(&text, 640, 360).unwrap();
        assert!(count(&drawn, [0, 0, 255, 255]) > 1000);
        assert!(count(&drawn, [255, 0, 0, 255]) > 1000);
        assert!(count(&drawn, [0; 4]) > 640 * 360 / 3);
        text.outline = 0.0;
        text.font = "No such font".into();
        let plain = draw(&text, 640, 360).unwrap();
        assert!(count(&plain, [0, 0, 255, 255]) > 1000);
        assert_eq!(count(&plain, [255, 0, 0, 255]), 0);
        // Emoji keep their own colours.
        text.content = "🎉".into();
        text.colour = [0; 3];
        let emoji = draw(&text, 640, 360).unwrap();
        let pixels = emoji.as_chunks::<4>().0;
        assert!(pixels.iter().any(|p| p[2] > 150 && p[0] < 100));
        // It is in the middle.
        let row = |y: usize| plain[y * 640 * 4..(y + 1) * 640 * 4].iter().any(|v| *v > 0);
        let rows: Vec<_> = (0..360).filter(|y| row(*y)).collect();
        let middle = (rows[0] + rows[rows.len() - 1]) / 2;
        assert!((150..210).contains(&middle), "{middle}");
    }
}
