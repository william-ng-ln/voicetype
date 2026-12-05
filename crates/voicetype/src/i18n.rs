//! Translations of the user interface (settings window, tray / menu bar,
//! notifications, pill, user-facing errors, CLI messages) into English,
//! Japanese and Vietnamese. Log messages (`tracing`) stay in English.
//!
//! Design: every message is one entry of the [`messages!`] table below, with
//! its three translations side by side. The macro turns the table into a
//! [`Strings`] struct and one `static` per language, so a missing
//! translation is a compile error, and lookups are plain field reads (no
//! hashing, no runtime parsing, no extra dependency besides `sys-locale` for
//! detecting the OS language). Messages with arguments use `{}` placeholders,
//! filled in order by [`fill`].
//!
//! The current language is process-global ([`set`] / [`tr`]): the daemon
//! sets it from the config at start and on reload, the settings window
//! whenever the selector changes. This is the *UI* language; the language
//! the user *speaks* is [`crate::config::Language`].

use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

/// The `ui_language` setting.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum UiLanguage {
    /// Follow the operating system's language (English if unsupported).
    #[default]
    Auto,
    En,
    Ja,
    Vi,
}

impl UiLanguage {
    pub const ALL: [UiLanguage; 4] = [
        UiLanguage::Auto,
        UiLanguage::En,
        UiLanguage::Ja,
        UiLanguage::Vi,
    ];

    /// The language actually used.
    pub fn resolve(self) -> Lang {
        match self {
            UiLanguage::Auto => system_lang(),
            UiLanguage::En => Lang::En,
            UiLanguage::Ja => Lang::Ja,
            UiLanguage::Vi => Lang::Vi,
        }
    }
}

/// A language the UI is translated into.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    Ja,
    Vi,
}

impl Lang {
    pub const ALL: [Lang; 3] = [Lang::En, Lang::Ja, Lang::Vi];

    /// The language's name in itself, for the language selector.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Ja => "日本語",
            Lang::Vi => "Tiếng Việt",
        }
    }

    /// All messages in this language.
    pub fn strings(self) -> &'static Strings {
        match self {
            Lang::En => &EN,
            Lang::Ja => &JA,
            Lang::Vi => &VI,
        }
    }

    /// Picks a supported language from a BCP 47 / POSIX locale such as
    /// `ja-JP`, `vi_VN.UTF-8` or `en`.
    pub fn from_locale(locale: &str) -> Option<Lang> {
        let primary = locale
            .split(['-', '_', '.', '@'])
            .next()?
            .to_ascii_lowercase();
        match primary.as_str() {
            "en" => Some(Lang::En),
            "ja" => Some(Lang::Ja),
            "vi" => Some(Lang::Vi),
            _ => None,
        }
    }
}

/// The OS language, detected once; English if it isn't supported.
pub fn system_lang() -> Lang {
    static SYSTEM: OnceLock<Lang> = OnceLock::new();
    *SYSTEM.get_or_init(|| {
        // The user's preferred languages in order (macOS / Windows give a
        // list); take the first one we support.
        sys_locale::get_locales()
            .find_map(|l| Lang::from_locale(&l))
            .unwrap_or(Lang::En)
    })
}

/// 0 = not set yet (use the OS language), otherwise `Lang as u8 + 1`.
static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Sets the UI language for the whole process.
pub fn set(lang: UiLanguage) {
    let l = lang.resolve();
    CURRENT.store(l as u8 + 1, Ordering::Relaxed);
}

/// The UI language in use.
pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::En,
        2 => Lang::Ja,
        3 => Lang::Vi,
        _ => system_lang(),
    }
}

/// Messages in the current UI language.
pub fn tr() -> &'static Strings {
    current().strings()
}

/// Replaces each `{}` in `template` with the next argument.
pub fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut args = args.iter();
    let mut rest = template;
    while let Some(i) = rest.find("{}") {
        out.push_str(&rest[..i]);
        if let Some(a) = args.next() {
            out.push_str(&a.to_string());
        }
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}

