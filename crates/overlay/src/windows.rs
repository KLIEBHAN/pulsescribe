//! Native Windows 60 FPS non-activating floating overlay (Win32 layered window + Direct2D/DirectWrite).
//!
//! Every `unsafe` Win32/COM call in `crates/overlay` on Windows is isolated to this module.
//! - Uses `WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT`
//!   with `ShowWindow(SW_SHOWNOACTIVATE)` and `WM_MOUSEACTIVATE -> MA_NOACTIVATE` for zero focus steal.
//! - Click-through by default; clears `WS_EX_TRANSPARENT` only while an error can be clicked.
//! - Per-pixel alpha rounded corners via Direct2D `ID2D1DCRenderTarget` + DirectWrite +
//!   `UpdateLayeredWindow` with reusable DIB surface, solid/gradient brushes, and UTF-16 scratch buffer.
//! - Automatic `D2DERR_RECREATE_TARGET` recovery, destination-monitor DPI scaling (`GetDpiForMonitor`
//!   + `WM_DPICHANGED`), DirectWrite ellipsis trimming, and 0 FPS / 0 wakeups when idle or settled.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::size_of;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use pulsescribe_core::animation::{BAR_GAP, BAR_WIDTH};
use pulsescribe_core::overlay_style::{
    clock_width, compute_overlay_layout, hex_to_rgb, OverlayAction, OverlayBarMode, OverlayIcon,
    OverlayLayoutParams, BACKGROUND_COLOR, BAR_AREA_WIDTH, BODY_FONT_SIZE, BODY_PADDING_TOP,
    BODY_WIDTH, BORDER_COLOR, BUTTON_COLOR, BUTTON_CORNER_RADIUS, BUTTON_HEIGHT, BUTTON_PADDING_H,
    BUTTON_TEXT_COLOR, DISMISS_SIZE, DIVIDER_COLOR, LINE_HEIGHT, LIVE_TEXT_LINE_HEIGHT,
    META_FONT_SIZE, MUTED_TEXT_COLOR, OVERLAY_CORNER_RADIUS, OVERLAY_PADDING_H, OVERLAY_WIDTH,
    PHASE_STEP_GAP, PHASE_STEP_WIDTH, SHIMMER_ACTIVE_STEP_COLOR, SHIMMER_BAND_WIDTH,
    SHIMMER_HIGHLIGHT_COLOR, SHIMMER_MAX_FPS, SHIMMER_PERIOD_SECONDS, STATUS_ICON_SIZE,
    STATUS_ROW_HEIGHT, TEXT_COLOR, TEXT_FONT_SIZE,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, COLORREF, D2DERR_RECREATE_TARGET, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
    RECT, SIZE, WAIT_FAILED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1LinearGradientBrush,
    ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_REGULAR, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW,
    MonitorFromPoint, MonitorFromWindow, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, HMONITOR,
    MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, INFINITE};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetWindowLongPtrW, GetWindowRect, IsWindow, KillTimer, LoadCursorW,
    MsgWaitForMultipleObjectsEx, PeekMessageW, PostQuitMessage, RegisterClassExW, SetCursor,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage,
    UnregisterClassW, UpdateLayeredWindow, GWLP_USERDATA, GWL_EXSTYLE, HWND_TOPMOST, IDC_ARROW,
    IDC_HAND, MA_NOACTIVATE, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT,
    SPI_GETCLIENTAREAANIMATION, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE,
    SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, ULW_ALPHA, WM_DESTROY, WM_DPICHANGED,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_NCDESTROY, WM_QUIT, WM_SETCURSOR, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::model::{
    OverlayActionEvent, OverlayBody, OverlayCommand, OverlayModel, OverlaySnapshot, OverlayText,
    OverlayTimerMode,
};
use crate::{OverlayHandle, OverlaySink};

/// Distance above the Windows taskbar work-area edge (in DIPs).
const WINDOWS_MARGIN_BOTTOM_DIPS: f64 = 60.0;

/// Transparent border of the window around the card that holds its shadow (in DIPs).
const SHADOW_MARGIN: f32 = 24.0;
const SHADOW_OFFSET_Y: f32 = 6.0;
const SHADOW_OPACITY: f32 = 0.35;

const TEXT_FONT: PCWSTR = w!("Segoe UI");
/// Icon font that ships with Windows 10 and 11.
const ICON_FONT: PCWSTR = w!("Segoe MDL2 Assets");
const DISMISS_GLYPH: &str = "\u{E711}";
const DISMISS_GLYPH_SIZE: f32 = 12.0;
/// Baseline that centers 15 px Segoe UI in [`LIVE_TEXT_LINE_HEIGHT`].
const LIVE_TEXT_BASELINE: f32 = 17.0;

const TIMER_ANIM_ID: usize = 1;
const TIMER_SHIMMER_ID: usize = 2;
const TIMER_CLOCK_ID: usize = 3;
const TIMER_RETRY_PAINT_ID: usize = 4;
const CLOCK_INTERVAL_MS: u32 = 1000;
const SHIMMER_INTERVAL_MS: u32 = 1000 / SHIMMER_MAX_FPS;
const RETRY_PAINT_INTERVAL_MS: u32 = 100;
const MAX_PAINT_RETRIES: u8 = 20;

static CLASS_SEQ: AtomicIsize = AtomicIsize::new(1);

type ActionCallback = Arc<dyn Fn(OverlayActionEvent) + Send + Sync>;

#[derive(Debug, Clone, Copy)]
struct DipRect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl DipRect {
    fn contains(self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }

    fn inflated(self, pad: f32) -> Self {
        Self {
            left: self.left - pad,
            top: self.top - pad,
            right: self.right + pad,
            bottom: self.bottom + pad,
        }
    }

    fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }

    fn rounded(self, radius: f32) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT {
            rect: self.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        }
    }

    /// Rectangle of a control that is vertically centered around `center_y`.
    fn centered(x: f64, center_y: f32, width: f64, height: f64) -> Self {
        let top = center_y - height as f32 / 2.0;
        Self {
            left: x as f32,
            top,
            right: (x + width) as f32,
            bottom: top + height as f32,
        }
    }
}

/// Kernel auto-reset event handle used to wake the Win32 UI loop without relying on
/// `PostMessageW`'s per-thread message queue quota.
struct WakeEvent(HANDLE);

// SAFETY: A Win32 event `HANDLE` created via `CreateEventW` is kernel-synchronized and safe to
// signal (`SetEvent`) and wait on (`MsgWaitForMultipleObjectsEx`) across threads until closed.
#[allow(unsafe_code)]
unsafe impl Send for WakeEvent {}
// SAFETY: Concurrent `SetEvent` and wait calls on a valid Win32 event `HANDLE` are synchronized by
// the Windows kernel.
#[allow(unsafe_code)]
unsafe impl Sync for WakeEvent {}

impl WakeEvent {
    fn new() -> Result<Self, String> {
        // SAFETY: Creating an unnamed auto-reset kernel event with default security attributes has
        // no pointer preconditions.
        #[allow(unsafe_code)]
        let handle = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|err| format!("CreateEventW failed: {err}"))?;
        Ok(Self(handle))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }

    fn signal(&self) -> bool {
        // SAFETY: `self.0` is a live kernel event handle owned by `Self` until `Drop`.
        #[allow(unsafe_code)]
        let res = unsafe { SetEvent(self.0) };
        res.is_ok()
    }
}

impl Drop for WakeEvent {
    fn drop(&mut self) {
        // SAFETY: `self.0` is uniquely owned by `WakeEvent` and closed exactly once on drop.
        #[allow(unsafe_code)]
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct QueueInner {
    commands: VecDeque<OverlayCommand>,
    closed: bool,
    signaled: bool,
}

struct SharedQueue {
    inner: Mutex<QueueInner>,
    has_pending: AtomicBool,
    wake: WakeEvent,
}

impl SharedQueue {
    fn new() -> Result<Self, String> {
        Ok(Self {
            inner: Mutex::new(QueueInner {
                commands: VecDeque::new(),
                closed: false,
                signaled: false,
            }),
            has_pending: AtomicBool::new(false),
            wake: WakeEvent::new()?,
        })
    }

    fn wake_handle(&self) -> HANDLE {
        self.wake.raw()
    }

    fn has_pending(&self) -> bool {
        self.has_pending.load(Ordering::Acquire)
    }

    fn push(&self, cmd: OverlayCommand) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return;
        }
        if matches!(cmd, OverlayCommand::AudioLevel(_))
            && matches!(inner.commands.back(), Some(OverlayCommand::AudioLevel(_)))
        {
            let _ = inner.commands.pop_back();
        }
        inner.commands.push_back(cmd);
        self.has_pending.store(true, Ordering::Release);
        // Coalesce kernel wakeups while signaled; retry automatically if a prior signal failed.
        if !inner.signaled && self.wake.signal() {
            inner.signaled = true;
        }
    }

    fn drain(&self) -> Vec<OverlayCommand> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.signaled = false;
        self.has_pending.store(false, Ordering::Release);
        inner.commands.drain(..).collect()
    }

    fn close(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.closed = true;
        inner.signaled = false;
        inner.commands.clear();
        self.has_pending.store(false, Ordering::Release);
    }
}

struct WindowsOverlaySink {
    queue: Arc<SharedQueue>,
}

impl OverlaySink for WindowsOverlaySink {
    fn send(&self, cmd: OverlayCommand) {
        self.queue.push(cmd);
    }
}

