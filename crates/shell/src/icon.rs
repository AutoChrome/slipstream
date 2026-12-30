//! Icons of programs.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HICON, ICONINFO, PrivateExtractIconsW,
};

const SIZE: usize = 48;

/// A square picture.
pub struct ProgramIcon {
    pub size: usize,
    /// Red, green, blue and opacity, from the top left.
    pub pixels: Vec<u8>,
}

/// The icon in a program's file, if it has one.
pub fn program_icon(program: &Path) -> Option<ProgramIcon> {
    let mut path = [0u16; 260];
    let text: Vec<u16> = program.as_os_str().encode_wide().collect();
    // The last place has to stay zero.
    if text.len() >= path.len() {
        return None;
    }
    path[..text.len()].copy_from_slice(&text);
    let mut icon = [HICON::default()];
    let size = SIZE as i32;
    // SAFETY: the path ends with a zero, and there is room for the one icon
    // that is asked for. The icon is destroyed once, after its last use.
    let pixels = unsafe {
        let count = PrivateExtractIconsW(&path, 0, size, size, Some(&mut icon), None, 0);
        if count != 1 || icon[0].is_invalid() {
            return None;
        }
        let pixels = pixels_of(icon[0]);
        let _ = DestroyIcon(icon[0]);
        pixels?
    };
    Some(ProgramIcon { size: SIZE, pixels })
}

/// # Safety
/// `icon` must be a live icon.
unsafe fn pixels_of(icon: HICON) -> Option<Vec<u8>> {
    let mut parts = ICONINFO::default();
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE as i32,
            // Negative means from the top.
            biHeight: -(SIZE as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0u8; SIZE * SIZE * 4];
    // SAFETY: the caller vouches for the icon. The buffer holds as many lines
    // of 32-bit pixels as are asked for, and the two bitmaps that
    // `GetIconInfo` makes, and the device context, are each released once.
    let lines = unsafe {
        GetIconInfo(icon, &mut parts).ok()?;
        let context = CreateCompatibleDC(None);
        let lines = GetDIBits(
            context,
            parts.hbmColor,
            0,
            SIZE as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(context);
        let _ = DeleteObject(parts.hbmColor.into());
        let _ = DeleteObject(parts.hbmMask.into());
        lines
    };
    if lines != SIZE as i32 {
        return None;
    }
    // Old icons have no opacity of their own.
    let is_solid = pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0);
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        if is_solid {
            pixel[3] = 255;
        }
    }
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_have_icons() {
        let windows = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let icon = program_icon(&windows.join("explorer.exe")).unwrap();
        assert_eq!(icon.pixels.len(), icon.size * icon.size * 4);
        assert!(icon.pixels.chunks(4).any(|p| p[3] == 255));
        assert!(program_icon(Path::new("C:\\not there.exe")).is_none());
        assert!(program_icon(Path::new(&"x".repeat(400))).is_none());
    }
}
