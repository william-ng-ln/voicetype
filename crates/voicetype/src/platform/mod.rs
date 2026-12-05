//! Platform integration. Everything the engine ([`crate::app`]) needs from
//! the operating system goes through the [`Backend`] trait and the free
//! functions every platform module exports. See `platform/README.md` for
//! what each platform must provide and how far each one is.
//!
//! Exactly one of `linux`, `windows`, `macos` is compiled; it is re-exported
//! here as `imp`, and its `Platform` type implements [`Backend`], so the
//! compiler checks that every platform provides the same API.
//!
//! # Threading contract
//!
//! The `voicetype` daemon calls [`run_main_loop`] from the process's main
//! thread and passes it the whole daemon (which builds its own tokio runtime).
//! `run_main_loop` must run that closure on another thread and keep the main
//! thread for the platform's UI event loop, returning once the daemon closure
//! has returned. This exists for macOS, where the tray (NSStatusItem) and
//! windows (the pill's NSPanel) must be created and driven on the main thread
//! inside the AppKit run loop. Linux needs no such loop (ksni and the Wayland
//! overlay run on their own threads), so it simply runs the closure.
//!
//! Consequently every handle the engine gets ([`StatusUi`], [`Overlay`],
//! `Notifier`, `TextSink`) is called from tokio worker threads and must hand
//! work to the UI thread itself (channel, `PostMessage`, GCD main queue, ...)
//! without blocking.

use std::future::Future;

use anyhow::Result;
use tokio::sync::{mpsc, watch};

use crate::app::AppEvent;
use crate::audio::Level;
use crate::config::{Config, Hotkeys};
use crate::hotkeys::KeyInput;
use crate::ipc::StartError;
use crate::overlay::Overlay;
use crate::tray::{StatusUi, TrayModel};

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod imp;

#[cfg(target_os = "windows")]
#[path = "windows/mod.rs"]
mod imp;

#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod imp;

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
compile_error!("VoiceType supports Linux, Windows and macOS only");

/// Each platform module exports these with exactly these signatures:
///
/// ```ignore
/// /// Runs `daemon` on a background thread and the platform UI loop on this
/// /// (main) thread until `daemon` returns; returns its result.
/// pub fn run_main_loop<F>(daemon: F) -> anyhow::Result<()>
/// where F: FnOnce() -> anyhow::Result<()> + Send + 'static;
///
/// /// Client side of the control channel (CLI subcommands, settings window).
/// pub async fn send_command(cmd: crate::ipc::Command) -> anyhow::Result<()>;
///
/// /// Whether the "output backend" choice (fcitx5 / IM) applies here.
/// pub const HAS_OUTPUT_BACKENDS: bool;
///
/// /// Start at login. The state lives in the OS (autostart entry, registry
/// /// `Run` key, login item), not in the config; called by the settings window.
/// pub fn autostart_enabled() -> bool;
/// pub fn set_autostart(enabled: bool) -> anyhow::Result<()>;
/// ```
pub use imp::{
    HAS_OUTPUT_BACKENDS, Platform, autostart_enabled, run_main_loop, send_command, set_autostart,
};

/// The current platform's notifier and text sink types.
pub type Notifier = <Platform as Backend>::Notifier;
pub type Sink = <Platform as Backend>::TextSink;

/// Services of one platform, created once per daemon inside its tokio runtime.
pub trait Backend: Sized + Send + Sync + 'static {
    type Notifier: Notify;
    type TextSink: TextSink;

    /// Claims the single-instance lock and starts serving the control
    /// channel, forwarding commands to `events` (see [`crate::ipc::Command::event`]).
    /// Returns [`StartError::AlreadyRunning`] if another daemon of this user runs.
    fn start(
        events: mpsc::UnboundedSender<AppEvent>,
    ) -> impl Future<Output = Result<Self, StartError>> + Send;

    fn notifier(&self) -> Self::Notifier;

    /// Where dictated text goes. `cfg` is the initial config; later changes
    /// arrive through [`TextSink::reconfigure`].
    fn text_sink(&self, cfg: &Config) -> Self::TextSink;

    /// Shows the tray icon. Menu choices are sent to `events`.
    fn spawn_tray(
        &self,
        model: TrayModel,
        events: mpsc::UnboundedSender<AppEvent>,
    ) -> impl Future<Output = Result<StatusUi>> + Send;

    /// Creates the status pill window (hidden). `None` if unsupported.
    fn spawn_overlay(&self, level: Level) -> Option<Overlay>;

    /// Starts delivering global key presses/releases to `keys`. Returns a
    /// message for the user if hotkeys can't work (missing permission, ...);
    /// the daemon still runs, controlled via the tray and the CLI.
    ///
    /// Keys are observed, except the main key of a matched shortcut (the `T`
    /// of `Meta+Shift+T`): where the platform can, it keeps that key's press,
    /// autorepeats and release from the focused app, as decided by
    /// [`crate::hotkeys::Swallower`]. `hotkeys` carries the current shortcuts
    /// (updated when the user changes them) for that decision. Modifier keys
    /// are never swallowed.
    fn spawn_key_source(
        &self,
        keys: mpsc::UnboundedSender<KeyInput>,
        hotkeys: watch::Receiver<Hotkeys>,
    ) -> Option<String>;
}

/// Desktop notifications.
pub trait Notify: Clone + Send + Sync + 'static {
    /// Shows a notification, replacing notification `replaces` if non-zero
    /// and still shown. Returns the new notification's id (0 if unknown).
    /// Must not fail: log problems instead.
    fn notify(
        &self,
        summary: &str,
        body: &str,
        replaces: u32,
        timeout_ms: i32,
    ) -> impl Future<Output = u32> + Send;
}

/// Delivers text to the focused input field.
pub trait TextSink: Send + Sync + 'static {
    /// Can this sink show uncommitted text (preedit) inside the focused field?
    /// If not, the engine shows the live transcript only in the pill and
    /// never calls `set_preedit` / `clear_preedit`.
    fn supports_preedit(&self) -> bool;

    fn set_preedit(&self, text: &str) -> impl Future<Output = ()> + Send;

    fn clear_preedit(&self) -> impl Future<Output = ()> + Send;

    /// Types `text` into the focused field.
    fn commit(&self, text: &str) -> impl Future<Output = Result<()>> + Send;

    /// One line describing whether output works, for the tray tooltip.
    fn status(&self) -> impl Future<Output = String> + Send;

    /// Applies a reloaded config.
    fn reconfigure(&self, cfg: &Config);
}
