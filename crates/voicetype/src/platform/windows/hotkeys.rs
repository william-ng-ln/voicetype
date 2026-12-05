//! Global key events from a low-level keyboard hook (`WH_KEYBOARD_LL`).
//!
//! The hook runs on its own thread, which must pump messages (Windows calls
//! the hook procedure from that thread's message loop) and must answer
//! quickly, or Windows silently removes the hook. The procedure only maps
//! the key and queues it for the shared matcher ([`crate::hotkeys::spawn`]).
//! It passes every event on (`CallNextHookEx`) except the main key of a
//! matched shortcut (the `T` of `Meta+Shift+T`, decided by
//! [`SwallowFilter`]), which it swallows by returning 1 so the focused app
//! doesn't also type it.
//!
//! Keys are identified by scan code where possible, so a shortcut names the
//! same physical key whatever the keyboard layout (as evdev codes do on
//! Linux), and by virtual-key code for modifiers and special keys.
//!
//! **Start menu:** releasing the Windows key opens the Start menu unless
//! another key was pressed while it was down. When Win is held together with
//! Ctrl, Alt or Shift (e.g. the default hold-to-speak `Alt+Meta`), we inject
//! one press of the unassigned key `0xE8` while Win is still down, so
//! releasing it doesn't open Start (the same "menu mask key" trick
//! AutoHotkey uses). The mask key is also injected when we swallow a
//! shortcut's main key while Win is down (e.g. `Meta+T`): Windows never saw
//! that key, so it would otherwise treat the release of Win as a lone press.

use std::cell::RefCell;
use std::collections::HashMap;

use tokio::sync::{mpsc, watch};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_EXTENDED,
    LLKHF_UP, MSG, PostQuitMessage, PostThreadMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_APP,
};

use crate::config::Hotkeys;
use crate::hotkeys::{Key, KeyAction, KeyInput, SwallowFilter};
use crate::i18n::{fill, tr};

/// `dwExtraInfo` of the input we inject ourselves (typed text, the Start
/// menu mask key), so the hook can ignore it: "VTIP".
pub const INJECTED_MARKER: usize = 0x5654_4950;

/// Unassigned virtual-key code used to mask the Win key.
const VK_MASK: u16 = 0xE8;
/// What `KEYEVENTF_UNICODE` input shows up as.
const VK_PACKET: u32 = 0xE7;

const VK_LSHIFT: u32 = 0xA0;
const VK_RSHIFT: u32 = 0xA1;
const VK_LCONTROL: u32 = 0xA2;
const VK_RCONTROL: u32 = 0xA3;
const VK_LMENU: u32 = 0xA4;
const VK_RMENU: u32 = 0xA5;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;

/// Thread message asking the hook thread to inject the mask key.
const WM_APP_MASK: u32 = WM_APP + 2;

/// Starts the hook thread. Returns a message for the user if the hook
/// can't be installed.
pub fn spawn_key_source(
    keys: mpsc::UnboundedSender<KeyInput>,
    hotkeys: watch::Receiver<Hotkeys>,
) -> Option<String> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let spawned = std::thread::Builder::new()
        .name("keyboard-hook".into())
        .spawn(move || run(keys, hotkeys, ready_tx));
    if let Err(e) = spawned {
        return Some(fill(tr().hotkeys_start_failed_with, &[&e]));
    }
    match ready_rx.recv() {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(e),
        Err(_) => Some(tr().hotkeys_start_failed.into()),
    }
}

/// Per-thread state of the hook procedure.
struct HookState {
    keys: mpsc::UnboundedSender<KeyInput>,
    thread_id: u32,
    /// Keys we reported as pressed, with their virtual-key codes.
    down: HashMap<Key, u32>,
    /// The mask key was already injected during this press of Win.
    masked: bool,
    /// Decides which events to keep from the focused app.
    filter: SwallowFilter,
}

