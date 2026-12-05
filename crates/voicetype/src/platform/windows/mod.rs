//! Windows backend:
//! - control channel + single instance: named pipe ([`crate::ipc::local_socket`]);
//! - main thread: message loop that hosts the tray ([`ui`]);
//! - hotkeys: low-level keyboard hook on its own thread ([`hotkeys`]);
//! - text output: `SendInput` with Unicode key events, no preedit ([`output`]);
//! - tray: `tray-icon` + `muda` menu ([`tray`]);
//! - pill window: layered topmost click-through window ([`overlay`]);
//! - notifications: WinRT toasts ([`notify`]);
//! - start at logon: `HKCU\...\Run` ([`autostart`]), toggled from the settings window.
//!
//! Microphone access needs nothing special here: cpal (WASAPI) errors, e.g.
//! when the privacy setting blocks desktop apps, surface as recording errors
//! the engine reports in a notification.

mod autostart;
mod hotkeys;
mod notify;
mod output;
mod overlay;
mod registry;
mod tray;
mod ui;

use anyhow::Result;
use tokio::sync::{mpsc, watch};

use crate::app::AppEvent;
use crate::audio::Level;
use crate::config::{Config, Hotkeys};
use crate::hotkeys::KeyInput;
use crate::ipc::local_socket::{self, Endpoint, Server};
use crate::ipc::{Command, StartError};
use crate::overlay::Overlay;
use crate::platform::Backend;
use crate::tray::{StatusUi, TrayModel};

pub use notify::Notifier;
pub use output::Output;
pub use ui::run_main_loop;

/// The fcitx5 / input-method choice is Linux-only.
pub const HAS_OUTPUT_BACKENDS: bool = false;

/// Is VoiceType registered to start at logon?
pub fn autostart_enabled() -> bool {
    autostart::is_enabled()
}

/// Registers (or unregisters) VoiceType to start at logon.
pub fn set_autostart(enabled: bool) -> Result<()> {
    autostart::set_enabled(enabled)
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
        // Only the running daemon touches the registry.
        tokio::task::spawn_blocking(|| {
            notify::register_app_id();
            if let Err(e) = autostart::refresh() {
                tracing::warn!("autostart: {e:#}");
            }
        });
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
        model: TrayModel,
        events: mpsc::UnboundedSender<AppEvent>,
    ) -> Result<StatusUi> {
        tray::spawn(model, events).await
    }

    fn spawn_overlay(&self, level: Level) -> Option<Overlay> {
        overlay::spawn(level)
    }

    fn spawn_key_source(
        &self,
        keys: mpsc::UnboundedSender<KeyInput>,
        shortcuts: watch::Receiver<Hotkeys>,
    ) -> Option<String> {
        hotkeys::spawn_key_source(keys, shortcuts)
    }
}
