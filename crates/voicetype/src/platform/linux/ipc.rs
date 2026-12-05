//! The daemon's D-Bus service `org.voicetype.Daemon` (interface
//! `org.voicetype.Daemon1`), called by the CLI, the settings window and
//! users' custom shortcuts. Owning the bus name is the single-instance lock.

use anyhow::{Context, Result};
use tokio::sync::mpsc;

use crate::app::AppEvent;
use crate::ipc::Command;

pub const DAEMON_NAME: &str = "org.voicetype.Daemon";
pub const DAEMON_PATH: &str = "/org/voicetype/Daemon";
pub const DAEMON_INTERFACE: &str = "org.voicetype.Daemon1";

pub struct DaemonIface {
    pub tx: mpsc::UnboundedSender<AppEvent>,
}

impl DaemonIface {
    fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd.event());
    }
}

#[zbus::interface(name = "org.voicetype.Daemon1")]
impl DaemonIface {
    fn toggle_dictation(&self) {
        self.send(Command::ToggleDictation);
    }
    fn cycle_language(&self) {
        self.send(Command::CycleLanguage);
    }
    fn hold_start(&self) {
        self.send(Command::HoldStart);
    }
    fn hold_stop(&self) {
        self.send(Command::HoldStop);
    }
    /// Re-reads the config file (the settings window calls this after saving).
    fn reload(&self) {
        self.send(Command::Reload);
    }
    fn open_settings(&self) {
        self.send(Command::OpenSettings);
    }
    fn quit(&self) {
        self.send(Command::Quit);
    }
}

/// Calls `cmd` on the running daemon.
pub async fn send_command(cmd: Command) -> Result<()> {
    let conn = zbus::Connection::session()
        .await
        .context("connecting to the session bus")?;
    conn.call_method(
        Some(DAEMON_NAME),
        DAEMON_PATH,
        Some(DAEMON_INTERFACE),
        cmd.dbus_method(),
        &(),
    )
    .await
    .context(crate::i18n::tr().cli_not_running)?;
    Ok(())
}