thread_local! {
    static STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

fn run(
    keys: mpsc::UnboundedSender<KeyInput>,
    hotkeys: watch::Receiver<Hotkeys>,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) {
    STATE.with(|s| {
        *s.borrow_mut() = Some(HookState {
            keys,
            thread_id: unsafe { GetCurrentThreadId() },
            down: HashMap::new(),
            masked: false,
            filter: SwallowFilter::new(hotkeys),
        })
    });
    let hook = match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0) } {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!("SetWindowsHookExW(WH_KEYBOARD_LL): {e}");
            let _ = ready.send(Err(fill(tr().windows_hook_failed, &[&e])));
            return;
        }
    };
    tracing::info!("listening to the keyboard (low-level hook)");
    let _ = ready.send(Ok(()));

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.hwnd.is_invalid() && msg.message == WM_APP_MASK {
            inject_mask_key();
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    unsafe {
        let _ = UnhookWindowsHookEx(hook);
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if handle(info) {
            // Swallowed: neither later hooks nor the focused app see it.
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Reports the event to the matcher; returns `true` if it must be swallowed.
fn handle(info: &KBDLLHOOKSTRUCT) -> bool {
    if info.dwExtraInfo == INJECTED_MARKER || info.vkCode == VK_PACKET {
        return false; // our own typing
    }
    // With AltGr, some layouts send a fake left Ctrl (scan code 0x21D) first.
    if info.vkCode == VK_LCONTROL && info.scanCode & 0x200 != 0 {
        return false;
    }
    let released = info.flags.0 & LLKHF_UP.0 != 0;
    let extended = info.flags.0 & LLKHF_EXTENDED.0 != 0;
    let key = to_key(info.vkCode, info.scanCode, extended);

    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else {
            return false;
        };
        let Some(st) = s.as_mut() else { return false };
        let mut out: Vec<KeyInput> = Vec::with_capacity(2);

        // Key-ups can get lost, e.g. on the secure desktop (Win+L, UAC,
        // Ctrl+Alt+Del): report keys we think are down but aren't anymore.
        st.down.retain(|&k, &mut vk| {
            let still_down =
                k == key || unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000 != 0;
            if !still_down {
                out.push((k, KeyAction::Release));
            }
            still_down
        });

        let action = if released {
            st.down.remove(&key);
            KeyAction::Release
        } else if st.down.insert(key, info.vkCode).is_some() {
            KeyAction::Repeat
        } else {
            KeyAction::Press
        };
        out.push((key, action));
        let mut swallow = false;
        for &(k, a) in &out {
            swallow = st.filter.feed(k, a);
        }

        let win_down =
            st.down.contains_key(&Key::LeftMeta) || st.down.contains_key(&Key::RightMeta);
        if !win_down {
            st.masked = false;
        } else if swallow && !st.masked {
            // Windows won't see this key, so Win would look like it was
            // pressed alone and open Start on release.
            st.masked = true;
            unsafe {
                let _ = PostThreadMessageW(st.thread_id, WM_APP_MASK, WPARAM(0), LPARAM(0));
            }
        } else if action == KeyAction::Press && !st.masked {
            let other_mod = st.down.keys().any(|k| {
                matches!(
                    k,
                    Key::LeftCtrl
                        | Key::RightCtrl
                        | Key::LeftAlt
                        | Key::RightAlt
                        | Key::LeftShift
                        | Key::RightShift
                )
            });
            if other_mod {
                st.masked = true;
                // Inject after this event has been processed, not from
                // inside the hook procedure.
                unsafe {
                    let _ = PostThreadMessageW(st.thread_id, WM_APP_MASK, WPARAM(0), LPARAM(0));
                }
            }
        }

        for input in out {
            if st.keys.send(input).is_err() {
                // The daemon is gone: stop the hook thread.
                unsafe { PostQuitMessage(0) };
                break;
            }
        }
        swallow
    })
}

fn inject_mask_key() {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(VK_MASK),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECTED_MARKER,
            },
        },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
}

/// Keys identified by virtual-key code: modifiers (left/right are distinct
/// in a low-level hook) and keys whose scan codes are ambiguous.
const VK_KEYS: &[(u32, Key)] = &[
    (VK_LCONTROL, Key::LeftCtrl),
    (VK_RCONTROL, Key::RightCtrl),
    (VK_LMENU, Key::LeftAlt),
    (VK_RMENU, Key::RightAlt),
    (VK_LSHIFT, Key::LeftShift),
    (VK_RSHIFT, Key::RightShift),
    (VK_LWIN, Key::LeftMeta),
    (VK_RWIN, Key::RightMeta),
    (0x13, Key::Pause),       // VK_PAUSE (scan code 0x45, like NumLock)
    (0x90, Key::NumLock),     // VK_NUMLOCK
    (0x2C, Key::PrintScreen), // VK_SNAPSHOT
    (0x5D, Key::Menu),        // VK_APPS
    (0xAD, Key::Mute),        // VK_VOLUME_MUTE
    (0xAE, Key::VolumeDown),
    (0xAF, Key::VolumeUp),
    (0xB0, Key::NextSong),     // VK_MEDIA_NEXT_TRACK
    (0xB1, Key::PreviousSong), // VK_MEDIA_PREV_TRACK
    (0xB3, Key::PlayPause),    // VK_MEDIA_PLAY_PAUSE
    (0x70, Key::F1),
    (0x71, Key::F2),
    (0x72, Key::F3),
    (0x73, Key::F4),
    (0x74, Key::F5),
    (0x75, Key::F6),
    (0x76, Key::F7),
    (0x77, Key::F8),
    (0x78, Key::F9),
    (0x79, Key::F10),
    (0x7A, Key::F11),
    (0x7B, Key::F12),
    (0x7C, Key::F13),
    (0x7D, Key::F14),
    (0x7E, Key::F15),
    (0x7F, Key::F16),
    (0x80, Key::F17),
    (0x81, Key::F18),
    (0x82, Key::F19),
    (0x83, Key::F20),
    (0x84, Key::F21),
    (0x85, Key::F22),
    (0x86, Key::F23),
    (0x87, Key::F24),
];

/// Extended-key flag in [`SCAN_KEYS`] (the `E0` prefix of scan code set 1).
const E0: u32 = 0x100;

