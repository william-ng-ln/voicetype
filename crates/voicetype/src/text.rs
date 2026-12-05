//! Small text helpers shared by every output backend.

/// Is `c` a character written without spaces between words?
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3000..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

/// Joins dictated segments: a space between words, none around CJK text.
pub fn needs_space(prev: Option<char>, next: &str) -> bool {
    let Some(prev) = prev else { return false };
    let Some(first) = next.chars().next() else {
        return false;
    };
    !(prev.is_whitespace() || first.is_whitespace() || is_cjk(prev) || is_cjk(first))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spacing() {
        assert!(needs_space(Some('.'), "Xin"));
        assert!(!needs_space(None, "Xin"));
        assert!(!needs_space(Some('。'), "今日"));
        assert!(!needs_space(Some('a'), " b"));
    }
}
