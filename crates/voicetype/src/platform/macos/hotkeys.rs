//! Global key events through a `CGEventTap`.
//!
//! The tap is created as an active filter (`kCGEventTapOptionDefault`) so it
//! can swallow the main key of a matched shortcut (the `T` of `Meta+Shift+T`,
//! decided by [`SwallowFilter`]) by returning NULL; every other event is
//! passed through unchanged. An active tap needs the *Accessibility*
//! permission. Without it, we fall back to a listen-only tap
//! (`kCGEventTapOptionListenOnly`, needs *Input Monitoring*): hotkeys still
//! work, but the shortcut's key also reaches the focused app. macOS applies a
//! newly granted permission only to processes started afterwards.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventMask, CGEventTapLocation, CGEventTapOptions,
    CGEventTapPlacement, CGEventTapProxy, CGEventType, CGPreflightListenEventAccess,
    CGRequestListenEventAccess,
};
use tokio::sync::{mpsc, watch};

use crate::config::Hotkeys;
use crate::hotkeys::{Key, KeyAction, KeyInput, SwallowFilter};
use crate::i18n::tr;

/// Starts the event tap thread. Returns a message for the user if the tap
/// can't be created (missing permission).
pub fn spawn(
    keys: mpsc::UnboundedSender<KeyInput>,
    shortcuts: watch::Receiver<Hotkeys>,
) -> Option<String> {
    if !CGPreflightListenEventAccess() {
        // Shows the system prompt (once) and adds VoiceType to the list in
        // System Settings; the answer only applies after a restart.
        CGRequestListenEventAccess();
    }
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
    let spawned = std::thread::Builder::new()
        .name("event-tap".into())
        .spawn(move || run(keys, shortcuts, ready_tx));
    if spawned.is_err() {
        return Some(tr().hotkeys_start_failed.into());
    }
    match ready_rx.recv() {
        Ok(true) => None,
        _ => Some(tr().macos_input_monitoring.into()),
    }
}

/// State shared with the C callback (lives on the tap thread's stack for
/// as long as its run loop runs).
struct TapState {
    keys: mpsc::UnboundedSender<KeyInput>,
    /// The tap itself, to re-enable it if macOS disables it.
    port: Option<CFRetained<CFMachPort>>,
    /// Decides which keys to swallow; `None` for a listen-only tap.
    filter: Option<SwallowFilter>,
}

fn run(
    keys: mpsc::UnboundedSender<KeyInput>,
    shortcuts: watch::Receiver<Hotkeys>,
    ready: std::sync::mpsc::Sender<bool>,
) {
    let mask: CGEventMask = (1 << CGEventType::KeyDown.0)
        | (1 << CGEventType::KeyUp.0)
        | (1 << CGEventType::FlagsChanged.0);
    let mut state = Box::new(TapState {
        keys,
        port: None,
        filter: Some(SwallowFilter::new(shortcuts)),
    });
    let state_ptr: *mut TapState = &mut *state;

    let create = |options: CGEventTapOptions| {
        // SAFETY: `callback` matches CGEventTapCallBack; `state_ptr` stays
        // valid while the run loop below runs (the tap is never removed
        // before that).
        unsafe {
            CGEvent::tap_create(
                CGEventTapLocation::SessionEventTap,
                CGEventTapPlacement::HeadInsertEventTap,
                options,
                mask,
                Some(callback),
                state_ptr.cast::<c_void>(),
            )
        }
    };
    let port = match create(CGEventTapOptions::Default) {
        Some(port) => Some(port),
        None => {
            tracing::warn!(
                "active CGEventTap unavailable (Accessibility permission missing?); \
                 listening only, shortcut keys will also reach apps"
            );
            state.filter = None;
            create(CGEventTapOptions::ListenOnly)
        }
    };
    let Some(port) = port else {
        tracing::warn!("CGEventTapCreate failed (Input Monitoring permission missing?)");
        let _ = ready.send(false);
        return;
    };
    let Some(source) = CFMachPort::new_run_loop_source(None, Some(&port), 0) else {
        tracing::warn!("CFMachPortCreateRunLoopSource failed");
        let _ = ready.send(false);
        return;
    };
    let Some(run_loop) = CFRunLoop::current() else {
        let _ = ready.send(false);
        return;
    };
    // SAFETY: reading an immutable CoreFoundation constant.
    run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    CGEvent::tap_enable(&port, true);
    state.port = Some(port);
    let _ = ready.send(true);
    tracing::info!("global hotkeys: listening (CGEventTap)");

    // Runs for the life of the process.
    CFRunLoop::run();
    drop(state);
}

