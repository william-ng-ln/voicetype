//! Platform-independent hotkey logic: shortcut parsing (`Alt+Meta`,
//! `Meta+Shift+T`, ...) and the [`Matcher`] that turns raw key presses and
//! releases into [`HotkeyEvent`]s.
//!
//! Each platform only has to deliver a stream of [`KeyInput`]s (see
//! `platform::Backend::spawn_key_source`); [`spawn`] runs the matcher on it.
//! Keys must be observed, not grabbed, so they still reach the focused app.

use anyhow::{Result, anyhow, bail};
use std::collections::HashSet;
use tokio::sync::{mpsc, watch};

use crate::config::Hotkeys;
use crate::i18n::{fill, tr};

const CTRL: u8 = 1;
const ALT: u8 = 2;
const SHIFT: u8 = 4;
const META: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    HoldStart,
    HoldStop,
    /// Another key was pressed during the hold: the user meant a different shortcut.
    HoldCancel,
    ToggleDictation,
    CycleLanguage,
}

/// Generates the [`Key`] enum together with its canonical names.
///
/// Names follow the Linux evdev spelling without the `KEY_` prefix (`ESC`,
/// `LEFTBRACE`, `SYSRQ`, ...): the Linux backend maps keys by name, and
/// config files written before the platform split keep working.
macro_rules! keys {
    ($($variant:ident = $name:literal),* $(,)?) => {
        /// A physical key, independent of the platform's key codes.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Key {
            $($variant,)*
            /// A key without a name here. It can't be bound, but still
            /// counts as "another key" (e.g. to cancel hold-to-speak).
            Other(u32),
        }

        impl Key {
            /// Every named key.
            pub const ALL: &'static [Key] = &[$(Key::$variant,)*];

            /// Canonical (evdev-style) name, `None` for [`Key::Other`].
            pub fn name(self) -> Option<&'static str> {
                match self {
                    $(Key::$variant => Some($name),)*
                    Key::Other(_) => None,
                }
            }
        }
    };
}

keys! {
    LeftCtrl = "LEFTCTRL", RightCtrl = "RIGHTCTRL",
    LeftAlt = "LEFTALT", RightAlt = "RIGHTALT",
    LeftShift = "LEFTSHIFT", RightShift = "RIGHTSHIFT",
    LeftMeta = "LEFTMETA", RightMeta = "RIGHTMETA",

    A = "A", B = "B", C = "C", D = "D", E = "E", F = "F", G = "G", H = "H", I = "I",
    J = "J", K = "K", L = "L", M = "M", N = "N", O = "O", P = "P", Q = "Q", R = "R",
    S = "S", T = "T", U = "U", V = "V", W = "W", X = "X", Y = "Y", Z = "Z",
    Num0 = "0", Num1 = "1", Num2 = "2", Num3 = "3", Num4 = "4",
    Num5 = "5", Num6 = "6", Num7 = "7", Num8 = "8", Num9 = "9",

    F1 = "F1", F2 = "F2", F3 = "F3", F4 = "F4", F5 = "F5", F6 = "F6",
    F7 = "F7", F8 = "F8", F9 = "F9", F10 = "F10", F11 = "F11", F12 = "F12",
    F13 = "F13", F14 = "F14", F15 = "F15", F16 = "F16", F17 = "F17", F18 = "F18",
    F19 = "F19", F20 = "F20", F21 = "F21", F22 = "F22", F23 = "F23", F24 = "F24",

    Escape = "ESC", Enter = "ENTER", Tab = "TAB", Space = "SPACE", Backspace = "BACKSPACE",
    Insert = "INSERT", Delete = "DELETE", Home = "HOME", End = "END",
    PageUp = "PAGEUP", PageDown = "PAGEDOWN",
    Up = "UP", Down = "DOWN", Left = "LEFT", Right = "RIGHT",
    CapsLock = "CAPSLOCK", ScrollLock = "SCROLLLOCK", NumLock = "NUMLOCK",
    PrintScreen = "SYSRQ", Pause = "PAUSE", Menu = "COMPOSE",

    Grave = "GRAVE", Minus = "MINUS", Equal = "EQUAL",
    LeftBrace = "LEFTBRACE", RightBrace = "RIGHTBRACE", Backslash = "BACKSLASH",
    Semicolon = "SEMICOLON", Apostrophe = "APOSTROPHE",
    Comma = "COMMA", Dot = "DOT", Slash = "SLASH",

    Kp0 = "KP0", Kp1 = "KP1", Kp2 = "KP2", Kp3 = "KP3", Kp4 = "KP4",
    Kp5 = "KP5", Kp6 = "KP6", Kp7 = "KP7", Kp8 = "KP8", Kp9 = "KP9",
    KpPlus = "KPPLUS", KpMinus = "KPMINUS", KpAsterisk = "KPASTERISK", KpSlash = "KPSLASH",
    KpDot = "KPDOT", KpEnter = "KPENTER",

    Mute = "MUTE", VolumeDown = "VOLUMEDOWN", VolumeUp = "VOLUMEUP",
    PlayPause = "PLAYPAUSE", NextSong = "NEXTSONG", PreviousSong = "PREVIOUSSONG",
}

