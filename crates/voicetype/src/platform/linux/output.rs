//! Delivers text to the focused input field over D-Bus.
//!
//! Both backends expose the same interface, `org.voicetype.Output1` at
//! `/org/voicetype/Output`:
//!   A. the fcitx5 addon, on fcitx5's bus name `org.fcitx.Fcitx5`;
//!   B. `voicetype-im`, a Wayland input method, on `org.voicetype.InputMethod`.

use anyhow::{Result, anyhow, bail};
use std::sync::Mutex;
use zbus::Connection;

use crate::config::{Config, OutputBackend};
use crate::i18n::{fill, tr};
use crate::platform::TextSink;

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
        Output {
            conn,
            backend: Mutex::new(backend),
            last_good: Mutex::new(None),
        }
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
        B: serde::Serialize + zbus::zvariant::DynamicType + Sync,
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
                    errors.push(format!("{target:?}: {}", tr().linux_no_focused_field));
                }
                Err(e) => errors.push(format!("{target:?}: {e}")),
            }
        }
        Err(anyhow!(errors.join("; ")))
    }
}

impl TextSink for Output {
    fn supports_preedit(&self) -> bool {
        true
    }

    async fn set_preedit(&self, text: &str) {
        if let Err(e) = self.call("SetPreedit", &(text,)).await {
            tracing::debug!("SetPreedit: {e}");
        }
    }

    async fn clear_preedit(&self) {
        if let Err(e) = self.call("ClearPreedit", &()).await {
            tracing::debug!("ClearPreedit: {e}");
        }
    }

    async fn commit(&self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        match self.call("Commit", &(text,)).await {
            Ok(_) => Ok(()),
            Err(e) => bail!(fill(tr().linux_send_failed, &[&e])),
        }
    }

    /// Describes which backends are reachable.
    async fn status(&self) -> String {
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
                if ok { "OK" } else { tr().linux_unavailable }
            ));
        }
        parts.join(", ")
    }

    fn reconfigure(&self, cfg: &Config) {
        *self.backend.lock().unwrap() = cfg.output.backend;
        *self.last_good.lock().unwrap() = None;
    }
}
