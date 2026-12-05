//! The "pill": a small status overlay at the bottom centre of the screen,
//! just above the panel, shown while recording, dictating or processing.
//!
//! It is a wlr-layer-shell surface on the overlay layer: KWin keeps it above
//! windows, it never takes keyboard focus (so dictated text still goes to
//! the focused app), and its input region is empty so clicks pass through.
//! Rendering is done in software with tiny-skia and fontdue.

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            self,
            channel::{channel, Event as ChannelEvent, Sender},
            EventLoop,
        },
        calloop_wayland_source::WaylandSource,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};
use smithay_client_toolkit::reexports::client::{
    globals::registry_queue_init,
    protocol::{wl_output, wl_shm, wl_surface},
    Connection, QueueHandle,
};

use crate::config::Language;

/// Logical size of the (mostly transparent) surface; the pill is drawn
/// centred inside it and sized to its content.
const SURFACE_W: u32 = 640;
const SURFACE_H: u32 = 56;
const PILL_H: f32 = 40.0;
const MARGIN_BOTTOM: i32 = 10;
const FONT_PX: f32 = 15.0;
/// How long the pill shows the new language after a switch.
const FLASH: std::time::Duration = std::time::Duration::from_millis(1600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillMode {
    Hidden,
    Listening,
    Dictating,
    Processing,
}

enum Msg {
    Mode(PillMode, Language),
    Text(String),
    Flash(Language),
}

/// Handle to the overlay thread. Cheap to clone.
#[derive(Clone)]
pub struct Overlay {
    tx: Sender<Msg>,
}

impl Overlay {
    pub fn set_mode(&self, mode: PillMode, language: Language) {
        let _ = self.tx.send(Msg::Mode(mode, language));
    }

    /// Briefly shows the newly selected language.
    pub fn flash_language(&self, language: Language) {
        let _ = self.tx.send(Msg::Flash(language));
    }

    /// Live transcript to show while dictating (empty to clear).
    pub fn set_text(&self, text: &str) {
        let _ = self.tx.send(Msg::Text(text.to_string()));
    }
}

/// Starts the overlay thread. `level` holds the current microphone RMS as
/// `f32` bits (written by the audio thread). Returns `None` if the
/// compositor has no layer-shell support.
pub fn spawn(level: Arc<AtomicU32>) -> Option<Overlay> {
    let (tx, rx) = channel::<Msg>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
    std::thread::Builder::new()
        .name("overlay".into())
        .spawn(move || {
            if let Err(e) = run(rx, level, &ready_tx) {
                tracing::warn!("overlay disabled: {e:#}");
                let _ = ready_tx.send(false);
            }
        })
        .ok()?;
    match ready_rx.recv() {
        Ok(true) => Some(Overlay { tx }),
        _ => None,
    }
}

fn run(
    rx: calloop::channel::Channel<Msg>,
    level: Arc<AtomicU32>,
    ready: &std::sync::mpsc::Sender<bool>,
) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();
    let mut event_loop: EventLoop<Pill> = EventLoop::try_new()?;

    let compositor = CompositorState::bind(&globals, &qh)?;
    let layer_shell = LayerShell::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;
    let pool = SlotPool::new((SURFACE_W * SURFACE_H * 4) as usize, &shm)?;

    WaylandSource::new(conn.clone(), event_queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("wayland source: {e}"))?;
    event_loop
        .handle()
        .insert_source(rx, |event, _, pill: &mut Pill| match event {
            ChannelEvent::Msg(Msg::Mode(mode, lang)) => pill.set_mode(mode, lang),
            ChannelEvent::Msg(Msg::Text(text)) => pill.set_text(text),
            ChannelEvent::Msg(Msg::Flash(lang)) => pill.flash(lang),
            ChannelEvent::Closed => pill.exit = true,
        })
        .map_err(|e| anyhow::anyhow!("channel source: {e}"))?;

    let _ = ready.send(true);
    let mut pill = Pill {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        pool,
        qh: qh.clone(),
        layer: None,
        configured: false,
        frame_pending: false,
        scale: 1,
        mode: PillMode::Hidden,
        language: Language::Auto,
        text: String::new(),
        fonts: Fonts::load(),
        level,
        shown_level: 0.0,
        started: Instant::now(),
        flash_until: None,
        exit: false,
    };

    while !pill.exit {
        event_loop.dispatch(None, &mut pill)?;
    }
    Ok(())
}

