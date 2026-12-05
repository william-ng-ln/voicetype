//! Desktop integration: notifications, the system tray, and the daemon's own
//! D-Bus service (`org.voicetype.Daemon`), which the settings window and
//! users' custom shortcuts can call.

use std::collections::HashMap;
use tokio::sync::mpsc;
use zbus::zvariant::Value;
use zbus::Connection;

use crate::app::AppEvent;
use crate::config::Language;

pub const DAEMON_NAME: &str = "org.voicetype.Daemon";
pub const DAEMON_PATH: &str = "/org/voicetype/Daemon";

/// Shows (or replaces, if `replaces` is non-zero) a desktop notification.
/// Returns its id.
pub async fn notify(conn: &Connection, summary: &str, body: &str, replaces: u32, timeout_ms: i32) -> u32 {
    let mut hints: HashMap<&str, Value> = HashMap::new();
    hints.insert("transient", Value::Bool(true));
    hints.insert("desktop-entry", Value::Str("voicetype".into()));
    let res = conn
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

pub struct DaemonIface {
    pub tx: mpsc::UnboundedSender<AppEvent>,
}

#[zbus::interface(name = "org.voicetype.Daemon1")]
impl DaemonIface {
    fn toggle_dictation(&self) {
        let _ = self.tx.send(AppEvent::ToggleDictation);
    }
    fn cycle_language(&self) {
        let _ = self.tx.send(AppEvent::CycleLanguage);
    }
    fn hold_start(&self) {
        let _ = self.tx.send(AppEvent::HoldStart);
    }
    fn hold_stop(&self) {
        let _ = self.tx.send(AppEvent::HoldStop);
    }
    /// Re-reads the config file (the settings window calls this after saving).
    fn reload(&self) {
        let _ = self.tx.send(AppEvent::Reload);
    }
    fn open_settings(&self) {
        let _ = self.tx.send(AppEvent::OpenSettings);
    }
    fn quit(&self) {
        let _ = self.tx.send(AppEvent::Quit);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Idle,
    Recording,
    Dictating,
    Processing,
}

pub struct Tray {
    pub state: TrayState,
    pub language: Language,
    pub llm_enabled: bool,
    pub output_status: String,
    pub warning: Option<String>,
    pub tx: mpsc::UnboundedSender<AppEvent>,
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "voicetype".into()
    }

    fn title(&self) -> String {
        format!("VoiceType [{}]", self.language.short())
    }

    fn icon_name(&self) -> String {
        match self.state {
            TrayState::Idle => "audio-input-microphone",
            TrayState::Recording | TrayState::Dictating => "media-record",
            TrayState::Processing => "view-refresh",
        }
        .into()
    }

    fn status(&self) -> ksni::Status {
        match self.state {
            TrayState::Idle => ksni::Status::Active,
            _ => ksni::Status::NeedsAttention,
        }
    }

    fn attention_icon_name(&self) -> String {
        self.icon_name()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let state = match self.state {
            TrayState::Idle => "Sẵn sàng",
            TrayState::Recording => "Đang nghe…",
            TrayState::Dictating => "Đang đọc chính tả (realtime)…",
            TrayState::Processing => "Đang xử lý…",
        };
        let mut desc = format!(
            "Ngôn ngữ: {}\nLLM: {}\n{}",
            self.language.label(),
            if self.llm_enabled { "bật" } else { "tắt" },
            self.output_status
        );
        if let Some(w) = &self.warning {
            desc.push_str("\n⚠ ");
            desc.push_str(w);
        }
        ksni::ToolTip {
            icon_name: self.icon_name(),
            title: format!("VoiceType: {state}"),
            description: desc,
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(AppEvent::OpenSettings);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let mut items: Vec<ksni::MenuItem<Self>> = Vec::new();
        if let Some(w) = &self.warning {
            items.push(
                StandardItem { label: format!("⚠ {w}"), enabled: false, ..Default::default() }.into(),
            );
            items.push(MenuItem::Separator);
        }
        items.push(
            StandardItem {
                label: if self.state == TrayState::Dictating {
                    "Dừng đọc chính tả".into()
                } else {
                    "Bắt đầu đọc chính tả".into()
                },
                icon_name: "media-record".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(AppEvent::ToggleDictation);
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(
            SubMenu {
                label: format!("Ngôn ngữ: {}", self.language.label()),
                submenu: vec![RadioGroup {
                    selected: self.language.index(),
                    select: Box::new(|t: &mut Self, i| {
                        let _ = t.tx.send(AppEvent::SetLanguage(Language::ALL[i]));
                    }),
                    options: Language::ALL
                        .iter()
                        .map(|l| RadioItem { label: l.label().into(), ..Default::default() })
                        .collect(),
                    ..Default::default()
                }
                .into()],
                ..Default::default()
            }
            .into(),
        );
        items.push(
            CheckmarkItem {
                label: "Sửa bằng LLM".into(),
                checked: self.llm_enabled,
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(AppEvent::ToggleLlm);
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Cài đặt…".into(),
                icon_name: "configure".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(AppEvent::OpenSettings);
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Thoát".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(AppEvent::Quit);
                }),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}
