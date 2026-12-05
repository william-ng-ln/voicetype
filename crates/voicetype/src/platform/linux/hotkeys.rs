//! Global key events read directly from keyboards via evdev (`/dev/input/event*`).
//!
//! Reading evdev works on Wayland regardless of compositor and reports both
//! press and release, which hold-to-speak needs, including modifier-only
//! combos such as `Alt+Meta`. It requires membership in the `input` group.
//! Keys are observed, not grabbed, so they still reach the focused app.

use evdev::{EventSummary, KeyCode};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

use crate::hotkeys::{Key, KeyAction, KeyInput};

/// evdev code → [`Key`], built from the shared key names (which use evdev spelling).
static KEYMAP: LazyLock<HashMap<u16, Key>> = LazyLock::new(|| {
    Key::ALL
        .iter()
        .filter_map(|k| {
            let code = KeyCode::from_str(&format!("KEY_{}", k.name()?)).ok()?;
            Some((code.code(), *k))
        })
        .collect()
});

fn to_key(code: KeyCode) -> Key {
    KEYMAP
        .get(&code.code())
        .copied()
        .unwrap_or(Key::Other(code.code().into()))
}

fn is_keyboard(dev: &evdev::Device) -> bool {
    dev.supported_keys()
        .is_some_and(|keys| keys.contains(KeyCode::KEY_A) && keys.contains(KeyCode::KEY_LEFTMETA))
}

/// Starts forwarding key events from every keyboard (including hot-plugged
/// ones) to `keys`. Returns an error message for the user if no keyboard
/// could be opened (typically: not in the `input` group).
pub fn spawn_key_source(keys: mpsc::UnboundedSender<KeyInput>) -> Option<String> {
    let open: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
    let warning = scan(&open, &keys);
    // Pick up hot-plugged keyboards.
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if keys.is_closed() {
                break;
            }
            scan(&open, &keys);
        }
    });
    warning
}

fn scan(
    open: &Arc<Mutex<HashSet<PathBuf>>>,
    key_tx: &mpsc::UnboundedSender<KeyInput>,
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
        if !path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("event"))
        {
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
                            let action = match value {
                                0 => KeyAction::Release,
                                1 => KeyAction::Press,
                                _ => KeyAction::Repeat,
                            };
                            if tx.send((to_key(code), action)).is_err() {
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
        Some("Không có quyền đọc bàn phím. Chạy: sudo usermod -aG input $USER rồi đăng xuất/đăng nhập lại.".into())
    } else if seen_any {
        Some("Không tìm thấy bàn phím nào trong /dev/input.".into())
    } else {
        Some("/dev/input trống.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_key_has_an_evdev_code() {
        assert_eq!(
            KEYMAP.len(),
            Key::ALL.len(),
            "some Key names are not evdev names"
        );
        assert_eq!(to_key(KeyCode::KEY_LEFTMETA), Key::LeftMeta);
        assert_eq!(to_key(KeyCode::KEY_F9), Key::F9);
        assert_eq!(to_key(KeyCode::KEY_1), Key::Num1);
        assert!(matches!(to_key(KeyCode::KEY_PROG1), Key::Other(_)));
    }
}
