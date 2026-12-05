//! Delivers text to the focused input field.
//!
//! Both backends expose the same D-Bus interface, `org.voicetype.Output1` at
//! `/org/voicetype/Output`:
//!   A. the fcitx5 addon, on fcitx5's bus name `org.fcitx.Fcitx5`;
//!   B. `voicetype-im`, a Wayland input method, on `org.voicetype.InputMethod`.

use anyhow::{anyhow, bail, Result};
use std::sync::Mutex;
use zbus::Connection;

use crate::config::OutputBackend;

pub const PATH: &str = "/org/voicetype/Output";
pub const INTERFACE: &str = "org.voicetype.Output1";
pub const FCITX_NAME: &str = "org.fcitx.Fcitx5";
pub const IM_NAME: &str = "org.voicetype.InputMethod";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Fcitx,
    Im,
}

impl Target {
    fn bus_name(self) -> &'static str {
        match self {
            Target::Fcitx => FCITX_NAME,
            Target::Im => IM_NAME,
        }
    }
}

pub struct Output {
    conn: Connection,
    backend: Mutex<OutputBackend>,
    /// The target that answered last, tried first next time.
    last_good: Mutex<Option<Target>>,
}

impl Output {
    pub fn new(conn: Connection, backend: OutputBackend) -> Output {
        Output { conn, backend: Mutex::new(backend), last_good: Mutex::new(None) }
    }

    pub fn set_backend(&self, backend: OutputBackend) {
        *self.backend.lock().unwrap() = backend;
        *self.last_good.lock().unwrap() = None;
    }

    fn targets(&self) -> Vec<Target> {
        match *self.backend.lock().unwrap() {
            OutputBackend::Fcitx => vec![Target::Fcitx],
            OutputBackend::Im => vec![Target::Im],
            OutputBackend::Auto => match *self.last_good.lock().unwrap() {
                Some(Target::Im) => vec![Target::Im, Target::Fcitx],
                _ => vec![Target::Fcitx, Target::Im],
            },
        }
    }

    async fn call<B>(&self, method: &str, body: &B) -> Result<bool>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let mut errors = Vec::new();
        for target in self.targets() {
            match self
                .conn
                .call_method(Some(target.bus_name()), PATH, Some(INTERFACE), method, body)
                .await
            {
                Ok(reply) => {
                    *self.last_good.lock().unwrap() = Some(target);
                    let ok: bool = reply.body().deserialize().unwrap_or(false);
                    if ok {
                        return Ok(true);
                    }
                    // Reachable but no focused field there: try the other one.
                    errors.push(format!("{target:?}: không có ô nhập đang focus"));
                }
                Err(e) => errors.push(format!("{target:?}: {e}")),
            }
        }
        Err(anyhow!(errors.join("; ")))
    }

    pub async fn set_preedit(&self, text: &str) {
        if let Err(e) = self.call("SetPreedit", &(text,)).await {
            tracing::debug!("SetPreedit: {e}");
        }
    }

    pub async fn clear_preedit(&self) {
        if let Err(e) = self.call("ClearPreedit", &()).await {
            tracing::debug!("ClearPreedit: {e}");
        }
    }

    pub async fn commit(&self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        match self.call("Commit", &(text,)).await {
            Ok(_) => Ok(()),
            Err(e) => bail!("Không gửi được chữ vào ô nhập ({e})"),
        }
    }

    /// Describes which backends are reachable, for the tray tooltip.
    pub async fn status(&self) -> String {
        let mut parts = Vec::new();
        for t in [Target::Fcitx, Target::Im] {
            let ok = self
                .conn
                .call_method(Some(t.bus_name()), PATH, Some(INTERFACE), "Ping", &())
                .await
                .is_ok();
            parts.push(format!(
                "{}: {}",
                match t {
                    Target::Fcitx => "fcitx5 addon",
                    Target::Im => "VoiceType IM",
                },
                if ok { "OK" } else { "không có" }
            ));
        }
        parts.join(", ")
    }
}

/// Is `c` a character written without spaces between words?
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3000..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

/// Joins dictated segments: a space between words, none around CJK text.
pub fn needs_space(prev: Option<char>, next: &str) -> bool {
    let Some(prev) = prev else { return false };
    let Some(first) = next.chars().next() else { return false };
    !(prev.is_whitespace() || first.is_whitespace() || is_cjk(prev) || is_cjk(first))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spacing() {
        assert!(needs_space(Some('.'), "Xin"));
        assert!(!needs_space(None, "Xin"));
        assert!(!needs_space(Some('。'), "今日"));
        assert!(!needs_space(Some('a'), " b"));
    }
}
