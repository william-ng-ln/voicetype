//! The status pill's window on Windows: a borderless layered popup that is
//! topmost, click-through (`WS_EX_TRANSPARENT`, `HTTRANSPARENT`), never
//! activated (`WS_EX_NOACTIVATE`, `SW_SHOWNOACTIVATE`) and kept off the
//! taskbar and Alt+Tab (`WS_EX_TOOLWINDOW`). Each frame is drawn by the
//! shared [`crate::overlay::render`] into a premultiplied BGRA DIB and put on
//! screen with `UpdateLayeredWindow` (per-pixel alpha).
//!
//! It sits centred at the bottom of the primary monitor's work area, i.e.
//! just above the taskbar, at the monitor's DPI scale. The window has its own
//! thread and message loop; [`Overlay`] queues messages and wakes it.

use std::cell::RefCell;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use tiny_skia::Pixmap;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetMonitorInfoW,
    HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HTTRANSPARENT,
    HWND_TOPMOST, KillTimer, MA_NOACTIVATE, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetTimer, SetWindowPos,
    ShowWindow, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WM_APP, WM_DISPLAYCHANGE,
    WM_DPICHANGED, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::audio::Level;
use crate::overlay::{
    Fonts, MARGIN_BOTTOM, Overlay, PillMsg, PillState, SURFACE_H, SURFACE_W, render,
};

/// Wakes the window to drain its message queue.
const WM_APP_PILL: u32 = WM_APP + 3;
const FRAME_TIMER: usize = 1;
/// The system timer ticks every ~15.6 ms; asking for 15 ms gives one frame
/// per tick (~64 fps).
const FRAME_MS: u32 = 15;

/// Starts the overlay thread. `None` if the window can't be created.
pub fn spawn(level: Level) -> Option<Overlay> {
    let (tx, rx) = channel::<PillMsg>();
    let (ready_tx, ready_rx) = channel::<Option<isize>>();
    std::thread::Builder::new()
        .name("overlay".into())
        .spawn(move || match create_window() {
            Ok(hwnd) => {
                let _ = ready_tx.send(Some(hwnd.0 as isize));
                run(hwnd, rx, level);
            }
            Err(e) => {
                tracing::warn!("status pill disabled: {e:#}");
                let _ = ready_tx.send(None);
            }
        })
        .ok()?;
    let hwnd = ready_rx.recv().ok()??;
    Some(Overlay::new(move |msg| {
        if tx.send(msg).is_ok() {
            let hwnd = HWND(hwnd as *mut _);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_PILL, WPARAM(0), LPARAM(0));
            }
        }
    }))
}

