//! VoiceType: voice typing into any app.
//!
//! Platform-independent core: [`config`], [`audio`], [`stt`], [`llm`], the
//! engine in [`app`], hotkey matching in [`hotkeys`], the pill's drawing in
//! [`overlay`], the tray's content in [`tray`] and the control channel's
//! commands in [`ipc`], UI translations in [`i18n`]. Everything OS-specific is in [`platform`].

pub mod app;
pub mod audio;
pub mod config;
pub mod hotkeys;
pub mod i18n;
pub mod ipc;
pub mod llm;
pub mod overlay;
pub mod platform;
pub mod stt;
pub mod text;
pub mod tray;
