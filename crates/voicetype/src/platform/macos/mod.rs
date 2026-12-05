//! macOS backend. Status: control channel and single instance work (unix
//! socket via [`crate::ipc::local_socket`]); everything else is a stub that
//! logs "not implemented yet". See `platform/README.md` for the contract.
//!
//! Keep everything macOS-specific inside this directory: split this file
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
/// AppKit, which requires NSStatusItem and windows on the main thread.
pub fn run_main_loop<F>(daemon: F) -> Result<()>
where
    F: FnOnce() -> Result<()> + Send + 'static,
{
    // TODO(macos): create NSApplication (activation policy Accessory: no Dock
    // icon), start `daemon` on a thread, run `NSApp.run()` here and stop it
    // (on the main queue) when `daemon` returns. Until then, just wait.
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
    /// Serves the unix socket; also the single-instance lock.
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
        // TODO(macos): NSStatusItem (e.g. via the `tray-icon` crate), created on
        // the main thread: template icon from TrayModel::icon(), tooltip from
        // TrayModel::tooltip(), NSMenu from TrayModel::menu().
        bail!("menu bar icon not implemented yet on macOS")
    }

    fn spawn_overlay(&self, _level: Level) -> Option<Overlay> {
        // TODO(macos): borderless non-activating NSPanel (ignoresMouseEvents,
        // transparent background, level above the Dock, all Spaces) centred just
        // above NSScreen.visibleFrame's bottom; draw with overlay::render into a
        // CGImage/CALayer at backingScaleFactor; state in overlay::PillState.
        tracing::warn!("status pill not implemented yet on macOS");
        None
    }

    fn spawn_key_source(&self, _keys: mpsc::UnboundedSender<KeyInput>) -> Option<String> {
        // TODO(macos): listen-only CGEventTap (kCGEventKeyDown/KeyUp/FlagsChanged)
        // on its own CFRunLoop thread; map virtual key codes and modifier flags to
        // hotkeys::Key and send (Key, KeyAction). Needs the Input Monitoring
        // permission: return a user-facing message when it's missing.
        tracing::warn!("global hotkeys not implemented yet on macOS");
        Some("Phím tắt chưa được hỗ trợ trên macOS (đang phát triển).".into())
    }
}

/// Desktop notifications.
#[derive(Clone)]
pub struct Notifier;

impl Notify for Notifier {
    async fn notify(&self, summary: &str, body: &str, _replaces: u32, _timeout_ms: i32) -> u32 {
        // TODO(macos): UNUserNotificationCenter (needs a bundled .app with an
        // identifier; ask for authorization once).
        tracing::warn!("notification (not implemented yet on macOS): {summary}: {body}");
        0
    }
}

/// Types text into the focused field.
pub struct Output;

impl TextSink for Output {
    fn supports_preedit(&self) -> bool {
        // Synthesized key events can't show uncommitted text: the pill shows
        // the live transcript.
        false
    }

    async fn set_preedit(&self, _text: &str) {}

    async fn clear_preedit(&self) {}

    async fn commit(&self, _text: &str) -> Result<()> {
        // TODO(macos): CGEventCreateKeyboardEvent + CGEventKeyboardSetUnicodeString
        // in chunks (≤ 20 UTF-16 units per event), posted to kCGHIDEventTap. Needs
        // the Accessibility permission.
        bail!("text output not implemented yet on macOS")
    }

    async fn status(&self) -> String {
        "Chèn chữ: chưa hỗ trợ trên macOS".into()
    }

    fn reconfigure(&self, _cfg: &Config) {}
}
