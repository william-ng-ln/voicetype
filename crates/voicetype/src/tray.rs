//! What the tray icon shows, independent of the platform's tray API.
//!
//! The engine pushes a [`TrayModel`] whenever something changes; a platform
//! tray turns it into its native icon, tooltip and menu using [`TrayModel::icon`],
//! [`TrayModel::tooltip`] and [`TrayModel::menu`], and sends the chosen
//! [`MenuEntry`] events back to the engine. Keeping the strings here means the
//! platform trays never duplicate them.

use std::sync::Arc;

use crate::app::AppEvent;
use crate::config::Language;
use crate::i18n::{Lang, fill};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Idle,
    Recording,
    Dictating,
    Processing,
}

/// Everything the tray displays.
#[derive(Debug, Clone, PartialEq)]
pub struct TrayModel {
    pub state: TrayState,
    pub language: Language,
    pub llm_enabled: bool,
    /// Which text output backends are reachable (free text, may be empty).
    pub output_status: String,
    /// A non-fatal problem (hotkeys unavailable, ...).
    pub warning: Option<String>,
    /// UI language of the texts (part of the model so that a language
    /// change makes trays that skip unchanged models rebuild).
    pub ui_language: Lang,
}

/// Icon to show; platforms map it to a themed icon name or a bundled image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayIcon {
    Idle,
    Recording,
    Processing,
}

/// A platform-neutral menu entry.
#[derive(Debug, Clone)]
pub enum MenuEntry {
    /// Greyed-out informational line.
    Label(String),
    Separator,
    Action {
        label: String,
        icon: Option<&'static str>,
        event: AppEvent,
    },
    Check {
        label: String,
        checked: bool,
        event: AppEvent,
    },
    /// A submenu of mutually exclusive choices.
    Radio {
        label: String,
        options: Vec<(String, AppEvent)>,
        selected: usize,
    },
}

impl TrayModel {
    pub fn icon(&self) -> TrayIcon {
        match self.state {
            TrayState::Idle => TrayIcon::Idle,
            TrayState::Recording | TrayState::Dictating => TrayIcon::Recording,
            TrayState::Processing => TrayIcon::Processing,
        }
    }

    /// Short title, e.g. for the tray item's name.
    pub fn title(&self) -> String {
        format!("VoiceType [{}]", self.language.short())
    }

    /// Tooltip heading and body.
    pub fn tooltip(&self) -> (String, String) {
        let t = self.ui_language.strings();
        let state = match self.state {
            TrayState::Idle => t.state_idle,
            TrayState::Recording => t.state_listening,
            TrayState::Dictating => t.state_dictating_realtime,
            TrayState::Processing => t.state_processing,
        };
        let mut desc = format!(
            "{}\n{}",
            fill(
                t.speech_language_is,
                &[&self.language.label_in(self.ui_language)]
            ),
            fill(t.tray_llm, &[if self.llm_enabled { &t.on } else { &t.off }]),
        );
        if !self.output_status.is_empty() {
            desc.push('\n');
            desc.push_str(&self.output_status);
        }
        if let Some(w) = &self.warning {
            desc.push_str("\n⚠ ");
            desc.push_str(w);
        }
        (format!("VoiceType: {state}"), desc)
    }

    /// Event for a left click on the icon.
    pub fn activate_event(&self) -> AppEvent {
        AppEvent::OpenSettings
    }

    pub fn menu(&self) -> Vec<MenuEntry> {
        let t = self.ui_language.strings();
        let mut items = Vec::new();
        if let Some(w) = &self.warning {
            items.push(MenuEntry::Label(format!("⚠ {w}")));
            items.push(MenuEntry::Separator);
        }
        items.push(MenuEntry::Action {
            label: if self.state == TrayState::Dictating {
                t.menu_stop_dictation.into()
            } else {
                t.menu_start_dictation.into()
            },
            icon: Some("media-record"),
            event: AppEvent::ToggleDictation,
        });
        items.push(MenuEntry::Separator);
        items.push(MenuEntry::Radio {
            label: fill(
                t.speech_language_is,
                &[&self.language.label_in(self.ui_language)],
            ),
            options: Language::ALL
                .iter()
                .map(|l| {
                    (
                        l.label_in(self.ui_language).to_string(),
                        AppEvent::SetLanguage(*l),
                    )
                })
                .collect(),
            selected: self.language.index(),
        });
        items.push(MenuEntry::Check {
            label: t.menu_llm.into(),
            checked: self.llm_enabled,
            event: AppEvent::ToggleLlm,
        });
        items.push(MenuEntry::Separator);
        items.push(MenuEntry::Action {
            label: t.menu_settings.into(),
            icon: Some("configure"),
            event: AppEvent::OpenSettings,
        });
        items.push(MenuEntry::Action {
            label: t.menu_quit.into(),
            icon: Some("application-exit"),
            event: AppEvent::Quit,
        });
        items
    }
}

/// Handle the engine uses to update the tray. Cheap to clone.
///
/// Platforms build it with [`StatusUi::new`] from a function that forwards
/// the model to their tray (it must not block: queue it to the tray's thread).
#[derive(Clone)]
pub struct StatusUi {
    update: Arc<dyn Fn(TrayModel) + Send + Sync>,
}

impl StatusUi {
    pub fn new(update: impl Fn(TrayModel) + Send + Sync + 'static) -> StatusUi {
        StatusUi {
            update: Arc::new(update),
        }
    }

    pub fn set(&self, model: TrayModel) {
        (self.update)(model)
    }
}
