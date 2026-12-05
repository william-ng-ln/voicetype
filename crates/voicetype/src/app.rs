//! The daemon's state machine: turns hotkey/tray/D-Bus events into
//! recording, transcription and text output.

use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, watch, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use zbus::Connection;

use crate::audio::{Level, Recorder, SAMPLE_RATE};
use crate::config::{Config, Hotkeys, Language};
use crate::desktop::{notify, Tray, TrayState};
use crate::output::{needs_space, Output};
use crate::overlay::{Overlay, PillMode};
use crate::stt::{self, RtEvent};
use crate::llm;

/// Recordings shorter than this are treated as accidental key presses.
const MIN_HOLD_SAMPLES: usize = SAMPLE_RATE as usize * 3 / 10;

#[derive(Debug, Clone)]
pub enum AppEvent {
    HoldStart,
    HoldStop,
    HoldCancel,
    ToggleDictation,
    CycleLanguage,
    SetLanguage(Language),
    ToggleLlm,
    OpenSettings,
    Reload,
    Quit,
    /// A hold-to-speak transcription job finished.
    JobDone,
    /// The realtime dictation session has fully ended.
    DictationEnded,
    /// A non-fatal problem to show in the tray (hotkeys unavailable, ...).
    Warning(Option<String>),
}

enum Mode {
    Idle,
    Holding { collector: JoinHandle<Vec<i16>> },
    Dictating { started: Instant },
    /// Recording stopped; waiting for the last realtime transcript.
    StoppingDictation,
}

/// What background jobs need; cheap to clone.
#[derive(Clone)]
struct Ctx {
    http: reqwest::Client,
    output: Arc<Output>,
    conn: Connection,
    tx: mpsc::UnboundedSender<AppEvent>,
    /// The status pill, when enabled and supported by the compositor.
    overlay: Option<Overlay>,
}

impl Ctx {
    async fn error(&self, summary: &str, body: &str) {
        tracing::warn!("{summary}: {body}");
        notify(&self.conn, summary, body, 0, 6000).await;
    }
}

pub struct App {
    cfg: Config,
    hotkeys_tx: watch::Sender<Hotkeys>,
    ctx: Ctx,
    recorder: Recorder,
    tray: Option<ksni::Handle<Tray>>,
    mode: Mode,
    /// Serializes hold-to-speak jobs so their text lands in order.
    job_lock: Arc<AsyncMutex<()>>,
    jobs_in_flight: usize,
    lang_notification: u32,
    settings_child: Option<std::process::Child>,
    warning: Option<String>,
}