/// Native Windows Direct2D/DirectWrite overlay running on a dedicated Win32 message-loop thread.
///
/// Dropping `WindowsOverlay` posts [`OverlayCommand::Shutdown`] and joins the UI thread cleanly
/// (skipping `join` if dropped synchronously from inside an overlay action callback).
pub struct WindowsOverlay {
    handle: OverlayHandle,
    thread: Option<JoinHandle<()>>,
}

impl WindowsOverlay {
    /// Spawn the Windows overlay UI thread and return `(WindowsOverlay, OverlayHandle)`.
    pub fn spawn(
        on_action: impl Fn(OverlayActionEvent) + Send + Sync + 'static,
    ) -> Result<(Self, OverlayHandle), String> {
        let queue = Arc::new(SharedQueue::new()?);
        let handle = OverlayHandle::from_sink(Arc::new(WindowsOverlaySink {
            queue: Arc::clone(&queue),
        }));
        let action_cb: ActionCallback = Arc::new(on_action);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

        let thread = thread::Builder::new()
            .name("pulsescribe-overlay-win".to_owned())
            .spawn(move || {
                run_win32_overlay_thread(queue, action_cb, ready_tx);
            })
            .map_err(|err| format!("failed to spawn Windows overlay thread: {err}"))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok((
                Self {
                    handle: handle.clone(),
                    thread: Some(thread),
                },
                handle,
            )),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err("Windows overlay thread exited before completing initialization".to_owned())
            }
        }
    }

    /// Return a cloneable handle for pushing daemon events to this overlay.
    pub fn handle(&self) -> OverlayHandle {
        self.handle.clone()
    }
}

impl Drop for WindowsOverlay {
    fn drop(&mut self) {
        self.handle.shutdown();
        if let Some(thread) = self.thread.take() {
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

struct ComGuard;

impl ComGuard {
    fn init() -> Result<Self, String> {
        // SAFETY: Initializes COM on the dedicated overlay UI thread; paired with `CoUninitialize`
        // in `Drop` on the same thread.
        #[allow(unsafe_code)]
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_err() {
            return Err(format!("CoInitializeEx failed: {hr:?}"));
        }
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: Matches the successful `CoInitializeEx` call on this thread after all COM objects
        // have been dropped.
        #[allow(unsafe_code)]
        unsafe {
            CoUninitialize();
        }
    }
}

struct LayeredSurface {
    hdc: HDC,
    bitmap: HBITMAP,
    prev_obj: HGDIOBJ,
    width_px: i32,
    height_px: i32,
}

impl LayeredSurface {
    fn ensure(slot: &mut Option<Self>, width_px: i32, height_px: i32) -> Result<&Self, String> {
        let width_px = width_px.max(1);
        let height_px = height_px.max(1);
        let needs_recreate = match slot.as_ref() {
            Some(existing) => existing.width_px != width_px || existing.height_px != height_px,
            None => true,
        };
        if needs_recreate {
            *slot = None;
            // SAFETY: Passing `None` creates a screen-compatible memory DC owned by this thread.
            #[allow(unsafe_code)]
            let hdc = unsafe { CreateCompatibleDC(None) };
            if hdc.is_invalid() {
                return Err("CreateCompatibleDC failed".to_owned());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width_px,
                    // Negative height selects top-down DIB matching Direct2D's top-left origin.
                    biHeight: -height_px,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            // SAFETY: `hdc` is a valid memory DC, `bmi` is properly initialized, and `bits` is a
            // valid out-pointer for the DIB pixel buffer.
            #[allow(unsafe_code)]
            let bitmap_res =
                unsafe { CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) };
            let bitmap = match bitmap_res {
                Ok(bmp) => bmp,
                Err(err) => {
                    // SAFETY: `hdc` was created above and has no selected bitmap yet.
                    #[allow(unsafe_code)]
                    unsafe {
                        let _ = DeleteDC(hdc);
                    }
                    return Err(format!("CreateDIBSection failed: {err}"));
                }
            };
            // SAFETY: Both `hdc` and `bitmap` are valid GDI handles created above on this thread.
            #[allow(unsafe_code)]
            let prev_obj = unsafe { SelectObject(hdc, bitmap.into()) };
            if prev_obj.is_invalid() {
                // SAFETY: `bitmap` was not selected into `hdc`, so both handles can be deleted.
                #[allow(unsafe_code)]
                unsafe {
                    let _ = DeleteObject(bitmap.into());
                    let _ = DeleteDC(hdc);
                }
                return Err("SelectObject failed for layered DIB surface".to_owned());
            }
            *slot = Some(Self {
                hdc,
                bitmap,
                prev_obj,
                width_px,
                height_px,
            });
        }
        slot.as_ref()
            .ok_or_else(|| "layered surface was not initialized".to_owned())
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        // SAFETY: Restores the original GDI object into `self.hdc` before deleting our DIB and DC.
        #[allow(unsafe_code)]
        unsafe {
            let _ = SelectObject(self.hdc, self.prev_obj);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.hdc);
        }
    }
}

struct TargetResources {
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    /// Constant [`MUTED_TEXT_COLOR`] for the tail of an [`OverlayText`].
    muted_brush: ID2D1SolidColorBrush,
    shimmer_brush: ID2D1LinearGradientBrush,
}

impl TargetResources {
    fn create(d2d_factory: &ID2D1Factory) -> Result<Self, String> {
        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        // SAFETY: `d2d_factory` is a valid single-threaded Direct2D factory on this COM STA thread.
        #[allow(unsafe_code)]
        let target = unsafe { d2d_factory.CreateDCRenderTarget(&rt_props) }
            .map_err(|err| format!("CreateDCRenderTarget failed: {err}"))?;

        let text_color = color_from_hex(TEXT_COLOR, 1.0);
        // SAFETY: `target` is a valid `ID2D1DCRenderTarget` and `text_color` is a valid color struct.
        #[allow(unsafe_code)]
        let brush = unsafe { target.CreateSolidColorBrush(&text_color, None) }
            .map_err(|err| format!("CreateSolidColorBrush failed: {err}"))?;
        let muted_color = color_from_hex(MUTED_TEXT_COLOR, 1.0);
        // SAFETY: `target` is a valid `ID2D1DCRenderTarget` and `muted_color` is a valid color struct.
        #[allow(unsafe_code)]
        let muted_brush = unsafe { target.CreateSolidColorBrush(&muted_color, None) }
            .map_err(|err| format!("CreateSolidColorBrush failed: {err}"))?;

        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: color_from_hex(SHIMMER_HIGHLIGHT_COLOR, 0.0),
            },
            D2D1_GRADIENT_STOP {
                position: 0.5,
                color: color_from_hex(SHIMMER_HIGHLIGHT_COLOR, 0.92),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: color_from_hex(SHIMMER_HIGHLIGHT_COLOR, 0.0),
            },
        ];
        // SAFETY: `stops` is a valid slice of gradient stops for `target`.
        #[allow(unsafe_code)]
        let shimmer_stops = unsafe {
            target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
        }
        .map_err(|err| format!("CreateGradientStopCollection failed: {err}"))?;

        let grad_props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default();
        // SAFETY: `shimmer_stops` was created by `target` above.
        #[allow(unsafe_code)]
        let shimmer_brush =
            unsafe { target.CreateLinearGradientBrush(&grad_props, None, &shimmer_stops) }
                .map_err(|err| format!("CreateLinearGradientBrush failed: {err}"))?;

        Ok(Self {
            target,
            brush,
            muted_brush,
            shimmer_brush,
        })
    }
}

struct D2dResources {
    d2d_factory: ID2D1Factory,
    rt: TargetResources,
    dwrite_factory: IDWriteFactory,
    /// Status row: running step, or name of the outcome below an error message.
    text_format: IDWriteTextFormat,
    /// Status row: outcome followed by its detail.
    outcome_format: IDWriteTextFormat,
    live_text_format: IDWriteTextFormat,
    message_format: IDWriteTextFormat,
    meta_format: IDWriteTextFormat,
    button_format: IDWriteTextFormat,
    icon_format: IDWriteTextFormat,
    dismiss_format: IDWriteTextFormat,
}

