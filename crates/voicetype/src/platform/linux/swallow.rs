//! Keeps the VoiceType fcitx5 addon informed of the current shortcuts, so it
//! can swallow their main key (the `T` of `Meta+Shift+T`) before the focused
//! app types it. evdev only observes keys, so on Linux the swallowing has to
//! happen in the input method.
//!
//! The list is sent with `SetShortcuts(a(uu))` (modifier bits, evdev code) on
//! start, whenever the shortcuts change, and whenever fcitx5 (re)starts.
//! The addon forgets the list by itself when the daemon leaves the bus.
//!
//! Limitation: this only works while the focused field uses fcitx5. With the
//! standalone VoiceType IM, or in apps fcitx5 doesn't serve, the key still
//! reaches the app.

use std::str::FromStr;
use std::time::Duration;

use evdev::KeyCode;
use futures_util::StreamExt;
use tokio::sync::watch;

use crate::config::Hotkeys;
use crate::hotkeys::Bindings;

const FCITX: &str = "org.fcitx.Fcitx5";
const PATH: &str = "/org/voicetype/Output";
const IFACE: &str = "org.voicetype.Output1";

/// `(modifier bits, evdev code)` of every shortcut with a main key.
fn shortcut_list(h: &Hotkeys) -> Vec<(u32, u32)> {
    Bindings::from(h)
        .keyed()
        .into_iter()
        .filter_map(|(mods, key)| {
            let code = KeyCode::from_str(&format!("KEY_{}", key.name()?)).ok()?;
            Some((u32::from(mods), u32::from(code.code())))
        })
        .collect()
}

async fn send(conn: &zbus::Connection, list: &[(u32, u32)]) {
    let res = conn
        .call_method(Some(FCITX), PATH, Some(IFACE), "SetShortcuts", &(list,))
        .await;
    match res {
        Ok(_) => tracing::debug!("sent {} shortcut(s) to the fcitx5 addon", list.len()),
        // fcitx5 not running, or an older addon without SetShortcuts.
        Err(e) => tracing::debug!("fcitx5 addon SetShortcuts: {e}"),
    }
}

/// Starts the background task. Must be called inside the tokio runtime.
pub fn spawn(conn: zbus::Connection, mut shortcuts: watch::Receiver<Hotkeys>) {
    tokio::spawn(async move {
        let owner_changes = async {
            let proxy = zbus::fdo::DBusProxy::new(&conn).await.ok()?;
            proxy
                .receive_name_owner_changed_with_args(&[(0, FCITX)])
                .await
                .ok()
        }
        .await;
        let Some(mut owner_changes) = owner_changes else {
            tracing::warn!("can't watch fcitx5 restarts; shortcut keys may reach apps");
            return;
        };

        let mut list = shortcut_list(&shortcuts.borrow_and_update());
        send(&conn, &list).await;
        loop {
            tokio::select! {
                changed = shortcuts.changed() => {
                    if changed.is_err() {
                        return; // daemon shutting down
                    }
                    list = shortcut_list(&shortcuts.borrow_and_update());
                    send(&conn, &list).await;
                }
                Some(signal) = owner_changes.next() => {
                    let restarted = signal
                        .args()
                        .is_ok_and(|a| a.new_owner().is_some());
                    if restarted {
                        // The addon registers its object while fcitx5 loads.
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        send(&conn, &list).await;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkeys::{META, SHIFT};

    #[test]
    fn default_shortcuts_map_to_evdev_codes() {
        let list = shortcut_list(&Hotkeys::default());
        let t = u32::from(KeyCode::KEY_T.code());
        let l = u32::from(KeyCode::KEY_L.code());
        let mods = u32::from(META | SHIFT);
        assert!(list.contains(&(mods, t)), "{list:?}");
        assert!(list.contains(&(mods, l)), "{list:?}");
        // Alt+Meta (hold to speak) has no main key.
        assert_eq!(list.len(), 2);
    }
}