impl App {
    pub fn new(
        cfg: Config,
        hotkeys_tx: watch::Sender<Hotkeys>,
        conn: Connection,
        tray: Option<ksni::Handle<Tray>>,
        tx: mpsc::UnboundedSender<AppEvent>,
        level: Level,
        overlay: Option<Overlay>,
    ) -> App {
        let output = Arc::new(Output::new(conn.clone(), cfg.output.backend));
        let http = reqwest::Client::builder()
            .user_agent(concat!("voicetype/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client");
        App {
            cfg,
            hotkeys_tx,
            ctx: Ctx { http, output, conn, tx, overlay },
            recorder: Recorder::new(level),
            tray,
            mode: Mode::Idle,
            job_lock: Arc::default(),
            jobs_in_flight: 0,
            lang_notification: 0,
            settings_child: None,
            warning: None,
        }
    }

    pub async fn run(mut self, mut rx: mpsc::UnboundedReceiver<AppEvent>) {
        self.refresh_output_status();
        self.update_tray().await;
        while let Some(ev) = rx.recv().await {
            tracing::debug!("event {ev:?}");
            match ev {
                AppEvent::HoldStart => self.hold_start().await,
                AppEvent::HoldStop => self.hold_stop().await,
                AppEvent::HoldCancel => self.hold_cancel().await,
                AppEvent::ToggleDictation => self.toggle_dictation().await,
                AppEvent::CycleLanguage => self.set_language(self.cfg.language.next()).await,
                AppEvent::SetLanguage(l) => self.set_language(l).await,
                AppEvent::ToggleLlm => self.toggle_llm().await,
                AppEvent::OpenSettings => self.open_settings().await,
                AppEvent::Reload => self.reload().await,
                AppEvent::JobDone => self.jobs_in_flight = self.jobs_in_flight.saturating_sub(1),
                AppEvent::DictationEnded => {
                    self.recorder.stop();
                    if matches!(self.mode, Mode::Dictating { .. } | Mode::StoppingDictation) {
                        self.mode = Mode::Idle;
                    }
                }
                AppEvent::Warning(w) => self.warning = w,
                AppEvent::Quit => {
                    self.recorder.stop();
                    self.ctx.output.clear_preedit().await;
                    break;
                }
            }
            self.update_tray().await;
        }
    }

    fn tray_state(&self) -> TrayState {
        match self.mode {
            Mode::Holding { .. } => TrayState::Recording,
            Mode::Dictating { .. } => TrayState::Dictating,
            Mode::StoppingDictation => TrayState::Processing,
            Mode::Idle if self.jobs_in_flight > 0 => TrayState::Processing,
            Mode::Idle => TrayState::Idle,
        }
    }

    async fn update_tray(&self) {
        if let Some(overlay) = &self.ctx.overlay {
            let mode = match self.tray_state() {
                _ if !self.cfg.overlay.enabled => PillMode::Hidden,
                TrayState::Idle => PillMode::Hidden,
                TrayState::Recording => PillMode::Listening,
                TrayState::Dictating => PillMode::Dictating,
                TrayState::Processing => PillMode::Processing,
            };
            overlay.set_mode(mode, self.cfg.language);
        }
        let Some(tray) = &self.tray else { return };
        let (state, language, llm_enabled, warning) =
            (self.tray_state(), self.cfg.language, self.cfg.llm.enabled, self.warning.clone());
        tray.update(move |t| {
            t.state = state;
            t.language = language;
            t.llm_enabled = llm_enabled;
            t.warning = warning;
        })
        .await;
    }

    /// Probes the output backends in the background and shows the result in the tray.
    fn refresh_output_status(&self) {
        let (Some(tray), output) = (self.tray.clone(), self.ctx.output.clone()) else { return };
        tokio::spawn(async move {
            let status = output.status().await;
            tray.update(move |t| t.output_status = status).await;
        });
    }

    fn missing_key(&self) -> bool {
        self.cfg.elevenlabs.api_key.trim().is_empty()
    }

    async fn hold_start(&mut self) {
        if !matches!(self.mode, Mode::Idle) {
            return;
        }
        if self.missing_key() {
            self.ctx.error("Thiếu API key", "Chưa nhập ElevenLabs API key. Mở Cài đặt từ khay hệ thống.").await;
            return;
        }
        let (sink, mut chunks) = mpsc::unbounded_channel::<Vec<i16>>();
        if let Err(e) = self.recorder.start(&self.cfg.audio.device, sink).await {
            self.ctx.error("Không mở được micro", &format!("{e:#}")).await;
            return;
        }
        let collector = tokio::spawn(async move {
            let mut pcm = Vec::new();
            while let Some(c) = chunks.recv().await {
                pcm.extend_from_slice(&c);
            }
            pcm
        });
        self.mode = Mode::Holding { collector };
        let output = self.ctx.output.clone();
        tokio::spawn(async move { output.set_preedit("🎤").await });
    }

    async fn hold_cancel(&mut self) {
        if let Mode::Holding { collector } = std::mem::replace(&mut self.mode, Mode::Idle) {
            self.recorder.stop();
            collector.abort();
            self.ctx.output.clear_preedit().await;
        }
    }

    async fn hold_stop(&mut self) {
        let Mode::Holding { collector } = std::mem::replace(&mut self.mode, Mode::Idle) else {
            return;
        };
        self.recorder.stop();
        let pcm = collector.await.unwrap_or_default();
        if pcm.len() < MIN_HOLD_SAMPLES {
            tracing::info!("hold too short ({} samples), ignored", pcm.len());
            self.ctx.output.clear_preedit().await;
            return;
        }
        self.jobs_in_flight += 1;
        let (ctx, cfg, lock) = (self.ctx.clone(), self.cfg.clone(), self.job_lock.clone());
        tokio::spawn(async move {
            let _guard = lock.lock().await;
            ctx.output.set_preedit("⏳").await;
            if let Err(e) = transcribe_and_commit(&ctx, &cfg, &pcm).await {
                ctx.output.clear_preedit().await;
                ctx.error("Lỗi nhận dạng giọng nói", &format!("{e:#}")).await;
            }
            let _ = ctx.tx.send(AppEvent::JobDone);
        });
    }

    async fn toggle_dictation(&mut self) {
        match self.mode {
            Mode::Idle => self.start_dictation().await,
            Mode::Dictating { started } => {
                tracing::info!("dictation stopped after {:.1}s", started.elapsed().as_secs_f32());
                self.recorder.stop();
                self.mode = Mode::StoppingDictation;
            }
            Mode::Holding { .. } | Mode::StoppingDictation => {}
        }
    }

    async fn start_dictation(&mut self) {
        if self.missing_key() {
            self.ctx.error("Thiếu API key", "Chưa nhập ElevenLabs API key. Mở Cài đặt từ khay hệ thống.").await;
            return;
        }
        let (audio_tx, audio_rx) = mpsc::unbounded_channel();
        if let Err(e) = self.recorder.start(&self.cfg.audio.device, audio_tx).await {
            self.ctx.error("Không mở được micro", &format!("{e:#}")).await;
            return;
        }
        self.mode = Mode::Dictating { started: Instant::now() };

        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let el = self.cfg.elevenlabs.clone();
        let lang = self.cfg.language;
        tokio::spawn(async move {
            if let Err(e) = stt::realtime(&el, lang, audio_rx, ev_tx.clone()).await {
                let _ = ev_tx.send(RtEvent::Error(format!("{e:#}")));
            }
        });
        let (ctx, cfg, lock) = (self.ctx.clone(), self.cfg.clone(), self.job_lock.clone());
        tokio::spawn(async move {
            // Let any hold-to-speak job still running commit its text first.
            let _guard = lock.lock().await;
            consume_realtime(&ctx, &cfg, ev_rx).await;
            let _ = ctx.tx.send(AppEvent::DictationEnded);
        });
    }

    async fn set_language(&mut self, lang: Language) {
        self.cfg.language = lang;
        self.persist();
        // Prefer the pill: notifications are easy to miss.
        if let (Some(overlay), true) = (&self.ctx.overlay, self.cfg.overlay.enabled) {
            overlay.flash_language(lang);
            return;
        }
        let body = if matches!(self.mode, Mode::Dictating { .. }) {
            "Áp dụng từ lần đọc chính tả tiếp theo"
        } else {
            ""
        };
        self.lang_notification = notify(
            &self.ctx.conn,
            &format!("Ngôn ngữ: {}", lang.label()),
            body,
            self.lang_notification,
            1500,
        )
        .await;
    }

    async fn toggle_llm(&mut self) {
        self.cfg.llm.enabled = !self.cfg.llm.enabled;
        self.persist();
    }

    fn persist(&self) {
        // Merge into the file's current contents so we never clobber edits
        // made in the settings window that weren't reloaded yet.
        let mut on_disk = Config::load().unwrap_or_else(|_| self.cfg.clone());
        on_disk.language = self.cfg.language;
        on_disk.llm.enabled = self.cfg.llm.enabled;
        if let Err(e) = on_disk.save() {
            tracing::warn!("saving config: {e:#}");
        }
    }

    async fn reload(&mut self) {
        match Config::load() {
            Ok(cfg) => {
                self.ctx.output.set_backend(cfg.output.backend);
                self.hotkeys_tx.send_if_modified(|h| {
                    let changed = *h != cfg.hotkeys;
                    *h = cfg.hotkeys.clone();
                    changed
                });
                self.cfg = cfg;
                tracing::info!("config reloaded");
                self.refresh_output_status();
            }
            Err(e) => self.ctx.error("Lỗi đọc cấu hình", &format!("{e:#}")).await,
        }
    }

    async fn open_settings(&mut self) {
        if let Some(child) = &mut self.settings_child {
            if matches!(child.try_wait(), Ok(None)) {
                return; // already open
            }
        }
        let exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("voicetype-settings")))
            .filter(|p| p.exists())
            .unwrap_or_else(|| "voicetype-settings".into());
        match std::process::Command::new(&exe).spawn() {
            Ok(child) => self.settings_child = Some(child),
            Err(e) => self.ctx.error("Không mở được Cài đặt", &format!("{}: {e}", exe.display())).await,
        }
        self.refresh_output_status();
    }
}