impl D2dResources {
    fn new() -> Result<Self, String> {
        // SAFETY: COM is initialized on this thread by `ComGuard`; creating a single-threaded
        // Direct2D factory has no additional preconditions.
        #[allow(unsafe_code)]
        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
                .map_err(|err| format!("D2D1CreateFactory failed: {err}"))?;

        let rt = TargetResources::create(&d2d_factory)?;

        // SAFETY: COM is initialized on this thread by `ComGuard`; creating a shared DirectWrite
        // factory returns a valid COM interface or an error.
        #[allow(unsafe_code)]
        let dwrite_factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
                .map_err(|err| format!("DWriteCreateFactory failed: {err}"))?;

        let format = |font, size, weight, align| {
            create_text_format(&dwrite_factory, font, size, weight, align)
        };
        let text_format = format(
            TEXT_FONT,
            TEXT_FONT_SIZE as f32,
            DWRITE_FONT_WEIGHT_REGULAR,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let outcome_format = format(
            TEXT_FONT,
            TEXT_FONT_SIZE as f32,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        for fmt in [&text_format, &outcome_format] {
            trim_with_ellipsis(&dwrite_factory, fmt);
        }
        let live_text_format = format(
            TEXT_FONT,
            BODY_FONT_SIZE as f32,
            DWRITE_FONT_WEIGHT_REGULAR,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let message_format = format(
            TEXT_FONT,
            BODY_FONT_SIZE as f32,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        // SAFETY: Both `live_text_format` and `message_format` are valid `IDWriteTextFormat` COM
        // objects created above; all enum and spacing parameters are valid DirectWrite constants.
        #[allow(unsafe_code)]
        unsafe {
            live_text_format
                .SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)
                .map_err(|err| format!("SetParagraphAlignment(live) failed: {err}"))?;
            live_text_format
                .SetLineSpacing(
                    DWRITE_LINE_SPACING_METHOD_UNIFORM,
                    LIVE_TEXT_LINE_HEIGHT as f32,
                    LIVE_TEXT_BASELINE,
                )
                .map_err(|err| format!("SetLineSpacing(live) failed: {err}"))?;
            message_format
                .SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)
                .map_err(|err| format!("SetParagraphAlignment(message) failed: {err}"))?;
            message_format
                .SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)
                .map_err(|err| format!("SetWordWrapping(message) failed: {err}"))?;
        }
        let meta_format = format(
            TEXT_FONT,
            META_FONT_SIZE as f32,
            DWRITE_FONT_WEIGHT_REGULAR,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        )?;
        let button_format = format(
            TEXT_FONT,
            TEXT_FONT_SIZE as f32,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_TEXT_ALIGNMENT_CENTER,
        )?;
        let icon_format = format(
            ICON_FONT,
            STATUS_ICON_SIZE as f32,
            DWRITE_FONT_WEIGHT_REGULAR,
            DWRITE_TEXT_ALIGNMENT_CENTER,
        )?;
        let dismiss_format = format(
            ICON_FONT,
            DISMISS_GLYPH_SIZE,
            DWRITE_FONT_WEIGHT_REGULAR,
            DWRITE_TEXT_ALIGNMENT_CENTER,
        )?;

        Ok(Self {
            d2d_factory,
            rt,
            dwrite_factory,
            text_format,
            outcome_format,
            live_text_format,
            message_format,
            meta_format,
            button_format,
            icon_format,
            dismiss_format,
        })
    }

    /// Lay out a text whose tail is muted and has its own font size.
    fn styled_layout(
        &self,
        format: &IDWriteTextFormat,
        text: &OverlayText,
        muted_font_size: f64,
        width: f64,
        height: f64,
        utf16_scratch: &mut Vec<u16>,
    ) -> Option<IDWriteTextLayout> {
        utf16_scratch.clear();
        utf16_scratch.extend(text.text.encode_utf16());
        let length = utf16_scratch.len();
        let tail = DWRITE_TEXT_RANGE {
            startPosition: text.muted_start as u32,
            length: length.saturating_sub(text.muted_start) as u32,
        };
        // SAFETY: `dwrite_factory`, `format`, and `self.rt.muted_brush` are valid COM interfaces
        // owned by `self` on this UI thread, and `utf16_scratch` is a valid UTF-16 slice.
        #[allow(unsafe_code)]
        unsafe {
            let layout = self
                .dwrite_factory
                .CreateTextLayout(utf16_scratch, format, width as f32, height as f32)
                .ok()?;
            if tail.length > 0 {
                let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT_REGULAR, tail);
                let _ = layout.SetFontSize(muted_font_size as f32, tail);
                let _ = layout.SetDrawingEffect(&self.rt.muted_brush, tail);
            }
            Some(layout)
        }
    }

    /// Draw a text of one color; `format` aligns it inside `rect`.
    // SAFETY: Caller must invoke this strictly between `self.rt.target.BeginDraw()` and
    // `EndDraw()` on the overlay UI thread.
    #[allow(unsafe_code)]
    unsafe fn draw_text(
        &self,
        format: &IDWriteTextFormat,
        text: &str,
        rect: DipRect,
        color_hex: &str,
        utf16_scratch: &mut Vec<u16>,
    ) {
        utf16_scratch.clear();
        utf16_scratch.extend(text.encode_utf16());
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        if let Ok(layout) =
            self.dwrite_factory
                .CreateTextLayout(utf16_scratch, format, width, height)
        {
            let (target, brush) = (&self.rt.target, &self.rt.brush);
            draw_layout(target, &layout, brush, rect.left, rect.top, color_hex);
        }
    }

    fn recreate_target(&mut self) -> bool {
        match TargetResources::create(&self.d2d_factory) {
            Ok(rt) => {
                self.rt = rt;
                true
            }
            Err(_) => false,
        }
    }
}

enum DrainOutcome {
    Continue,
    DestroyWindow,
}

struct PresentedFrameMeta {
    dpi: u32,
    /// Button of the presented frame and what it opens.
    button_hit: Option<(DipRect, OverlayAction)>,
    dismiss_hit_rect: Option<DipRect>,
}

struct WindowState {
    hwnd: HWND,
    queue: Arc<SharedQueue>,
    on_action: ActionCallback,
    model: OverlayModel,
    d2d: D2dResources,
    surface: Option<LayeredSurface>,
    utf16_scratch: Vec<u16>,
    last_snapshot: Option<OverlaySnapshot>,
    last_dpi: u32,
    animations_enabled: bool,
    anim_timer_mode: OverlayTimerMode,
    shimmer_timer_active: bool,
    shimmer_origin: Instant,
    clock_timer_active: bool,
    retry_timer_active: bool,
    paint_retry_attempts: u8,
    pending_retry_dpi: Option<u32>,
    target_needs_recreate: bool,
    is_visible: bool,
    is_interactive: bool,
    button_hit: Option<(DipRect, OverlayAction)>,
    dismiss_hit_rect: Option<DipRect>,
    shutting_down: bool,
}

impl WindowState {
    /// Drain queued commands and return whether the caller must invoke `DestroyWindow` AFTER
    /// releasing its `RefMut<WindowState>` borrow.
    fn drain_and_apply(&mut self) -> DrainOutcome {
        if self.shutting_down {
            return DrainOutcome::Continue;
        }
        let commands = self.queue.drain();
        if commands.is_empty() {
            return DrainOutcome::Continue;
        }
        let now = Instant::now();
        let mut any_visual_change = false;
        for cmd in commands {
            any_visual_change |= self.model.apply_command_mut(cmd, now, |line| {
                let width = measure_text_width(
                    &self.d2d.dwrite_factory,
                    &self.d2d.live_text_format,
                    line,
                    &mut self.utf16_scratch,
                );
                width <= BODY_WIDTH as f32
            });
        }

        if self.model.is_shutdown() {
            self.prepare_shutdown();
            return DrainOutcome::DestroyWindow;
        }

        if any_visual_change {
            let snap = self.model.snapshot(now);
            self.apply_snapshot(snap, now);
        } else {
            // AudioLevel-only batch: wake or pace wave timer without redrawing D2D prematurely.
            self.sync_anim_timer(self.model.timer_mode());
        }
        DrainOutcome::Continue
    }

