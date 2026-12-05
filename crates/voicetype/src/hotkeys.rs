//! Global hotkeys read directly from keyboards via evdev (`/dev/input/event*`).
//!
//! Reading evdev works on Wayland regardless of compositor and reports both
//! press and release, which hold-to-speak needs, including modifier-only
//! combos such as `Alt+Meta`. It requires membership in the `input` group.
//! Keys are observed, not grabbed, so they still reach the focused app.

use anyhow::{anyhow, bail, Result};
use evdev::{EventSummary, KeyCode};
use std::collections::HashSet;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

use crate::config::Hotkeys;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Combo {
    mods: u8,
    key: Option<KeyCode>,
}

fn modifier_bit(k: KeyCode) -> u8 {
    match k {
        KeyCode::KEY_LEFTCTRL | KeyCode::KEY_RIGHTCTRL => CTRL,
        KeyCode::KEY_LEFTALT | KeyCode::KEY_RIGHTALT => ALT,
        KeyCode::KEY_LEFTSHIFT | KeyCode::KEY_RIGHTSHIFT => SHIFT,
        KeyCode::KEY_LEFTMETA | KeyCode::KEY_RIGHTMETA => META,
        _ => 0,
    }
}

impl Combo {
    /// Parses strings such as `Alt+Meta`, `Meta+Shift+T`, `Ctrl+F9`.
    pub fn parse(s: &str) -> Result<Combo> {
        let mut mods = 0u8;
        let mut key = None;
        for part in s.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            let bit = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => CTRL,
                "alt" => ALT,
                "shift" => SHIFT,
                "meta" | "super" | "win" | "windows" => META,
                _ => 0,
            };
            if bit != 0 {
                mods |= bit;
                continue;
            }
            if key.is_some() {
                bail!("{s:?}: only one non-modifier key is allowed");
            }
            key = Some(parse_key(part)?);
        }
        if mods == 0 && key.is_none() {
            bail!("empty shortcut");
        }
        Ok(Combo { mods, key })
    }

    fn contains(&self, k: KeyCode) -> bool {
        let bit = modifier_bit(k);
        if bit != 0 {
            self.mods & bit != 0
        } else {
            self.key == Some(k)
        }
    }
}

fn parse_key(name: &str) -> Result<KeyCode> {
    let upper = name.to_ascii_uppercase();
    let alias = match upper.as_str() {
        "RETURN" => "ENTER",
        "ESCAPE" => "ESC",
        "PAGEUP" | "PGUP" => "PAGEUP",
        "PAGEDOWN" | "PGDN" => "PAGEDOWN",
        "`" => "GRAVE",
        other => other,
    };
    KeyCode::from_str(&format!("KEY_{alias}")).map_err(|_| anyhow!("unknown key {name:?}"))
}

struct Parsed {
    hold: Option<Combo>,
    dictation: Option<Combo>,
    language: Option<Combo>,
}

impl Parsed {
    fn from(h: &Hotkeys) -> Parsed {
        let p = |name: &str, s: &str| match Combo::parse(s) {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::warn!("hotkey {name}: {e}");
                None
            }
        };
        Parsed {
            hold: p("hold_to_speak", &h.hold_to_speak),
            dictation: p("dictation", &h.dictation),
            language: p("change_language", &h.change_language),
        }
    }
}

/// Turns a stream of key press/release events into hotkey events.
pub struct Matcher {
    pressed: HashSet<KeyCode>,
    holding: bool,
}

impl Matcher {
    pub fn new() -> Matcher {
        Matcher { pressed: HashSet::new(), holding: false }
    }

    fn mods(&self) -> u8 {
        self.pressed.iter().fold(0, |m, k| m | modifier_bit(*k))
    }

    fn non_mod_count(&self) -> usize {
        self.pressed.iter().filter(|k| modifier_bit(**k) == 0).count()
    }

    fn feed(&mut self, combos: &Parsed, key: KeyCode, value: i32, out: &mut Vec<HotkeyEvent>) {
        match value {
            1 => {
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
                    c.as_ref().is_some_and(|c| c.key == Some(key) && c.mods == mods)
                };
                if hit(&combos.dictation) {
                    out.push(HotkeyEvent::ToggleDictation);
                } else if hit(&combos.language) {
                    out.push(HotkeyEvent::CycleLanguage);
                }
            }
            0 => {
                self.pressed.remove(&key);
                if self.holding && combos.hold.as_ref().is_some_and(|c| c.contains(key)) {
                    self.holding = false;
                    out.push(HotkeyEvent::HoldStop);
                }
            }
            _ => {} // autorepeat
        }
    }
}

fn is_keyboard(dev: &evdev::Device) -> bool {
    dev.supported_keys().is_some_and(|keys| {
        keys.contains(KeyCode::KEY_A) && keys.contains(KeyCode::KEY_LEFTMETA)
    })
}

