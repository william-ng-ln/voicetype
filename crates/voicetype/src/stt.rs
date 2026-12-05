//! ElevenLabs speech-to-text: batch REST (hold-to-speak) and realtime
//! WebSocket (dictation).

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};

use crate::audio::SAMPLE_RATE;
use crate::config::{CommitStrategy, ElevenLabs, Language, is_scribe_v3};

fn require_key(cfg: &ElevenLabs) -> Result<&str> {
    let key = cfg.api_key.trim();
    if key.is_empty() {
        bail!("Chưa nhập ElevenLabs API key (mở Settings).");
    }
    Ok(key)
}

fn pcm_bytes(pcm: &[i16]) -> Vec<u8> {
    pcm.iter().flat_map(|s| s.to_le_bytes()).collect()
}

#[derive(Deserialize)]
struct BatchResponse {
    text: String,
}

/// Transcribes a complete 16 kHz mono recording.
pub async fn transcribe(
    http: &reqwest::Client,
    cfg: &ElevenLabs,
    lang: Language,
    pcm: &[i16],
) -> Result<String> {
    let key = require_key(cfg)?;
    let file = reqwest::multipart::Part::bytes(pcm_bytes(pcm))
        .file_name("audio.pcm")
        .mime_str("application/octet-stream")?;
    let mut form = reqwest::multipart::Form::new()
        .text("model_id", cfg.batch_model.clone())
        .text("file_format", "pcm_s16le_16")
        .text("tag_audio_events", "false")
        .part("file", file);
    if let Some(code) = lang.code() {
        form = form.text("language_code", code);
        // Batch v3 only: other models reject this parameter.
        if is_scribe_v3(&cfg.batch_model) {
            for sec in secondary_languages(cfg, code) {
                form = form.text("secondary_language_codes", sec);
            }
        }
    }
    for term in batch_keyterms(&cfg.keyterms) {
        form = form.text("keyterms", term);
    }
    let url = format!("{}/v1/speech-to-text", cfg.base_url.trim_end_matches('/'));
    let resp = http
        .post(&url)
        .header("xi-api-key", key)
        .multipart(form)
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .context("gửi audio tới ElevenLabs")?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!("ElevenLabs {status}: {}", truncate(&body, 300));
    }
    let parsed: BatchResponse = resp.json().await.context("đọc kết quả ElevenLabs")?;
    Ok(parsed.text.trim().to_string())
}

#[derive(Debug)]
pub enum RtEvent {
    Partial(String),
    Committed(String),
    Error(String),
}

#[derive(Deserialize)]
struct ServerMessage {
    message_type: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    warning: Option<String>,
}

/// Secondary languages to send alongside `primary`: cleaned, deduplicated,
/// and never the primary language itself.
fn secondary_languages(cfg: &ElevenLabs, primary: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for code in &cfg.secondary_languages {
        let code = code.trim().to_ascii_lowercase();
        if !code.is_empty() && code != primary && !out.contains(&code) {
            out.push(code);
        }
    }
    out
}

/// Batch limits: 1000 terms, each at most 50 characters and 5 words.
fn batch_keyterms(terms: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for t in terms.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        if t.chars().count() > 50 || t.split_whitespace().count() > 5 {
            tracing::warn!("keyterm {t:?} skipped: over 50 characters or 5 words");
            continue;
        }
        if out.len() == 1000 {
            tracing::warn!("only the first 1000 keyterms are used");
            break;
        }
        out.push(t.to_string());
    }
    out
}

/// Realtime limits: 100 terms, 1000 characters in total.
fn realtime_keyterms(terms: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut total = 0;
    for t in terms.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        let len = t.chars().count();
        if out.len() == 100 || total + len > 1000 {
            tracing::warn!(
                "realtime keyterms truncated to {} terms (limit 100 terms / 1000 chars)",
                out.len()
            );
            break;
        }
        total += len;
        out.push(t.to_string());
    }
    out
}

