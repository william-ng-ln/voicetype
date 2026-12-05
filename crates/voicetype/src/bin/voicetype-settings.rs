//! VoiceType settings window (egui). Saves the config file and asks the
//! running daemon to reload it.

// No console window for release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use eframe::egui;
use std::sync::{Arc, Mutex};

use voicetype::audio::list_input_devices;
use voicetype::config::{
    BATCH_MODELS, CommitStrategy, Config, DEFAULT_LLM_PROMPT, Language, LlmProvider, OutputBackend,
    REALTIME_MODELS, config_path, is_scribe_v3,
};
use voicetype::hotkeys::Combo;
use voicetype::i18n::{self, Lang, UiLanguage, fill, system_lang, tr};
use voicetype::ipc::Command;
use voicetype::platform;

fn main() -> eframe::Result {
    // The window title needs the UI language before the window exists.
    if let Ok(cfg) = Config::load() {
        i18n::set(cfg.ui_language);
    }
    // Japanese and other glyphs missing from egui's built-in fonts come from
    // the OS's own fonts (eframe's `system_fonts` feature, on by default in
    // `NativeOptions::system_font_fallback`).
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(tr().settings_title)
            .with_app_id("voicetype-settings")
            .with_inner_size([620.0, 760.0]),
        // The bundle's Info.plist sets LSUIElement (the daemon is a menu-bar
        // app), and winit keeps that for bundled apps unless a policy is set.
        // Without this the settings window has no Dock icon and no Cmd-Tab entry.
        #[cfg(target_os = "macos")]
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            builder.with_activation_policy(ActivationPolicy::Regular);
        })),
        ..Default::default()
    };
    eframe::run_native(
        // App name (window class / storage key), not shown.
        "VoiceType Settings",
        options,
        Box::new(|_cc| Ok(Box::new(Settings::new()))),
    )
}

/// Result of a background check, shown next to its button.
type Slot = Arc<Mutex<Option<Result<String, String>>>>;

struct Settings {
    cfg: Config,
    saved: Config,
    load_error: Option<String>,
    status: Option<Result<String, String>>,
    devices: Vec<(String, String)>,
    /// Edit buffers for list fields; parsed into `cfg` on every change.
    keyterms_text: String,
    secondary_text: String,
    show_el_key: bool,
    show_llm_key: bool,
    rt: tokio::runtime::Runtime,
    el_test: Slot,
    llm_test: Slot,
    /// Start at login, as currently set in the OS (not part of the config).
    autostart: bool,
    /// UI language the window title was last set for.
    title_lang: Lang,
}

impl Settings {
    fn new() -> Settings {
        let (cfg, load_error) = match Config::load() {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(format!("{e:#}"))),
        };
        i18n::set(cfg.ui_language);
        Settings {
            keyterms_text: cfg.elevenlabs.keyterms.join("\n"),
            secondary_text: cfg.elevenlabs.secondary_languages.join(", "),
            saved: cfg.clone(),
            cfg,
            load_error,
            status: None,
            devices: list_input_devices(),
            show_el_key: false,
            show_llm_key: false,
            rt: tokio::runtime::Runtime::new().expect("tokio runtime"),
            el_test: Slot::default(),
            llm_test: Slot::default(),
            autostart: platform::autostart_enabled(),
            title_lang: i18n::current(),
        }
    }

    fn hotkey_errors(&self) -> Vec<String> {
        let h = &self.cfg.hotkeys;
        [
            (tr().hk_hold, &h.hold_to_speak),
            (tr().hk_dictation, &h.dictation),
            (tr().hk_change_language, &h.change_language),
        ]
        .iter()
        .filter_map(|(name, s)| Combo::parse(s).err().map(|e| format!("{name}: {e}")))
        .collect()
    }

    fn save(&mut self) {
        if let Err(e) = self.cfg.save() {
            self.status = Some(Err(fill(tr().save_failed, &[&format_args!("{e:#}")])));
            return;
        }
        self.saved = self.cfg.clone();
        let reloaded = self.rt.block_on(platform::send_command(Command::Reload));
        self.status = Some(match reloaded {
            Ok(()) => Ok(tr().saved_applied.into()),
            Err(_) => Ok(tr().saved_not_running.into()),
        });
    }

    fn test_elevenlabs(&self, ctx: &egui::Context) {
        let el = self.cfg.elevenlabs.clone();
        let slot = self.el_test.clone();
        let ctx = ctx.clone();
        *slot.lock().unwrap() = Some(Ok(tr().checking.into()));
        self.rt.spawn(async move {
            // One second of silence: checks the key, the model and connectivity.
            let silence = vec![0i16; 16_000];
            let res =
                voicetype::stt::transcribe(&reqwest::Client::new(), &el, Language::Auto, &silence)
                    .await
                    .map(|_| tr().el_ok.to_string())
                    .map_err(|e| format!("{e:#}"));
            *slot.lock().unwrap() = Some(res);
            ctx.request_repaint();
        });
    }

    fn test_llm(&self, ctx: &egui::Context) {
        let llm = self.cfg.llm.clone();
        let lang = self.cfg.language;
        let slot = self.llm_test.clone();
        let ctx = ctx.clone();
        *slot.lock().unwrap() = Some(Ok(tr().checking.into()));
        let sample = match lang {
            Language::Ja => "きょうはいいてんきですね",
            Language::En => "hello how are you today i am fine thank you",
            _ => "xin chao hom nay troi dep qua",
        };
        self.rt.spawn(async move {
            let res = voicetype::llm::refine(&reqwest::Client::new(), &llm, lang, sample)
                .await
                .map(|out| format!("“{sample}” → “{out}”"))
                .map_err(|e| format!("{e:#}"));
            *slot.lock().unwrap() = Some(res);
            ctx.request_repaint();
        });
    }
}

