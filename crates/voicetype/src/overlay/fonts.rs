//! Fonts for the pill: a Latin/Vietnamese face plus a CJK fallback, read
//! from the system's font files and rasterized with fontdue.

use std::path::PathBuf;
use tiny_skia::Pixmap;

/// Candidate font files, best first, for (primary, CJK fallback).
///
/// Linux asks fontconfig (`fc-match`) and falls back to common Noto paths.
/// Windows and macOS have stable font locations, so fixed lists are enough.
fn candidates() -> [Vec<PathBuf>; 2] {
    #[cfg(target_os = "linux")]
    {
        let fc = |pattern: &str| {
            std::process::Command::new("fc-match")
                .args(["-f", "%{file}", pattern])
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
        };
        [
            fc("sans-serif:weight=medium")
                .into_iter()
                .chain(
                    [
                        "/usr/share/fonts/noto/NotoSans-Medium.ttf",
                        "/usr/share/fonts/TTF/DejaVuSans.ttf",
                    ]
                    .map(PathBuf::from),
                )
                .collect(),
            fc("Noto Sans CJK JP")
                .into_iter()
                .chain(["/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"].map(PathBuf::from))
                .collect(),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let dir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("Fonts");
        [
            ["segoeuisb.ttf", "segoeui.ttf", "arial.ttf"]
                .iter()
                .map(|f| dir.join(f))
                .collect(),
            ["YuGothM.ttc", "msgothic.ttc", "meiryo.ttc"]
                .iter()
                .map(|f| dir.join(f))
                .collect(),
        ]
    }
    #[cfg(target_os = "macos")]
    {
        [
            [
                "/System/Library/Fonts/SFNS.ttf",
                "/System/Library/Fonts/Helvetica.ttc",
                "/Library/Fonts/Arial Unicode.ttf",
            ]
            .map(PathBuf::from)
            .to_vec(),
            [
                "/System/Library/Fonts/ヒラギノ角ゴシック W4.ttc",
                "/System/Library/Fonts/Hiragino Sans GB.ttc",
                "/Library/Fonts/Arial Unicode.ttf",
            ]
            .map(PathBuf::from)
            .to_vec(),
        ]
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        [Vec::new(), Vec::new()]
    }
}

/// Loads the first candidate that parses. `.ttc` collections use face 0.
fn load_first(paths: &[PathBuf]) -> Option<fontdue::Font> {
    for path in paths {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let settings = fontdue::FontSettings {
            collection_index: 0,
            ..Default::default()
        };
        match fontdue::Font::from_bytes(bytes, settings) {
            Ok(f) => return Some(f),
            Err(e) => tracing::warn!("font {}: {e}", path.display()),
        }
    }
    None
}

/// The loaded fonts, primary first.
pub struct Fonts {
    list: Vec<fontdue::Font>,
}

impl Fonts {
    /// Loads the system fonts; logs and continues without the ones it can't find
    /// (text is then skipped, the rest of the pill still draws).
    pub fn load() -> Fonts {
        let list: Vec<_> = candidates()
            .iter()
            .filter_map(|paths| {
                let font = load_first(paths);
                if font.is_none() {
                    tracing::warn!("no usable font among {paths:?}");
                }
                font
            })
            .collect();
        Fonts { list }
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    fn font_for(&self, c: char) -> Option<&fontdue::Font> {
        self.list
            .iter()
            .find(|f| f.lookup_glyph_index(c) != 0)
            .or_else(|| self.list.first())
    }

    pub fn measure(&self, text: &str, px: f32) -> f32 {
        text.chars()
            .filter_map(|c| self.font_for(c).map(|f| f.metrics(c, px).advance_width))
            .sum()
    }

    /// Keeps the end of `text` (the newest words) if it's too wide.
    pub fn fit_tail(&self, text: &str, px: f32, max_w: f32) -> String {
        if self.measure(text, px) <= max_w {
            return text.to_string();
        }
        let ell = "…";
        let budget = max_w - self.measure(ell, px);
        let mut w = 0.0;
        let mut start = text.len();
        for (i, c) in text.char_indices().rev() {
            let cw = self
                .font_for(c)
                .map(|f| f.metrics(c, px).advance_width)
                .unwrap_or(0.0);
            if w + cw > budget {
                break;
            }
            w += cw;
            start = i;
        }
        format!("{ell}{}", &text[start..])
    }

    /// Draws `text` with its vertical centre at `cy` (logical px).
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        pm: &mut Pixmap,
        s: f32,
        text: &str,
        px: f32,
        x: f32,
        cy: f32,
        rgba: [u8; 4],
    ) {
        let Some(primary) = self.list.first() else {
            return;
        };
        let size = px * s;
        let lm = primary.horizontal_line_metrics(size);
        let (ascent, descent) = lm
            .map(|m| (m.ascent, m.descent))
            .unwrap_or((size * 0.8, -size * 0.2));
        let baseline = (cy * s + (ascent + descent) / 2.0).round();
        let mut pen = x * s;
        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
        let data = pm.data_mut();
        for c in text.chars() {
            let Some(font) = self.font_for(c) else {
                continue;
            };
            let (m, coverage) = font.rasterize(c, size);
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = (baseline - m.ymin as f32 - m.height as f32).round() as i32;
            for row in 0..m.height as i32 {
                for col in 0..m.width as i32 {
                    let (px_, py_) = (gx + col, gy + row);
                    if px_ < 0 || py_ < 0 || px_ >= pw || py_ >= ph {
                        continue;
                    }
                    let cov = coverage[(row * m.width as i32 + col) as usize] as u32;
                    let a = cov * rgba[3] as u32 / 255;
                    if a == 0 {
                        continue;
                    }
                    let i = ((py_ * pw + px_) * 4) as usize;
                    let inv = 255 - a;
                    for (k, ch) in rgba[..3].iter().enumerate() {
                        data[i + k] = ((*ch as u32 * a + data[i + k] as u32 * inv) / 255) as u8;
                    }
                    data[i + 3] = (a + data[i + 3] as u32 * inv / 255) as u8;
                }
            }
            pen += m.advance_width;
        }
    }
}