/// Spawns the hotkey listener. Returns an error message for the user if no
/// keyboard could be opened (typically: not in the `input` group).
pub fn spawn(
    mut hotkeys: watch::Receiver<Hotkeys>,
    events: mpsc::UnboundedSender<HotkeyEvent>,
) -> Option<String> {
    let (key_tx, mut key_rx) = mpsc::unbounded_channel::<(KeyCode, i32)>();
    let open: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();

    let warning = scan(&open, &key_tx);

    // Pick up hot-plugged keyboards.
    {
        let open = open.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(3)).await;
                scan(&open, &key_tx);
            }
        });
    }

    tokio::spawn(async move {
        let mut matcher = Matcher::new();
        let mut parsed = Parsed::from(&hotkeys.borrow_and_update());
        let mut out = Vec::new();
        while let Some((key, value)) = key_rx.recv().await {
            if hotkeys.has_changed().unwrap_or(false) {
                parsed = Parsed::from(&hotkeys.borrow_and_update());
            }
            matcher.feed(&parsed, key, value, &mut out);
            for ev in out.drain(..) {
                if events.send(ev).is_err() {
                    return;
                }
            }
        }
    });

    warning
}

fn scan(
    open: &Arc<Mutex<HashSet<PathBuf>>>,
    key_tx: &mpsc::UnboundedSender<(KeyCode, i32)>,
) -> Option<String> {
    let mut seen_any = false;
    let mut denied = false;
    let mut opened = 0;

    // evdev::enumerate() silently skips devices it can't open, so walk the
    // directory ourselves to tell "no permission" apart from "no keyboard".
    let Ok(dir) = std::fs::read_dir("/dev/input") else {
        return Some("Không đọc được /dev/input".into());
    };
    for entry in dir.flatten() {
        let path = entry.path();
        if !path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("event")) {
            continue;
        }
        seen_any = true;
        if open.lock().unwrap().contains(&path) {
            opened += 1;
            continue;
        }
        let dev = match evdev::Device::open(&path) {
            Ok(d) => d,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    denied = true;
                }
                continue;
            }
        };
        if !is_keyboard(&dev) {
            continue;
        }
        let name = dev.name().unwrap_or("?").to_string();
        let mut stream = match dev.into_event_stream() {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("{}: {e}", path.display());
                continue;
            }
        };
        tracing::info!("listening to keyboard {name} ({})", path.display());
        open.lock().unwrap().insert(path.clone());
        opened += 1;
        let tx = key_tx.clone();
        let open = open.clone();
        tokio::spawn(async move {
            loop {
                match stream.next_event().await {
                    Ok(ev) => {
                        if let EventSummary::Key(_, code, value) = ev.destructure() {
                            if tx.send((code, value)).is_err() {
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        tracing::info!("keyboard {name} gone: {e}");
                        break;
                    }
                }
            }
            open.lock().unwrap().remove(&path);
        });
    }

    if opened > 0 {
        None
    } else if denied {
        Some(
            "Không có quyền đọc bàn phím. Chạy: sudo usermod -aG input $USER rồi đăng xuất/đăng nhập lại."
                .into(),
        )
    } else if seen_any {
        Some("Không tìm thấy bàn phím nào trong /dev/input.".into())
    } else {
        Some("/dev/input trống.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HotkeyEvent::*;
    use KeyCode as K;

    fn parsed() -> Parsed {
        Parsed::from(&Hotkeys::default())
    }

    fn run(seq: &[(KeyCode, i32)]) -> Vec<HotkeyEvent> {
        let p = parsed();
        let mut m = Matcher::new();
        let mut out = Vec::new();
        for (k, v) in seq {
            m.feed(&p, *k, *v, &mut out);
        }
        out
    }

    #[test]
    fn parse_combos() {
        assert_eq!(Combo::parse("Alt+Meta").unwrap(), Combo { mods: ALT | META, key: None });
        assert_eq!(
            Combo::parse("Meta+Shift+T").unwrap(),
            Combo { mods: META | SHIFT, key: Some(K::KEY_T) }
        );
        assert_eq!(Combo::parse("ctrl+f9").unwrap(), Combo { mods: CTRL, key: Some(K::KEY_F9) });
        assert!(Combo::parse("Meta+Foo").is_err());
        assert!(Combo::parse("A+B").is_err());
    }

    #[test]
    fn hold_alt_meta_either_order() {
        assert_eq!(
            run(&[(K::KEY_LEFTALT, 1), (K::KEY_LEFTMETA, 1), (K::KEY_LEFTMETA, 2), (K::KEY_LEFTMETA, 0), (K::KEY_LEFTALT, 0)]),
            vec![HoldStart, HoldStop]
        );
        assert_eq!(
            run(&[(K::KEY_LEFTMETA, 1), (K::KEY_RIGHTALT, 1), (K::KEY_RIGHTALT, 0), (K::KEY_LEFTMETA, 0)]),
            vec![HoldStart, HoldStop]
        );
    }

    #[test]
    fn hold_cancelled_by_other_key() {
        assert_eq!(
            run(&[(K::KEY_LEFTALT, 1), (K::KEY_LEFTMETA, 1), (K::KEY_D, 1), (K::KEY_D, 0), (K::KEY_LEFTMETA, 0)]),
            vec![HoldStart, HoldCancel]
        );
    }

    #[test]
    fn toggles() {
        assert_eq!(
            run(&[(K::KEY_LEFTMETA, 1), (K::KEY_LEFTSHIFT, 1), (K::KEY_T, 1), (K::KEY_T, 0), (K::KEY_L, 1)]),
            vec![ToggleDictation, CycleLanguage]
        );
        // Extra modifier: no match.
        assert_eq!(
            run(&[(K::KEY_LEFTCTRL, 1), (K::KEY_LEFTMETA, 1), (K::KEY_LEFTSHIFT, 1), (K::KEY_T, 1)]),
            vec![]
        );
    }
}