struct Pill {
    registry_state: RegistryState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    qh: QueueHandle<Pill>,

    layer: Option<LayerSurface>,
    configured: bool,
    frame_pending: bool,
    scale: i32,

    mode: PillMode,
    language: Language,
    text: String,
    fonts: Fonts,
    level: Arc<AtomicU32>,
    shown_level: f32,
    started: Instant,
    /// While set and in the future, the pill shows the language instead.
    flash_until: Option<Instant>,
    exit: bool,
}

impl Pill {
    fn flashing(&self) -> bool {
        self.flash_until.is_some_and(|t| Instant::now() < t)
    }

    fn visible(&self) -> bool {
        self.mode != PillMode::Hidden || self.flashing()
    }

    /// Shows or hides the surface to match `visible()`, else redraws.
    fn sync_visibility(&mut self, was_visible: bool) {
        match (was_visible, self.visible()) {
            (false, true) => self.show(),
            (true, false) => self.hide(),
            _ => self.redraw_now(),
        }
    }

    fn set_mode(&mut self, mode: PillMode, language: Language) {
        if mode != PillMode::Dictating {
            self.text.clear();
        }
        let was_visible = self.layer.is_some();
        self.mode = mode;
        self.language = language;
        self.sync_visibility(was_visible);
    }

    fn flash(&mut self, language: Language) {
        let was_visible = self.layer.is_some();
        self.language = language;
        self.flash_until = Some(Instant::now() + FLASH);
        self.sync_visibility(was_visible);
    }

    fn set_text(&mut self, text: String) {
        self.text = text;
        self.redraw_now();
    }

    fn show(&mut self) {
        let surface = self.compositor.create_surface(&self.qh);
        // Empty input region: clicks go to whatever is underneath.
        if let Ok(region) = Region::new(&self.compositor) {
            surface.set_input_region(Some(region.wl_region()));
        }
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some("voicetype-pill"),
            None,
        );
        // Anchored to the bottom edge only: centred horizontally, and placed
        // above panels because it doesn't ignore their exclusive zones.
        layer.set_anchor(Anchor::BOTTOM);
        layer.set_size(SURFACE_W, SURFACE_H);
        layer.set_margin(0, 0, MARGIN_BOTTOM, 0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_exclusive_zone(0);
        layer.commit();
        self.layer = Some(layer);
        self.configured = false;
        self.frame_pending = false;
        self.started = Instant::now();
    }

    fn hide(&mut self) {
        self.layer = None; // dropping destroys the layer surface
        self.configured = false;
        self.frame_pending = false;
    }

    /// Redraws immediately unless an animation frame is already scheduled.
    fn redraw_now(&mut self) {
        if self.configured && !self.frame_pending {
            self.draw();
        }
    }

    fn draw(&mut self) {
        let Some(layer) = self.layer.as_ref() else { return };
        let scale = self.scale.max(1);
        let (w, h) = (SURFACE_W as i32 * scale, SURFACE_H as i32 * scale);

        let raw = f32::from_bits(self.level.load(Ordering::Relaxed));
        // Speech RMS sits around 0.01–0.2: map roughly logarithmically to 0..1.
        let target = ((raw.max(1e-4).log10() + 3.2) / 2.4).clamp(0.0, 1.0);
        self.shown_level = if target > self.shown_level {
            target
        } else {
            self.shown_level * 0.85 + target * 0.15
        };

        let Some(mut pixmap) = Pixmap::new(w as u32, h as u32) else { return };
        let scene = Scene {
            flash: self.flashing(),
            mode: self.mode,
            language: self.language,
            text: &self.text,
            level: self.shown_level,
            t: self.started.elapsed().as_secs_f32(),
        };
        render(&mut pixmap, scale as f32, &scene, &self.fonts);

        let Ok((buffer, canvas)) =
            self.pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888)
        else {
            return;
        };
        // tiny-skia: premultiplied RGBA. wl_shm ARGB8888 (little-endian): B, G, R, A.
        for (dst, src) in canvas.chunks_exact_mut(4).zip(pixmap.data().chunks_exact(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        }

        let surface = layer.wl_surface();
        surface.set_buffer_scale(scale);
        surface.damage_buffer(0, 0, w, h);
        // Keep animating while visible; the compositor paces frame callbacks.
        surface.frame(&self.qh, FrameCallbackData(surface.clone()));
        self.frame_pending = true;
        if buffer.attach_to(surface).is_ok() {
            layer.commit();
        }
    }
}