    /// Stop timers, close and drain the queue, and hide the window; `DestroyWindow` is called by
    /// the caller only after the `RefMut<WindowState>` borrow is dropped so `WM_NCDESTROY` never
    /// aliases.
    fn prepare_shutdown(&mut self) {
        if self.shutting_down {
            return;
        }
        self.shutting_down = true;
        self.queue.close();
        self.stop_all_timers();
        // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
        #[allow(unsafe_code)]
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn apply_snapshot(&mut self, snap: OverlaySnapshot, now: Instant) {
        if !snap.visible {
            self.stop_all_timers();
            self.button_hit = None;
            self.dismiss_hit_rect = None;
            self.set_interactive(false);
            if self.is_visible {
                // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
                #[allow(unsafe_code)]
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.is_visible = false;
            }
            self.last_snapshot = Some(snap);
            return;
        }

        self.animations_enabled = windows_animations_enabled();
        let prev_shimmer = self.last_snapshot.as_ref().and_then(|s| s.shimmer);
        if snap.shimmer.is_some() && snap.shimmer != prev_shimmer {
            self.shimmer_origin = now;
        }

        self.sync_anim_timer(snap.timer_mode);
        self.sync_shimmer_timer(snap.shimmer.is_some() && self.animations_enabled);
        self.sync_clock_timer(snap.clock_active);

        self.paint_and_present(&snap, now, None, true);
        self.last_snapshot = Some(snap);
    }

    fn on_timer(&mut self, timer_id: usize) {
        if self.shutting_down {
            self.stop_all_timers();
            return;
        }
        let now = Instant::now();
        match timer_id {
            TIMER_ANIM_ID => {
                if !self.animations_enabled {
                    self.sync_anim_timer(OverlayTimerMode::Stopped);
                    return;
                }
                let tick = self.model.tick_animation(now);
                self.sync_anim_timer(tick.timer_mode);
                if tick.any_bar_changed {
                    let snap = self.model.snapshot(now);
                    self.paint_and_present(&snap, now, None, false);
                    self.last_snapshot = Some(snap);
                }
            }
            TIMER_SHIMMER_ID => {
                if let Some(snap) = self.last_snapshot.clone() {
                    if snap.visible && snap.shimmer.is_some() && self.animations_enabled {
                        self.paint_and_present(&snap, now, None, false);
                    } else {
                        self.sync_shimmer_timer(false);
                    }
                } else {
                    self.sync_shimmer_timer(false);
                }
            }
            TIMER_CLOCK_ID => {
                if self.model.recording_clock_text(now).is_some() {
                    let snap = self.model.snapshot(now);
                    self.paint_and_present(&snap, now, None, false);
                    self.last_snapshot = Some(snap);
                } else {
                    self.sync_clock_timer(false);
                }
            }
            TIMER_RETRY_PAINT_ID => {
                self.paint_retry_attempts = self.paint_retry_attempts.saturating_add(1);
                if self.paint_retry_attempts > MAX_PAINT_RETRIES {
                    tracing::warn!(
                        max_retries = MAX_PAINT_RETRIES,
                        "pulsescribe-overlay: paint retries exhausted; giving up until next update"
                    );
                    self.cancel_paint_retry();
                    return;
                }
                let retry_dpi = self.pending_retry_dpi;
                if let Some(snap) = self.last_snapshot.clone() {
                    if snap.visible {
                        self.paint_and_present(&snap, now, retry_dpi, false);
                    } else {
                        self.cancel_paint_retry();
                    }
                } else {
                    self.cancel_paint_retry();
                }
            }
            _ => {}
        }
    }

    fn on_dpi_changed(&mut self, new_dpi: u32) {
        if self.shutting_down || (!self.is_visible && !self.retry_timer_active) {
            return;
        }
        if let Some(snap) = self.last_snapshot.clone() {
            if snap.visible {
                self.paint_and_present(&snap, Instant::now(), Some(new_dpi.max(96)), true);
            }
        }
    }

    fn on_setting_change(&mut self) {
        if self.shutting_down {
            return;
        }
        let next = windows_animations_enabled();
        if next == self.animations_enabled {
            return;
        }
        self.animations_enabled = next;
        let now = Instant::now();
        if let Some(snap) = self.last_snapshot.clone() {
            if snap.visible {
                if next && snap.shimmer.is_some() {
                    self.shimmer_origin = now;
                }
                self.sync_anim_timer(snap.timer_mode);
                self.sync_shimmer_timer(snap.shimmer.is_some() && self.animations_enabled);
                if self.is_visible || self.retry_timer_active {
                    self.paint_and_present(&snap, now, None, true);
                }
            }
        }
    }

    /// Resolve a left click, synchronously dismiss the currently displayed message (never racing
    /// with a newer `ApplyState` waiting in the queue), and return `(callback, event)` to invoke
    /// AFTER dropping `RefMut`.
    fn on_left_click(
        &mut self,
        client_x_px: i32,
        client_y_px: i32,
    ) -> Option<(ActionCallback, OverlayActionEvent)> {
        if !self.is_interactive || self.shutting_down {
            return None;
        }
        let (x, y) = self.card_point(client_x_px, client_y_px);

        let event = if let Some((_, action)) = self.button_hit.filter(|(r, _)| r.contains(x, y)) {
            Some(OverlayActionEvent::Open(action))
        } else if self.dismiss_hit_rect.is_some_and(|r| r.contains(x, y)) {
            Some(OverlayActionEvent::Dismissed)
        } else {
            None
        }?;

        let now = Instant::now();
        if self
            .model
            .apply_command_mut(OverlayCommand::Dismiss, now, |_| true)
        {
            let snap = self.model.snapshot(now);
            self.apply_snapshot(snap, now);
        } else {
            self.button_hit = None;
            self.dismiss_hit_rect = None;
            self.set_interactive(false);
        }
        Some((Arc::clone(&self.on_action), event))
    }

    /// Convert window pixels to DIPs relative to the top left corner of the card.
    fn card_point(&self, x_px: i32, y_px: i32) -> (f32, f32) {
        let scale = self.last_dpi.max(96) as f32 / 96.0;
        (
            x_px as f32 / scale - SHADOW_MARGIN,
            y_px as f32 / scale - SHADOW_MARGIN,
        )
    }

    fn cursor_is_over_interactive(&self) -> bool {
        if !self.is_interactive {
            return false;
        }
        let mut pt = POINT::default();
        // SAFETY: `pt` is a valid stack out-pointer for `GetCursorPos`.
        #[allow(unsafe_code)]
        let cursor_res = unsafe { GetCursorPos(&mut pt) };
        if cursor_res.is_err() {
            return false;
        }
        let mut win_rect = RECT::default();
        // SAFETY: `self.hwnd` is a valid window handle and `win_rect` is a valid out-pointer.
        #[allow(unsafe_code)]
        let rect_res = unsafe { GetWindowRect(self.hwnd, &mut win_rect) };
        if rect_res.is_err() {
            return false;
        }
        let (x, y) = self.card_point(pt.x - win_rect.left, pt.y - win_rect.top);
        self.button_hit.is_some_and(|(r, _)| r.contains(x, y))
            || self.dismiss_hit_rect.is_some_and(|r| r.contains(x, y))
    }

    fn set_interactive(&mut self, interactive: bool) {
        if self.is_interactive == interactive {
            return;
        }
        // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
        #[allow(unsafe_code)]
        let applied = unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let next = if interactive {
                ex & !(WS_EX_TRANSPARENT.0 as isize)
            } else {
                ex | (WS_EX_TRANSPARENT.0 as isize)
            };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            )
        };
        match applied {
            Ok(()) => self.is_interactive = interactive,
            Err(err) => {
                tracing::warn!(
                    interactive,
                    error = %err,
                    "pulsescribe-overlay: SetWindowPos failed while updating interactive state"
                );
            }
        }
    }

    fn sync_anim_timer(&mut self, mode: OverlayTimerMode) {
        let effective = if self.animations_enabled {
            mode
        } else {
            OverlayTimerMode::Stopped
        };
        if self.anim_timer_mode == effective {
            return;
        }
        if self.anim_timer_mode != OverlayTimerMode::Stopped {
            // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
            #[allow(unsafe_code)]
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ANIM_ID);
            }
            self.anim_timer_mode = OverlayTimerMode::Stopped;
        }
        if let Some(interval) = effective.interval() {
            let ms = (interval.as_millis() as u32).max(1);
            // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
            #[allow(unsafe_code)]
            let timer_id = unsafe { SetTimer(Some(self.hwnd), TIMER_ANIM_ID, ms, None) };
            if timer_id != 0 {
                self.anim_timer_mode = effective;
            }
        }
    }

    fn sync_shimmer_timer(&mut self, active: bool) {
        if self.shimmer_timer_active == active {
            return;
        }
        if active {
            // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
            #[allow(unsafe_code)]
            let timer_id =
                unsafe { SetTimer(Some(self.hwnd), TIMER_SHIMMER_ID, SHIMMER_INTERVAL_MS, None) };
            if timer_id != 0 {
                self.shimmer_timer_active = true;
            }
        } else {
            // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
            #[allow(unsafe_code)]
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_SHIMMER_ID);
            }
            self.shimmer_timer_active = false;
        }
    }

    fn sync_clock_timer(&mut self, active: bool) {
        if self.clock_timer_active == active {
            return;
        }
        if active {
            // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
            #[allow(unsafe_code)]
            let timer_id =
                unsafe { SetTimer(Some(self.hwnd), TIMER_CLOCK_ID, CLOCK_INTERVAL_MS, None) };
            if timer_id != 0 {
                self.clock_timer_active = true;
            }
        } else {
            // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
            #[allow(unsafe_code)]
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_CLOCK_ID);
            }
            self.clock_timer_active = false;
        }
    }

    fn schedule_paint_retry(&mut self, dpi_override: Option<u32>, reset_budget: bool) {
        if self.shutting_down {
            return;
        }
        if reset_budget {
            self.paint_retry_attempts = 0;
        }
        if self.paint_retry_attempts >= MAX_PAINT_RETRIES {
            tracing::warn!(
                max_retries = MAX_PAINT_RETRIES,
                "pulsescribe-overlay: paint retries exhausted; giving up until next update"
            );
            self.cancel_paint_retry();
            return;
        }
        self.pending_retry_dpi = dpi_override;
        if !self.retry_timer_active {
            // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
            #[allow(unsafe_code)]
            let timer_id = unsafe {
                SetTimer(
                    Some(self.hwnd),
                    TIMER_RETRY_PAINT_ID,
                    RETRY_PAINT_INTERVAL_MS,
                    None,
                )
            };
            if timer_id != 0 {
                self.retry_timer_active = true;
            }
        }
    }

    fn cancel_paint_retry(&mut self) {
        if self.retry_timer_active {
            // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
            #[allow(unsafe_code)]
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_RETRY_PAINT_ID);
            }
            self.retry_timer_active = false;
        }
        self.paint_retry_attempts = 0;
        self.pending_retry_dpi = None;
    }

    fn stop_all_timers(&mut self) {
        self.sync_anim_timer(OverlayTimerMode::Stopped);
        self.sync_shimmer_timer(false);
        self.sync_clock_timer(false);
        self.cancel_paint_retry();
    }

    /// Render and present a snapshot, staging hit-test/DPI/visibility state until
    /// `UpdateLayeredWindow` succeeds. Recovers immediately on `D2DERR_RECREATE_TARGET`, and
    /// schedules a bounded retry timer only if immediate recovery or presentation fails.
    fn paint_and_present(
        &mut self,
        snap: &OverlaySnapshot,
        now: Instant,
        dpi_override: Option<u32>,
        reset_retry_budget: bool,
    ) {
        if self.target_needs_recreate {
            if self.d2d.recreate_target() {
                self.target_needs_recreate = false;
            } else {
                self.schedule_paint_retry(dpi_override, reset_retry_budget);
                return;
            }
        }

        let result = match self.try_paint_snapshot(snap, now, dpi_override) {
            Ok(meta) => Ok(meta),
            Err(true) => {
                if self.d2d.recreate_target() {
                    self.target_needs_recreate = false;
                    self.try_paint_snapshot(snap, now, dpi_override)
                } else {
                    self.target_needs_recreate = true;
                    Err(true)
                }
            }
            Err(false) => Err(false),
        };

        match result {
            Ok(meta) => {
                self.cancel_paint_retry();
                self.last_dpi = meta.dpi;
                self.button_hit = meta.button_hit;
                self.dismiss_hit_rect = meta.dismiss_hit_rect;
                self.set_interactive(snap.interactive);
                if !self.is_visible {
                    // SAFETY: `self.hwnd` is a valid overlay window handle owned by this UI thread.
                    #[allow(unsafe_code)]
                    unsafe {
                        let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                    }
                    self.is_visible = true;
                }
            }
            Err(needs_recreate) => {
                if needs_recreate {
                    self.target_needs_recreate = true;
                }
                self.schedule_paint_retry(dpi_override, reset_retry_budget);
            }
        }
    }

    fn try_paint_snapshot(
        &mut self,
        snap: &OverlaySnapshot,
        now: Instant,
        dpi_override: Option<u32>,
    ) -> Result<PresentedFrameMeta, bool> {
        let (work_rect, dpi) = match dpi_override {
            Some(window_dpi) => (window_monitor_work_rect(self.hwnd), window_dpi.max(96)),
            None => active_monitor_work_rect_and_dpi(self.hwnd),
        };
        let scale = dpi as f32 / 96.0;

        // 1. Measure the parts whose size depends on their text.
        let scratch = &mut self.utf16_scratch;
        let body = match &snap.body {
            None => None,
            Some(OverlayBody::Live { text, lines }) => {
                let height = LIVE_TEXT_LINE_HEIGHT * (*lines as f64);
                let format = &self.d2d.live_text_format;
                self.d2d
                    .styled_layout(format, text, BODY_FONT_SIZE, BODY_WIDTH, height, scratch)
                    .map(|layout| (layout, height))
            }
            Some(OverlayBody::Message(text)) => {
                let format = &self.d2d.message_format;
                self.d2d
                    .styled_layout(format, text, TEXT_FONT_SIZE, BODY_WIDTH, 1000.0, scratch)
                    .and_then(|layout| {
                        let mut metrics = DWRITE_TEXT_METRICS::default();
                        // SAFETY: `layout` is a valid `IDWriteTextLayout` and `metrics` is a valid
                        // out-pointer.
                        #[allow(unsafe_code)]
                        let res = unsafe { layout.GetMetrics(&mut metrics) };
                        res.ok()?;
                        Some((layout, f64::from(metrics.height).ceil()))
                    })
            }
        };
        let has_button = snap.content.action.is_some();
        let meta_text = snap.display_meta.as_str();
        let mut measure = |format: &IDWriteTextFormat| {
            let factory = &self.d2d.dwrite_factory;
            f64::from(measure_text_width(
                factory,
                format,
                meta_text,
                &mut self.utf16_scratch,
            ))
            .ceil()
        };
        let (meta_width, button_width) = if has_button {
            let title_width = measure(&self.d2d.button_format);
            (0.0, title_width + 2.0 * BUTTON_PADDING_H)
        } else if snap.clock_active {
            (clock_width(meta_text), 0.0)
        } else {
            (measure(&self.d2d.meta_format), 0.0)
        };
        let layout = compute_overlay_layout(&OverlayLayoutParams {
            body_height: body.as_ref().map_or(0.0, |(_, height)| *height),
            meter_width: if snap.content.bars == OverlayBarMode::None {
                0.0
            } else {
                BAR_AREA_WIDTH
            },
            meta_width,
            button_width,
            dismissible: snap.content.dismissible,
        });

        let card = DipRect {
            left: 0.0,
            top: 0.0,
            right: OVERLAY_WIDTH as f32,
            bottom: layout.height as f32,
        };
        let row_top = layout.row_top as f32;
        let center_y = row_top + STATUS_ROW_HEIGHT as f32 / 2.0;
        let width_px = ((card.right + 2.0 * SHADOW_MARGIN) * scale).round() as i32;
        let height_px = ((card.bottom + 2.0 * SHADOW_MARGIN) * scale).round() as i32;

        let surface =
            LayeredSurface::ensure(&mut self.surface, width_px, height_px).map_err(|_| false)?;
        let sub_rect = RECT {
            left: 0,
            top: 0,
            right: width_px,
            bottom: height_px,
        };

        let target = &self.d2d.rt.target;
        let brush = &self.d2d.rt.brush;
        let clear = D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        };
        // SAFETY: `surface.hdc` is a valid top-down 32-bit DIB DC matching `sub_rect`, and
        // `target` is a single-threaded Direct2D DC render target owned by this UI thread.
        #[allow(unsafe_code)]
        unsafe {
            if let Err(err) = target.BindDC(surface.hdc, &sub_rect) {
                return Err(err.code() == D2DERR_RECREATE_TARGET);
            }
            target.SetDpi(dpi as f32, dpi as f32);
            target.BeginDraw();
            target.Clear(Some(&clear));
            // All coordinates below are relative to the card, not to the window with its shadow.
            let mut transform = Default::default();
            target.GetTransform(&mut transform);
            transform.M31 = SHADOW_MARGIN;
            transform.M32 = SHADOW_MARGIN;
            target.SetTransform(&transform);
        }

        // 2. Card with shadow and 1 px border.
        let background = card.inflated(-0.5).rounded(OVERLAY_CORNER_RADIUS as f32);
        let bg_color = color_from_hex(BACKGROUND_COLOR, 1.0);
        let border_color = color_from_hex(BORDER_COLOR, 1.0);
        // SAFETY: Called between `BeginDraw` and `EndDraw` on `target` with its associated `brush`.
        #[allow(unsafe_code)]
        unsafe {
            draw_shadow(target, brush, card);
            brush.SetColor(&bg_color);
            target.FillRoundedRectangle(&background, brush);
            brush.SetColor(&border_color);
            target.DrawRoundedRectangle(&background, brush, 1.0, None);
        }

        // 3. Live text or error message above the status row.
        if let Some((text_layout, _)) = &body {
            let divider_color = color_from_hex(DIVIDER_COLOR, 1.0);
            let divider_rect = D2D_RECT_F {
                left: 1.0,
                top: row_top - 1.0,
                right: card.right - 1.0,
                bottom: row_top,
            };
            // SAFETY: Called between `BeginDraw` and `EndDraw` on `target` with valid layout and brush.
            #[allow(unsafe_code)]
            unsafe {
                brush.SetColor(&divider_color);
                target.FillRectangle(&divider_rect, brush);
                draw_layout(
                    target,
                    text_layout,
                    brush,
                    OVERLAY_PADDING_H as f32,
                    BODY_PADDING_TOP as f32,
                    TEXT_COLOR,
                );
            }
        }

        // 4. Status row: icon, label, meter, and meta.
        let (icon, icon_color) = snap.content.icon();
        let icon_rect = DipRect::centered(
            OVERLAY_PADDING_H,
            center_y,
            STATUS_ICON_SIZE,
            STATUS_ICON_SIZE,
        );
        match icon_glyph(icon) {
            Some(glyph) => {
                // SAFETY: Called between `BeginDraw` and `EndDraw` on `self.d2d.rt.target`.
                #[allow(unsafe_code)]
                unsafe {
                    self.d2d.draw_text(
                        &self.d2d.icon_format,
                        glyph,
                        icon_rect,
                        icon_color,
                        &mut self.utf16_scratch,
                    );
                }
            }
            None => {
                // SAFETY: Called between `BeginDraw` and `EndDraw` on `target` with its `brush`.
                #[allow(unsafe_code)]
                unsafe {
                    draw_waveform_icon(target, brush, icon_rect, icon_color);
                }
            }
        }

        // Below an error message the row only names the outcome, so it takes its color.
        let (label_format, label_color) = match (&snap.body, snap.content.tone) {
            (Some(_), Some(tone)) => (&self.d2d.text_format, tone.color()),
            (None, Some(_)) => (&self.d2d.outcome_format, TEXT_COLOR),
            _ => (&self.d2d.text_format, TEXT_COLOR),
        };
        if let Some(label) = self.d2d.styled_layout(
            label_format,
            &snap.label,
            TEXT_FONT_SIZE,
            layout.label_width,
            STATUS_ROW_HEIGHT,
            &mut self.utf16_scratch,
        ) {
            let x = layout.label_x as f32;
            // SAFETY: Called between `BeginDraw` and `EndDraw` on `target` with valid layout and brush.
            #[allow(unsafe_code)]
            unsafe {
                draw_layout(target, &label, brush, x, row_top, label_color);
            }
        }

        if let Some(meter_x) = layout.meter_x {
            let elapsed_secs = now
                .saturating_duration_since(self.shimmer_origin)
                .as_secs_f64();
            // SAFETY: Called between `BeginDraw` and `EndDraw` on `target` with its associated brushes.
            #[allow(unsafe_code)]
            unsafe {
                draw_meter(
                    target,
                    brush,
                    &self.d2d.rt.shimmer_brush,
                    snap,
                    meter_x as f32,
                    center_y,
                    elapsed_secs,
                    self.animations_enabled,
                );
            }
        }
        if let Some(x) = layout.meta_x {
            let meta_rect = DipRect::centered(x, center_y, meta_width, STATUS_ROW_HEIGHT);
            // SAFETY: Called between `BeginDraw` and `EndDraw` on `self.d2d.rt.target`.
            #[allow(unsafe_code)]
            unsafe {
                self.d2d.draw_text(
                    &self.d2d.meta_format,
                    meta_text,
                    meta_rect,
                    MUTED_TEXT_COLOR,
                    &mut self.utf16_scratch,
                );
            }
        }

        // 5. Clickable "Settings" button and "×".
        let button_rect = layout
            .button_x
            .map(|x| DipRect::centered(x, center_y, button_width, BUTTON_HEIGHT));
        if let Some(rect) = button_rect {
            let button_color = color_from_hex(BUTTON_COLOR, 1.0);
            let button_rounded = rect.rounded(BUTTON_CORNER_RADIUS as f32);
            // SAFETY: Called between `BeginDraw` and `EndDraw` on `target` with its `brush`.
            #[allow(unsafe_code)]
            unsafe {
                brush.SetColor(&button_color);
                target.FillRoundedRectangle(&button_rounded, brush);
                self.d2d.draw_text(
                    &self.d2d.button_format,
                    meta_text,
                    rect,
                    BUTTON_TEXT_COLOR,
                    &mut self.utf16_scratch,
                );
            }
        }
        let dismiss_rect = layout
            .dismiss_x
            .map(|x| DipRect::centered(x, center_y, DISMISS_SIZE, DISMISS_SIZE));
        if let Some(rect) = dismiss_rect {
            // SAFETY: Called between `BeginDraw` and `EndDraw` on `self.d2d.rt.target`.
            #[allow(unsafe_code)]
            unsafe {
                self.d2d.draw_text(
                    &self.d2d.dismiss_format,
                    DISMISS_GLYPH,
                    rect,
                    MUTED_TEXT_COLOR,
                    &mut self.utf16_scratch,
                );
            }
        }

        // SAFETY: Pairs with the `BeginDraw` call above on `target`.
        #[allow(unsafe_code)]
        let end_res = unsafe { target.EndDraw(None, None) };
        if let Err(err) = end_res {
            return Err(err.code() == D2DERR_RECREATE_TARGET);
        }

        // 6. Commit per-pixel alpha bitmap with the card above the destination monitor's taskbar.
        let dst_x = work_rect.left + ((work_rect.right - work_rect.left) - width_px) / 2;
        let margin_dips = WINDOWS_MARGIN_BOTTOM_DIPS as f32 - SHADOW_MARGIN;
        let margin_px = (margin_dips * scale).round() as i32;
        let dst_y = work_rect.bottom - height_px - margin_px;
        let dst_pt = POINT { x: dst_x, y: dst_y };
        let src_pt = POINT { x: 0, y: 0 };
        let win_size = SIZE {
            cx: width_px,
            cy: height_px,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        // SAFETY: `self.hwnd` is a valid layered window (`WS_EX_LAYERED`) owned by this UI thread,
        // `surface.hdc` holds the premultiplied 32-bit BGRA DIB rendered above, and all point/size
        // and blend pointers reference valid stack locals.
        #[allow(unsafe_code)]
        let ulw_res = unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&dst_pt),
                Some(&win_size),
                Some(surface.hdc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        };
        ulw_res.map_err(|_| false)?;

        Ok(PresentedFrameMeta {
            dpi,
            button_hit: button_rect.zip(snap.content.action),
            dismiss_hit_rect: dismiss_rect,
        })
    }
}