unsafe extern "C-unwind" fn callback(
    _proxy: CGEventTapProxy,
    ty: CGEventType,
    event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `user_info` is the `TapState` owned by the tap thread, and the
    // callback runs on that same thread, never reentrantly.
    let state = unsafe { &mut *(user_info as *mut TapState) };
    let mut swallow = false;
    // SAFETY: the event is valid for the duration of the callback.
    let ev = unsafe { event.as_ref() };

    match ty {
        CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
            // macOS turns taps off if they are slow; ours never blocks, but
            // turn it back on anyway.
            if let Some(port) = &state.port {
                CGEvent::tap_enable(port, true);
            }
        }
        CGEventType::KeyDown | CGEventType::KeyUp => {
            let code = keycode(ev);
            let action = if ty == CGEventType::KeyUp {
                KeyAction::Release
            } else if CGEvent::integer_value_field(Some(ev), CGEventField::KeyboardEventAutorepeat)
                != 0
            {
                KeyAction::Repeat
            } else {
                KeyAction::Press
            };
            let key = key_from_code(code);
            if let Some(filter) = &mut state.filter {
                swallow = filter.feed(key, action);
            }
            let _ = state.keys.send((key, action));
        }
        CGEventType::FlagsChanged => {
            let code = keycode(ev);
            let flags = CGEvent::flags(Some(ev));
            let key = key_from_code(code);
            match modifier_down(code, flags) {
                Some(down) => {
                    let action = if down {
                        KeyAction::Press
                    } else {
                        KeyAction::Release
                    };
                    // Modifiers are never swallowed, but the filter must
                    // know which ones are held.
                    if let Some(filter) = &mut state.filter {
                        filter.feed(key, action);
                    }
                    let _ = state.keys.send((key, action));
                }
                // Caps Lock only reports toggles: treat each as a tap.
                None => {
                    if let Some(filter) = &mut state.filter {
                        filter.feed(key, KeyAction::Press);
                        filter.feed(key, KeyAction::Release);
                    }
                    let _ = state.keys.send((key, KeyAction::Press));
                    let _ = state.keys.send((key, KeyAction::Release));
                }
            }
        }
        _ => {}
    }
    if swallow {
        // Dropped: the focused app never sees it.
        return std::ptr::null_mut();
    }
    // Pass the event through unchanged (listen-only taps ignore this).
    event.as_ptr()
}

fn keycode(ev: &CGEvent) -> u16 {
    CGEvent::integer_value_field(Some(ev), CGEventField::KeyboardEventKeycode) as u16
}

// Device-dependent modifier bits (IOKit's NX_DEVICE*KEYMASK): they tell the
// left and right keys apart, which the generic CGEventFlags don't.
const NX_DEVICELCTLKEYMASK: u64 = 0x0000_0001;
const NX_DEVICELSHIFTKEYMASK: u64 = 0x0000_0002;
const NX_DEVICERSHIFTKEYMASK: u64 = 0x0000_0004;
const NX_DEVICELCMDKEYMASK: u64 = 0x0000_0008;
const NX_DEVICERCMDKEYMASK: u64 = 0x0000_0010;
const NX_DEVICELALTKEYMASK: u64 = 0x0000_0020;
const NX_DEVICERALTKEYMASK: u64 = 0x0000_0040;
const NX_DEVICERCTLKEYMASK: u64 = 0x0000_2000;
const NX_DEVICE_ALL: u64 = NX_DEVICELCTLKEYMASK
    | NX_DEVICELSHIFTKEYMASK
    | NX_DEVICERSHIFTKEYMASK
    | NX_DEVICELCMDKEYMASK
    | NX_DEVICERCMDKEYMASK
    | NX_DEVICELALTKEYMASK
    | NX_DEVICERALTKEYMASK
    | NX_DEVICERCTLKEYMASK;

/// For a `FlagsChanged` event of modifier key `code`: is that key now down?
/// `None` for keys without a held state (Caps Lock).
fn modifier_down(code: u16, flags: CGEventFlags) -> Option<bool> {
    let bits = flags.0;
    let (device_bit, generic) = match code {
        0x3B => (NX_DEVICELCTLKEYMASK, CGEventFlags::MaskControl),
        0x3E => (NX_DEVICERCTLKEYMASK, CGEventFlags::MaskControl),
        0x38 => (NX_DEVICELSHIFTKEYMASK, CGEventFlags::MaskShift),
        0x3C => (NX_DEVICERSHIFTKEYMASK, CGEventFlags::MaskShift),
        0x3A => (NX_DEVICELALTKEYMASK, CGEventFlags::MaskAlternate),
        0x3D => (NX_DEVICERALTKEYMASK, CGEventFlags::MaskAlternate),
        0x37 => (NX_DEVICELCMDKEYMASK, CGEventFlags::MaskCommand),
        0x36 => (NX_DEVICERCMDKEYMASK, CGEventFlags::MaskCommand),
        // Fn / Globe.
        0x3F => return Some(flags.contains(CGEventFlags::MaskSecondaryFn)),
        _ => return None,
    };
    // Some virtual keyboards / remapping tools only set the generic flag.
    if bits & NX_DEVICE_ALL == 0 {
        return Some(flags.contains(generic));
    }
    Some(bits & device_bit != 0)
}

