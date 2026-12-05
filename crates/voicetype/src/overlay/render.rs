//! Software rendering of the pill with tiny-skia and fontdue. Pure drawing:
//! no window system involved, so every platform's overlay window shares it.

use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};

use super::PillMode;
use super::fonts::Fonts;
use crate::config::Language;
use crate::i18n::{self, Lang};

/// Logical size of the (mostly transparent) overlay surface; the pill is
/// drawn centred inside it and sized to its content.
pub const SURFACE_W: u32 = 640;
pub const SURFACE_H: u32 = 56;
/// Gap between the surface and the bottom edge of the usable screen area
/// (i.e. above the panel / taskbar / Dock).
pub const MARGIN_BOTTOM: i32 = 10;
const PILL_H: f32 = 40.0;
pub(crate) const FONT_PX: f32 = 15.0;

/// What to draw.
pub struct Scene<'a> {
    /// Show the language switcher instead of the status.
    pub flash: bool,
    pub mode: PillMode,
    pub language: Language,
    pub text: &'a str,
    /// Smoothed microphone level, 0..1.
    pub level: f32,
    /// Seconds since the pill appeared, for animations.
    pub t: f32,
}

fn color(r: u8, g: u8, b: u8, a: u8) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(Color::from_rgba8(r, g, b, a));
    p.anti_alias = true;
    p
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = 0.552_284_8 * r; // cubic approximation of a quarter circle
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn circle(cx: f32, cy: f32, r: f32) -> Option<tiny_skia::Path> {
    PathBuilder::from_circle(cx, cy, r)
}

/// Background of the pill, centred in the surface. Returns its left x and centre y.
fn draw_body(pm: &mut Pixmap, tf: Transform, pill_w: f32) -> (f32, f32) {
    let sw = SURFACE_W as f32;
    let sh = SURFACE_H as f32;
    let x0 = ((sw - pill_w) / 2.0).round();
    let y0 = ((sh - PILL_H) / 2.0).round();
    if let Some(p) = rounded_rect(
        x0 - 2.0,
        y0 + 1.0,
        pill_w + 4.0,
        PILL_H + 4.0,
        PILL_H / 2.0 + 2.0,
    ) {
        pm.fill_path(&p, &color(0, 0, 0, 60), FillRule::Winding, tf, None);
    }
    if let Some(p) = rounded_rect(x0, y0, pill_w, PILL_H, PILL_H / 2.0) {
        pm.fill_path(&p, &color(24, 24, 30, 235), FillRule::Winding, tf, None);
        let stroke = tiny_skia::Stroke {
            width: 1.0,
            ..Default::default()
        };
        pm.stroke_path(&p, &color(255, 255, 255, 38), &stroke, tf, None);
    }
    (x0, y0 + PILL_H / 2.0)
}

/// Language switcher: full name, then every language's tag with the current one highlighted.
fn render_language(pm: &mut Pixmap, s: f32, language: Language, fonts: &Fonts, ui: Lang) {
    let tf = Transform::from_scale(s, s);
    let pad = 18.0;
    let gap = 14.0;
    let name_px = 16.0;
    let tag_px = 11.0;
    let tag_gap = 4.0;
    let name = language.label_in(ui);
    // Widest name, so the pill keeps its size while cycling through languages.
    let name_w = Language::ALL
        .iter()
        .map(|l| fonts.measure(l.label_in(ui), name_px))
        .fold(0.0, f32::max);
    let tag_ws: Vec<f32> = Language::ALL
        .iter()
        .map(|l| fonts.measure(l.short(), tag_px) + 14.0)
        .collect();
    let tags_w: f32 = tag_ws.iter().sum::<f32>() + tag_gap * (tag_ws.len() as f32 - 1.0);
    let pill_w = pad + name_w + gap + tags_w + pad;
    let (x0, cy) = draw_body(pm, tf, pill_w);

    fonts.draw(pm, s, name, name_px, x0 + pad, cy, [250, 250, 255, 255]);

    let mut x = x0 + pad + name_w + gap;
    for (l, w) in Language::ALL.iter().zip(&tag_ws) {
        let current = *l == language;
        if let Some(p) = rounded_rect(x, cy - 11.0, *w, 22.0, 7.0) {
            let bg = if current {
                color(61, 133, 245, 255)
            } else {
                color(255, 255, 255, 22)
            };
            pm.fill_path(&p, &bg, FillRule::Winding, tf, None);
        }
        let fg = if current {
            [255, 255, 255, 255]
        } else {
            [200, 200, 210, 170]
        };
        fonts.draw(pm, s, l.short(), tag_px, x + 7.0, cy, fg);
        x += w + tag_gap;
    }
}

