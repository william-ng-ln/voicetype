//! The "pill": a small status overlay at the bottom centre of the screen,
//! just above the panel / taskbar / Dock, shown while recording, dictating
//! or processing, and briefly after a language switch.
//!
//! This module is platform-independent: [`Overlay`] is the handle the engine
//! uses, [`PillState`] holds what to show and its animation state, and
//! [`render`] draws it. A platform only provides the window: transparent,
//! always on top, never focused, click-through (see `platform/README.md`).

mod fonts;
mod render;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub use fonts::Fonts;
pub use render::{MARGIN_BOTTOM, SURFACE_H, SURFACE_W, Scene, render};

use crate::audio::Level;
use crate::config::Language;

/// How long the pill shows the new language after a switch.
pub const FLASH: Duration = Duration::from_millis(1600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillMode {
    Hidden,
    Listening,
    Dictating,
    Processing,
}

/// A request from the engine to the overlay window.
#[derive(Debug, Clone)]
pub enum PillMsg {
    Mode(PillMode, Language),
    /// Live transcript while dictating (empty to clear).
    Text(String),
    /// Briefly show the newly selected language.
    Flash(Language),
}

/// Handle to the overlay window. Cheap to clone.
///
/// Platforms build it with [`Overlay::new`] from a function that forwards
/// messages to their window's thread (it must not block).
#[derive(Clone)]
pub struct Overlay {
    send: Arc<dyn Fn(PillMsg) + Send + Sync>,
}

impl Overlay {
    pub fn new(send: impl Fn(PillMsg) + Send + Sync + 'static) -> Overlay {
        Overlay {
            send: Arc::new(send),
        }
    }

    pub fn set_mode(&self, mode: PillMode, language: Language) {
        (self.send)(PillMsg::Mode(mode, language));
    }

    /// Briefly shows the newly selected language.
    pub fn flash_language(&self, language: Language) {
        (self.send)(PillMsg::Flash(language));
    }

    /// Live transcript to show while dictating (empty to clear).
    pub fn set_text(&self, text: &str) {
        (self.send)(PillMsg::Text(text.to_string()));
    }
}

/// What the pill shows, plus its animation state. Owned by the platform's
/// overlay window thread.
///
/// Typical window loop: on each [`PillMsg`], remember `visible()`, call
/// [`apply`](Self::apply), then show/hide the window if `visible()` changed
/// (calling [`restart_clock`](Self::restart_clock) on show) or redraw. While
/// visible, redraw about every frame: call [`tick`](Self::tick) first (hide
/// the window if it returns `false`), then draw [`scene`](Self::scene).
pub struct PillState {
    mode: PillMode,
    language: Language,
    text: String,
    level: Level,
    shown_level: f32,
    started: Instant,
    /// While set and in the future, the pill shows the language instead.
    flash_until: Option<Instant>,
}

impl PillState {
    /// `level` holds the current microphone RMS as `f32` bits (written by the audio thread).
    pub fn new(level: Level) -> PillState {
        PillState {
            mode: PillMode::Hidden,
            language: Language::Auto,
            text: String::new(),
            level,
            shown_level: 0.0,
            started: Instant::now(),
            flash_until: None,
        }
    }

    fn flashing(&self) -> bool {
        self.flash_until.is_some_and(|t| Instant::now() < t)
    }

    /// Should the window be on screen?
    pub fn visible(&self) -> bool {
        self.mode != PillMode::Hidden || self.flashing()
    }

    pub fn apply(&mut self, msg: PillMsg) {
        match msg {
            PillMsg::Mode(mode, language) => {
                if mode != PillMode::Dictating {
                    self.text.clear();
                }
                self.mode = mode;
                self.language = language;
            }
            PillMsg::Text(text) => self.text = text,
            PillMsg::Flash(language) => {
                self.language = language;
                self.flash_until = Some(Instant::now() + FLASH);
            }
        }
    }

    /// Restarts the animations; call when the window appears.
    pub fn restart_clock(&mut self) {
        self.started = Instant::now();
    }

    /// Advances time-based state before drawing a frame. Returns whether the
    /// pill is still visible (it hides itself when a language flash ends).
    pub fn tick(&mut self) -> bool {
        if self.flash_until.is_some() && !self.flashing() {
            self.flash_until = None;
        }
        self.visible()
    }

    /// The scene for the next frame (smooths the level meter as a side effect).
    pub fn scene(&mut self) -> Scene<'_> {
        let raw = f32::from_bits(self.level.load(Ordering::Relaxed));
        // Speech RMS sits around 0.01–0.2: map roughly logarithmically to 0..1.
        let target = ((raw.max(1e-4).log10() + 3.2) / 2.4).clamp(0.0, 1.0);
        self.shown_level = if target > self.shown_level {
            target
        } else {
            self.shown_level * 0.85 + target * 0.15
        };
        Scene {
            flash: self.flashing(),
            mode: self.mode,
            language: self.language,
            text: &self.text,
            level: self.shown_level,
            t: self.started.elapsed().as_secs_f32(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_transitions() {
        let mut s = PillState::new(Level::default());
        assert!(!s.visible());
        s.apply(PillMsg::Mode(PillMode::Dictating, Language::Vi));
        s.apply(PillMsg::Text("xin chào".into()));
        assert!(s.visible());
        assert_eq!(s.scene().text, "xin chào");
        s.apply(PillMsg::Mode(PillMode::Hidden, Language::Vi));
        assert!(!s.visible());
        assert_eq!(s.scene().text, "");
        s.apply(PillMsg::Flash(Language::Ja));
        assert!(s.visible() && s.tick() && s.scene().flash);
        s.flash_until = Some(Instant::now() - Duration::from_millis(1));
        assert!(!s.tick());
    }
}