struct Scene<'a> {
    /// Show the language switcher instead of the status.
    flash: bool,
    mode: PillMode,
    language: Language,
    text: &'a str,
    level: f32,
    t: f32,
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

/// Draws the pill in logical coordinates scaled by `s`.
/// Background of the pill, centred in the surface. Returns its left x and centre y.
fn draw_body(pm: &mut Pixmap, tf: Transform, pill_w: f32) -> (f32, f32) {
    let sw = SURFACE_W as f32;
    let sh = SURFACE_H as f32;
    let x0 = ((sw - pill_w) / 2.0).round();
    let y0 = ((sh - PILL_H) / 2.0).round();
    if let Some(p) = rounded_rect(x0 - 2.0, y0 + 1.0, pill_w + 4.0, PILL_H + 4.0, PILL_H / 2.0 + 2.0) {
        pm.fill_path(&p, &color(0, 0, 0, 60), FillRule::Winding, tf, None);
    }
    if let Some(p) = rounded_rect(x0, y0, pill_w, PILL_H, PILL_H / 2.0) {
        pm.fill_path(&p, &color(24, 24, 30, 235), FillRule::Winding, tf, None);
        let stroke = tiny_skia::Stroke { width: 1.0, ..Default::default() };
        pm.stroke_path(&p, &color(255, 255, 255, 38), &stroke, tf, None);
    }
    (x0, y0 + PILL_H / 2.0)
}

/// Language switcher: full name, then every language's tag with the current one highlighted.
fn render_language(pm: &mut Pixmap, s: f32, language: Language, fonts: &Fonts) {
    let tf = Transform::from_scale(s, s);
    let pad = 18.0;
    let gap = 14.0;
    let name_px = 16.0;
    let tag_px = 11.0;
    let tag_gap = 4.0;
    let name = language.label();
    // Widest name, so the pill keeps its size while cycling through languages.
    let name_w = Language::ALL.iter().map(|l| fonts.measure(l.label(), name_px)).fold(0.0, f32::max);
    let tag_ws: Vec<f32> = Language::ALL.iter().map(|l| fonts.measure(l.short(), tag_px) + 14.0).collect();
    let tags_w: f32 = tag_ws.iter().sum::<f32>() + tag_gap * (tag_ws.len() as f32 - 1.0);
    let pill_w = pad + name_w + gap + tags_w + pad;
    let (x0, cy) = draw_body(pm, tf, pill_w);

    fonts.draw(pm, s, name, name_px, x0 + pad, cy, [250, 250, 255, 255]);

    let mut x = x0 + pad + name_w + gap;
    for (l, w) in Language::ALL.iter().zip(&tag_ws) {
        let current = *l == language;
        if let Some(p) = rounded_rect(x, cy - 11.0, *w, 22.0, 7.0) {
            let bg = if current { color(61, 133, 245, 255) } else { color(255, 255, 255, 22) };
            pm.fill_path(&p, &bg, FillRule::Winding, tf, None);
        }
        let fg = if current { [255, 255, 255, 255] } else { [200, 200, 210, 170] };
        fonts.draw(pm, s, l.short(), tag_px, x + 7.0, cy, fg);
        x += w + tag_gap;
    }
}