/// Percent-encodes a query-string value (keyterms may contain spaces, diacritics, CJK).
fn encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn realtime_url(cfg: &ElevenLabs, lang: Language) -> String {
    let base = cfg.base_url.trim_end_matches('/');
    let ws_base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    };
    let v3 = is_scribe_v3(&cfg.realtime_model);
    // turn_prediction and multilang_mode make older models close the connection.
    let strategy = match cfg.commit_strategy {
        CommitStrategy::TurnPrediction if v3 => "turn_prediction",
        _ => "vad",
    };
    let mut params: Vec<(&str, String)> = vec![
        ("model_id", cfg.realtime_model.clone()),
        ("audio_format", format!("pcm_{SAMPLE_RATE}")),
        ("commit_strategy", strategy.into()),
        // Accepted range is 0.192–3.0 s.
        (
            "vad_silence_threshold_secs",
            cfg.vad_silence_secs.clamp(0.2, 3.0).to_string(),
        ),
    ];
    match lang.code() {
        Some(code) => {
            params.push(("language_code", code.into()));
            for sec in secondary_languages(cfg, code) {
                params.push(("secondary_languages", sec));
            }
        }
        None => {
            if cfg.multilingual && v3 {
                params.push(("multilang_mode", "true".into()));
            }
        }
    }
    for term in realtime_keyterms(&cfg.keyterms) {
        params.push(("keyterms", term));
    }
    let query: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{k}={}", encode_query(v)))
        .collect();
    format!("{ws_base}/v1/speech-to-text/realtime?{}", query.join("&"))
}

fn audio_message(pcm: &[i16], commit: bool) -> Message {
    let b64 = base64::engine::general_purpose::STANDARD.encode(pcm_bytes(pcm));
    let json = serde_json::json!({
        "message_type": "input_audio_chunk",
        "audio_base_64": b64,
        "commit": commit,
        "sample_rate": SAMPLE_RATE,
    });
    Message::Text(json.to_string().into())
}

/// Streams audio from `audio` to the realtime API, reporting transcripts on
/// `events`. When `audio` closes (recording stopped), the remaining speech is
/// committed and the function returns once its transcript arrives.
pub async fn realtime(
    cfg: &ElevenLabs,
    lang: Language,
    mut audio: mpsc::UnboundedReceiver<Vec<i16>>,
    events: mpsc::UnboundedSender<RtEvent>,
) -> Result<()> {
    let key = require_key(cfg)?;
    let mut request = realtime_url(cfg, lang).into_client_request()?;
    request
        .headers_mut()
        .insert("xi-api-key", HeaderValue::from_str(key)?);
    let (ws, _) = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async(request),
    )
    .await
    .map_err(|_| anyhow!("kết nối ElevenLabs realtime quá thời gian"))?
    .context("kết nối ElevenLabs realtime")?;
    let (mut sink, mut stream) = ws.split();

    // ~100 ms per message.
    const CHUNK: usize = SAMPLE_RATE as usize / 10;
    let mut buf: Vec<i16> = Vec::with_capacity(CHUNK * 2);
    let mut pending_partial = String::new();

    // Phase 1: stream audio until the recording stops.
    loop {
        tokio::select! {
            chunk = audio.recv() => match chunk {
                Some(c) => {
                    buf.extend_from_slice(&c);
                    if buf.len() >= CHUNK {
                        sink.send(audio_message(&buf, false)).await?;
                        buf.clear();
                    }
                }
                None => break,
            },
            msg = stream.next() => {
                match handle(msg, &events, &mut pending_partial)? {
                    Flow::Continue => {}
                    Flow::Closed => return Ok(()),
                }
            }
        }
    }

    // Phase 2: flush and commit whatever is left, then wait for its transcript.
    if buf.is_empty() {
        buf.resize(CHUNK / 10, 0); // 10 ms of silence to carry the commit flag
    }
    sink.send(audio_message(&buf, true)).await?;
    let wait = if pending_partial.trim().is_empty() {
        1500
    } else {
        5000
    };
    let deadline = tokio::time::Instant::now() + Duration::from_millis(wait);
    loop {
        match tokio::time::timeout_at(deadline, stream.next()).await {
            Err(_) => break,
            Ok(msg) => {
                let was_committed = matches!(&msg, Some(Ok(Message::Text(t))) if t.as_str().contains("committed_transcript"));
                match handle(msg, &events, &mut pending_partial)? {
                    Flow::Closed => return Ok(()),
                    Flow::Continue if was_committed && pending_partial.is_empty() => break,
                    Flow::Continue => {}
                }
            }
        }
    }
    let _ = sink.send(Message::Close(None)).await;
    Ok(())
}

enum Flow {
    Continue,
    Closed,
}

