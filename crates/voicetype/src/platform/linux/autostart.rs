//! Start VoiceType at login: an XDG autostart entry,
//! `$XDG_CONFIG_HOME/autostart/voicetype.desktop` (the same file `install.sh`
//! writes).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

fn entry_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join("autostart")
        .join("voicetype.desktop")
}

/// Is there an autostart entry that isn't disabled (`Hidden=true`, which
/// desktops write when the user turns an entry off)?
pub fn autostart_enabled() -> bool {
    std::fs::read_to_string(entry_path()).is_ok_and(|s| {
        !s.lines()
            .any(|l| l.trim().eq_ignore_ascii_case("hidden=true"))
    })
}

/// Creates or removes the autostart entry.
pub fn set_autostart(enabled: bool) -> Result<()> {
    let path = entry_path();
    if !enabled {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("removing {}", path.display()))
            }
            _ => Ok(()),
        };
    }
    // The settings window sits next to the daemon: start the daemon.
    let exe = std::env::current_exe().context("locating the executable")?;
    let daemon = exe.with_file_name("voicetype");
    let dir = path.parent().expect("autostart dir");
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::write(&path, desktop_entry(&daemon))
        .with_context(|| format!("writing {}", path.display()))
}

/// Same content as the entry `install.sh` installs.
fn desktop_entry(daemon: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=VoiceType\n\
         Comment=Voice typing with ElevenLabs\n\
         Exec={}\n\
         Icon=audio-input-microphone\n\
         Categories=Utility;Accessibility;\n\
         Terminal=false\n\
         X-KDE-StartupNotify=false\n",
        exec_arg(&daemon.to_string_lossy())
    )
}

/// Quotes a path for a desktop entry's `Exec=` key if needed.
fn exec_arg(path: &str) -> String {
    if path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
    {
        return path.to_string();
    }
    let mut out = String::from("\"");
    for c in path.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    // `%` is a field code in Exec, even inside quotes.
    out.replace('%', "%%")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_quoting() {
        assert_eq!(
            exec_arg("/home/a/.local/bin/voicetype"),
            "/home/a/.local/bin/voicetype"
        );
        assert_eq!(
            exec_arg("/opt/Voice Type/voicetype"),
            "\"/opt/Voice Type/voicetype\""
        );
        assert_eq!(exec_arg("/a/$b%c"), "\"/a/\\$b%%c\"");
    }

    #[test]
    fn entry_has_exec() {
        let e = desktop_entry(Path::new("/x/voicetype"));
        assert!(e.starts_with("[Desktop Entry]\n"));
        assert!(e.contains("\nExec=/x/voicetype\n"));
    }
}