impl Key {
    /// Parses a key name as written in shortcuts (case-insensitive, with a
    /// few common aliases).
    pub fn parse(name: &str) -> Option<Key> {
        let upper = name.trim().to_ascii_uppercase();
        let upper = upper.strip_prefix("KEY_").unwrap_or(&upper);
        let canonical = match upper {
            "RETURN" => "ENTER",
            "ESCAPE" => "ESC",
            "PGUP" => "PAGEUP",
            "PGDN" => "PAGEDOWN",
            "DEL" => "DELETE",
            "INS" => "INSERT",
            "PRINT" | "PRINTSCREEN" | "PRTSC" => "SYSRQ",
            "`" => "GRAVE",
            other => other,
        };
        Key::ALL
            .iter()
            .copied()
            .find(|k| k.name() == Some(canonical))
    }

    fn modifier_bit(self) -> u8 {
        match self {
            Key::LeftCtrl | Key::RightCtrl => CTRL,
            Key::LeftAlt | Key::RightAlt => ALT,
            Key::LeftShift | Key::RightShift => SHIFT,
            Key::LeftMeta | Key::RightMeta => META,
            _ => 0,
        }
    }
}

/// What happened to a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Press,
    Release,
    /// Autorepeat while held (ignored by the matcher).
    Repeat,
}

/// One raw key event, as delivered by the platform's key source.
pub type KeyInput = (Key, KeyAction);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Combo {
    mods: u8,
    key: Option<Key>,
}

impl Combo {
    /// Parses strings such as `Alt+Meta`, `Meta+Shift+T`, `Ctrl+F9`.
    pub fn parse(s: &str) -> Result<Combo> {
        let mut mods = 0u8;
        let mut key = None;
        for part in s.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            let bit = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => CTRL,
                "alt" | "option" => ALT,
                "shift" => SHIFT,
                "meta" | "super" | "win" | "windows" | "cmd" | "command" => META,
                _ => 0,
            };
            if bit != 0 {
                mods |= bit;
                continue;
            }
            if key.is_some() {
                bail!(fill(tr().hk_one_key, &[&format!("{s:?}")]));
            }
            key = Some(
                Key::parse(part)
                    .ok_or_else(|| anyhow!(fill(tr().hk_unknown_key, &[&format!("{part:?}")])))?,
            );
        }
        if mods == 0 && key.is_none() {
            bail!(tr().hk_empty);
        }
        Ok(Combo { mods, key })
    }

    fn contains(&self, k: Key) -> bool {
        let bit = k.modifier_bit();
        if bit != 0 {
            self.mods & bit != 0
        } else {
            self.key == Some(k)
        }
    }
}

/// The configured shortcuts, parsed. Invalid ones are logged and disabled.
pub struct Bindings {
    hold: Option<Combo>,
    dictation: Option<Combo>,
    language: Option<Combo>,
}

impl Bindings {
    pub fn from(h: &Hotkeys) -> Bindings {
        let p = |name: &str, s: &str| match Combo::parse(s) {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::warn!("hotkey {name}: {e}");
                None
            }
        };
        Bindings {
            hold: p("hold_to_speak", &h.hold_to_speak),
            dictation: p("dictation", &h.dictation),
            language: p("change_language", &h.change_language),
        }
    }
}

/// Turns a stream of key press/release events into hotkey events.
#[derive(Default)]
pub struct Matcher {
    pressed: HashSet<Key>,
    holding: bool,
}

impl Matcher {
    pub fn new() -> Matcher {
        Matcher::default()
    }

    fn mods(&self) -> u8 {
        self.pressed.iter().fold(0, |m, k| m | k.modifier_bit())
    }

    fn non_mod_count(&self) -> usize {
        self.pressed
            .iter()
            .filter(|k| k.modifier_bit() == 0)
            .count()
    }

    pub fn feed(
        &mut self,
        combos: &Bindings,
        key: Key,
        action: KeyAction,
        out: &mut Vec<HotkeyEvent>,
    ) {
        match action {
            KeyAction::Press => {
                self.pressed.insert(key);
                if self.holding {
                    let hold = combos.hold.as_ref();
                    if !hold.is_some_and(|c| c.contains(key)) {
                        self.holding = false;
                        out.push(HotkeyEvent::HoldCancel);
                    }
                    return;
                }
                let mods = self.mods();
                if let Some(c) = &combos.hold {
                    let matches = match c.key {
                        None => mods == c.mods && self.non_mod_count() == 0,
                        Some(k) => k == key && mods == c.mods && self.non_mod_count() == 1,
                    };
                    if matches {
                        self.holding = true;
                        out.push(HotkeyEvent::HoldStart);
                        return;
                    }
                }
                let hit = |c: &Option<Combo>| {
                    c.as_ref()
                        .is_some_and(|c| c.key == Some(key) && c.mods == mods)
                };
                if hit(&combos.dictation) {
                    out.push(HotkeyEvent::ToggleDictation);
                } else if hit(&combos.language) {
                    out.push(HotkeyEvent::CycleLanguage);
                }
            }
            KeyAction::Release => {
                self.pressed.remove(&key);
                if self.holding && combos.hold.as_ref().is_some_and(|c| c.contains(key)) {
                    self.holding = false;
                    out.push(HotkeyEvent::HoldStop);
                }
            }
            KeyAction::Repeat => {}
        }
    }
}

