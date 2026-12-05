//! VoiceType settings window (egui). Saves the config file and asks the
//! running daemon to reload it.

use eframe::egui;
use std::sync::{Arc, Mutex};

use voicetype::audio::list_input_devices;
use voicetype::config::{
    BATCH_MODELS, CommitStrategy, Config, DEFAULT_LLM_PROMPT, Language, LlmProvider, OutputBackend,
    REALTIME_MODELS, config_path, is_scribe_v3,
};
use voicetype::hotkeys::Combo;
use voicetype::ipc::Command;
use voicetype::platform;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("VoiceType – Cài đặt")
            .with_app_id("voicetype-settings")
            .with_inner_size([620.0, 760.0]),
        ..Default::default()
    };
    eframe::run_native(
        "VoiceType – Cài đặt",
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
}

impl Settings {
    fn new() -> Settings {
        let (cfg, load_error) = match Config::load() {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(format!("{e:#}"))),
        };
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
        }
    }

    fn hotkey_errors(&self) -> Vec<String> {
        let h = &self.cfg.hotkeys;
        [
            ("Giữ để nói", &h.hold_to_speak),
            ("Đọc chính tả", &h.dictation),
            ("Đổi ngôn ngữ", &h.change_language),
        ]
        .iter()
        .filter_map(|(name, s)| Combo::parse(s).err().map(|e| format!("{name}: {e}")))
        .collect()
    }

    fn save(&mut self) {
        if let Err(e) = self.cfg.save() {
            self.status = Some(Err(format!("Lưu thất bại: {e:#}")));
            return;
        }
        self.saved = self.cfg.clone();
        let reloaded = self.rt.block_on(platform::send_command(Command::Reload));
        self.status = Some(match reloaded {
            Ok(()) => Ok("Đã lưu và áp dụng.".into()),
            Err(_) => Ok("Đã lưu. (Daemon chưa chạy: cấu hình sẽ áp dụng khi khởi động.)".into()),
        });
    }

    fn test_elevenlabs(&self, ctx: &egui::Context) {
        let el = self.cfg.elevenlabs.clone();
        let slot = self.el_test.clone();
        let ctx = ctx.clone();
        *slot.lock().unwrap() = Some(Ok("Đang kiểm tra…".into()));
        self.rt.spawn(async move {
            // One second of silence: checks the key, the model and connectivity.
            let silence = vec![0i16; 16_000];
            let res =
                voicetype::stt::transcribe(&reqwest::Client::new(), &el, Language::Auto, &silence)
                    .await
                    .map(|_| "OK – ElevenLabs hoạt động.".to_string())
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
        *slot.lock().unwrap() = Some(Ok("Đang kiểm tra…".into()));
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
        ui.checkbox(show, "Hiện");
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
                    format!("{m} (mới nhất)")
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

impl eframe::App for Settings {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::Panel::bottom("actions").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let errors = self.hotkey_errors();
                let dirty = self.cfg != self.saved;
                if ui
                    .add_enabled(errors.is_empty() && dirty, egui::Button::new("💾 Lưu"))
                    .clicked()
                {
                    self.save();
                }
                if ui
                    .add_enabled(dirty, egui::Button::new("Hoàn tác"))
                    .clicked()
                {
                    self.cfg = self.saved.clone();
                    self.keyterms_text = self.cfg.elevenlabs.keyterms.join("\n");
                    self.secondary_text = self.cfg.elevenlabs.secondary_languages.join(", ");
                }
                if ui.button("Đóng").clicked() {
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
                    ui.colored_label(egui::Color32::from_rgb(210, 70, 70), format!("Lỗi đọc cấu hình: {e}"));
                }
                ui.weak(format!("Tệp cấu hình: {}", config_path().display()));
                ui.add_space(4.0);

                ui.heading("ElevenLabs (nhận dạng giọng nói)");
                egui::Grid::new("el").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                    grid_row(ui, "API key", |ui| secret(ui, &mut self.cfg.elevenlabs.api_key, &mut self.show_el_key));
                    grid_row(ui, "API base URL", |ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.cfg.elevenlabs.base_url).desired_width(380.0));
                    });
                    grid_row(ui, "Model (giữ để nói)", |ui| {
                        model_combo(ui, "batch_model", &mut self.cfg.elevenlabs.batch_model, &BATCH_MODELS);
                    });
                    grid_row(ui, "Model (realtime)", |ui| {
                        model_combo(ui, "rt_model", &mut self.cfg.elevenlabs.realtime_model, &REALTIME_MODELS);
                    });
                });
                let v3_live = is_scribe_v3(&self.cfg.elevenlabs.realtime_model);

                ui.add_space(4.0);
                ui.label("Ngắt câu khi đọc chính tả:");
                ui.add_enabled_ui(v3_live, |ui| {
                    ui.radio_value(
                        &mut self.cfg.elevenlabs.commit_strategy,
                        CommitStrategy::TurnPrediction,
                        CommitStrategy::TurnPrediction.label(),
                    );
                });
                ui.radio_value(&mut self.cfg.elevenlabs.commit_strategy, CommitStrategy::Vad, CommitStrategy::Vad.label());
                if !v3_live && self.cfg.elevenlabs.commit_strategy == CommitStrategy::TurnPrediction {
                    ui.weak("Model realtime này không hỗ trợ turn prediction: sẽ dùng VAD.");
                }
                ui.horizontal(|ui| {
                    ui.label("Chốt câu sau khi im lặng");
                    ui.add(egui::Slider::new(&mut self.cfg.elevenlabs.vad_silence_secs, 0.2..=3.0).suffix(" s"));
                });

                ui.add_space(4.0);
                ui.add_enabled_ui(v3_live, |ui| {
                    ui.checkbox(
                        &mut self.cfg.elevenlabs.multilingual,
                        "Chế độ Auto: theo kịp khi đổi ngôn ngữ giữa câu (multilingual, chỉ v3 Live)",
                    );
                });
                ui.weak("Tài liệu ElevenLabs: chế độ này dễ nhận nhầm câu rất ngắn hoặc tiếng nói nền.");
                ui.horizontal(|ui| {
                    ui.label("Ngôn ngữ phụ");
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.secondary_text)
                            .hint_text("vd: en, ja")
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
                ui.weak("Dùng khi đã chọn một ngôn ngữ cụ thể mà hay nói xen ngôn ngữ khác (giữ để nói: chỉ scribe_v3).");

                ui.add_space(4.0);
                ui.label("Từ khoá ưu tiên (mỗi dòng một từ/cụm: tên riêng, thuật ngữ):");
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
                ui.weak("⚠ ElevenLabs tính thêm phí khi dùng từ khoá. Giới hạn realtime: 100 từ, tổng 1000 ký tự.");
                ui.horizontal(|ui| {
                    if ui.button("Kiểm tra ElevenLabs").clicked() {
                        self.test_elevenlabs(&ctx);
                    }
                    show_result(ui, &self.el_test.lock().unwrap());
                });

                ui.separator();
                ui.heading("Ngôn ngữ");
                ui.horizontal(|ui| {
                    for l in Language::ALL {
                        ui.radio_value(&mut self.cfg.language, l, l.label());
                    }
                });

                ui.separator();
                ui.heading("LLM sửa lỗi (tuỳ chọn)");
                ui.checkbox(&mut self.cfg.llm.enabled, "Dùng LLM để sửa chính tả, dấu câu, từ nghe nhầm");
                ui.add_enabled_ui(self.cfg.llm.enabled, |ui| {
                    egui::Grid::new("llm").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                        grid_row(ui, "Loại API", |ui| {
                            ui.horizontal(|ui| {
                                for p in [LlmProvider::OpenAi, LlmProvider::Anthropic] {
                                    ui.radio_value(&mut self.cfg.llm.provider, p, p.label());
                                }
                            });
                        });
                        let provider = self.cfg.llm.provider;
                        grid_row(ui, "API gateway URL", |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.cfg.llm.base_url)
                                    .hint_text(provider.default_base_url())
                                    .desired_width(380.0),
                            );
                        });
                        grid_row(ui, "API key", |ui| secret(ui, &mut self.cfg.llm.api_key, &mut self.show_llm_key));
                        grid_row(ui, "Model", |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.cfg.llm.model)
                                    .hint_text(provider.default_model())
                                    .desired_width(380.0),
                            );
                        });
                        grid_row(ui, "Timeout", |ui| {
                            ui.add(egui::Slider::new(&mut self.cfg.llm.timeout_secs, 2..=60).suffix(" s"));
                        });
                    });
                    ui.weak(match self.cfg.llm.provider {
                        LlmProvider::OpenAi => "OpenAI-compatible: URL gốc gồm /v1, app gọi <URL>/chat/completions.",
                        LlmProvider::Anthropic => "Anthropic: app gọi <URL>/v1/messages.",
                    });
                    ui.label("Prompt hệ thống:");
                    ui.add(
                        egui::TextEdit::multiline(&mut self.cfg.llm.prompt)
                            .desired_rows(5)
                            .desired_width(f32::INFINITY),
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Khôi phục prompt mặc định").clicked() {
                            self.cfg.llm.prompt = DEFAULT_LLM_PROMPT.into();
                        }
                        if ui.button("Kiểm tra LLM").clicked() {
                            self.test_llm(&ctx);
                        }
                    });
                    show_result(ui, &self.llm_test.lock().unwrap());
                });

                ui.separator();
                ui.heading("Phím tắt");
                egui::Grid::new("keys").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                    grid_row(ui, "Giữ để nói", |ui| {
                        ui.text_edit_singleline(&mut self.cfg.hotkeys.hold_to_speak);
                    });
                    grid_row(ui, "Đọc chính tả (bật/tắt)", |ui| {
                        ui.text_edit_singleline(&mut self.cfg.hotkeys.dictation);
                    });
                    grid_row(ui, "Đổi ngôn ngữ", |ui| {
                        ui.text_edit_singleline(&mut self.cfg.hotkeys.change_language);
                    });
                });
                ui.weak("Dạng: Ctrl / Alt / Shift / Meta + phím, ví dụ Alt+Meta, Meta+Shift+T, Ctrl+F9.");

                ui.separator();
                ui.heading("Hiển thị");
                ui.checkbox(
                    &mut self.cfg.overlay.enabled,
                    "Hiện pill trạng thái ở giữa, phía trên thanh taskbar khi đang nghe / đọc chính tả",
                );

                ui.separator();
                ui.heading("Micro");
                let current = if self.cfg.audio.device.is_empty() {
                    "Mặc định của hệ thống".to_string()
                } else {
                    self.devices
                        .iter()
                        .find(|(id, _)| *id == self.cfg.audio.device)
                        .map(|(_, d)| d.clone())
                        .unwrap_or_else(|| self.cfg.audio.device.clone())
                };
                egui::ComboBox::from_id_salt("mic").selected_text(current).width(400.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.cfg.audio.device, String::new(), "Mặc định của hệ thống");
                    for (id, desc) in &self.devices {
                        ui.selectable_value(&mut self.cfg.audio.device, id.clone(), desc);
                    }
                });

                // fcitx5 addon / Wayland input method: Linux only.
                if platform::HAS_OUTPUT_BACKENDS {
                    ui.separator();
                    ui.heading("Cách chèn chữ");
                    for b in OutputBackend::ALL {
                        ui.radio_value(&mut self.cfg.output.backend, b, b.label());
                    }
                    ui.weak(
                        "fcitx5 addon: cài addon VoiceType cho fcitx5 (khuyên dùng).\n\
                         VoiceType IM: chọn “VoiceType” trong System Settings → Keyboard → Virtual Keyboard \
                         (thay cho fcitx5).",
                    );
                }
            });
        });
    }
}