/// Glyph in [`ICON_FONT`]; the font has no waveform.
fn icon_glyph(icon: OverlayIcon) -> Option<&'static str> {
    match icon {
        OverlayIcon::Microphone => Some("\u{E720}"),
        OverlayIcon::Waveform => None,
        OverlayIcon::Success => Some("\u{E930}"),
        OverlayIcon::Warning => Some("\u{E7BA}"),
        OverlayIcon::Error => Some("\u{E783}"),
    }
}

// SAFETY: Caller must invoke this between `target.BeginDraw()` and `EndDraw()` on the UI thread
// with a `brush` created by `target`.
#[allow(unsafe_code)]
unsafe fn draw_waveform_icon(
    target: &ID2D1DCRenderTarget,
    brush: &ID2D1SolidColorBrush,
    rect: DipRect,
    color_hex: &str,
) {
    brush.SetColor(&color_from_hex(color_hex, 1.0));
    let center_y = (rect.top + rect.bottom) / 2.0;
    for (i, height) in [4.0, 9.0, 14.0, 7.0, 4.0].into_iter().enumerate() {
        let x = f64::from(rect.left) + 1.0 + 3.0 * i as f64;
        let bar = DipRect::centered(x, center_y, 1.5, height);
        target.FillRoundedRectangle(&bar.rounded(0.75), brush);
    }
}

