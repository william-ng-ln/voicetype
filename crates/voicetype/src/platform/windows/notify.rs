//! Toast notifications through WinRT (`Windows.UI.Notifications`).
//!
//! A desktop app that isn't packaged needs an AppUserModelID that Windows
//! knows: [`register_app_id`] registers ours under
//! `HKCU\Software\Classes\AppUserModelId` (name and icon shown on the toast).
//! Replacing a notification uses the toast's tag: a toast with the same tag
//! and group replaces the earlier one.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::core::HSTRING;

use super::registry;
use crate::platform::Notify;

/// Same identifier as the installers (`packaging/packager.toml`).
pub const APP_ID: &str = "io.github.william-ng-ln.voicetype";
const GROUP: &str = "voicetype";
const ICON_PNG: &[u8] = include_bytes!("../../../../../packaging/icons/png/256x256.png");

/// Registers the AppUserModelID toasts are shown under. Best effort.
pub fn register_app_id() {
    let key = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
    let result = (|| -> Result<()> {
        registry::set_string(&key, "DisplayName", "VoiceType")?;
        // The toast icon must be a file: keep a copy in %LOCALAPPDATA%\VoiceType.
        if let Some(dir) = dirs::data_local_dir().map(|d| d.join("VoiceType")) {
            let icon = dir.join("voicetype.png");
            if !icon.exists() {
                std::fs::create_dir_all(&dir)?;
                std::fs::write(&icon, ICON_PNG)?;
            }
            registry::set_string(&key, "IconUri", &icon.to_string_lossy())?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        tracing::warn!("registering the notification app id: {e:#}");
    }
}

#[derive(Clone)]
pub struct Notifier;

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

impl Notify for Notifier {
    async fn notify(&self, summary: &str, body: &str, replaces: u32, timeout_ms: i32) -> u32 {
        let id = if replaces != 0 {
            replaces
        } else {
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        };
        let xml = toast_xml(summary, body, timeout_ms);
        let shown = tokio::task::spawn_blocking(move || show(&xml, id)).await;
        match shown {
            Ok(Ok(toast)) => {
                if timeout_ms > 0 {
                    // Toasts stay up for ~7 s ("short"); take ours down on time.
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(timeout_ms as u64)).await;
                        let _ = tokio::task::spawn_blocking(move || hide(&toast)).await;
                    });
                }
                id
            }
            Ok(Err(e)) => {
                tracing::warn!("notification failed ({e:#}): {summary}: {body}");
                0
            }
            Err(e) => {
                tracing::warn!("notification task: {e}");
                0
            }
        }
    }
}

fn show(xml: &str, id: u32) -> Result<ToastNotification> {
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml)).context("toast XML")?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    toast.SetTag(&HSTRING::from(id.to_string()))?;
    toast.SetGroup(&HSTRING::from(GROUP))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?
        .Show(&toast)
        .context("showing the toast")?;
    Ok(toast)
}

fn hide(toast: &ToastNotification) -> Result<()> {
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Hide(toast)?;
    Ok(())
}

fn toast_xml(summary: &str, body: &str, timeout_ms: i32) -> String {
    let duration = if timeout_ms > 7000 || timeout_ms <= 0 {
        "long"
    } else {
        "short"
    };
    let mut texts = format!("<text>{}</text>", escape(summary));
    if !body.is_empty() {
        texts.push_str(&format!("<text>{}</text>", escape(body)));
    }
    // Silent: a chime while dictating would be picked up by the microphone.
    format!(
        r#"<toast duration="{duration}"><visual><binding template="ToastGeneric">{texts}</binding></visual><audio silent="true"/></toast>"#
    )
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_is_escaped() {
        let xml = toast_xml("Ngôn ngữ: <Tiếng Việt>", "a & b", 1500);
        assert!(xml.contains("<text>Ngôn ngữ: &lt;Tiếng Việt&gt;</text><text>a &amp; b</text>"));
        assert!(xml.contains(r#"duration="short""#));
        assert!(!toast_xml("x", "", 15000).contains("<text></text>"));
    }
}