fn render(pm: &mut Pixmap, s: f32, scene: &Scene, fonts: &Fonts) {
    if scene.flash {
        return render_language(pm, s, scene.language, fonts);
    }
    let tf = Transform::from_scale(s, s);
    let label = match scene.mode {
        PillMode::Hidden => return,
        PillMode::Listening => "Đang nghe…".to_string(),
        PillMode::Processing => "Đang xử lý…".to_string(),
        PillMode::Dictating if scene.text.trim().is_empty() => "Đang đọc chính tả…".to_string(),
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
    if glow_r > 0.0 {
        if let Some(p) = circle(x + dot_d / 2.0, cy, dot_d / 2.0 + glow_r) {
            pm.fill_path(&p, &color(240, 70, 70, 50), FillRule::Winding, tf, None);
        }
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
        if let Some(r) = Rect::from_xywh(bx, cy - bh / 2.0, bar_w, bh) {
            if let Some(p) = rounded_rect(r.x(), r.y(), r.width(), r.height(), bar_w / 2.0) {
                pm.fill_path(&p, &color(235, 235, 240, 220), FillRule::Winding, tf, None);
            }
        }
    }
    x += bars_w + gap;

    // Status text / live transcript.
    let text_alpha = if scene.mode == PillMode::Dictating && !scene.text.trim().is_empty() { 255 } else { 200 };
    fonts.draw(pm, s, &text, FONT_PX, x, cy, [245, 245, 250, text_alpha]);
    x += text_w + gap;

    // Language tag.
    if let Some(p) = rounded_rect(x, cy - 10.0, tag_w, 20.0, 6.0) {
        pm.fill_path(&p, &color(255, 255, 255, 30), FillRule::Winding, tf, None);
    }
    fonts.draw(pm, s, lang, tag_font, x + 6.0, cy, [220, 220, 230, 230]);
}

/// System fonts via fontconfig: a Latin/Vietnamese font plus a CJK fallback.
struct Fonts {
    list: Vec<fontdue::Font>,
}

impl Fonts {
    fn load() -> Fonts {
        let mut list = Vec::new();
        for (pattern, fallback) in [
            ("sans-serif:weight=medium", "/usr/share/fonts/noto/NotoSans-Medium.ttf"),
            ("Noto Sans CJK JP", "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
        ] {
            let path = std::process::Command::new("fc-match")
                .args(["-f", "%{file}", pattern])
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| fallback.to_string());
            match std::fs::read(&path) {
                Ok(bytes) => {
                    let settings = fontdue::FontSettings { collection_index: 0, ..Default::default() };
                    match fontdue::Font::from_bytes(bytes, settings) {
                        Ok(f) => list.push(f),
                        Err(e) => tracing::warn!("font {path}: {e}"),
                    }
                }
                Err(e) => tracing::warn!("font {path}: {e}"),
            }
        }
        Fonts { list }
    }

    fn font_for(&self, c: char) -> Option<&fontdue::Font> {
        self.list
            .iter()
            .find(|f| f.lookup_glyph_index(c) != 0)
            .or_else(|| self.list.first())
    }

    fn measure(&self, text: &str, px: f32) -> f32 {
        text.chars()
            .filter_map(|c| self.font_for(c).map(|f| f.metrics(c, px).advance_width))
            .sum()
    }

    /// Keeps the end of `text` (the newest words) if it's too wide.
    fn fit_tail(&self, text: &str, px: f32, max_w: f32) -> String {
        if self.measure(text, px) <= max_w {
            return text.to_string();
        }
        let ell = "…";
        let budget = max_w - self.measure(ell, px);
        let mut w = 0.0;
        let mut start = text.len();
        for (i, c) in text.char_indices().rev() {
            let cw = self.font_for(c).map(|f| f.metrics(c, px).advance_width).unwrap_or(0.0);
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
    fn draw(&self, pm: &mut Pixmap, s: f32, text: &str, px: f32, x: f32, cy: f32, rgba: [u8; 4]) {
        let Some(primary) = self.list.first() else { return };
        let size = px * s;
        let lm = primary.horizontal_line_metrics(size);
        let (ascent, descent) = lm.map(|m| (m.ascent, m.descent)).unwrap_or((size * 0.8, -size * 0.2));
        let baseline = (cy * s + (ascent + descent) / 2.0).round();
        let mut pen = x * s;
        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
        let data = pm.data_mut();
        for c in text.chars() {
            let Some(font) = self.font_for(c) else { continue };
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

impl CompositorHandler for Pill {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, factor: i32) {
        if factor != self.scale {
            self.scale = factor.max(1);
            self.redraw_now();
        }
    }

    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
        if self.flash_until.is_some() && !self.flashing() {
            self.flash_until = None;
            if self.mode == PillMode::Hidden {
                self.hide();
                return;
            }
        }
        if self.visible() {
            self.draw();
        }
    }

    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Pill {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Pill {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        // The compositor dropped our surface (e.g. output removed): recreate on next show.
        self.layer = None;
        self.configured = false;
        self.frame_pending = false;
        if self.visible() {
            self.show();
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        _: LayerSurfaceConfigure,
        _: u32,
    ) {
        if !self.configured {
            self.configured = true;
            self.draw();
        }
    }
}

impl ShmHandler for Pill {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(Pill);

impl ProvidesRegistryState for Pill {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}

smithay_client_toolkit::delegate_dispatch2!(Pill);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_every_mode_without_panicking() {
        let fonts = Fonts::load();
        for mode in [PillMode::Listening, PillMode::Dictating, PillMode::Processing] {
            for scale in [1.0f32, 2.0] {
                let mut pm = Pixmap::new((SURFACE_W as f32 * scale) as u32, (SURFACE_H as f32 * scale) as u32).unwrap();
                let long = "xin chào các bạn hôm nay trời đẹp quá ".repeat(10) + "今日はいい天気ですね";
                let scene = Scene { flash: false, mode, language: Language::Vi, text: &long, level: 0.7, t: 1.3 };
                render(&mut pm, scale, &scene, &fonts);
                assert!(pm.data().chunks_exact(4).any(|p| p[3] > 0), "something was drawn");
            }
        }
    }

    #[test]
    fn long_text_keeps_the_tail() {
        let fonts = Fonts::load();
        if fonts.list.is_empty() {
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
    /// writes PNGs of each state for eyeballing the design.
    #[test]
    #[ignore]
    fn write_previews() {
        let dir = std::env::var("PILL_PREVIEW_DIR").expect("set PILL_PREVIEW_DIR");
        let fonts = Fonts::load();
        let cases = [
            ("listening", PillMode::Listening, "", 0.6),
            ("dictating", PillMode::Dictating, "xin chào, hôm nay mình thử đọc chính tả bằng giọng nói", 0.8),
            ("dictating_long", PillMode::Dictating, &*("một đoạn văn rất dài ".repeat(8) + "và kết thúc ở đây"), 0.3),
            ("processing", PillMode::Processing, "", 0.0),
        ];
        for (name, mode, text, level) in cases {
            let mut pm = Pixmap::new(SURFACE_W * 2, SURFACE_H * 2).unwrap();
            pm.fill(Color::from_rgba8(70, 90, 120, 255)); // stand-in desktop
            let scene = Scene { flash: false, mode, language: Language::Vi, text, level, t: 0.4 };
            render(&mut pm, 2.0, &scene, &fonts);
            pm.save_png(format!("{dir}/pill_{name}.png")).unwrap();
        }
        for lang in Language::ALL {
            let mut pm = Pixmap::new(SURFACE_W * 2, SURFACE_H * 2).unwrap();
            pm.fill(Color::from_rgba8(70, 90, 120, 255));
            let scene = Scene { flash: true, mode: PillMode::Hidden, language: lang, text: "", level: 0.0, t: 0.0 };
            render(&mut pm, 2.0, &scene, &fonts);
            pm.save_png(format!("{dir}/lang_{}.png", lang.short())).unwrap();
        }
    }
}
