//! Start VoiceType at logon, via the per-user `Run` registry key (no admin
//! rights needed; it shows up in Task Manager's "Startup apps").
//!
//! The config has no autostart option yet, so nothing calls this module;
//! it's here for the settings window / installer to use.
#![allow(dead_code)]

use anyhow::{Context, Result};

use super::registry;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "VoiceType";

/// The command line registered for this executable.
fn command() -> Result<String> {
    let exe = std::env::current_exe().context("locating voicetype.exe")?;
    // The settings binary sits next to the daemon: register the daemon.
    let exe = exe.with_file_name(format!("voicetype{}", std::env::consts::EXE_SUFFIX));
    Ok(format!("\"{}\"", exe.display()))
}

/// Is VoiceType registered to start at logon?
pub fn is_enabled() -> bool {
    registry::get_string(RUN_KEY, VALUE_NAME).is_some()
}

/// Registers (or unregisters) VoiceType to start at logon.
pub fn set_enabled(enabled: bool) -> Result<()> {
    if enabled {
        registry::set_string(RUN_KEY, VALUE_NAME, &command()?)
    } else {
        registry::delete_value(RUN_KEY, VALUE_NAME)
    }
}

/// If autostart is on but points to another path (the app was moved or
/// reinstalled elsewhere), points it at this executable.
pub fn refresh() -> Result<()> {
    match registry::get_string(RUN_KEY, VALUE_NAME) {
        Some(current) if current != command()? => set_enabled(true),
        _ => Ok(()),
    }
}
