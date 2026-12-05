//! Optional LLM post-correction of transcripts (OpenAI-compatible or Anthropic).

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::time::Duration;

use crate::config::{Language, Llm, LlmProvider};
use crate::i18n::tr;
use crate::stt::truncate;

const ANTHROPIC_VERSION: &str = "2026-10-21";

fn system_prompt(cfg: &Llm, lang: Language) -> String {
    let mut s = cfg.prompt.trim().to_string();
    if s.is_empty() {
        s = crate::config::DEFAULT_LLM_PROMPT.to_string();
    }
    if let Some(name) = lang.english_name() {
        s.push_str(&format!("\nThe speaker is expected to speak {name}."));
    }
    s
}

fn user_message(text: &str) -> String {
    format!("<transcript>\n{text}\n</transcript>")
}

/// Returns the corrected transcript.
pub async fn refine(
    http: &reqwest::Client,
    cfg: &Llm,
    lang: Language,
    text: &str,
) -> Result<String> {
    if cfg.api_key.trim().is_empty() {
        bail!(tr().llm_no_key);
    }
    let timeout = Duration::from_secs(cfg.timeout_secs.max(1));
    let out = match cfg.provider {
        LlmProvider::OpenAi => openai(http, cfg, lang, text, timeout).await?,
        LlmProvider::Anthropic => anthropic(http, cfg, lang, text, timeout).await?,
    };
    Ok(sanitize(text, &out))
}

/// Guards against the model wrapping, explaining or answering instead of correcting.
fn sanitize(input: &str, output: &str) -> String {
    let mut out = output.trim();
    for tag in ["<transcript>", "</transcript>"] {
        out = out.trim_start_matches(tag).trim_end_matches(tag).trim();
    }
    let (in_len, out_len) = (input.chars().count(), out.chars().count());
    if out.is_empty() || out_len > in_len * 2 + 40 {
        tracing::warn!("LLM output rejected (len {out_len} vs {in_len}); using raw transcript");
        return input.to_string();
    }
    out.to_string()
}

async fn post(req: reqwest::RequestBuilder, timeout: Duration) -> Result<Value> {
    let resp = req
        .timeout(timeout)
        .send()
        .await
        .context(tr().llm_calling)?;
    let status = resp.status();
    let body = resp.text().await.context(tr().llm_reading)?;
    if !status.is_success() {
        bail!("LLM {status}: {}", truncate(&body, 300));
    }
    serde_json::from_str(&body).context(tr().llm_not_json)
}

async fn openai(
    http: &reqwest::Client,
    cfg: &Llm,
    lang: Language,
    text: &str,
    timeout: Duration,
) -> Result<String> {
    let url = format!("{}/chat/completions", cfg.effective_base_url());
    let body = json!({
        "model": cfg.effective_model(),
        "messages": [
            {"role": "system", "content": system_prompt(cfg, lang)},
            {"role": "user", "content": user_message(text)},
        ],
    });
    let req = http.post(&url).bearer_auth(cfg.api_key.trim()).json(&body);
    let v = post(req, timeout).await?;
    v["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_string)
        .context(tr().llm_openai_no_content)
}

fn anthropic_url(base: &str) -> String {
    if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    }
}

async fn anthropic(
    http: &reqwest::Client,
    cfg: &Llm,
    lang: Language,
    text: &str,
    timeout: Duration,
) -> Result<String> {
    let url = anthropic_url(cfg.effective_base_url());
    let model = cfg.effective_model();
    let mut body = json!({
        "model": model,
        "max_tokens": 4096,
        "system": system_prompt(cfg, lang),
        "messages": [{"role": "user", "content": user_message(text)}],
    });
    // A transcript fix is a simple task: keep latency low on Claude models.
    // Not sent to other models a gateway might route to, which may reject it.
    if model.starts_with("claude-") {
        body["output_config"] = json!({"effort": "low"});
    }
    let req = http
        .post(&url)
        .header("x-api-key", cfg.api_key.trim())
        .header("anthropic-version", ANTHROPIC_VERSION)
        .json(&body);
    let v = post(req, timeout).await?;
    if v["stop_reason"] == "refusal" {
        bail!(tr().llm_claude_refused);
    }
    let text: String = v["content"]
        .as_array()
        .context(tr().llm_anthropic_no_content)?
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect();
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_rejects_runaway_output() {
        assert_eq!(
            sanitize("xin chao", "<transcript>Xin chào.</transcript>"),
            "Xin chào."
        );
        let long = "a".repeat(500);
        assert_eq!(sanitize("hi", &long), "hi");
        assert_eq!(sanitize("hi", "  "), "hi");
    }

    #[test]
    fn anthropic_url_handles_v1_suffix() {
        assert_eq!(
            anthropic_url("https://api.anthropic.com"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            anthropic_url("https://gw.example/anthropic/v1"),
            "https://gw.example/anthropic/v1/messages"
        );
    }
}
