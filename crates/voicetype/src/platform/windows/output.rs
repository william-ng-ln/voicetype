//! Types text into the focused window with `SendInput` and
//! `KEYEVENTF_UNICODE`: each UTF-16 unit becomes a key press that carries the
//! character itself, so it works with any keyboard layout or IME and for
//! any script (Vietnamese, Japanese, emoji as surrogate pairs).
//!
//! Limits: Windows has no way to show uncommitted text (preedit) in another
//! app's field this way, so the live transcript stays in the pill; and UIPI
//! silently drops input sent to windows of elevated (administrator) apps.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_RETURN, VK_RWIN, VK_SHIFT, VK_TAB,
};

use super::hotkeys::INJECTED_MARKER;
use crate::config::Config;
use crate::i18n::tr;
use crate::platform::TextSink;

/// Inputs per `SendInput` call: long texts go in pieces so slow apps keep up.
const BATCH: usize = 200;
/// How long to wait for the user to let go of Ctrl / Alt / Shift / Win.
const MODIFIER_WAIT: Duration = Duration::from_millis(1500);

pub struct Output;

impl TextSink for Output {
    fn supports_preedit(&self) -> bool {
        false
    }

    async fn set_preedit(&self, _text: &str) {}

    async fn clear_preedit(&self) {}

    async fn commit(&self, text: &str) -> Result<()> {
        let inputs = text_inputs(text);
        if inputs.is_empty() {
            return Ok(());
        }
        tokio::task::spawn_blocking(move || send(&inputs)).await?
    }

    async fn status(&self) -> String {
        tr().windows_output_status.into()
    }

    fn reconfigure(&self, _cfg: &Config) {}
}

fn send(inputs: &[INPUT]) -> Result<()> {
    wait_for_modifiers();
    for chunk in inputs.chunks(BATCH) {
        let sent = unsafe { SendInput(chunk, size_of::<INPUT>() as i32) } as usize;
        if sent != chunk.len() {
            bail!(
                "SendInput sent {sent} of {} key events: {}",
                chunk.len(),
                windows::core::Error::from_thread()
            );
        }
        if inputs.len() > BATCH {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(())
}

/// A held modifier would turn typed characters into shortcuts (e.g. the
/// user still holding the dictation hotkey): wait briefly until released.
fn wait_for_modifiers() {
    let deadline = Instant::now() + MODIFIER_WAIT;
    let held = || {
        [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
            .iter()
            .any(|vk| unsafe { GetAsyncKeyState(vk.0 as i32) } as u16 & 0x8000 != 0)
    };
    while held() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn key_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECTED_MARKER,
            },
        },
    }
}

/// Key down/up pairs typing `text`. Newlines and tabs are sent as the real
/// Enter / Tab keys (apps ignore them as Unicode characters).
fn text_inputs(text: &str) -> Vec<INPUT> {
    let mut out = Vec::with_capacity(text.len() * 2);
    let press = |out: &mut Vec<INPUT>, vk: VIRTUAL_KEY| {
        out.push(key_input(vk, 0, KEYBD_EVENT_FLAGS(0)));
        out.push(key_input(vk, 0, KEYEVENTF_KEYUP));
    };
    let mut units = [0u16; 2];
    for c in text.chars() {
        match c {
            '\r' => {}
            '\n' => press(&mut out, VK_RETURN),
            '\t' => press(&mut out, VK_TAB),
            _ => {
                // One down/up pair per UTF-16 unit: a surrogate pair arrives
                // as two WM_CHARs, which apps combine.
                for &unit in c.encode_utf16(&mut units).iter() {
                    out.push(key_input(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE));
                    out.push(key_input(
                        VIRTUAL_KEY(0),
                        unit,
                        KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    ));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(inputs: &[INPUT]) -> Vec<(u16, u16, bool)> {
        inputs
            .iter()
            .map(|i| {
                let ki = unsafe { i.Anonymous.ki };
                (ki.wVk.0, ki.wScan, ki.dwFlags.contains(KEYEVENTF_KEYUP))
            })
            .collect()
    }

    #[test]
    fn vietnamese_and_surrogates() {
        let u = units(&text_inputs("ệ😀"));
        assert_eq!(
            u,
            vec![
                (0, 0x1EC7, false),
                (0, 0x1EC7, true),
                (0, 0xD83D, false),
                (0, 0xD83D, true),
                (0, 0xDE00, false),
                (0, 0xDE00, true),
            ]
        );
    }

    #[test]
    fn newline_is_enter() {
        let u = units(&text_inputs("a\r\nか"));
        assert_eq!(u[2], (VK_RETURN.0, 0, false));
        assert_eq!(u[3], (VK_RETURN.0, 0, true));
        assert_eq!(u[4], (0, 0x304B, false));
        assert_eq!(u.len(), 6);
    }
}