fn create_window() -> windows::core::Result<HWND> {
    unsafe {
        // Physical pixels on every monitor, whatever the process default.
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: w!("VoiceTypePill"),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("VoiceTypePill"),
            w!("VoiceType"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
}

fn run(hwnd: HWND, rx: Receiver<PillMsg>, level: Level) {
    PILL.with(|p| {
        *p.borrow_mut() = Some(Pill {
            hwnd,
            rx,
            state: PillState::new(level),
            fonts: Fonts::load(),
            shown: false,
            surface: None,
        })
    });
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    PILL.with(|p| p.borrow_mut().take());
}

thread_local! {
    static PILL: RefCell<Option<Pill>> = const { RefCell::new(None) };
}

/// Runs `f` on the pill unless it's already borrowed (a message sent to the
/// window while we're inside one of our own Win32 calls).
fn with_pill(f: impl FnOnce(&mut Pill)) {
    PILL.with(|p| {
        if let Ok(mut p) = p.try_borrow_mut()
            && let Some(pill) = p.as_mut()
        {
            f(pill);
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_APP_PILL => {
            with_pill(Pill::drain);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == FRAME_TIMER => {
            with_pill(Pill::frame);
            LRESULT(0)
        }
        // Monitor layout, DPI or taskbar (work area) changed: reposition.
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
            with_pill(|p| {
                if p.shown {
                    p.draw();
                }
            });
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        // Clicks go through to whatever is underneath, and never activate us.
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

struct Pill {
    hwnd: HWND,
    rx: Receiver<PillMsg>,
    state: PillState,
    fonts: Fonts,
    shown: bool,
    surface: Option<Surface>,
}

impl Pill {
    fn drain(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(msg) => self.handle(msg),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // The daemon dropped its handle: close the window.
                    self.hide();
                    unsafe {
                        let _ = DestroyWindow(self.hwnd);
                        PostQuitMessage(0);
                    }
                    break;
                }
            }
        }
    }

    fn handle(&mut self, msg: PillMsg) {
        self.state.apply(msg);
        match (self.shown, self.state.visible()) {
            (false, true) => self.show(),
            (true, false) => self.hide(),
            (true, true) => self.draw(),
            (false, false) => {}
        }
    }

    fn frame(&mut self) {
        // Hides itself once a language flash ends while idle.
        if self.state.tick() {
            self.draw();
        } else {
            self.hide();
        }
    }

    fn show(&mut self) {
        self.state.restart_clock();
        self.draw();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            // Re-assert topmost: the taskbar and other topmost windows may
            // have been raised above us since the last time.
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            SetTimer(Some(self.hwnd), FRAME_TIMER, FRAME_MS, None);
        }
        self.shown = true;
    }

    fn hide(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), FRAME_TIMER);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.shown = false;
        // Free the bitmap while hidden; it's recreated on the next show.
        self.surface = None;
    }

    fn draw(&mut self) {
        let geo = geometry();
        let Some(mut pixmap) = Pixmap::new(geo.w as u32, geo.h as u32) else {
            return;
        };
        render(&mut pixmap, geo.scale, &self.state.scene(), &self.fonts);

        if self
            .surface
            .as_ref()
            .is_none_or(|s| (s.w, s.h) != (geo.w, geo.h))
        {
            self.surface = None; // free the old one first
            match Surface::new(geo.w, geo.h) {
                Ok(s) => self.surface = Some(s),
                Err(e) => {
                    tracing::warn!("pill bitmap: {e}");
                    return;
                }
            }
        }
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        // tiny-skia: premultiplied RGBA. A 32-bit DIB: premultiplied B, G, R, A.
        for (dst, src) in surface
            .pixels()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pixmap.data().as_chunks::<4>().0)
        {
            *dst = [src[2], src[1], src[0], src[3]];
        }

        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let result = unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&POINT { x: geo.x, y: geo.y }),
                Some(&SIZE {
                    cx: geo.w,
                    cy: geo.h,
                }),
                Some(surface.dc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        };
        if let Err(e) = result {
            tracing::debug!("UpdateLayeredWindow: {e}");
        }
    }
}

/// Where the pill goes, in physical pixels.
struct Geometry {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    scale: f32,
}

/// Centred at the bottom of the primary monitor's work area (the area not
/// covered by the taskbar or other app bars), at that monitor's DPI.
fn geometry() -> Geometry {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = dpi_x.max(96) as f32 / 96.0;

        let work = info.rcWork;
        let w = (SURFACE_W as f32 * scale).round() as i32;
        let h = (SURFACE_H as f32 * scale).round() as i32;
        let margin = (MARGIN_BOTTOM as f32 * scale).round() as i32;
        Geometry {
            x: work.left + (work.right - work.left - w) / 2,
            y: work.bottom - h - margin,
            w,
            h,
            scale,
        }
    }
}

/// A 32-bit top-down DIB selected into a memory DC.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Surface {
    fn new(w: i32, h: i32) -> windows::core::Result<Surface> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(windows::core::Error::from_thread());
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // negative: top-down rows, like tiny-skia
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                Ok(b) if !bits.is_null() => b,
                Ok(b) => {
                    let _ = DeleteObject(b.into());
                    let _ = DeleteDC(dc);
                    return Err(windows::core::Error::from_thread());
                }
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(e);
                }
            };
            let old = SelectObject(dc, bitmap.into());
            Ok(Surface {
                dc,
                bitmap,
                old,
                bits: bits.cast(),
                w,
                h,
            })
        }
    }

    fn pixels(&mut self) -> &mut [u8] {
        // SAFETY: the DIB holds w*h 32-bit pixels and lives as long as self.
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize) }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}