fn show_result(ui: &mut egui::Ui, r: &Option<Result<String, String>>) {
    match r {
        Some(Ok(s)) => {
            ui.label(egui::RichText::new(s).color(egui::Color32::from_rgb(60, 160, 90)));
        }
        Some(Err(s)) => {
            ui.label(egui::RichText::new(s).color(egui::Color32::from_rgb(210, 70, 70)));
        }
        None => {}
    }
}

fn secret(ui: &mut egui::Ui, value: &mut String, show: &mut bool) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(value)
                .password(!*show)
                .desired_width(380.0),
        );
        ui.checkbox(show, tr().show_secret);
    });
}

/// Known models plus whatever custom value the config file holds.
fn model_combo(ui: &mut egui::Ui, id: &str, value: &mut String, known: &[&str]) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(value.as_str())
        .width(220.0)
        .show_ui(ui, |ui| {
            for m in known {
                let label = if *m == known[0] {
                    fill(tr().model_latest, &[m])
                } else {
                    m.to_string()
                };
                ui.selectable_value(value, m.to_string(), label);
            }
        });
}

fn grid_row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.label(label);
    add(ui);
    ui.end_row();
}

/// Label of a `ui_language` choice: each language in its own name.
fn ui_language_label(l: UiLanguage) -> String {
    match l {
        UiLanguage::Auto => fill(tr().ui_language_auto, &[&system_lang().native_name()]),
        other => other.resolve().native_name().to_string(),
    }
}

impl Settings {
    fn set_autostart(&mut self, enabled: bool) {
        match platform::set_autostart(enabled) {
            Ok(()) => self.status = None,
            Err(e) => {
                self.status = Some(Err(fill(tr().autostart_error, &[&format_args!("{e:#}")])))
            }
        }
        // Show what the OS actually has now (e.g. macOS may need approval).
        self.autostart = platform::autostart_enabled();
    }
}