/// Defines [`Strings`] and the `EN`, `JA`, `VI` tables from one list.
macro_rules! messages {
    ($( $(#[$doc:meta])* $key:ident { en: $en:expr, ja: $ja:expr, vi: $vi:expr $(,)? } )*) => {
        /// Every user-visible message, in one language.
        pub struct Strings {
            $( $(#[$doc])* pub $key: &'static str, )*
        }

        static EN: Strings = Strings { $( $key: $en, )* };
        static JA: Strings = Strings { $( $key: $ja, )* };
        static VI: Strings = Strings { $( $key: $vi, )* };

        impl Strings {
            /// `(key, text)` of every message, for tests.
            pub fn entries(&self) -> Vec<(&'static str, &'static str)> {
                vec![$( (stringify!($key), self.$key), )*]
            }
        }
    };
}

messages! {
    // ---- States (tray tooltip, pill) ----
    state_idle { en: "Ready", ja: "待機中", vi: "Sẵn sàng" }
    state_listening { en: "Listening…", ja: "聞き取り中…", vi: "Đang nghe…" }
    state_dictating_realtime {
        en: "Dictating (realtime)…",
        ja: "音声入力中（リアルタイム）…",
        vi: "Đang đọc chính tả (realtime)…",
    }
    state_dictating { en: "Dictating…", ja: "音声入力中…", vi: "Đang đọc chính tả…" }
    state_processing { en: "Processing…", ja: "処理中…", vi: "Đang xử lý…" }

    // ---- Speech (dictation) language ----
    /// `Language::Auto`.
    speech_auto { en: "Auto", ja: "自動", vi: "Tự động" }
    /// Tray menu, tooltip and notification: "{language}".
    speech_language_is {
        en: "Speech language: {}",
        ja: "音声の言語: {}",
        vi: "Ngôn ngữ giọng nói: {}",
    }

    // ---- Tray / menu bar ----
    /// Tooltip line: LLM on/off.
    tray_llm { en: "LLM: {}", ja: "LLM: {}", vi: "LLM: {}" }
    on { en: "on", ja: "オン", vi: "bật" }
    off { en: "off", ja: "オフ", vi: "tắt" }
    menu_start_dictation { en: "Start dictation", ja: "音声入力を開始", vi: "Bắt đầu đọc chính tả" }
    menu_stop_dictation { en: "Stop dictation", ja: "音声入力を停止", vi: "Dừng đọc chính tả" }
    menu_llm { en: "Correct with LLM", ja: "LLM で校正", vi: "Sửa bằng LLM" }
    menu_settings { en: "Settings…", ja: "設定…", vi: "Cài đặt…" }
    menu_quit { en: "Quit", ja: "終了", vi: "Thoát" }

    // ---- Notifications ----
    missing_key_title { en: "Missing API key", ja: "API キーが未設定です", vi: "Thiếu API key" }
    missing_key_body {
        en: "No ElevenLabs API key yet. Open Settings from the VoiceType icon.",
        ja: "ElevenLabs の API キーが入力されていません。VoiceType のアイコンから設定を開いてください。",
        vi: "Chưa nhập ElevenLabs API key. Mở Cài đặt từ biểu tượng VoiceType.",
    }
    mic_error { en: "Can't open the microphone", ja: "マイクを開けません", vi: "Không mở được micro" }
    stt_error { en: "Speech recognition failed", ja: "音声認識に失敗しました", vi: "Lỗi nhận dạng giọng nói" }
    dictation_error { en: "Dictation error", ja: "音声入力のエラー", vi: "Lỗi đọc chính tả" }
    applies_next_dictation {
        en: "Applies from the next dictation",
        ja: "次の音声入力から適用されます",
        vi: "Áp dụng từ lần đọc chính tả tiếp theo",
    }
    config_error { en: "Can't read the settings", ja: "設定を読み込めません", vi: "Lỗi đọc cấu hình" }
    using_default_config {
        en: "Using the default settings.",
        ja: "既定の設定を使用します。",
        vi: "Dùng cấu hình mặc định.",
    }
    settings_open_error { en: "Can't open Settings", ja: "設定を開けません", vi: "Không mở được Cài đặt" }
    llm_failed_fallback {
        en: "LLM failed, using the original text",
        ja: "LLM でエラーが発生したため、元の文を使用します",
        vi: "LLM lỗi, dùng bản gốc",
    }
    insert_error { en: "Can't insert the text", ja: "文字を入力できません", vi: "Không chèn được chữ" }
    hotkeys_unavailable {
        en: "Shortcuts don't work",
        ja: "ショートカットが使えません",
        vi: "Phím tắt không hoạt động",
    }

    // ---- Errors from the speech / LLM services (shown in notifications) ----
    el_no_key {
        en: "No ElevenLabs API key (open Settings).",
        ja: "ElevenLabs の API キーが未設定です（設定を開いてください）。",
        vi: "Chưa nhập ElevenLabs API key (mở Cài đặt).",
    }
    el_sending { en: "sending audio to ElevenLabs", ja: "ElevenLabs への音声送信", vi: "gửi audio tới ElevenLabs" }
    el_reading { en: "reading the ElevenLabs result", ja: "ElevenLabs の結果の読み込み", vi: "đọc kết quả ElevenLabs" }
    el_rt_timeout {
        en: "connecting to ElevenLabs realtime timed out",
        ja: "ElevenLabs リアルタイムへの接続がタイムアウトしました",
        vi: "kết nối ElevenLabs realtime quá thời gian",
    }
    el_rt_connecting {
        en: "connecting to ElevenLabs realtime",
        ja: "ElevenLabs リアルタイムへの接続",
        vi: "kết nối ElevenLabs realtime",
    }
    /// "{code} {reason}".
    el_closed {
        en: "ElevenLabs closed the connection: {} {}",
        ja: "ElevenLabs が接続を切断しました: {} {}",
        vi: "ElevenLabs đóng kết nối: {} {}",
    }
    llm_no_key { en: "No API key for the LLM", ja: "LLM の API キーが未設定です", vi: "Chưa nhập API key cho LLM" }
    llm_calling { en: "calling the LLM", ja: "LLM の呼び出し", vi: "gọi LLM" }
    llm_reading { en: "reading the LLM response", ja: "LLM の応答の読み込み", vi: "đọc phản hồi LLM" }
    llm_not_json {
        en: "the LLM response is not JSON",
        ja: "LLM の応答が JSON ではありません",
        vi: "phản hồi LLM không phải JSON",
    }
    llm_openai_no_content {
        en: "the OpenAI response has no choices[0].message.content",
        ja: "OpenAI の応答に choices[0].message.content がありません",
        vi: "phản hồi OpenAI thiếu choices[0].message.content",
    }
    llm_claude_refused {
        en: "Claude declined to process this text",
        ja: "Claude がこのテキストの処理を拒否しました",
        vi: "Claude từ chối xử lý đoạn này",
    }
    llm_anthropic_no_content {
        en: "the Anthropic response has no content",
        ja: "Anthropic の応答に content がありません",
        vi: "phản hồi Anthropic thiếu content",
    }

    // ---- Shortcut parsing (settings window) ----
    /// "{shortcut}".
    hk_one_key {
        en: "{}: only one non-modifier key is allowed",
        ja: "{}: 修飾キー以外のキーは 1 つだけ指定できます",
        vi: "{}: chỉ được có một phím không phải phím bổ trợ",
    }
    /// "{key}".
    hk_unknown_key { en: "unknown key {}", ja: "不明なキー {}", vi: "phím không hợp lệ {}" }
    hk_empty { en: "empty shortcut", ja: "ショートカットが空です", vi: "phím tắt trống" }

    // ---- Command line ----
    cli_usage {
        en: "Usage: voicetype [COMMAND]\n\nWithout a command, runs the daemon.\n\nCommands:",
        ja: "使い方: voicetype [コマンド]\n\nコマンドなしでデーモンを起動します。\n\nコマンド:",
        vi: "Cách dùng: voicetype [LỆNH]\n\nKhông có lệnh thì chạy daemon.\n\nCác lệnh:",
    }
    /// "{command}".
    cli_unknown_command {
        en: "unknown command {} (see --help)",
        ja: "不明なコマンド {}（--help を参照）",
        vi: "lệnh không hợp lệ {} (xem --help)",
    }
    cli_already_running {
        en: "VoiceType is already running.",
        ja: "VoiceType はすでに実行中です。",
        vi: "VoiceType đang chạy rồi.",
    }
    cli_not_running {
        en: "VoiceType daemon is not running",
        ja: "VoiceType のデーモンが実行されていません",
        vi: "Daemon VoiceType chưa chạy",
    }

    // ---- Platform: hotkeys and text output ----
    hotkeys_start_failed {
        en: "Can't start the shortcuts.",
        ja: "ショートカットを開始できません。",
        vi: "Không khởi động được phím tắt.",
    }
    /// "{error}".
    hotkeys_start_failed_with {
        en: "Can't start the shortcuts: {}",
        ja: "ショートカットを開始できません: {}",
        vi: "Không khởi động được phím tắt: {}",
    }
    linux_no_dev_input { en: "Can't read /dev/input", ja: "/dev/input を読み取れません", vi: "Không đọc được /dev/input" }
    linux_no_permission {
        en: "No permission to read the keyboard. Run: sudo usermod -aG input $USER, then log out and back in.",
        ja: "キーボードを読み取る権限がありません。sudo usermod -aG input $USER を実行して、ログインし直してください。",
        vi: "Không có quyền đọc bàn phím. Chạy: sudo usermod -aG input $USER rồi đăng xuất/đăng nhập lại.",
    }
    linux_no_keyboard {
        en: "No keyboard found in /dev/input.",
        ja: "/dev/input にキーボードが見つかりません。",
        vi: "Không tìm thấy bàn phím nào trong /dev/input.",
    }
    linux_dev_input_empty { en: "/dev/input is empty.", ja: "/dev/input が空です。", vi: "/dev/input trống." }
    linux_no_focused_field {
        en: "no focused input field",
        ja: "フォーカスされた入力欄がありません",
        vi: "không có ô nhập đang focus",
    }
    /// "{error}".
    linux_send_failed {
        en: "Can't send the text to the input field ({})",
        ja: "入力欄に文字を送れません（{}）",
        vi: "Không gửi được chữ vào ô nhập ({})",
    }
    linux_unavailable { en: "unavailable", ja: "利用不可", vi: "không có" }
    /// "{error}".
    windows_hook_failed {
        en: "Can't install the keyboard hook: {}",
        ja: "キーボードフックを設定できません: {}",
        vi: "Không cài được hook bàn phím: {}",
    }
    windows_output_status {
        en: "Text input: Unicode keystrokes (SendInput)",
        ja: "文字入力: Unicode キー入力（SendInput）",
        vi: "Chèn chữ: gõ phím Unicode (SendInput)",
    }
    macos_input_monitoring {
        en: "No permission to monitor the keyboard: turn on VoiceType in System Settings › Privacy & Security › Input Monitoring, then restart VoiceType.",
        ja: "キーボードを監視する権限がありません。システム設定 › プライバシーとセキュリティ › 入力監視 で VoiceType をオンにしてから、VoiceType を再起動してください。",
        vi: "Chưa có quyền theo dõi bàn phím: bật VoiceType trong Cài đặt hệ thống › Quyền riêng tư & Bảo mật › Theo dõi đầu vào (Input Monitoring), rồi khởi động lại VoiceType.",
    }
    macos_accessibility {
        en: "VoiceType has no Accessibility permission: turn it on in System Settings › Privacy & Security › Accessibility.",
        ja: "VoiceType にアクセシビリティの権限がありません。システム設定 › プライバシーとセキュリティ › アクセシビリティ でオンにしてください。",
        vi: "VoiceType chưa có quyền Trợ năng: bật nó trong Cài đặt hệ thống › Quyền riêng tư & Bảo mật › Trợ năng (Accessibility).",
    }
    macos_output_status {
        en: "Text input: virtual keystrokes (macOS)",
        ja: "文字入力: 仮想キー入力（macOS）",
        vi: "Chèn chữ: gõ phím ảo (macOS)",
    }
    macos_output_needs_accessibility {
        en: "Text input: needs Accessibility permission",
        ja: "文字入力: アクセシビリティの権限が必要です",
        vi: "Chèn chữ: cần quyền Trợ năng (Accessibility)",
    }
    macos_microphone_denied {
        en: "VoiceType can't use the microphone: turn it on in System Settings › Privacy & Security › Microphone.",
        ja: "VoiceType はマイクを使用できません。システム設定 › プライバシーとセキュリティ › マイク でオンにしてください。",
        vi: "VoiceType không được dùng micro: bật nó trong Cài đặt hệ thống › Quyền riêng tư & Bảo mật › Micro (Microphone).",
    }
    macos_login_item_approval {
        en: "Allow VoiceType in System Settings › General › Login Items.",
        ja: "システム設定 › 一般 › ログイン項目 で VoiceType を許可してください。",
        vi: "Hãy cho phép VoiceType trong Cài đặt hệ thống › Cài đặt chung › Mục đăng nhập.",
    }

    // ---- Settings window ----
    settings_title { en: "VoiceType – Settings", ja: "VoiceType – 設定", vi: "VoiceType – Cài đặt" }
    save { en: "💾 Save", ja: "💾 保存", vi: "💾 Lưu" }
    revert { en: "Revert", ja: "元に戻す", vi: "Hoàn tác" }
    close { en: "Close", ja: "閉じる", vi: "Đóng" }
    /// "{error}".
    save_failed { en: "Save failed: {}", ja: "保存に失敗しました: {}", vi: "Lưu thất bại: {}" }
    saved_applied { en: "Saved and applied.", ja: "保存して適用しました。", vi: "Đã lưu và áp dụng." }
    saved_not_running {
        en: "Saved. (VoiceType isn't running: the settings apply when it starts.)",
        ja: "保存しました。（VoiceType が起動していないため、起動時に適用されます。）",
        vi: "Đã lưu. (Daemon chưa chạy: cấu hình sẽ áp dụng khi khởi động.)",
    }
    checking { en: "Checking…", ja: "確認中…", vi: "Đang kiểm tra…" }
    el_ok { en: "OK – ElevenLabs works.", ja: "OK – ElevenLabs は正常に動作しています。", vi: "OK – ElevenLabs hoạt động." }
    show_secret { en: "Show", ja: "表示", vi: "Hiện" }
    /// "{model}".
    model_latest { en: "{} (latest)", ja: "{}（最新）", vi: "{} (mới nhất)" }
    /// "{error}".
    settings_read_error { en: "Can't read the settings: {}", ja: "設定を読み込めません: {}", vi: "Lỗi đọc cấu hình: {}" }
    /// "{path}".
    config_file { en: "Config file: {}", ja: "設定ファイル: {}", vi: "Tệp cấu hình: {}" }

    general_heading { en: "General", ja: "一般", vi: "Chung" }
    ui_language { en: "Interface language", ja: "表示言語", vi: "Ngôn ngữ giao diện" }
    /// "{detected language}".
    ui_language_auto { en: "System ({})", ja: "システム（{}）", vi: "Theo hệ thống ({})" }
    ui_language_note {
        en: "Language of menus, notifications and this window. Not the language you speak.",
        ja: "メニュー、通知、この画面の言語です。話す言語ではありません。",
        vi: "Ngôn ngữ của menu, thông báo và cửa sổ này. Không phải ngôn ngữ bạn nói.",
    }
    autostart { en: "Start at login", ja: "ログイン時に起動", vi: "Tự chạy khi đăng nhập" }
    /// "{error}".
    autostart_error {
        en: "Can't change start at login: {}",
        ja: "ログイン時の起動を変更できません: {}",
        vi: "Không đổi được chế độ tự chạy: {}",
    }

    el_heading { en: "ElevenLabs (speech recognition)", ja: "ElevenLabs（音声認識）", vi: "ElevenLabs (nhận dạng giọng nói)" }
    api_key { en: "API key", ja: "API キー", vi: "API key" }
    api_base_url { en: "API base URL", ja: "API ベース URL", vi: "API base URL" }
    model_hold { en: "Model (hold to speak)", ja: "モデル（長押し）", vi: "Model (giữ để nói)" }
    model_realtime { en: "Model (realtime)", ja: "モデル（リアルタイム）", vi: "Model (realtime)" }
    commit_heading {
        en: "End of sentence while dictating:",
        ja: "音声入力での文の区切り:",
        vi: "Ngắt câu khi đọc chính tả:",
    }
    commit_turn_prediction {
        en: "Predict the end of a sentence (turn prediction, v3 Live only)",
        ja: "文の終わりを予測（turn prediction、v3 Live のみ）",
        vi: "Dự đoán hết câu (turn prediction, chỉ v3 Live)",
    }
    commit_vad { en: "After a pause (VAD)", ja: "無音で区切る（VAD）", vi: "Theo khoảng im lặng (VAD)" }
    no_turn_prediction {
        en: "This realtime model doesn't support turn prediction: VAD will be used.",
        ja: "このリアルタイムモデルは turn prediction に対応していないため、VAD を使用します。",
        vi: "Model realtime này không hỗ trợ turn prediction: sẽ dùng VAD.",
    }
    commit_after_silence {
        en: "End a sentence after a pause of",
        ja: "文を確定するまでの無音時間",
        vi: "Chốt câu sau khi im lặng",
    }
    multilingual {
        en: "Auto mode: follow language switches mid-sentence (multilingual, v3 Live only)",
        ja: "自動モード: 文の途中での言語の切り替えに追従（multilingual、v3 Live のみ）",
        vi: "Chế độ Auto: theo kịp khi đổi ngôn ngữ giữa câu (multilingual, chỉ v3 Live)",
    }
    multilingual_note {
        en: "ElevenLabs docs: this mode can misrecognize very short sentences or background speech.",
        ja: "ElevenLabs のドキュメントより: このモードでは、ごく短い文や周囲の話し声を誤認識しやすくなります。",
        vi: "Tài liệu ElevenLabs: chế độ này dễ nhận nhầm câu rất ngắn hoặc tiếng nói nền.",
    }
    secondary_languages { en: "Secondary languages", ja: "副言語", vi: "Ngôn ngữ phụ" }
    secondary_hint { en: "e.g. en, ja", ja: "例: en, ja", vi: "vd: en, ja" }
    secondary_note {
        en: "For when a specific language is selected but you often mix in others (hold to speak: scribe_v3 only).",
        ja: "特定の言語を選んでいて、ほかの言語を混ぜて話すことが多い場合に使います（長押し: scribe_v3 のみ）。",
        vi: "Dùng khi đã chọn một ngôn ngữ cụ thể mà hay nói xen ngôn ngữ khác (giữ để nói: chỉ scribe_v3).",
    }
    keyterms {
        en: "Key terms (one word or phrase per line: names, jargon):",
        ja: "優先する用語（1 行に 1 つ: 固有名詞、専門用語など）:",
        vi: "Từ khoá ưu tiên (mỗi dòng một từ/cụm: tên riêng, thuật ngữ):",
    }
    keyterms_cost {
        en: "⚠ ElevenLabs charges extra for key terms. Realtime limit: 100 terms, 1000 characters in total.",
        ja: "⚠ 用語を指定すると ElevenLabs の追加料金がかかります。リアルタイムの上限: 100 語、合計 1000 文字。",
        vi: "⚠ ElevenLabs tính thêm phí khi dùng từ khoá. Giới hạn realtime: 100 từ, tổng 1000 ký tự.",
    }
    test_elevenlabs { en: "Test ElevenLabs", ja: "ElevenLabs をテスト", vi: "Kiểm tra ElevenLabs" }

    speech_language_heading { en: "Speech language", ja: "音声の言語", vi: "Ngôn ngữ giọng nói" }
    speech_language_note {
        en: "The language you speak, for speech recognition.",
        ja: "話す言語です（音声認識に使用）。",
        vi: "Ngôn ngữ bạn nói, dùng để nhận dạng giọng nói.",
    }

    llm_heading { en: "LLM correction (optional)", ja: "LLM による校正（任意）", vi: "LLM sửa lỗi (tuỳ chọn)" }
    llm_enable {
        en: "Use an LLM to fix spelling, punctuation and misheard words",
        ja: "LLM でスペル、句読点、聞き間違いを修正する",
        vi: "Dùng LLM để sửa chính tả, dấu câu, từ nghe nhầm",
    }
    llm_api_type { en: "API type", ja: "API の種類", vi: "Loại API" }
    llm_gateway_url { en: "API gateway URL", ja: "API ゲートウェイ URL", vi: "API gateway URL" }
    model { en: "Model", ja: "モデル", vi: "Model" }
    timeout { en: "Timeout", ja: "タイムアウト", vi: "Timeout" }
    llm_openai_note {
        en: "OpenAI-compatible: base URL including /v1; the app calls <URL>/chat/completions.",
        ja: "OpenAI 互換: /v1 を含むベース URL を指定します。<URL>/chat/completions を呼び出します。",
        vi: "OpenAI-compatible: URL gốc gồm /v1, app gọi <URL>/chat/completions.",
    }
    llm_anthropic_note {
        en: "Anthropic: the app calls <URL>/v1/messages.",
        ja: "Anthropic: <URL>/v1/messages を呼び出します。",
        vi: "Anthropic: app gọi <URL>/v1/messages.",
    }
    system_prompt { en: "System prompt:", ja: "システムプロンプト:", vi: "Prompt hệ thống:" }
    reset_prompt { en: "Restore the default prompt", ja: "既定のプロンプトに戻す", vi: "Khôi phục prompt mặc định" }
    test_llm { en: "Test LLM", ja: "LLM をテスト", vi: "Kiểm tra LLM" }

    shortcuts_heading { en: "Shortcuts", ja: "ショートカット", vi: "Phím tắt" }
    hk_hold { en: "Hold to speak", ja: "長押しで音声入力", vi: "Giữ để nói" }
    hk_dictation { en: "Dictation (on/off)", ja: "音声入力（オン/オフ）", vi: "Đọc chính tả (bật/tắt)" }
    hk_change_language {
        en: "Switch speech language",
        ja: "音声の言語を切り替え",
        vi: "Đổi ngôn ngữ giọng nói",
    }
    shortcuts_format {
        en: "Format: Ctrl / Alt / Shift / Meta + key, e.g. Alt+Meta, Meta+Shift+T, Ctrl+F9.",
        ja: "形式: Ctrl / Alt / Shift / Meta + キー（例: Alt+Meta、Meta+Shift+T、Ctrl+F9）。",
        vi: "Dạng: Ctrl / Alt / Shift / Meta + phím, ví dụ Alt+Meta, Meta+Shift+T, Ctrl+F9.",
    }

    display_heading { en: "Display", ja: "表示", vi: "Hiển thị" }
    overlay_enable {
        en: "Show a status pill above the taskbar while listening / dictating",
        ja: "聞き取り中・音声入力中に、タスクバーの上に状態表示を出す",
        vi: "Hiện pill trạng thái ở giữa, phía trên thanh taskbar khi đang nghe / đọc chính tả",
    }

    mic_heading { en: "Microphone", ja: "マイク", vi: "Micro" }
    mic_default { en: "System default", ja: "システムの既定", vi: "Mặc định của hệ thống" }

    output_heading { en: "Text insertion", ja: "文字の入力方法", vi: "Cách chèn chữ" }
    output_im { en: "VoiceType input method", ja: "VoiceType 入力メソッド", vi: "Bộ gõ VoiceType" }
    output_note {
        en: "fcitx5 addon: install VoiceType's fcitx5 addon (recommended).\nVoiceType IM: choose “VoiceType” in System Settings → Keyboard → Virtual Keyboard (instead of fcitx5).",
        ja: "fcitx5 アドオン: VoiceType の fcitx5 アドオンをインストールします（推奨）。\nVoiceType IM: システム設定 → キーボード → 仮想キーボード で「VoiceType」を選びます（fcitx5 の代わり）。",
        vi: "fcitx5 addon: cài addon VoiceType cho fcitx5 (khuyên dùng).\nVoiceType IM: chọn “VoiceType” trong System Settings → Keyboard → Virtual Keyboard (thay cho fcitx5).",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(s: &str) -> usize {
        s.matches("{}").count()
    }

    /// The macro already guarantees every key has three translations; check
    /// that none is empty and that they take the same arguments.
    #[test]
    fn every_message_is_translated_with_the_same_placeholders() {
        let en = EN.entries();
        for lang in [Lang::Ja, Lang::Vi] {
            let other = lang.strings().entries();
            assert_eq!(en.len(), other.len());
            for ((key, e), (key2, t)) in en.iter().zip(&other) {
                assert_eq!(key, key2);
                assert!(!e.trim().is_empty(), "{key}: empty English text");
                assert!(!t.trim().is_empty(), "{key}: empty {lang:?} text");
                assert_eq!(
                    placeholders(e),
                    placeholders(t),
                    "{key}: {lang:?} has different {{}} placeholders"
                );
            }
        }
    }

    #[test]
    fn japanese_and_vietnamese_differ_from_english() {
        // Catch copy-paste mistakes: most UI messages should actually be translated.
        let en = EN.entries();
        for lang in [Lang::Ja, Lang::Vi] {
            let same = en
                .iter()
                .zip(lang.strings().entries())
                .filter(|((_, e), (_, t))| e == t)
                .count();
            assert!(
                same * 5 < en.len(),
                "{lang:?}: {same} messages identical to English"
            );
        }
        for (key, t) in JA.entries() {
            assert!(
                !t.is_ascii() || EN.entries().iter().any(|(k, e)| *k == key && *e == t),
                "{key}: Japanese text has no Japanese characters"
            );
        }
    }

    #[test]
    fn locale_parsing() {
        assert_eq!(Lang::from_locale("ja-JP"), Some(Lang::Ja));
        assert_eq!(Lang::from_locale("vi_VN.UTF-8"), Some(Lang::Vi));
        assert_eq!(Lang::from_locale("en"), Some(Lang::En));
        assert_eq!(Lang::from_locale("EN-us"), Some(Lang::En));
        assert_eq!(Lang::from_locale("fr-FR"), None);
        assert_eq!(Lang::from_locale(""), None);
    }

    #[test]
    fn fill_replaces_in_order() {
        assert_eq!(fill("{} and {}", &[&1, &"b"]), "1 and b");
        assert_eq!(fill("no args", &[]), "no args");
        assert_eq!(fill("{} {}", &[&"x"]), "x ");
    }

    #[test]
    fn ui_language_serde_and_resolve() {
        #[derive(Deserialize)]
        struct W {
            l: UiLanguage,
        }
        let w: W = toml::from_str("l = \"ja\"").unwrap();
        assert_eq!(w.l, UiLanguage::Ja);
        assert_eq!(UiLanguage::Vi.resolve(), Lang::Vi);
        assert!(Lang::ALL.contains(&UiLanguage::Auto.resolve()));
    }
}