/// Soft shadow below the card, drawn as 1 px rings that fade out from the bottom edge of the card
/// to the edge of the window. The card covers the area inside the rings.
// SAFETY: Caller must invoke this between `target.BeginDraw()` and `EndDraw()` on the UI thread
// with a `brush` created by `target`.
#[allow(unsafe_code)]
unsafe fn draw_shadow(target: &ID2D1DCRenderTarget, brush: &ID2D1SolidColorBrush, card: DipRect) {
    let shifted = DipRect {
        top: card.top + SHADOW_OFFSET_Y,
        bottom: card.bottom + SHADOW_OFFSET_Y,
        ..card
    };
    for ring in 0..SHADOW_MARGIN as i32 {
        let position = ring as f32 + 0.5;
        let distance = position - SHADOW_OFFSET_Y;
        let fade = 1.0 - position / SHADOW_MARGIN;
        brush.SetColor(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: SHADOW_OPACITY * fade * fade,
        });
        let outline = shifted
            .inflated(distance)
            .rounded(OVERLAY_CORNER_RADIUS as f32 + distance);
        target.DrawRoundedRectangle(&outline, brush, 1.0, None);
    }
}

// SAFETY: Caller must invoke this between `target.BeginDraw()` and `EndDraw()` on the UI thread
// with `brush` and `shimmer_brush` created by `target`.
#[allow(clippy::too_many_arguments, unsafe_code)]
unsafe fn draw_meter(
    target: &ID2D1DCRenderTarget,
    brush: &ID2D1SolidColorBrush,
    shimmer_brush: &ID2D1LinearGradientBrush,
    snap: &OverlaySnapshot,
    meter_x: f32,
    center_y: f32,
    shimmer_elapsed_secs: f64,
    animations_enabled: bool,
) {
    let mode = snap.content.bars;
    if matches!(mode, OverlayBarMode::Level | OverlayBarMode::Low) {
        let hex = mode.bar_color().unwrap_or("#ececec");
        brush.SetColor(&color_from_hex(hex, 1.0));
        let radius = (BAR_WIDTH / 2.0) as f32;
        for (i, &height) in snap.bar_heights.iter().enumerate() {
            let h = height as f32;
            let x = meter_x + (i as f32) * ((BAR_WIDTH + BAR_GAP) as f32);
            let top = center_y - h / 2.0;
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x,
                        top,
                        right: x + BAR_WIDTH as f32,
                        bottom: top + h,
                    },
                    radiusX: radius,
                    radiusY: radius,
                },
                brush,
            );
        }
        return;
    }

    let line_h = LINE_HEIGHT as f32;
    let line_top = (center_y - line_h / 2.0).round();
    let line_radius = line_h / 2.0;

    match mode {
        OverlayBarMode::Line => {
            brush.SetColor(&color_from_hex(mode.bar_color().unwrap_or("#6f6f6f"), 1.0));
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: meter_x,
                        top: line_top,
                        right: meter_x + BAR_AREA_WIDTH as f32,
                        bottom: line_top + line_h,
                    },
                    radiusX: line_radius,
                    radiusY: line_radius,
                },
                brush,
            );
        }
        OverlayBarMode::Phase1 | OverlayBarMode::Phase2 => {
            let (c1, c2) = mode.phase_step_colors().unwrap_or(("#ececec", "#3a3a3a"));
            let step1_hex = if animations_enabled && mode == OverlayBarMode::Phase1 {
                SHIMMER_ACTIVE_STEP_COLOR
            } else {
                c1
            };
            let step2_hex = if animations_enabled && mode == OverlayBarMode::Phase2 {
                SHIMMER_ACTIVE_STEP_COLOR
            } else {
                c2
            };
            let step_w = PHASE_STEP_WIDTH as f32;
            let gap = PHASE_STEP_GAP as f32;

            brush.SetColor(&color_from_hex(step1_hex, 1.0));
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: meter_x,
                        top: line_top,
                        right: meter_x + step_w,
                        bottom: line_top + line_h,
                    },
                    radiusX: line_radius,
                    radiusY: line_radius,
                },
                brush,
            );
            brush.SetColor(&color_from_hex(step2_hex, 1.0));
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: meter_x + step_w + gap,
                        top: line_top,
                        right: meter_x + step_w + gap + step_w,
                        bottom: line_top + line_h,
                    },
                    radiusX: line_radius,
                    radiusY: line_radius,
                },
                brush,
            );
        }
        _ => return,
    }

    if animations_enabled {
        if let Some(track) = snap.shimmer {
            let track_left = meter_x + track.x as f32;
            let track_w = track.width as f32;
            let clip_rect = D2D_RECT_F {
                left: track_left,
                top: line_top,
                right: track_left + track_w,
                bottom: line_top + line_h,
            };
            let phase = (shimmer_elapsed_secs % SHIMMER_PERIOD_SECONDS) / SHIMMER_PERIOD_SECONDS;
            let band_w = SHIMMER_BAND_WIDTH as f32;
            let center_x = track_left - band_w / 2.0 + (track_w + band_w) * (phase as f32);

            let mut start_pt = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default().startPoint;
            start_pt.X = center_x - band_w / 2.0;
            start_pt.Y = center_y;
            let mut end_pt = start_pt;
            end_pt.X = center_x + band_w / 2.0;

            shimmer_brush.SetStartPoint(start_pt);
            shimmer_brush.SetEndPoint(end_pt);
            target.PushAxisAlignedClip(&clip_rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: clip_rect,
                    radiusX: line_radius,
                    radiusY: line_radius,
                },
                shimmer_brush,
            );
            target.PopAxisAlignedClip();
        }
    }
}