/// Maps a macOS virtual key code (`kVK_*`, Carbon `Events.h`; layout
/// independent, ANSI positions) to a [`Key`].
pub(crate) fn key_from_code(code: u16) -> Key {
    use Key::*;
    match code {
        0x00 => A,
        0x01 => S,
        0x02 => D,
        0x03 => F,
        0x04 => H,
        0x05 => G,
        0x06 => Z,
        0x07 => X,
        0x08 => C,
        0x09 => V,
        0x0B => B,
        0x0C => Q,
        0x0D => W,
        0x0E => E,
        0x0F => R,
        0x10 => Y,
        0x11 => T,
        0x12 => Num1,
        0x13 => Num2,
        0x14 => Num3,
        0x15 => Num4,
        0x16 => Num6,
        0x17 => Num5,
        0x18 => Equal,
        0x19 => Num9,
        0x1A => Num7,
        0x1B => Minus,
        0x1C => Num8,
        0x1D => Num0,
        0x1E => RightBrace,
        0x1F => O,
        0x20 => U,
        0x21 => LeftBrace,
        0x22 => I,
        0x23 => P,
        0x24 => Enter,
        0x25 => L,
        0x26 => J,
        0x27 => Apostrophe,
        0x28 => K,
        0x29 => Semicolon,
        0x2A => Backslash,
        0x2B => Comma,
        0x2C => Slash,
        0x2D => N,
        0x2E => M,
        0x2F => Dot,
        0x30 => Tab,
        0x31 => Space,
        0x32 => Grave,
        0x33 => Backspace,
        0x35 => Escape,
        0x36 => RightMeta,
        0x37 => LeftMeta,
        0x38 => LeftShift,
        0x39 => CapsLock,
        0x3A => LeftAlt,
        0x3B => LeftCtrl,
        0x3C => RightShift,
        0x3D => RightAlt,
        0x3E => RightCtrl,
        0x40 => F17,
        0x41 => KpDot,
        0x43 => KpAsterisk,
        0x45 => KpPlus,
        0x47 => NumLock, // keypad Clear sits where Num Lock is on PC keyboards
        0x48 => VolumeUp,
        0x49 => VolumeDown,
        0x4A => Mute,
        0x4B => KpSlash,
        0x4C => KpEnter,
        0x4E => KpMinus,
        0x4F => F18,
        0x50 => F19,
        0x52 => Kp0,
        0x53 => Kp1,
        0x54 => Kp2,
        0x55 => Kp3,
        0x56 => Kp4,
        0x57 => Kp5,
        0x58 => Kp6,
        0x59 => Kp7,
        0x5A => F20,
        0x5B => Kp8,
        0x5C => Kp9,
        0x60 => F5,
        0x61 => F6,
        0x62 => F7,
        0x63 => F3,
        0x64 => F8,
        0x65 => F9,
        0x67 => F11,
        0x69 => F13,
        0x6A => F16,
        0x6B => F14,
        0x6D => F10,
        0x6E => Menu, // kVK_ContextualMenu
        0x6F => F12,
        0x71 => F15,
        0x72 => Insert, // kVK_Help: the Insert position on PC keyboards
        0x73 => Home,
        0x74 => PageUp,
        0x75 => Delete, // forward delete
        0x76 => F4,
        0x77 => End,
        0x78 => F2,
        0x79 => PageDown,
        0x7A => F1,
        0x7B => Left,
        0x7C => Right,
        0x7D => Down,
        0x7E => Up,
        other => Other(u32::from(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn key_codes_are_unique() {
        let mut seen = HashMap::new();
        for code in 0..=0x7Fu16 {
            let key = key_from_code(code);
            if let Key::Other(c) = key {
                assert_eq!(c, u32::from(code));
                continue;
            }
            if let Some(prev) = seen.insert(key, code) {
                panic!("{key:?} mapped from both {prev:#x} and {code:#x}");
            }
        }
        // Spot checks against kVK_* constants.
        assert_eq!(key_from_code(0x00), Key::A);
        assert_eq!(key_from_code(0x31), Key::Space);
        assert_eq!(key_from_code(0x37), Key::LeftMeta);
        assert_eq!(key_from_code(0x3A), Key::LeftAlt);
    }

    #[test]
    fn modifier_state_from_flags() {
        let left_cmd = CGEventFlags(CGEventFlags::MaskCommand.0 | NX_DEVICELCMDKEYMASK);
        assert_eq!(modifier_down(0x37, left_cmd), Some(true));
        assert_eq!(modifier_down(0x36, left_cmd), Some(false));
        assert_eq!(modifier_down(0x37, CGEventFlags::empty()), Some(false));
        // Generic flag only (no device bits).
        assert_eq!(modifier_down(0x3A, CGEventFlags::MaskAlternate), Some(true));
        assert_eq!(modifier_down(0x39, CGEventFlags::MaskAlphaShift), None);
    }
}
