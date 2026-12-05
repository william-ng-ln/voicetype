//! Desktop notifications via `org.freedesktop.Notifications`.

use std::collections::HashMap;
use zbus::Connection;
use zbus::zvariant::Value;

use crate::platform::Notify;

#[derive(Clone)]
pub struct Notifier {
    pub(super) conn: Connection,
}

impl Notify for Notifier {
    async fn notify(&self, summary: &str, body: &str, replaces: u32, timeout_ms: i32) -> u32 {
        let mut hints: HashMap<&str, Value> = HashMap::new();
        hints.insert("transient", Value::Bool(true));
        hints.insert("desktop-entry", Value::Str("voicetype".into()));
        let res = self
            .conn
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    "VoiceType",
                    replaces,
                    "audio-input-microphone",
                    summary,
                    body,
                    Vec::<&str>::new(),
                    hints,
                    timeout_ms,
                ),
            )
            .await;
        match res {
            Ok(reply) => reply.body().deserialize::<u32>().unwrap_or(0),
            Err(e) => {
                tracing::warn!("notification failed: {e}");
                0
            }
        }
    }
}