impl eframe::App for Settings {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Re-label everything as soon as the UI language selector changes
        // (it only reaches the daemon after Save).
        i18n::set(self.cfg.ui_language);
        if i18n::current() != self.title_lang {
            self.title_lang = i18n::current();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(tr().settings_title.into()));
        }
        egui::Panel::bottom("actions").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let errors = self.hotkey_errors();
                let dirty = self.cfg != self.saved;
                if ui
                    .add_enabled(errors.is_empty() && dirty, egui::Button::new(tr().save))
                    .clicked()
                {
                    self.save();
                }
                if ui
                    .add_enabled(dirty, egui::Button::new(tr().revert))
                    .clicked()
                {
                    self.cfg = self.saved.clone();
                    self.keyterms_text = self.cfg.elevenlabs.keyterms.join("\n");
                    self.secondary_text = self.cfg.elevenlabs.secondary_languages.join(", ");
                }
                if ui.button(tr().close).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if let Some(e) = errors.first() {
                    ui.colored_label(egui::Color32::from_rgb(210, 70, 70), e);
                } else {
                    show_result(ui, &self.status);
                }
            });
            ui.add_space(6.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                if let Some(e) = &self.load_error {
                    ui.colored_label(
                        egui::Color32::from_rgb(210, 70, 70),
                        fill(tr().settings_read_error, &[e]),
                    );
                }
                ui.weak(fill(tr().config_file, &[&config_path().display()]));
                ui.add_space(4.0);

                ui.heading(tr().general_heading);
                ui.horizontal(|ui| {
                    ui.label(tr().ui_language);
                    egui::ComboBox::from_id_salt("ui_language")
                        .selected_text(ui_language_label(self.cfg.ui_language))
                        .show_ui(ui, |ui| {
                            for l in UiLanguage::ALL {
                                ui.selectable_value(
                                    &mut self.cfg.ui_language,
                                    l,
                                    ui_language_label(l),
                                );
                            }
                        });
                });
                ui.weak(tr().ui_language_note);
                let mut autostart = self.autostart;
                if ui.checkbox(&mut autostart, tr().autostart).changed() {
                    self.set_autostart(autostart);
                }

                ui.separator();

                ui.heading(tr().el_heading);
                egui::Grid::new("el")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        grid_row(ui, tr().api_key, |ui| {
                            secret(ui, &mut self.cfg.elevenlabs.api_key, &mut self.show_el_key)
                        });
                        grid_row(ui, tr().api_base_url, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.cfg.elevenlabs.base_url)
                                    .desired_width(380.0),
                            );
                        });
                        grid_row(ui, tr().model_hold, |ui| {
                            model_combo(
                                ui,
                                "batch_model",
                                &mut self.cfg.elevenlabs.batch_model,
                                &BATCH_MODELS,
                            );
                        });
                        grid_row(ui, tr().model_realtime, |ui| {
                            model_combo(
                                ui,
                                "rt_model",
                                &mut self.cfg.elevenlabs.realtime_model,
                                &REALTIME_MODELS,
                            );
                        });
                    });
                let v3_live = is_scribe_v3(&self.cfg.elevenlabs.realtime_model);

                ui.add_space(4.0);
                ui.label(tr().commit_heading);
                ui.add_enabled_ui(v3_live, |ui| {
                    ui.radio_value(
                        &mut self.cfg.elevenlabs.commit_strategy,
                        CommitStrategy::TurnPrediction,
                        CommitStrategy::TurnPrediction.label(),
                    );
                });
                ui.radio_value(
                    &mut self.cfg.elevenlabs.commit_strategy,
                    CommitStrategy::Vad,
                    CommitStrategy::Vad.label(),
                );
                if !v3_live && self.cfg.elevenlabs.commit_strategy == CommitStrategy::TurnPrediction
                {
                    ui.weak(tr().no_turn_prediction);
                }
                ui.horizontal(|ui| {
                    ui.label(tr().commit_after_silence);
                    ui.add(
                        egui::Slider::new(&mut self.cfg.elevenlabs.vad_silence_secs, 0.2..=3.0)
                            .suffix(" s"),
                    );
                });

                ui.add_space(4.0);
                ui.add_enabled_ui(v3_live, |ui| {
                    ui.checkbox(&mut self.cfg.elevenlabs.multilingual, tr().multilingual);
                });
                ui.weak(tr().multilingual_note);
                ui.horizontal(|ui| {
                    ui.label(tr().secondary_languages);
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.secondary_text)
                            .hint_text(tr().secondary_hint)
                            .desired_width(200.0),
                    );
                    if r.changed() {
                        self.cfg.elevenlabs.secondary_languages = self
                            .secondary_text
                            .split([',', ' '])
                            .map(|c| c.trim().to_ascii_lowercase())
                            .filter(|c| !c.is_empty())
                            .collect();
                    }
                });
                ui.weak(tr().secondary_note);

                ui.add_space(4.0);
                ui.label(tr().keyterms);
                let r = ui.add(
                    egui::TextEdit::multiline(&mut self.keyterms_text)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .hint_text("ElevenLabs\nKubernetes\nNguyễn Văn A"),
                );
                if r.changed() {
                    self.cfg.elevenlabs.keyterms = self
                        .keyterms_text
                        .lines()
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty())
                        .collect();
                }
                ui.weak(tr().keyterms_cost);
                ui.horizontal(|ui| {
                    if ui.button(tr().test_elevenlabs).clicked() {
                        self.test_elevenlabs(&ctx);
                    }
                    show_result(ui, &self.el_test.lock().unwrap());
                });

                ui.separator();
                ui.heading(tr().speech_language_heading);
                ui.weak(tr().speech_language_note);
                ui.horizontal(|ui| {
                    for l in Language::ALL {
                        ui.radio_value(&mut self.cfg.language, l, l.label());
                    }
                });

                ui.separator();
                ui.heading(tr().llm_heading);
                ui.checkbox(&mut self.cfg.llm.enabled, tr().llm_enable);
                ui.add_enabled_ui(self.cfg.llm.enabled, |ui| {
                    egui::Grid::new("llm")
                        .num_columns(2)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            grid_row(ui, tr().llm_api_type, |ui| {
                                ui.horizontal(|ui| {
                                    for p in [LlmProvider::OpenAi, LlmProvider::Anthropic] {
                                        ui.radio_value(&mut self.cfg.llm.provider, p, p.label());
                                    }
                                });
                            });
                            let provider = self.cfg.llm.provider;
                            grid_row(ui, tr().llm_gateway_url, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.cfg.llm.base_url)
                                        .hint_text(provider.default_base_url())
                                        .desired_width(380.0),
                                );
                            });
                            grid_row(ui, tr().api_key, |ui| {
                                secret(ui, &mut self.cfg.llm.api_key, &mut self.show_llm_key)
                            });
                            grid_row(ui, tr().model, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.cfg.llm.model)
                                        .hint_text(provider.default_model())
                                        .desired_width(380.0),
                                );
                            });
                            grid_row(ui, tr().timeout, |ui| {
                                ui.add(
                                    egui::Slider::new(&mut self.cfg.llm.timeout_secs, 2..=60)
                                        .suffix(" s"),
                                );
                            });
                        });
                    ui.weak(match self.cfg.llm.provider {
                        LlmProvider::OpenAi => tr().llm_openai_note,
                        LlmProvider::Anthropic => tr().llm_anthropic_note,
                    });
                    ui.label(tr().system_prompt);
                    ui.add(
                        egui::TextEdit::multiline(&mut self.cfg.llm.prompt)
                            .desired_rows(5)
                            .desired_width(f32::INFINITY),
                    );
                    ui.horizontal(|ui| {
                        if ui.button(tr().reset_prompt).clicked() {
                            self.cfg.llm.prompt = DEFAULT_LLM_PROMPT.into();
                        }
                        if ui.button(tr().test_llm).clicked() {
                            self.test_llm(&ctx);
                        }
                    });
                    show_result(ui, &self.llm_test.lock().unwrap());
                });

                ui.separator();
                ui.heading(tr().shortcuts_heading);
                egui::Grid::new("keys")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        grid_row(ui, tr().hk_hold, |ui| {
                            ui.text_edit_singleline(&mut self.cfg.hotkeys.hold_to_speak);
                        });
                        grid_row(ui, tr().hk_dictation, |ui| {
                            ui.text_edit_singleline(&mut self.cfg.hotkeys.dictation);
                        });
                        grid_row(ui, tr().hk_change_language, |ui| {
                            ui.text_edit_singleline(&mut self.cfg.hotkeys.change_language);
                        });
                    });
                ui.weak(tr().shortcuts_format);

                ui.separator();
                ui.heading(tr().display_heading);
                ui.checkbox(&mut self.cfg.overlay.enabled, tr().overlay_enable);

                ui.separator();
                ui.heading(tr().mic_heading);
                let current = if self.cfg.audio.device.is_empty() {
                    tr().mic_default.to_string()
                } else {
                    self.devices
                        .iter()
                        .find(|(id, _)| *id == self.cfg.audio.device)
                        .map(|(_, d)| d.clone())
                        .unwrap_or_else(|| self.cfg.audio.device.clone())
                };
                egui::ComboBox::from_id_salt("mic")
                    .selected_text(current)
                    .width(400.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.cfg.audio.device,
                            String::new(),
                            tr().mic_default,
                        );
                        for (id, desc) in &self.devices {
                            ui.selectable_value(&mut self.cfg.audio.device, id.clone(), desc);
                        }
                    });

                // fcitx5 addon / Wayland input method: Linux only.
                if platform::HAS_OUTPUT_BACKENDS {
                    ui.separator();
                    ui.heading(tr().output_heading);
                    for b in OutputBackend::ALL {
                        ui.radio_value(&mut self.cfg.output.backend, b, b.label());
                    }
                    ui.weak(tr().output_note);
                }
            });
        });
    }
}