fn handle(
    msg: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
    events: &mpsc::UnboundedSender<RtEvent>,
    pending_partial: &mut String,
) -> Result<Flow> {
    let msg = match msg {
        None => return Ok(Flow::Closed),
        Some(m) => m.context("ElevenLabs realtime")?,
    };
    let text = match msg {
        Message::Text(t) => t,
        Message::Close(frame) => {
            if let Some(f) = frame
                && f.code
                    != tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal
            {
                let _ = events.send(RtEvent::Error(format!(
                    "ElevenLabs đóng kết nối: {} {}",
                    f.code, f.reason
                )));
            }
            return Ok(Flow::Closed);
        }
        _ => return Ok(Flow::Continue),
    };
    let parsed: ServerMessage = match serde_json::from_str(text.as_str()) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(
                "unparsed realtime message ({e}): {}",
                truncate(text.as_str(), 200)
            );
            return Ok(Flow::Continue);
        }
    };
    match parsed.message_type.as_str() {
        "session_started" => tracing::info!("realtime session started"),
        "partial_transcript" => {
            let t = parsed.text.unwrap_or_default();
            *pending_partial = t.clone();
            let _ = events.send(RtEvent::Partial(t));
        }
        "committed_transcript" => {
            pending_partial.clear();
            let _ = events.send(RtEvent::Committed(parsed.text.unwrap_or_default()));
        }
        "warning" => tracing::warn!("realtime warning: {}", parsed.warning.unwrap_or_default()),
        // Benign at the end of a session with nothing left to transcribe.
        "insufficient_audio_activity" => {
            tracing::debug!("realtime: insufficient audio activity")
        }
        "commit_throttled" => tracing::debug!("realtime: commit throttled"),
        "keyterms_update_rejected" => {
            tracing::warn!("realtime keyterms rejected: {}", text.as_str())
        }
        other if parsed.error.is_some() || other.ends_with("error") => {
            let detail = parsed.error.unwrap_or_default();
            let _ = events.send(RtEvent::Error(format!("ElevenLabs {other}: {detail}")));
            if matches!(
                other,
                "auth_error"
                    | "quota_exceeded"
                    | "unaccepted_terms"
                    | "session_time_limit_exceeded"
                    | "resource_exhausted"
            ) {
                return Ok(Flow::Closed);
            }
        }
        other => tracing::debug!("realtime message {other}"),
    }
    Ok(Flow::Continue)
}

pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect::<String>() + "…"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn realtime_url_v3_defaults() {
        let cfg = ElevenLabs::default();
        assert_eq!(
            realtime_url(&cfg, Language::Vi),
            "wss://api.elevenlabs.io/v1/speech-to-text/realtime?model_id=scribe_v3_live&audio_format=pcm_16000&commit_strategy=turn_prediction&vad_silence_threshold_secs=1&language_code=vi"
        );
        assert!(!realtime_url(&cfg, Language::Auto).contains("language_code"));
        assert!(!realtime_url(&cfg, Language::Auto).contains("multilang_mode"));
    }

    #[test]
    fn realtime_url_options() {
        let cfg = ElevenLabs {
            multilingual: true,
            secondary_languages: vec![" EN ".into(), "vi".into(), "en".into()],
            keyterms: vec!["ElevenLabs".into(), "Hà Nội".into(), "".into()],
            ..Default::default()
        };
        let auto = realtime_url(&cfg, Language::Auto);
        assert!(auto.contains("&multilang_mode=true"));
        assert!(!auto.contains("secondary_languages"));
        assert!(auto.ends_with("&keyterms=ElevenLabs&keyterms=H%C3%A0%20N%E1%BB%99i"));

        let vi = realtime_url(&cfg, Language::Vi);
        assert!(vi.contains("&language_code=vi&secondary_languages=en&keyterms="));
        assert!(!vi.contains("multilang_mode"));
    }

    #[test]
    fn v2_models_never_get_v3_only_params() {
        let cfg = ElevenLabs {
            realtime_model: "scribe_v2_realtime".into(),
            multilingual: true,
            ..Default::default()
        };
        let url = realtime_url(&cfg, Language::Auto);
        assert!(url.contains("commit_strategy=vad"));
        assert!(!url.contains("multilang_mode"));
    }

    #[test]
    fn keyterm_limits() {
        let long = "x".repeat(51);
        let terms = vec![long, "one two three four five six".into(), "ok".into()];
        assert_eq!(batch_keyterms(&terms), vec!["ok".to_string()]);
        let many: Vec<String> = (0..150).map(|i| format!("t{i}")).collect();
        assert_eq!(realtime_keyterms(&many).len(), 100);
        let big: Vec<String> = (0..10).map(|_| "y".repeat(300)).collect();
        assert_eq!(realtime_keyterms(&big).len(), 3);
    }
}
