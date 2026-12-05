//! System tray via the StatusNotifierItem protocol (ksni), as used by KDE
//! Plasma. Content comes from the shared [`TrayModel`].

use anyhow::Result;
use ksni::TrayMethods;
use tokio::sync::mpsc;

use crate::app::AppEvent;
use crate::tray::{MenuEntry, StatusUi, TrayIcon, TrayModel, TrayState};

struct Tray {
    model: TrayModel,
    tx: mpsc::UnboundedSender<AppEvent>,
}

impl Tray {
    fn send(&self, ev: AppEvent) {
        let _ = self.tx.send(ev);
    }
}

fn icon_name(icon: TrayIcon) -> &'static str {
    match icon {
        TrayIcon::Idle => "audio-input-microphone",
        TrayIcon::Recording => "media-record",
        TrayIcon::Processing => "view-refresh",
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "voicetype".into()
    }

    fn title(&self) -> String {
        self.model.title()
    }

    fn icon_name(&self) -> String {
        icon_name(self.model.icon()).into()
    }

    fn status(&self) -> ksni::Status {
        match self.model.state {
            TrayState::Idle => ksni::Status::Active,
            _ => ksni::Status::NeedsAttention,
        }
    }

    fn attention_icon_name(&self) -> String {
        self.icon_name()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let (title, description) = self.model.tooltip();
        ksni::ToolTip {
            icon_name: self.icon_name(),
            title,
            description,
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(self.model.activate_event());
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        self.model
            .menu()
            .into_iter()
            .map(|entry| -> ksni::MenuItem<Self> {
                match entry {
                    MenuEntry::Label(label) => StandardItem {
                        label,
                        enabled: false,
                        ..Default::default()
                    }
                    .into(),
                    MenuEntry::Separator => MenuItem::Separator,
                    MenuEntry::Action { label, icon, event } => StandardItem {
                        label,
                        icon_name: icon.unwrap_or_default().into(),
                        activate: Box::new(move |t: &mut Self| t.send(event.clone())),
                        ..Default::default()
                    }
                    .into(),
                    MenuEntry::Check {
                        label,
                        checked,
                        event,
                    } => CheckmarkItem {
                        label,
                        checked,
                        activate: Box::new(move |t: &mut Self| t.send(event.clone())),
                        ..Default::default()
                    }
                    .into(),
                    MenuEntry::Radio {
                        label,
                        options,
                        selected,
                    } => {
                        let (labels, events): (Vec<_>, Vec<_>) = options.into_iter().unzip();
                        SubMenu {
                            label,
                            submenu: vec![
                                RadioGroup {
                                    selected,
                                    select: Box::new(move |t: &mut Self, i| {
                                        if let Some(ev) = events.get(i) {
                                            t.send(ev.clone());
                                        }
                                    }),
                                    options: labels
                                        .into_iter()
                                        .map(|label| RadioItem {
                                            label,
                                            ..Default::default()
                                        })
                                        .collect(),
                                }
                                .into(),
                            ],
                            ..Default::default()
                        }
                        .into()
                    }
                }
            })
            .collect()
    }
}

/// Registers the tray item. Updates are applied in order by one task.
pub async fn spawn(model: TrayModel, events: mpsc::UnboundedSender<AppEvent>) -> Result<StatusUi> {
    let handle = Tray { model, tx: events }.spawn().await?;
    let (tx, mut rx) = mpsc::unbounded_channel::<TrayModel>();
    tokio::spawn(async move {
        while let Some(mut model) = rx.recv().await {
            // Only the newest model matters.
            while let Ok(newer) = rx.try_recv() {
                model = newer;
            }
            if handle.update(move |t| t.model = model).await.is_none() {
                break; // tray service gone
            }
        }
    });
    Ok(StatusUi::new(move |m| {
        let _ = tx.send(m);
    }))
}
