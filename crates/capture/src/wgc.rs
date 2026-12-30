use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use slipstream_core::Ticks;
use slipstream_win::{BgraTexture, Device, MonitorId};
use windows::Foundation::Metadata::ApiInformation;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess,
    GraphicsCaptureAccessKind, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsIconic, IsWindow};
use windows::core::{HSTRING, Interface, Result as WinResult, factory};

use crate::{CaptureError, Frame, FrameSource, Target, WindowId};

/// One being encoded, one waiting, and two for Windows to draw into.
const BUFFERS: i32 = 4;
const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;

/// Finds a window by its exact title.
pub fn find_window(title: &str) -> Option<WindowId> {
    // SAFETY: the string lives through the call; the class name is optional.
    let window = unsafe { FindWindowW(None, &HSTRING::from(title)) }.ok()?;
    Some(WindowId(window.0 as isize))
}

/// The screen that a target is on, which decides which GPU should capture it.
pub fn monitor_of(target: Target) -> MonitorId {
    match target {
        Target::Monitor(m) => m,
        Target::Window(w) => {
            // SAFETY: any handle is allowed. NEAREST always gives a screen.
            let m = unsafe { MonitorFromWindow(HWND(w.0 as _), MONITOR_DEFAULTTONEAREST) };
            MonitorId(m.0 as isize)
        }
    }
}

fn is_minimised(target: Target) -> bool {
    // SAFETY: accepts stale handles, for which it returns false.
    matches!(target, Target::Window(w) if unsafe { IsIconic(HWND(w.0 as _)) }.as_bool())
}

fn still_exists(target: Target) -> bool {
    // SAFETY: both functions accept stale handles and report them as such, and
    // `info` is writable with its size set.
    unsafe {
        match target {
            Target::Window(w) => IsWindow(Some(HWND(w.0 as _))).as_bool(),
            Target::Monitor(m) => {
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                GetMonitorInfoW(HMONITOR(m.0 as _), &mut info).as_bool()
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CaptureOptions {
    pub show_cursor: bool,
    /// Lets Windows skip work on screens much faster than this.
    pub max_fps: u32,
}

pub struct ScreenCapture {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    device: IDirect3DDevice,
    item: GraphicsCaptureItem,
    target: Target,
    size: SizeInt32,
    new_size: Option<SizeInt32>,
    closed: Arc<AtomicBool>,
    frame_token: i64,
    closed_token: i64,
}

impl ScreenCapture {
    /// Starts capturing. `wake` is called from another thread when a frame is
    /// waiting or the target has gone, and must return quickly.
    pub fn start(
        device: &Device,
        target: Target,
        options: CaptureOptions,
        wake: impl Fn() + Clone + Send + Sync + 'static,
    ) -> Result<Self, CaptureError> {
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err(CaptureError::Unsupported);
        }
        // Its size would be that of a title bar, and the recording keeps it.
        if is_minimised(target) {
            return Err(CaptureError::Minimised);
        }
        let item = capture_item(target).map_err(|_| CaptureError::TargetGone)?;
        let size = item.Size()?;
        if size.Width <= 0 || size.Height <= 0 {
            return Err(CaptureError::TargetGone);
        }
        let dxgi: IDXGIDevice = device.raw().cast()?;
        // SAFETY: `dxgi` is valid, and the result holds its own reference.
        let device: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        // "Free threaded" means no window message loop is needed.
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, FORMAT, BUFFERS, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        session.SetIsCursorCaptureEnabled(options.show_cursor)?;
        apply_optional_settings(&session, options.max_fps);

        let on_frame = wake.clone();
        let frame_token = pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            on_frame();
            Ok(())
        }))?;
        let closed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&closed);
        let closed_token = item.Closed(&TypedEventHandler::new(move |_, _| {
            flag.store(true, Ordering::Release);
            wake();
            Ok(())
        }))?;
        let capture = Self {
            pool,
            session,
            device,
            item,
            target,
            size,
            new_size: None,
            closed,
            frame_token,
            closed_token,
        };
        capture.session.StartCapture()?;
        Ok(capture)
    }

    /// Size of the target when capture started or was last resized.
    pub fn size(&self) -> (u32, u32) {
        to_pair(self.size)
    }
}

fn to_pair(s: SizeInt32) -> (u32, u32) {
    (s.Width.max(1) as u32, s.Height.max(1) as u32)
}

fn capture_item(target: Target) -> WinResult<GraphicsCaptureItem> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    // SAFETY: Windows checks both kinds of handle and fails if they are stale.
    unsafe {
        match target {
            Target::Monitor(m) => interop.CreateForMonitor(HMONITOR(m.0 as _)),
            Target::Window(w) => interop.CreateForWindow(HWND(w.0 as _)),
        }
    }
}

/// These only exist on newer versions of Windows. Capture works without them.
fn apply_optional_settings(session: &GraphicsCaptureSession, max_fps: u32) {
    let class = HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureSession");
    let has = |name: &str| {
        ApiInformation::IsPropertyPresent(&class, &HSTRING::from(name)).unwrap_or(false)
    };
    if has("IsBorderRequired") {
        // Removes the yellow outline. Windows requires asking first.
        let allowed =
            GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
                .and_then(|request| request.join());
        if allowed.is_ok() {
            let _ = session.SetIsBorderRequired(false);
        }
    }
    if has("MinUpdateInterval") {
        // The default can hold capture to about 60 fps. Asking for close to the
        // screen's own interval makes Windows miss refreshes, so this asks for
        // well under a frame and leaves the rest to the pacer.
        let quarter_frame = Ticks::PER_SECOND / i64::from(max_fps.max(1)) / 4;
        let _ = session.SetMinUpdateInterval(TimeSpan {
            duration: quarter_frame,
        });
    }
}

/// Gives the buffer back to the pool.
struct PoolFrame(Direct3D11CaptureFrame);

impl Drop for PoolFrame {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

impl FrameSource for ScreenCapture {
    fn next_frame(&mut self) -> Result<Option<Frame>, CaptureError> {
        if let Some(size) = self.new_size.take() {
            self.pool.Recreate(&self.device, FORMAT, BUFFERS, size)?;
            self.size = size;
        }
        let frame = match self.pool.TryGetNextFrame() {
            Ok(f) => PoolFrame(f),
            // An empty pool is reported as a null frame, not as a failure.
            Err(e) if e.code().is_ok() => return Ok(None),
            Err(_) if self.has_ended() => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let content = frame.0.ContentSize()?;
        if content != self.size && content.Width > 0 && content.Height > 0 {
            // Applied on the next call, once this frame's texture is taken.
            self.new_size = Some(content);
        }
        let access: IDirect3DDxgiInterfaceAccess = frame.0.Surface()?.cast()?;
        // SAFETY: a capture surface is always backed by a D3D11 texture.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        Ok(Some(Frame {
            texture: BgraTexture::from_raw(texture),
            content: to_pair(content),
            time: Ticks(frame.0.SystemRelativeTime()?.duration),
            hold: Some(Box::new(frame)),
        }))
    }

    fn has_ended(&self) -> bool {
        // The event is not always sent, for example when a program exits, so the
        // target is checked as well. Both checks are cheap.
        self.closed.load(Ordering::Acquire) || !still_exists(self.target)
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        // Failures here mean the objects are already gone.
        let _ = self.pool.RemoveFrameArrived(self.frame_token);
        let _ = self.item.RemoveClosed(self.closed_token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