// SAFETY: Caller must invoke this between `target.BeginDraw()` and `EndDraw()` on the UI thread
// with a `brush` created by `target` and a valid `IDWriteTextLayout`.
#[allow(unsafe_code)]
unsafe fn draw_layout(
    target: &ID2D1DCRenderTarget,
    layout: &IDWriteTextLayout,
    brush: &ID2D1SolidColorBrush,
    x: f32,
    y: f32,
    color_hex: &str,
) {
    brush.SetColor(&color_from_hex(color_hex, 1.0));
    let mut origin = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default().startPoint;
    origin.X = x;
    origin.Y = y;
    target.DrawTextLayout(origin, layout, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
}

fn measure_text_width(
    factory: &IDWriteFactory,
    format: &IDWriteTextFormat,
    text: &str,
    utf16_scratch: &mut Vec<u16>,
) -> f32 {
    utf16_scratch.clear();
    utf16_scratch.extend(text.encode_utf16());
    if utf16_scratch.is_empty() {
        return 0.0;
    }
    // SAFETY: `factory` and `format` are valid DirectWrite COM interfaces on this thread and
    // `utf16_scratch` is a valid UTF-16 slice.
    #[allow(unsafe_code)]
    unsafe {
        let Ok(layout) = factory.CreateTextLayout(utf16_scratch, format, 4096.0, 64.0) else {
            return 0.0;
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&mut metrics).is_ok() {
            metrics.widthIncludingTrailingWhitespace.max(metrics.width)
        } else {
            0.0
        }
    }
}

/// Single-line format, vertically centered in its box.
fn create_text_format(
    factory: &IDWriteFactory,
    font: PCWSTR,
    font_size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
) -> Result<IDWriteTextFormat, String> {
    // SAFETY: `factory` is a valid `IDWriteFactory`, `font` is a static null-terminated UTF-16
    // string literal, and `"en-US"` is a valid null-terminated locale name.
    #[allow(unsafe_code)]
    let fmt = unsafe {
        factory.CreateTextFormat(
            font,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            font_size,
            w!("en-US"),
        )
    }
    .map_err(|err| format!("CreateTextFormat failed: {err}"))?;
    // SAFETY: `fmt` is a valid `IDWriteTextFormat` returned above and all enum arguments are valid
    // DirectWrite constants.
    #[allow(unsafe_code)]
    unsafe {
        fmt.SetTextAlignment(align)
            .map_err(|err| format!("SetTextAlignment failed: {err}"))?;
        fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)
            .map_err(|err| format!("SetParagraphAlignment failed: {err}"))?;
        fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)
            .map_err(|err| format!("SetWordWrapping failed: {err}"))?;
    }
    Ok(fmt)
}

fn trim_with_ellipsis(factory: &IDWriteFactory, format: &IDWriteTextFormat) {
    // SAFETY: `factory` and `format` are valid DirectWrite COM interfaces created on this thread.
    #[allow(unsafe_code)]
    unsafe {
        if let Ok(sign) = factory.CreateEllipsisTrimmingSign(format) {
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = format.SetTrimming(&trimming, &sign);
        }
    }
}