async fn transcribe_and_commit(ctx: &Ctx, cfg: &Config, pcm: &[i16]) -> anyhow::Result<()> {
    let t0 = Instant::now();
    let raw = stt::transcribe(&ctx.http, &cfg.elevenlabs, cfg.language, pcm).await?;
    tracing::info!("transcribed {:.1}s audio in {:?}", pcm.len() as f32 / SAMPLE_RATE as f32, t0.elapsed());
    if raw.is_empty() {
        ctx.output.clear_preedit().await;
        return Ok(());
    }
    let text = maybe_refine(ctx, cfg, &raw).await;
    ctx.output.commit(&text).await
}

async fn maybe_refine(ctx: &Ctx, cfg: &Config, raw: &str) -> String {
    if !cfg.llm.enabled {
        return raw.to_string();
    }
    let t0 = Instant::now();
    match llm::refine(&ctx.http, &cfg.llm, cfg.language, raw).await {
        Ok(fixed) => {
            tracing::info!("LLM refined in {:?}", t0.elapsed());
            fixed
        }
        Err(e) => {
            ctx.error("LLM lỗi, dùng bản gốc", &format!("{e:#}")).await;
            raw.to_string()
        }
    }
}

async fn consume_realtime(ctx: &Ctx, cfg: &Config, mut events: mpsc::UnboundedReceiver<RtEvent>) {
    let mut last_char: Option<char> = None;
    while let Some(ev) = events.recv().await {
        match ev {
            RtEvent::Partial(t) => {
                if !t.trim().is_empty() {
                    if let Some(o) = &ctx.overlay {
                        o.set_text(t.trim());
                    }
                    ctx.output.set_preedit(t.trim()).await;
                }
            }
            RtEvent::Committed(t) => {
                let raw = t.trim();
                if let Some(o) = &ctx.overlay {
                    o.set_text("");
                }
                if raw.is_empty() {
                    continue;
                }
                let mut text = maybe_refine(ctx, cfg, raw).await;
                if needs_space(last_char, &text) {
                    text.insert(0, ' ');
                }
                match ctx.output.commit(&text).await {
                    Ok(()) => last_char = text.chars().last(),
                    Err(e) => ctx.error("Không chèn được chữ", &format!("{e:#}\n\n{text}")).await,
                }
            }
            RtEvent::Error(e) => ctx.error("Lỗi đọc chính tả", &e).await,
        }
    }
    ctx.output.clear_preedit().await;
}