/// Draws `scene` into `pm` (premultiplied RGBA, `SURFACE_W`×`SURFACE_H` logical px
/// scaled by `s`), with texts in the current UI language. Leaves the pixmap
/// untouched for `PillMode::Hidden`.
pub fn render(pm: &mut Pixmap, s: f32, scene: &Scene, fonts: &Fonts) {
    render_in(pm, s, scene, fonts, i18n::current())
}

/// [`render`] with texts in UI language `ui`.
pub fn render_in(pm: &mut Pixmap, s: f32, scene: &Scene, fonts: &Fonts, ui: Lang) {
    if scene.flash {
        return render_language(pm, s, scene.language, fonts, ui);
    }
    let t = ui.strings();
    let tf = Transform::from_scale(s, s);
    let label = match scene.mode {
        PillMode::Hidden => return,
        PillMode::Listening => t.state_listening.to_string(),
        PillMode::Processing => t.state_processing.to_string(),
        PillMode::Dictating if scene.text.trim().is_empty() => t.state_dictating.to_string(),
        PillMode::Dictating => scene.text.trim().to_string(),
    };
    let lang = scene.language.short();

    // Layout (logical px): [pad][dot][gap][bars][gap][text][gap][lang tag][pad]
    let pad = 14.0;
    let dot_d = 10.0;
    let bars_w = 26.0;
    let gap = 10.0;
    let tag_font = 11.0;
    let tag_w = fonts.measure(lang, tag_font) + 12.0;
    let max_text_w = SURFACE_W as f32 - 2.0 * pad - dot_d - bars_w - tag_w - 3.0 * gap - 16.0;
    let text = fonts.fit_tail(&label, FONT_PX, max_text_w);
    let text_w = fonts.measure(&text, FONT_PX);
    let pill_w = (pad + dot_d + gap + bars_w + gap + text_w + gap + tag_w + pad).max(200.0);

    let (x0, cy) = draw_body(pm, tf, pill_w);

    // Status dot: pulsing red while listening, amber "breathing" while processing.
    let mut x = x0 + pad;
    let pulse = 0.5 + 0.5 * (scene.t * 4.0).sin();
    let (dot_paint, glow_r) = match scene.mode {
        PillMode::Processing => (color(245, 180, 60, (150.0 + 105.0 * pulse) as u8), 0.0),
        _ => (color(240, 70, 70, 255), 3.0 + 3.0 * pulse),
    };
    if glow_r > 0.0
        && let Some(p) = circle(x + dot_d / 2.0, cy, dot_d / 2.0 + glow_r)
    {
        pm.fill_path(&p, &color(240, 70, 70, 50), FillRule::Winding, tf, None);
    }
    if let Some(p) = circle(x + dot_d / 2.0, cy, dot_d / 2.0) {
        pm.fill_path(&p, &dot_paint, FillRule::Winding, tf, None);
    }
    x += dot_d + gap;

    // Level bars (or a gentle wave while processing).
    let n = 5;
    let bar_w = 3.0;
    let bar_gap = (bars_w - n as f32 * bar_w) / (n as f32 - 1.0);
    for i in 0..n {
        let phase = scene.t * 7.0 + i as f32 * 0.9;
        let amp = match scene.mode {
            PillMode::Processing => 0.25 + 0.2 * (phase * 0.6).sin().abs(),
            _ => {
                let shape = [0.6, 0.85, 1.0, 0.85, 0.6][i];
                (0.15 + scene.level * shape * (0.8 + 0.2 * phase.sin())).min(1.0)
            }
        };
        let bh = (20.0 * amp).max(4.0);
        let bx = x + i as f32 * (bar_w + bar_gap);
        if let Some(r) = Rect::from_xywh(bx, cy - bh / 2.0, bar_w, bh)
            && let Some(p) = rounded_rect(r.x(), r.y(), r.width(), r.height(), bar_w / 2.0)
        {
            pm.fill_path(&p, &color(235, 235, 240, 220), FillRule::Winding, tf, None);
        }
    }
    x += bars_w + gap;

    // Status text / live transcript.
    let text_alpha = if scene.mode == PillMode::Dictating && !scene.text.trim().is_empty() {
        255
    } else {
        200
    };
    fonts.draw(pm, s, &text, FONT_PX, x, cy, [245, 245, 250, text_alpha]);
    x += text_w + gap;

    // Language tag.
    if let Some(p) = rounded_rect(x, cy - 10.0, tag_w, 20.0, 6.0) {
        pm.fill_path(&p, &color(255, 255, 255, 30), FillRule::Winding, tf, None);
    }
    fonts.draw(pm, s, lang, tag_font, x + 6.0, cy, [220, 220, 230, 230]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_every_mode_without_panicking() {
        let fonts = Fonts::load();
        for mode in [
            PillMode::Listening,
            PillMode::Dictating,
            PillMode::Processing,
        ] {
            for scale in [1.0f32, 2.0] {
                let mut pm = Pixmap::new(
                    (SURFACE_W as f32 * scale) as u32,
                    (SURFACE_H as f32 * scale) as u32,
                )
                .unwrap();
                let long =
                    "xin chào các bạn hôm nay trời đẹp quá ".repeat(10) + "今日はいい天気ですね";
                let scene = Scene {
                    flash: false,
                    mode,
                    language: Language::Vi,
                    text: &long,
                    level: 0.7,
                    t: 1.3,
                };
                render(&mut pm, scale, &scene, &fonts);
                assert!(
                    pm.data().as_chunks::<4>().0.iter().any(|p| p[3] > 0),
                    "something was drawn"
                );
            }
        }
    }

    /// Status texts and the language switcher in every UI language,
    /// including Japanese (CJK glyphs, possibly missing from the fonts).
    #[test]
    fn renders_every_ui_language_without_panicking() {
        let fonts = Fonts::load();
        for ui in Lang::ALL {
            for (flash, mode, text) in [
                (false, PillMode::Listening, ""),
                (false, PillMode::Processing, ""),
                (false, PillMode::Dictating, ""),
                (false, PillMode::Dictating, "今日はいい天気ですね"),
                (true, PillMode::Hidden, ""),
            ] {
                for language in Language::ALL {
                    let mut pm = Pixmap::new(SURFACE_W, SURFACE_H).unwrap();
                    let scene = Scene {
                        flash,
                        mode,
                        language,
                        text,
                        level: 0.5,
                        t: 0.2,
                    };
                    render_in(&mut pm, 1.0, &scene, &fonts, ui);
                    assert!(
                        pm.data().as_chunks::<4>().0.iter().any(|p| p[3] > 0),
                        "{ui:?} {mode:?}: something was drawn"
                    );
                }
            }
        }
    }

    #[test]
    fn long_text_keeps_the_tail() {
        let fonts = Fonts::load();
        if fonts.is_empty() {
            return;
        }
        let fitted = fonts.fit_tail(&"một hai ba ".repeat(40), FONT_PX, 200.0);
        assert!(fitted.starts_with('…'));
        assert!(fonts.measure(&fitted, FONT_PX) <= 200.0 + 0.5);
    }
}

#[cfg(test)]
mod preview {
    use super::*;

    /// `PILL_PREVIEW_DIR=/some/dir cargo test -p voicetype preview -- --ignored`
    /// writes PNGs of each state for eyeballing the design. The status texts
    /// are Vietnamese (as in the README's screenshots) unless
    /// `PILL_PREVIEW_LANG` is `en` or `ja`.
    #[test]
    #[ignore]
    fn write_previews() {
        let dir = std::env::var("PILL_PREVIEW_DIR").expect("set PILL_PREVIEW_DIR");
        let fonts = Fonts::load();
        let ui = std::env::var("PILL_PREVIEW_LANG")
            .ok()
            .and_then(|l| Lang::from_locale(&l))
            .unwrap_or(Lang::Vi);
        let cases = [
            ("listening", PillMode::Listening, "", 0.6),
            (
                "dictating",
                PillMode::Dictating,
                "xin chào, hôm nay mình thử đọc chính tả bằng giọng nói",
                0.8,
            ),
            (
                "dictating_long",
                PillMode::Dictating,
                &*("một đoạn văn rất dài ".repeat(8) + "và kết thúc ở đây"),
                0.3,
            ),
            ("processing", PillMode::Processing, "", 0.0),
        ];
        for (name, mode, text, level) in cases {
            let mut pm = Pixmap::new(SURFACE_W * 2, SURFACE_H * 2).unwrap();
            pm.fill(Color::from_rgba8(70, 90, 120, 255)); // stand-in desktop
            let scene = Scene {
                flash: false,
                mode,
                language: Language::Vi,
                text,
                level,
                t: 0.4,
            };
            render_in(&mut pm, 2.0, &scene, &fonts, ui);
            pm.save_png(format!("{dir}/pill_{name}.png")).unwrap();
        }
        for lang in Language::ALL {
            let mut pm = Pixmap::new(SURFACE_W * 2, SURFACE_H * 2).unwrap();
            pm.fill(Color::from_rgba8(70, 90, 120, 255));
            let scene = Scene {
                flash: true,
                mode: PillMode::Hidden,
                language: lang,
                text: "",
                level: 0.0,
                t: 0.0,
            };
            render_in(&mut pm, 2.0, &scene, &fonts, ui);
            pm.save_png(format!("{dir}/lang_{}.png", lang.short()))
                .unwrap();
        }
    }
}