fn monitor_work_rect(monitor: HMONITOR) -> RECT {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info.cbSize` is initialized to `size_of::<MONITORINFO>()` as required by Win32.
    #[allow(unsafe_code)]
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool();
    if ok {
        info.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }
}

fn window_monitor_work_rect(hwnd: HWND) -> RECT {
    // SAFETY: `hwnd` is the overlay window handle; `MonitorFromWindow` safely handles fallback
    // selection via `MONITOR_DEFAULTTONEAREST`.
    #[allow(unsafe_code)]
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    monitor_work_rect(monitor)
}

fn active_monitor_work_rect_and_dpi(fallback_hwnd: HWND) -> (RECT, u32) {
    let mut pt = POINT::default();
    // SAFETY: `pt` is a valid out-pointer; when `GetCursorPos` fails (for example on a locked or
    // UAC desktop), fall back to `MonitorFromWindow(fallback_hwnd, ...)` instead of `(0, 0)`.
    #[allow(unsafe_code)]
    let monitor = unsafe {
        if GetCursorPos(&mut pt).is_ok() {
            MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromWindow(fallback_hwnd, MONITOR_DEFAULTTONEAREST)
        }
    };
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    // SAFETY: `monitor` is a valid `HMONITOR` returned above, `dpi_x`/`dpi_y` are valid
    // out-pointers, and `fallback_hwnd` is the overlay window handle.
    #[allow(unsafe_code)]
    let dpi = unsafe {
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x >= 96
        {
            dpi_x
        } else {
            let win_dpi = GetDpiForWindow(fallback_hwnd);
            if win_dpi >= 96 {
                win_dpi
            } else {
                96
            }
        }
    };
    (monitor_work_rect(monitor), dpi)
}

fn windows_animations_enabled() -> bool {
    let mut enabled: i32 = 1;
    // SAFETY: `SPI_GETCLIENTAREAANIMATION` writes a `BOOL` (`i32`) into `enabled`.
    #[allow(unsafe_code)]
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut i32).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_err() || enabled != 0
}

fn color_from_hex(hex: &str, alpha: f32) -> D2D1_COLOR_F {
    let rgb = hex_to_rgb(hex).unwrap_or(pulsescribe_core::overlay_style::Rgb {
        r: 255,
        g: 255,
        b: 255,
    });
    D2D1_COLOR_F {
        r: f32::from(rgb.r) / 255.0,
        g: f32::from(rgb.g) / 255.0,
        b: f32::from(rgb.b) / 255.0,
        a: alpha,
    }
}

fn run_win32_overlay_thread(
    queue: Arc<SharedQueue>,
    on_action: ActionCallback,
    ready_tx: mpsc::SyncSender<Result<(), String>>,
) {
    let _com = match ComGuard::init() {
        Ok(guard) => guard,
        Err(err) => {
            queue.close();
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let d2d = match D2dResources::new() {
        Ok(res) => res,
        Err(err) => {
            queue.close();
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    // SAFETY: Passing `None` queries the current executable module handle with no pointer inputs.
    #[allow(unsafe_code)]
    let module_res = unsafe { GetModuleHandleW(None) };
    let hinstance: HINSTANCE = match module_res {
        Ok(h) => h.into(),
        Err(err) => {
            queue.close();
            let _ = ready_tx.send(Err(format!("GetModuleHandleW failed: {err}")));
            return;
        }
    };

    let seq = CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
    let class_name_str = format!("PulseScribeOverlayWin_{seq}\0");
    let class_name: Vec<u16> = class_name_str.encode_utf16().collect();

    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(overlay_wnd_proc),
        hInstance: hinstance,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    // SAFETY: `wc` has `cbSize` set and `class_name` is null-terminated UTF-16 that outlives registration.
    #[allow(unsafe_code)]
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        queue.close();
        let _ = ready_tx.send(Err("RegisterClassExW failed".to_owned()));
        return;
    }

    let ex_style =
        WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT;
    // SAFETY: `class_name` was registered above with `hinstance` and `"PulseScribe Overlay"` is a
    // static null-terminated UTF-16 literal.
    #[allow(unsafe_code)]
    let hwnd_res = unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(class_name.as_ptr()),
            w!("PulseScribe Overlay"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinstance),
            None,
        )
    };
    let hwnd = match hwnd_res {
        Ok(h) => h,
        Err(err) => {
            // SAFETY: `class_name` was registered above with `hinstance` and no window uses it.
            #[allow(unsafe_code)]
            unsafe {
                let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(hinstance));
            }
            queue.close();
            let _ = ready_tx.send(Err(format!("CreateWindowExW failed: {err}")));
            return;
        }
    };

    let now = Instant::now();
    let initial_dpi = {
        // SAFETY: `hwnd` is a valid window handle created above on this thread.
        #[allow(unsafe_code)]
        let raw = unsafe { GetDpiForWindow(hwnd) };
        if raw >= 96 {
            raw
        } else {
            96
        }
    };
    let state = Rc::new(RefCell::new(WindowState {
        hwnd,
        queue: Arc::clone(&queue),
        on_action,
        model: OverlayModel::new(now),
        d2d,
        surface: None,
        utf16_scratch: Vec::with_capacity(128),
        last_snapshot: None,
        last_dpi: initial_dpi,
        animations_enabled: windows_animations_enabled(),
        anim_timer_mode: OverlayTimerMode::Stopped,
        shimmer_timer_active: false,
        shimmer_origin: now,
        clock_timer_active: false,
        retry_timer_active: false,
        paint_retry_attempts: 0,
        pending_retry_dpi: None,
        target_needs_recreate: false,
        is_visible: false,
        is_interactive: false,
        button_hit: None,
        dismiss_hit_rect: None,
        shutting_down: false,
    }));
    let state_ptr = Box::into_raw(Box::new(Rc::clone(&state)));
    // SAFETY: Stores a leaked `Box<Rc<RefCell<WindowState>>>` pointer in `GWLP_USERDATA` on `hwnd`;
    // ownership is reclaimed exactly once in `WM_NCDESTROY` on this same thread.
    #[allow(unsafe_code)]
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
    }

    let _ = ready_tx.send(Ok(()));

    let drain_now = || -> bool {
        let outcome = state
            .try_borrow_mut()
            .map(|mut st| st.drain_and_apply())
            .unwrap_or(DrainOutcome::Continue);
        // `RefMut<WindowState>` is strictly dropped BEFORE `DestroyWindow` triggers `WM_NCDESTROY`.
        if matches!(outcome, DrainOutcome::DestroyWindow) {
            // SAFETY: `hwnd` belongs to this thread and no mutable borrow of `state` is active.
            #[allow(unsafe_code)]
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return true;
        }
        false
    };

    let handles = [queue.wake_handle()];
    let mut msg = MSG::default();
    let mut should_exit = drain_now();

    while !should_exit {
        // 1. Dispatch all pending Win32 messages before sleeping.
        loop {
            // SAFETY: `msg` is a valid stack out-pointer on this UI thread's message queue.
            #[allow(unsafe_code)]
            let has_msg = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool();
            if !has_msg {
                break;
            }
            if msg.message == WM_QUIT {
                should_exit = true;
                break;
            }
            // SAFETY: `msg` was populated by `PeekMessageW` above on this UI thread.
            #[allow(unsafe_code)]
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if queue.has_pending() && drain_now() {
                should_exit = true;
                break;
            }
        }
        if should_exit {
            break;
        }

        // 2. Drain any overlay commands queued while messages were processed.
        if drain_now() {
            break;
        }

        // 3. Block at 0% CPU until either the queue event signals or a Win32 message arrives.
        // SAFETY: `handles` contains `queue`'s live `WakeEvent` handle, which outlives this loop.
        #[allow(unsafe_code)]
        let wait = unsafe {
            MsgWaitForMultipleObjectsEx(Some(&handles), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        if wait == WAIT_OBJECT_0 {
            if drain_now() {
                break;
            }
        } else if wait == WAIT_FAILED {
            break;
        }
    }

    queue.close();
    // Ensure window destruction (and synchronous `WM_NCDESTROY` Box reclamation) runs even if the
    // loop exited due to an external `WM_QUIT` or `WAIT_FAILED`.
    // SAFETY: `IsWindow` safely probes whether `hwnd` still exists on this thread.
    #[allow(unsafe_code)]
    let still_window = unsafe { IsWindow(Some(hwnd)) }.as_bool();
    if still_window {
        if let Ok(mut st) = state.try_borrow_mut() {
            st.prepare_shutdown();
        }
        // SAFETY: `hwnd` is still live on this thread and no borrow of `state` is held.
        #[allow(unsafe_code)]
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    // Drop `WindowState` (Direct2D/DirectWrite COM interfaces & GDI DIB) strictly BEFORE
    // `UnregisterClassW` and `ComGuard::drop` (`CoUninitialize`).
    drop(state);

    // SAFETY: All windows of `class_name` have been destroyed above and `class_name` is null-terminated.
    #[allow(unsafe_code)]
    unsafe {
        let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(hinstance));
    }
}

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> &str {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.as_str()
    } else {
        "<non-string panic payload>"
    }
}

// SAFETY: Registered as `WNDCLASSEXW::lpfnWndProc` and invoked by Win32 on the overlay UI thread.
// The entire body is wrapped in `catch_unwind` so no Rust panic can unwind across `extern "system"`.
#[allow(unsafe_code)]
unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        overlay_wnd_proc_inner(hwnd, msg, wparam, lparam)
    }));
    match result {
        Ok(lresult) => lresult,
        Err(payload) => {
            tracing::error!(
                msg,
                panic = %panic_payload_message(&*payload),
                "pulsescribe-overlay: panic caught in Win32 overlay_wnd_proc"
            );
            LRESULT(0)
        }
    }
}

fn overlay_wnd_proc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: `hwnd` is a valid window handle; `GWLP_USERDATA` is either 0 or the live
    // `Box<Rc<RefCell<WindowState>>>` pointer stored on this thread until `WM_NCDESTROY`.
    #[allow(unsafe_code)]
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Rc<RefCell<WindowState>>;
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => {
            // SAFETY: When non-null, `raw` stays valid on this UI thread until `WM_NCDESTROY`.
            #[allow(unsafe_code)]
            if let Some(rc) = unsafe { raw.as_ref() } {
                if let Ok(mut state) = rc.try_borrow_mut() {
                    state.on_timer(wparam.0);
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            // SAFETY: When non-null, `raw` stays valid on this UI thread until `WM_NCDESTROY`.
            #[allow(unsafe_code)]
            if let Some(rc) = unsafe { raw.as_ref() } {
                if let Ok(mut state) = rc.try_borrow_mut() {
                    state.on_dpi_changed(new_dpi);
                }
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            // SAFETY: When non-null, `raw` stays valid on this UI thread until `WM_NCDESTROY`.
            #[allow(unsafe_code)]
            if let Some(rc) = unsafe { raw.as_ref() } {
                if let Ok(mut state) = rc.try_borrow_mut() {
                    state.on_setting_change();
                }
            }
            // SAFETY: Forwards unhandled `WM_SETTINGCHANGE` semantics to Win32 default handler.
            #[allow(unsafe_code)]
            unsafe {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_LBUTTONUP => {
            // SAFETY: When non-null, `raw` stays valid on this UI thread until `WM_NCDESTROY`.
            #[allow(unsafe_code)]
            let pending_action = unsafe { raw.as_ref() }.and_then(|rc| {
                let mut state = rc.try_borrow_mut().ok()?;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                state.on_left_click(x, y)
            });
            // Invoke external callback strictly AFTER `RefMut<WindowState>` is dropped, and contain
            // any unwinding panic so it can never cross the `extern "system"` Win32 boundary.
            if let Some((cb, ev)) = pending_action {
                if let Err(payload) =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(ev)))
                {
                    tracing::error!(
                        panic = %panic_payload_message(&*payload),
                        "pulsescribe-overlay: action callback panicked"
                    );
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            // SAFETY: When non-null, `raw` stays valid on this UI thread until `WM_NCDESTROY`.
            #[allow(unsafe_code)]
            let state_ref = unsafe { raw.as_ref() };
            let over_interactive = state_ref
                .and_then(|rc| rc.try_borrow().ok())
                .is_some_and(|state| state.cursor_is_over_interactive());
            if state_ref.is_some() {
                let cursor_id = if over_interactive {
                    IDC_HAND
                } else {
                    IDC_ARROW
                };
                // SAFETY: `cursor_id` is a standard Win32 OEM cursor identifier (`IDC_HAND`/`IDC_ARROW`).
                #[allow(unsafe_code)]
                if let Ok(cursor) = unsafe { LoadCursorW(None, cursor_id) } {
                    // SAFETY: `cursor` is a valid shared system cursor handle returned by `LoadCursorW`.
                    #[allow(unsafe_code)]
                    unsafe {
                        SetCursor(Some(cursor));
                    }
                    return LRESULT(1);
                }
            }
            // SAFETY: Falls back to default Win32 cursor handling for this window message.
            #[allow(unsafe_code)]
            unsafe {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_DESTROY => {
            // SAFETY: Posts `WM_QUIT` to the current UI thread's message queue on window teardown.
            #[allow(unsafe_code)]
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            if !raw.is_null() {
                // SAFETY: Clears `GWLP_USERDATA` before reclaiming the single `Box::into_raw`
                // allocation created in `run_win32_overlay_thread` on this same thread.
                #[allow(unsafe_code)]
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(raw));
                }
            }
            // SAFETY: Completes non-client destruction with Win32's default window procedure.
            #[allow(unsafe_code)]
            unsafe {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        _ => {
            // SAFETY: Delegates all other messages to Win32's default window procedure.
            #[allow(unsafe_code)]
            unsafe {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_queue_coalesces_audio_levels_and_rejects_after_close() {
        let queue = SharedQueue::new().expect("CreateEventW");
        queue.push(OverlayCommand::AudioLevel(0.1));
        queue.push(OverlayCommand::AudioLevel(0.5));
        queue.push(OverlayCommand::InterimText("hi".to_owned()));
        assert!(queue.has_pending());

        let drained = queue.drain();
        assert_eq!(drained.len(), 2);
        assert!(!queue.has_pending());

        queue.push(OverlayCommand::InterimText("before-close".to_owned()));
        queue.close();
        assert!(!queue.has_pending());
        assert!(queue.drain().is_empty());

        queue.push(OverlayCommand::InterimText("after-close".to_owned()));
        assert!(!queue.has_pending());
        assert!(queue.drain().is_empty());
    }
}