/// Keys identified by scan code (set 1), i.e. by physical position.
const SCAN_KEYS: &[(u32, Key)] = &[
    (0x01, Key::Escape),
    (0x02, Key::Num1),
    (0x03, Key::Num2),
    (0x04, Key::Num3),
    (0x05, Key::Num4),
    (0x06, Key::Num5),
    (0x07, Key::Num6),
    (0x08, Key::Num7),
    (0x09, Key::Num8),
    (0x0A, Key::Num9),
    (0x0B, Key::Num0),
    (0x0C, Key::Minus),
    (0x0D, Key::Equal),
    (0x0E, Key::Backspace),
    (0x0F, Key::Tab),
    (0x10, Key::Q),
    (0x11, Key::W),
    (0x12, Key::E),
    (0x13, Key::R),
    (0x14, Key::T),
    (0x15, Key::Y),
    (0x16, Key::U),
    (0x17, Key::I),
    (0x18, Key::O),
    (0x19, Key::P),
    (0x1A, Key::LeftBrace),
    (0x1B, Key::RightBrace),
    (0x1C, Key::Enter),
    (0x1E, Key::A),
    (0x1F, Key::S),
    (0x20, Key::D),
    (0x21, Key::F),
    (0x22, Key::G),
    (0x23, Key::H),
    (0x24, Key::J),
    (0x25, Key::K),
    (0x26, Key::L),
    (0x27, Key::Semicolon),
    (0x28, Key::Apostrophe),
    (0x29, Key::Grave),
    (0x2B, Key::Backslash),
    (0x2C, Key::Z),
    (0x2D, Key::X),
    (0x2E, Key::C),
    (0x2F, Key::V),
    (0x30, Key::B),
    (0x31, Key::N),
    (0x32, Key::M),
    (0x33, Key::Comma),
    (0x34, Key::Dot),
    (0x35, Key::Slash),
    (0x37, Key::KpAsterisk),
    (0x39, Key::Space),
    (0x3A, Key::CapsLock),
    (0x46, Key::ScrollLock),
    (0x47, Key::Kp7),
    (0x48, Key::Kp8),
    (0x49, Key::Kp9),
    (0x4A, Key::KpMinus),
    (0x4B, Key::Kp4),
    (0x4C, Key::Kp5),
    (0x4D, Key::Kp6),
    (0x4E, Key::KpPlus),
    (0x4F, Key::Kp1),
    (0x50, Key::Kp2),
    (0x51, Key::Kp3),
    (0x52, Key::Kp0),
    (0x53, Key::KpDot),
    (E0 | 0x1C, Key::KpEnter),
    (E0 | 0x35, Key::KpSlash),
    (E0 | 0x47, Key::Home),
    (E0 | 0x48, Key::Up),
    (E0 | 0x49, Key::PageUp),
    (E0 | 0x4B, Key::Left),
    (E0 | 0x4D, Key::Right),
    (E0 | 0x4F, Key::End),
    (E0 | 0x50, Key::Down),
    (E0 | 0x51, Key::PageDown),
    (E0 | 0x52, Key::Insert),
    (E0 | 0x53, Key::Delete),
];

/// Maps a hook event to a [`Key`]. Unknown keys become `Key::Other(vk)`.
fn to_key(vk: u32, scan: u32, extended: bool) -> Key {
    if let Some(&(_, key)) = VK_KEYS.iter().find(|(v, _)| *v == vk) {
        return key;
    }
    let code = (scan & 0xFF) | if extended { E0 } else { 0 };
    if scan != 0
        && let Some(&(_, key)) = SCAN_KEYS.iter().find(|(c, _)| *c == code)
    {
        return key;
    }
    Key::Other(vk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_named_key_is_mapped_once() {
        let mut seen = HashSet::new();
        for (_, key) in VK_KEYS.iter().chain(SCAN_KEYS) {
            assert!(seen.insert(*key), "{key:?} mapped twice");
        }
        for key in Key::ALL {
            assert!(seen.contains(key), "{key:?} has no Windows mapping");
        }
    }

    #[test]
    fn maps_hook_events() {
        assert_eq!(to_key(VK_LWIN, 0x5B, true), Key::LeftMeta);
        assert_eq!(to_key(VK_RMENU, 0x38, true), Key::RightAlt);
        assert_eq!(to_key(0x41, 0x1E, false), Key::A); // 'A'
        // AZERTY: the key in the US "Q" position types 'A' but is Key::Q.
        assert_eq!(to_key(0x41, 0x10, false), Key::Q);
        assert_eq!(to_key(0x0D, 0x1C, false), Key::Enter);
        assert_eq!(to_key(0x0D, 0x1C, true), Key::KpEnter);
        assert_eq!(to_key(0x24, 0x47, true), Key::Home);
        assert_eq!(to_key(0x24, 0x47, false), Key::Kp7); // NumLock off
        assert_eq!(to_key(0x78, 0x43, false), Key::F9);
        assert_eq!(to_key(0xFF, 0, false), Key::Other(0xFF));
    }
}
