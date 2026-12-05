//! Windows backend. Status: control channel and single instance work (named
//! pipe via [`crate::ipc::local_socket`]); everything else is a stub that
//! logs "not implemented yet". See `platform/README.md` for the contract.
//!
//! Keep everything Windows-specific inside this directory: split this file
//! into submodules (hotkeys.rs, output.rs, tray.rs, overlay.rs, notify.rs)
//! as they get real implementations.

use anyhow::{Result, anyhow, bail};
use tokio::sync::mpsc;

use crate::app::AppEvent;
use crate::audio::Level;
use crate::config::Config;
use crate::hotkeys::KeyInput;
use crate::ipc::local_socket::{self, Endpoint, Server};
use crate::ipc::{Command, StartError};
use crate::overlay::Overlay;
use crate::platform::{Backend, Notify, TextSink};
use crate::tray::{StatusUi, TrayModel};

/// The fcitx5 / input-method choice is Linux-only.
pub const HAS_OUTPUT_BACKENDS: bool = false;

/// Runs `daemon` on a background thread; the main thread is reserved for
/// the UI message loop.
pub fn run_main_loop<F>(daemon: F) -> Result<()>
where
    F: FnOnce() -> Result<()> + Send + 'static,
{
    // TODO(windows): if the tray / pill windows end up owned by the main
    // thread, run a GetMessageW/DispatchMessageW loop here and post WM_QUIT
    // when `daemon` returns. Until then, just wait for the daemon.
    let worker = std::thread::Builder::new()
        .name("daemon".into())
        .spawn(daemon)?;
    worker
        .join()
        .map_err(|_| anyhow!("daemon thread panicked"))?
}

/// Client side of the control channel (CLI subcommands, settings window).
pub async fn send_command(cmd: Command) -> Result<()> {
    local_socket::send(&Endpoint::default_for_user(), cmd).await
}

pub struct Platform {
    /// Serves the named pipe; also the single-instance lock.
    _server: Server,
}

impl Backend for Platform {
    type Notifier = Notifier;
    type TextSink = Output;

    async fn start(events: mpsc::UnboundedSender<AppEvent>) -> Result<Self, StartError> {
        let server = local_socket::serve(&Endpoint::default_for_user(), events).await?;
        Ok(Platform { _server: server })
    }

    fn notifier(&self) -> Notifier {
        Notifier
    }

    fn text_sink(&self, _cfg: &Config) -> Output {
        Output
    }

    async fn spawn_tray(
        &self,
        _model: TrayModel,
        _events: mpsc::UnboundedSender<AppEvent>,
    ) -> Result<StatusUi> {
        // TODO(windows): notification-area icon with the `tray-icon` crate
        // (Shell_NotifyIconW): icon from TrayModel::icon(), tooltip from
        // TrayModel::tooltip(), context menu from TrayModel::menu().
        bail!("tray icon not implemented yet on Windows")
    }

    fn spawn_overlay(&self, _level: Level) -> Option<Overlay> {
        // TODO(windows): layered, topmost, click-through window
        // (WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE |
        // WS_EX_TOOLWINDOW) centred just above the taskbar (SystemParametersInfo
        // SPI_GETWORKAREA), drawn with overlay::render into a premultiplied BGRA
        // DIB and shown with UpdateLayeredWindow; state in overlay::PillState.
        tracing::warn!("status pill not implemented yet on Windows");
        None
    }

    fn spawn_key_source(&self, _keys: mpsc::UnboundedSender<KeyInput>) -> Option<String> {
        // TODO(windows): low-level keyboard hook (SetWindowsHookExW WH_KEYBOARD_LL)
        // on a thread with a message loop; map VK codes to hotkeys::Key and send
        // (Key, KeyAction). Always CallNextHookEx: observe, don't swallow.
        tracing::warn!("global hotkeys not implemented yet on Windows");
        Some("Phím tắt chưa được hỗ trợ trên Windows (đang phát triển).".into())
    }
}

/// Desktop notifications.
#[derive(Clone)]
pub struct Notifier;

impl Notify for Notifier {
    async fn notify(&self, summary: &str, body: &str, _replaces: u32, _timeout_ms: i32) -> u32 {
        // TODO(windows): toast notifications (e.g. `winrt-notification` /
        // Windows.UI.Notifications; needs an AppUserModelID).
        tracing::warn!("notification (not implemented yet on Windows): {summary}: {body}");
        0
    }
}

/// Types text into the focused field.
pub struct Output;

impl TextSink for Output {
    fn supports_preedit(&self) -> bool {
        // SendInput can't show uncommitted text: the pill shows the live transcript.
        false
    }

    async fn set_preedit(&self, _text: &str) {}

    async fn clear_preedit(&self) {}

    async fn commit(&self, _text: &str) -> Result<()> {
        // TODO(windows): SendInput with KEYEVENTF_UNICODE key down/up pairs per
        // UTF-16 unit (surrogate pairs as two units); don't run on a tokio worker
        // for long texts (spawn_blocking).
        bail!("text output not implemented yet on Windows")
    }

    async fn status(&self) -> String {
        "Chèn chữ: chưa hỗ trợ trên Windows".into()
    }

    fn reconfigure(&self, _cfg: &Config) {}
}
