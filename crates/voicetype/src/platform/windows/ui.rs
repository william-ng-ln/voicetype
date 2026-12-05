//! The main thread's message loop, and a way for other threads to run code
//! on it.
//!
//! The tray icon (`tray-icon` creates a hidden window for it) must live on a
//! thread that pumps messages. [`run_main_loop`] keeps the process's main
//! thread for that: it creates a message-only window, starts the daemon on a
//! worker thread and pumps messages until the daemon returns. Code from
//! tokio worker threads reaches the main thread through [`post`], which
//! queues a closure and wakes the window with `PostMessageW`. Messages to a
//! window (unlike thread messages) are still dispatched while a modal loop
//! runs, e.g. while the tray menu is open.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};

use anyhow::{Result, anyhow};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE,
    MSG, PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP, WNDCLASSW,
};
use windows::core::w;

/// Wakes the main window to drain [`QUEUE`].
const WM_APP_RUN: u32 = WM_APP + 1;

type Job = Box<dyn FnOnce() + Send>;

/// The main thread's message-only window (0 while no loop runs).
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static QUEUE: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());

/// Runs `f` on the main thread, after the messages already queued there.
/// Returns `false` (and drops `f`) if the main loop isn't running.
pub fn post(f: impl FnOnce() + Send + 'static) -> bool {
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd == 0 {
        return false;
    }
    QUEUE.lock().unwrap().push_back(Box::new(f));
    let hwnd = HWND(hwnd as *mut _);
    unsafe { PostMessageW(Some(hwnd), WM_APP_RUN, WPARAM(0), LPARAM(0)) }.is_ok()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_APP_RUN {
        // Take one job at a time so the lock isn't held while it runs (a job
        // may post more jobs, or open the tray menu's modal loop).
        loop {
            let job = QUEUE.lock().unwrap().pop_front();
            match job {
                Some(job) => job(),
                None => break,
            }
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn create_window() -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: w!("VoiceTypeMainLoop"),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(anyhow!(
                "RegisterClassW: {}",
                windows::core::Error::from_thread()
            ));
        }
        Ok(CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("VoiceTypeMainLoop"),
            w!("VoiceType"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )?)
    }
}

/// Posts the quit request when dropped, so the main loop also ends if the
/// daemon thread panics.
struct QuitOnDrop;

impl Drop for QuitOnDrop {
    fn drop(&mut self) {
        post(|| unsafe { PostQuitMessage(0) });
    }
}

/// See [`crate::platform`]'s threading contract.
pub fn run_main_loop<F>(daemon: F) -> Result<()>
where
    F: FnOnce() -> Result<()> + Send + 'static,
{
    // Per-monitor DPI awareness, so the pill is drawn at the screen's real
    // resolution. Fails harmlessly if a manifest already set it.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let hwnd = match create_window() {
        Ok(hwnd) => hwnd,
        Err(e) => {
            // Without the loop there is no tray, but the daemon still works.
            tracing::warn!("main message loop unavailable: {e:#}");
            return daemon();
        }
    };
    WINDOW.store(hwnd.0 as isize, Ordering::Release);

    let worker = std::thread::Builder::new()
        .name("daemon".into())
        .spawn(move || {
            let _quit = QuitOnDrop;
            daemon()
        })?;

    let mut msg = MSG::default();
    // GetMessageW returns 0 on WM_QUIT and -1 on error.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    WINDOW.store(0, Ordering::Release);
    // Remove the tray icon now: the process may exit before thread-locals drop.
    super::tray::shutdown();
    QUEUE.lock().unwrap().clear();
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    worker
        .join()
        .map_err(|_| anyhow!("daemon thread panicked"))?
}