/// Runs the matcher over raw keys from the platform's key source, following
/// shortcut changes from `hotkeys`. Must be called inside a tokio runtime.
pub fn spawn(
    mut hotkeys: watch::Receiver<Hotkeys>,
    mut keys: mpsc::UnboundedReceiver<KeyInput>,
    events: mpsc::UnboundedSender<HotkeyEvent>,
) {
    tokio::spawn(async move {
        let mut matcher = Matcher::new();
        let mut bindings = Bindings::from(&hotkeys.borrow_and_update());
        let mut out = Vec::new();
        while let Some((key, action)) = keys.recv().await {
            if hotkeys.has_changed().unwrap_or(false) {
                bindings = Bindings::from(&hotkeys.borrow_and_update());
            }
            matcher.feed(&bindings, key, action, &mut out);
            for ev in out.drain(..) {
                if events.send(ev).is_err() {
                    return;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use HotkeyEvent::*;
    use KeyAction::*;

    fn run(seq: &[(Key, KeyAction)]) -> Vec<HotkeyEvent> {
        let p = Bindings::from(&Hotkeys::default());
        let mut m = Matcher::new();
        let mut out = Vec::new();
        for (k, a) in seq {
            m.feed(&p, *k, *a, &mut out);
        }
        out
    }

    #[test]
    fn parse_combos() {
        assert_eq!(
            Combo::parse("Alt+Meta").unwrap(),
            Combo {
                mods: ALT | META,
                key: None
            }
        );
        assert_eq!(
            Combo::parse("Meta+Shift+T").unwrap(),
            Combo {
                mods: META | SHIFT,
                key: Some(Key::T)
            }
        );
        assert_eq!(
            Combo::parse("ctrl+f9").unwrap(),
            Combo {
                mods: CTRL,
                key: Some(Key::F9)
            }
        );
        assert_eq!(
            Combo::parse("Ctrl+Escape").unwrap(),
            Combo {
                mods: CTRL,
                key: Some(Key::Escape)
            }
        );
        assert_eq!(
            Combo::parse("Ctrl+`").unwrap(),
            Combo {
                mods: CTRL,
                key: Some(Key::Grave)
            }
        );
        assert_eq!(
            Combo::parse("Cmd+Option+1").unwrap(),
            Combo {
                mods: META | ALT,
                key: Some(Key::Num1)
            }
        );
        assert!(Combo::parse("Meta+Foo").is_err());
        assert!(Combo::parse("A+B").is_err());
        assert!(Combo::parse("").is_err());
    }

    #[test]
    fn key_names_are_unique() {
        let mut seen = HashSet::new();
        for k in Key::ALL {
            assert!(seen.insert(k.name().unwrap()), "duplicate name for {k:?}");
            assert_eq!(Key::parse(k.name().unwrap()), Some(*k));
        }
    }

    #[test]
    fn hold_alt_meta_either_order() {
        use Key::*;
        assert_eq!(
            run(&[
                (LeftAlt, Press),
                (LeftMeta, Press),
                (LeftMeta, Repeat),
                (LeftMeta, Release),
                (LeftAlt, Release)
            ]),
            vec![HoldStart, HoldStop]
        );
        assert_eq!(
            run(&[
                (LeftMeta, Press),
                (RightAlt, Press),
                (RightAlt, Release),
                (LeftMeta, Release)
            ]),
            vec![HoldStart, HoldStop]
        );
    }

    #[test]
    fn hold_cancelled_by_other_key() {
        use Key::*;
        assert_eq!(
            run(&[
                (LeftAlt, Press),
                (LeftMeta, Press),
                (D, Press),
                (D, Release),
                (LeftMeta, Release)
            ]),
            vec![HoldStart, HoldCancel]
        );
        // Unnamed keys cancel too.
        assert_eq!(
            run(&[(LeftAlt, Press), (LeftMeta, Press), (Other(999), Press)]),
            vec![HoldStart, HoldCancel]
        );
    }

    #[test]
    fn toggles() {
        use Key::*;
        assert_eq!(
            run(&[
                (LeftMeta, Press),
                (LeftShift, Press),
                (T, Press),
                (T, Release),
                (L, Press)
            ]),
            vec![ToggleDictation, CycleLanguage]
        );
        // Extra modifier: no match.
        assert_eq!(
            run(&[
                (LeftCtrl, Press),
                (LeftMeta, Press),
                (LeftShift, Press),
                (T, Press)
            ]),
            vec![]
        );
    }
}
