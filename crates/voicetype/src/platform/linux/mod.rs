//! Linux (KDE Plasma 6 / Wayland) backend:
//! - control channel + single instance: D-Bus name `org.voicetype.Daemon` ([`ipc`]);
//! - hotkeys: evdev ([`hotkeys`]);
//! - text output: fcitx5 addon or `voicetype-im` over D-Bus ([`output`]);
//! - tray: StatusNotifierItem via ksni ([`tray`]);
//! - pill window: wlr-layer-shell ([`overlay`]);
//! - notifications: `org.freedesktop.Notifications` ([`notify`]);
//! - start at login: XDG autostart entry ([`autostart`]).

mod autostart;
mod hotkeys;
pub mod ipc;
mod notify;
pub mod output;
mod overlay;
mod swallow;
mod tray;

use anyhow::{Context, Result};
use tokio::sync::{mpsc, watch};

use crate::app::AppEvent;
use crate::audio::Level;
use crate::config::{Config, Hotkeys};
use crate::hotkeys::KeyInput;
use crate::ipc::StartError;
use crate::overlay::Overlay;
use crate::platform::Backend;
use crate::tray::{StatusUi, TrayModel};

pub use autostart::{autostart_enabled, set_autostart};
pub use ipc::send_command;
pub use notify::Notifier;
pub use output::Output;

/// The fcitx5 / input-method choice in the settings applies here.
pub const HAS_OUTPUT_BACKENDS: bool = true;

/// Nothing on Linux needs the main thread (ksni and the Wayland overlay run
/// their own threads), so the daemon simply runs here.
pub fn run_main_loop<F>(daemon: F) -> Result<()>
where
    F: FnOnce() -> Result<()> + Send + 'static,
{
    daemon()
}

pub struct Platform {
    /// Session bus connection; it serves the daemon interface and owns the bus name.
    conn: zbus::Connection,
}

impl Backend for Platform {
    type Notifier = Notifier;
    type TextSink = Output;

    async fn start(events: mpsc::UnboundedSender<AppEvent>) -> Result<Self, StartError> {
        let build = async {
            // zbus requests names with AllowReplacement | ReplaceExisting by
            // default, which would let a second daemon silently steal the
            // name from the first. Turn both off so it gets NameTaken.
            zbus::connection::Builder::session()?
                .allow_name_replacements(false)
                .replace_existing_names(false)
                .name(ipc::DAEMON_NAME)?
                .serve_at(ipc::DAEMON_PATH, ipc::DaemonIface { tx: events })?
                .build()
                .await
        };
        match build.await {
            Ok(conn) => Ok(Platform { conn }),
            Err(zbus::Error::NameTaken) => Err(StartError::AlreadyRunning),
            Err(e) => Err(StartError::Other(
                anyhow::Error::new(e).context("connecting to the session bus"),
            )),
        }
    }

    fn notifier(&self) -> Notifier {
        Notifier {
            conn: self.conn.clone(),
        }
    }

    fn text_sink(&self, cfg: &Config) -> Output {
        Output::new(self.conn.clone(), cfg.output.backend)
    }

    async fn spawn_tray(
        &self,
        model: TrayModel,
        events: mpsc::UnboundedSender<AppEvent>,
    ) -> Result<StatusUi> {
        tray::spawn(model, events)
            .await
            .context("registering the tray icon")
    }

    fn spawn_overlay(&self, level: Level) -> Option<Overlay> {
        let overlay = overlay::spawn(level);
        if overlay.is_none() {
            tracing::warn!("status pill unavailable (no layer-shell support?)");
        }
        overlay
    }

    fn spawn_key_source(
        &self,
        keys: mpsc::UnboundedSender<KeyInput>,
        shortcuts: watch::Receiver<Hotkeys>,
    ) -> Option<String> {
        // evdev only observes keys. Swallowing the main key of a shortcut is
        // done inside fcitx5 by the VoiceType addon, which gets the list of
        // shortcuts from `swallow`.
        swallow::spawn(self.conn.clone(), shortcuts);
        hotkeys::spawn_key_source(keys)
    }
}
