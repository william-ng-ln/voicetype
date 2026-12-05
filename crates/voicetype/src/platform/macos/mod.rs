//! macOS backend. See `platform/README.md` for the contract.
//!
//! - Main loop: `NSApplication` with the *accessory* activation policy (no
//!   Dock icon, no menu bar of its own; `LSUIElement` in the bundle's
//!   Info.plist does the same before launch). Everything AppKit runs on the
//!   main thread; the daemon's handles queue work there with GCD ([`on_main`]).
//! - Control channel / single instance: unix socket ([`crate::ipc::local_socket`]).
//! - Hotkeys: listen-only `CGEventTap` ([`hotkeys`]), needs Input Monitoring.
//! - Text output: synthetic Unicode key events ([`output`]), needs Accessibility.
//! - Menu bar item: `NSStatusItem` ([`tray`]).
//! - Pill: borderless non-activating `NSPanel` ([`overlay`]).
//! - Notifications: `UNUserNotificationCenter` ([`notify`]).
//! - Microphone permission and login item (`SMAppService`, toggled from the
//!   settings window): [`permissions`].

mod hotkeys;
mod notify;
mod output;
mod overlay;
mod permissions;
mod tray;

use anyhow::{Result, anyhow};
use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
};
use objc2_foundation::NSPoint;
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
pub use permissions::{autostart_enabled, set_autostart};

/// The fcitx5 / input-method choice is Linux-only.
pub const HAS_OUTPUT_BACKENDS: bool = false;

/// Runs `f` on the main thread (asynchronously, in order, from the AppKit
/// run loop). Safe to call from any thread; never blocks.
pub(crate) fn on_main(f: impl FnOnce(MainThreadMarker) + Send + 'static) {
    DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
        f(mtm)
    });
}

/// Runs `daemon` on a background thread and the AppKit run loop on this
/// (main) thread until `daemon` returns.
pub fn run_main_loop<F>(daemon: F) -> Result<()>
where
    F: FnOnce() -> Result<()> + Send + 'static,
{
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| anyhow!("run_main_loop must be called on the main thread"))?;
    let app = NSApplication::sharedApplication(mtm);
    // No Dock icon and no app menu: VoiceType lives in the menu bar only.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let worker = std::thread::Builder::new()
        .name("daemon".into())
        .spawn(move || {
            let result = daemon();
            on_main(stop_app);
            result
        })?;

    // Returns after `stop_app` (queued above) has run.
    app.run();

    worker
        .join()
        .map_err(|_| anyhow!("daemon thread panicked"))?
}

/// Ends `NSApplication::run`. `stop:` only takes effect after the run loop
/// has handled an event, and a GCD block isn't one, so post a dummy event.
fn stop_app(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    app.stop(None);
    let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    );
    if let Some(event) = event {
        app.postEvent_atStart(&event, true);
    }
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
        let server = local_socket::serve(&Endpoint::default_for_user(), events.clone()).await?;
        // Ask for the microphone now rather than when the first recording
        // starts (the system prompt would otherwise eat the first words).
        if let Some(warning) = permissions::check_microphone() {
            tracing::warn!("{warning}");
            let _ = events.send(AppEvent::Warning(Some(warning)));
        }
        Ok(Platform { _server: server })
    }

    fn notifier(&self) -> Notifier {
        Notifier::new()
    }

    fn text_sink(&self, _cfg: &Config) -> Output {
        Output
    }

    async fn spawn_tray(
        &self,
        model: TrayModel,
        events: mpsc::UnboundedSender<AppEvent>,
    ) -> Result<StatusUi> {
        Ok(tray::spawn(model, events))
    }

    fn spawn_overlay(&self, level: Level) -> Option<Overlay> {
        Some(overlay::spawn(level))
    }

    fn spawn_key_source(
        &self,
        keys: mpsc::UnboundedSender<KeyInput>,
        shortcuts: watch::Receiver<Hotkeys>,
    ) -> Option<String> {
        hotkeys::spawn(keys, shortcuts)
    }
}
