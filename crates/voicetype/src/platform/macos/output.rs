//! Text output by synthesizing keyboard events that carry Unicode strings
//! (`CGEventKeyboardSetUnicodeString`), posted at the HID level so they reach
//! whichever app has keyboard focus. Needs the *Accessibility* permission
//! (System Settings › Privacy & Security › Accessibility).
//!
//! There is no preedit: the pill shows the live transcript instead.

use std::time::Duration;

use anyhow::{Result, bail};
use objc2_core_graphics::{
    CGEvent, CGEventFlags, CGEventTapLocation, CGPreflightPostEventAccess, CGRequestPostEventAccess,
};

use crate::config::Config;
use crate::platform::TextSink;

/// macOS truncates the string of a single keyboard event at 20 UTF-16 units.
const CHUNK_UNITS: usize = 20;
/// Virtual key code of Return (`kVK_Return`).
const KVK_RETURN: u16 = 0x24;

/// Types text into the focused field.
pub struct Output;

impl TextSink for Output {
    fn supports_preedit(&self) -> bool {
        // Synthesized key events can't show uncommitted text: the pill shows
        // the live transcript.
        false
    }

    async fn set_preedit(&self, _text: &str) {}

    async fn clear_preedit(&self) {}

    async fn commit(&self, text: &str) -> Result<()> {
        if !CGPreflightPostEventAccess() {
            // Shows the system prompt / adds the app to the Accessibility list.
            CGRequestPostEventAccess();
            bail!(
                "VoiceType chưa có quyền Trợ năng: bật nó trong Cài đặt hệ thống › Quyền riêng tư \
                 & Bảo mật › Trợ năng (Accessibility)"
            );
        }
        let text = text.to_owned();
        // Posting sleeps between events: keep it off the async workers.
        tokio::task::spawn_blocking(move || type_text(&text)).await?
    }

    async fn status(&self) -> String {
        if CGPreflightPostEventAccess() {
            "Chèn chữ: gõ phím ảo (macOS)".into()
        } else {
            "Chèn chữ: cần quyền Trợ năng (Accessibility)".into()
        }
    }

    fn reconfigure(&self, _cfg: &Config) {}
}

/// Types `text`: each line in chunks of ≤ 20 UTF-16 units (never splitting a
/// surrogate pair), and Return for line breaks (a "\n" string isn't treated
/// as Enter by every app).
fn type_text(text: &str) -> Result<()> {
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            post_key(KVK_RETURN, &[])?;
        }
        let units: Vec<u16> = line.trim_end_matches('\r').encode_utf16().collect();
        for chunk in utf16_chunks(&units, CHUNK_UNITS) {
            post_key(0, chunk)?;
        }
    }
    Ok(())
}

/// Posts a key down + key up carrying `units` (if not empty). Modifier flags
/// are cleared, so keys the user still holds (the shortcut) don't turn the
/// text into commands.
fn post_key(keycode: u16, units: &[u16]) -> Result<()> {
    for down in [true, false] {
        let Some(event) = CGEvent::new_keyboard_event(None, keycode, down) else {
            bail!("CGEventCreateKeyboardEvent failed");
        };
        CGEvent::set_flags(Some(&event), CGEventFlags::empty());
        if !units.is_empty() {
            // SAFETY: `units` is a valid slice of `units.len()` UTF-16 units.
            unsafe {
                CGEvent::keyboard_set_unicode_string(Some(&event), units.len() as _, units.as_ptr())
            };
        }
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    }
    // Some apps drop events that arrive in one burst.
    std::thread::sleep(Duration::from_millis(4));
    Ok(())
}

/// Splits UTF-16 `units` into chunks of at most `max` units without
/// separating a surrogate pair.
fn utf16_chunks(units: &[u16], max: usize) -> Vec<&[u16]> {
    let mut chunks = Vec::new();
    let mut rest = units;
    while !rest.is_empty() {
        let mut n = rest.len().min(max);
        // Don't end on a high surrogate: its low half belongs to the next unit.
        if n < rest.len() && (0xD800..0xDC00).contains(&rest[n - 1]) {
            n -= 1;
        }
        let (head, tail) = rest.split_at(n);
        chunks.push(head);
        rest = tail;
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_keep_surrogate_pairs() {
        // 19 ASCII units, then an emoji (surrogate pair) straddling the limit.
        let s = format!("{}😀abc", "x".repeat(19));
        let units: Vec<u16> = s.encode_utf16().collect();
        let chunks = utf16_chunks(&units, 20);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 19);
        assert!(chunks.iter().all(|c| c.len() <= 20));
        let joined: Vec<u16> = chunks.concat();
        assert_eq!(String::from_utf16(&joined).unwrap(), s);
        for c in &chunks {
            assert!(String::from_utf16(c).is_ok(), "chunk splits a pair");
        }
        assert!(utf16_chunks(&[], 20).is_empty());
    }
}
