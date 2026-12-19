//! OpenAI Chat Completions client (the only provider).

use super::sse::SseDecoder;
use crate::model::message::Usage;
use futures::StreamExt;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LlmError {
    #[error("authentication failed ({0}); set model.api_key in settings")]
    Auth(u16),
    #[error("rate limited; retry after {retry_after_ms} ms")]
    RateLimit { retry_after_ms: u64 },
    #[error("transport error: {0}")]
    Transport(String),
    #[error("http {0}: {1}")]
    Http(u16, String),
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    #[error("canceled")]
    Canceled,
    #[error("configuration error: {0}")]
    Config(String),
}

impl LlmError {
    pub fn http_status(&self) -> Option<u16> {
        match self {
            LlmError::Auth(s) => Some(*s),
            LlmError::RateLimit { .. } => Some(429),
            LlmError::Http(s, _) => Some(*s),
            _ => None,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            LlmError::Auth(_) => "EMA_LLM_AUTH",
            LlmError::RateLimit { .. } => "EMA_LLM_RATE_LIMIT",
            LlmError::Transport(_) | LlmError::Http(..) => "EMA_LLM_TRANSPORT",
            LlmError::InvalidResponse(_) => "EMA_LLM_INVALID_RESPONSE",
            LlmError::Canceled => "EMA_CANCELED",
            LlmError::Config(_) => "EMA_LLM_CONFIG",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChatParams {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub messages: Vec<Value>,
    pub tools: Value,
    /// `None` omits `max_tokens` from the request body (provider default / unlimited).
    pub max_tokens: Option<u32>,
    pub temperature: f32,
    pub reasoning_effort: Option<String>,
    pub prompt_cache_key: Option<String>,
    pub stream: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ToolCallOut {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Default)]
pub struct ChatOutput {
    pub text: String,
    pub thinking: String,
    pub tool_calls: Vec<ToolCallOut>,
    pub usage: Usage,
    pub finish_reason: Option<String>,
    pub raw: String,
    pub http_status: u16,
    saw_done: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Delta {
    Text(String),
    Thinking(String),
    ToolCall {
        index: u32,
        id: Option<String>,
        name: Option<String>,
        arguments: String,
    },
}

fn endpoint(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    }
}

pub fn request_body(p: &ChatParams) -> Value {
    let mut body = json!({
        "model": p.model,
        "messages": p.messages,
        "stream": p.stream,
        "temperature": p.temperature,
    });
    if let Some(max_tokens) = p.max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if p.stream {
        body["stream_options"] = json!({"include_usage": true});
    }
    if p.tools.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
        body["tools"] = p.tools.clone();
        body["tool_choice"] = json!("auto");
    }
    if let Some(effort) = &p.reasoning_effort {
        body["reasoning_effort"] = json!(effort);
    }
    if let Some(key) = &p.prompt_cache_key {
        body["prompt_cache_key"] = json!(key);
    }
    body
}

fn backoff_ms(attempt: u32) -> u64 {
    let base = 500u64 << attempt.min(3);
    let jitter = (rand::random::<f64>() * 0.4 - 0.2) * base as f64;
    (base as f64 + jitter).max(50.0) as u64
}

async fn send_with_retry(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    body: &Value,
    cancel: &CancellationToken,
) -> Result<reqwest::Response, LlmError> {
    let mut attempt = 0u32;
    loop {
        if cancel.is_cancelled() {
            return Err(LlmError::Canceled);
        }
        let sent = tokio::select! {
            _ = cancel.cancelled() => return Err(LlmError::Canceled),
            r = client
                .post(url)
                .bearer_auth(api_key)
                .header("content-type", "application/json")
                .json(body)
                .send() => r,
        };
        match sent {
            Ok(resp) => {
                let status = resp.status().as_u16();
                if (status == 429 || status >= 500) && attempt < 3 {
                    let retry_after = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.parse::<u64>().ok())
                        .map(|s| s * 1000)
                        .unwrap_or_else(|| backoff_ms(attempt));
                    attempt += 1;
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(LlmError::Canceled),
                        _ = tokio::time::sleep(Duration::from_millis(retry_after)) => {}
                    }
                    continue;
                }
                if status == 401 || status == 403 {
                    return Err(LlmError::Auth(status));
                }
                if status == 429 {
                    let retry_after = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.parse::<u64>().ok())
                        .map(|s| s * 1000)
                        .unwrap_or_else(|| backoff_ms(attempt));
                    return Err(LlmError::RateLimit {
                        retry_after_ms: retry_after,
                    });
                }
                if status >= 400 {
                    let text = tokio::select! {
                        _ = cancel.cancelled() => return Err(LlmError::Canceled),
                        t = resp.text() => t.unwrap_or_default(),
                    };
                    let brief: String = text.chars().take(2000).collect();
                    return Err(LlmError::Http(status, brief));
                }
                return Ok(resp);
            }
            Err(e) => {
                let retryable = e.is_connect() || e.is_timeout();
                if retryable && attempt < 3 {
                    attempt += 1;
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(LlmError::Canceled),
                        _ = tokio::time::sleep(Duration::from_millis(backoff_ms(attempt))) => {}
                    }
                    continue;
                }
                return Err(LlmError::Transport(e.to_string()));
            }
        }
    }
}

fn estimate_usage(prompt_chars: usize, completion_chars: usize) -> Usage {
    let prompt = (prompt_chars / 4).max(1) as u32;
    let completion = (completion_chars / 4) as u32;
    Usage {
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: prompt + completion,
        cached_tokens: None,
    }
}

fn parse_usage(v: &Value) -> Option<Usage> {
    let prompt = v.get("prompt_tokens")?.as_u64()? as u32;
    let completion = v
        .get("completion_tokens")
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as u32;
    let total = v
        .get("total_tokens")
        .and_then(|x| x.as_u64())
        .unwrap_or((prompt + completion) as u64) as u32;
    let cached = v
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|x| x.as_u64())
        .map(|x| x as u32);
    Some(Usage {
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: total,
        cached_tokens: cached,
    })
}

/// Run one chat completion. Deltas are delivered through `on_delta`; the
/// aggregated result is returned for persistence.
pub async fn chat(
    client: &reqwest::Client,
    p: &ChatParams,
    cancel: &CancellationToken,
    on_delta: &mut (dyn FnMut(Delta) + Send),
) -> Result<ChatOutput, LlmError> {
    if p.api_key.trim().is_empty() {
        return Err(LlmError::Config(
            "model.api_key is empty; set it in settings".into(),
        ));
    }
    let url = endpoint(&p.base_url);
    let body = request_body(p);
    let prompt_chars: usize = p
        .messages
        .iter()
        .map(|m| m.to_string().len())
        .sum::<usize>()
        + p.tools.to_string().len();
    let resp = send_with_retry(client, &url, &p.api_key, &body, cancel).await?;
    let status = resp.status().as_u16();
    let mut out = ChatOutput {
        http_status: status,
        ..Default::default()
    };

    if !p.stream {
        let text = tokio::select! {
            _ = cancel.cancelled() => return Err(LlmError::Canceled),
            r = resp.text() => r.map_err(|e| LlmError::Transport(e.to_string()))?,
        };
        out.raw = text.clone();
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| LlmError::InvalidResponse(format!("not JSON: {e}")))?;
        if let Some(err) = v.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("provider returned an error");
            return Err(LlmError::Transport(msg.to_string()));
        }
        let choice = v
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .ok_or_else(|| LlmError::InvalidResponse("response has no choices".into()))?;
        let msg = choice
            .get("message")
            .filter(|m| m.is_object())
            .ok_or_else(|| LlmError::InvalidResponse("response choice has no message".into()))?;
        out.text = msg["content"].as_str().unwrap_or_default().to_string();
        out.thinking = msg["reasoning_content"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if let Some(calls) = msg.get("tool_calls").and_then(Value::as_array) {
            for c in calls {
                out.tool_calls.push(ToolCallOut {
                    id: c["id"].as_str().unwrap_or_default().to_string(),
                    name: c["function"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    arguments: match &c["function"]["arguments"] {
                        Value::String(s) => s.clone(),
                        v => v.to_string(),
                    },
                });
            }
        }
        out.finish_reason = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_string);
        out.usage = v
            .get("usage")
            .and_then(parse_usage)
            .unwrap_or_else(|| estimate_usage(prompt_chars, out.text.len()));
        if !out.text.is_empty() {
            on_delta(Delta::Text(out.text.clone()));
        }
        return Ok(out);
    }

    let mut stream = resp.bytes_stream();
    let mut decoder = SseDecoder::new();
    let mut raw = String::new();
    let mut acc: Vec<ToolCallOut> = Vec::new();
    let mut first_byte = true;
    let mut idle = Instant::now();

    loop {
        let timeout = if first_byte {
            Duration::from_secs(120)
        } else {
            Duration::from_secs(300)
        };
        let remaining = timeout.saturating_sub(idle.elapsed());
        let next = tokio::select! {
            _ = cancel.cancelled() => return Err(LlmError::Canceled),
            _ = tokio::time::sleep(remaining) => {
                return Err(LlmError::Transport(if first_byte {
                    "no first byte within 120 s".into()
                } else {
                    "stream idle for 300 s".into()
                }))
            }
            n = stream.next() => n,
        };
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|e| LlmError::Transport(e.to_string()))?;
        first_byte = false;
        idle = Instant::now();
        if raw.len() < 8 * 1024 * 1024 {
            raw.push_str(&String::from_utf8_lossy(&chunk));
        }
        let events = decoder.push(&chunk).map_err(LlmError::InvalidResponse)?;
        for data in events {
            handle_event(&data, &mut out, &mut acc, on_delta)?;
        }
    }
    if let Some(data) = decoder.finish() {
        handle_event(&data, &mut out, &mut acc, on_delta)?;
    }
    if out.finish_reason.is_none() && !out.saw_done {
        return Err(LlmError::InvalidResponse(format!(
            "stream ended before finish_reason or [DONE] ({} bytes received)",
            raw.len()
        )));
    }
    out.tool_calls = acc;
    out.raw = raw;
    if out.usage.prompt_tokens == 0 {
        out.usage = estimate_usage(prompt_chars, out.text.len());
    }
    Ok(out)
}

fn handle_event(
    data: &str,
    out: &mut ChatOutput,
    acc: &mut Vec<ToolCallOut>,
    on_delta: &mut (dyn FnMut(Delta) + Send),
) -> Result<(), LlmError> {
    let data = data.trim();
    if data.is_empty() {
        return Ok(());
    }
    if data == "[DONE]" {
        out.saw_done = true;
        return Ok(());
    }
    let v: Value = serde_json::from_str(data)
        .map_err(|e| LlmError::InvalidResponse(format!("bad SSE JSON: {e}")))?;
    if let Some(err) = v.get("error") {
        let msg = err["message"].as_str().unwrap_or("stream error");
        return Err(LlmError::Transport(msg.to_string()));
    }
    if let Some(usage) = v
        .get("usage")
        .filter(|u| !u.is_null())
        .and_then(parse_usage)
    {
        out.usage = usage;
    }
    let Some(choice) = v["choices"].get(0) else {
        return Ok(());
    };
    if let Some(reason) = choice["finish_reason"].as_str() {
        out.finish_reason = Some(reason.to_string());
    }
    let delta = &choice["delta"];
    if let Some(text) = delta["content"].as_str() {
        if !text.is_empty() {
            out.text.push_str(text);
            on_delta(Delta::Text(text.to_string()));
        }
    }
    if let Some(text) = delta["reasoning_content"].as_str() {
        if !text.is_empty() {
            out.thinking.push_str(text);
            on_delta(Delta::Thinking(text.to_string()));
        }
    }
    if let Some(calls) = delta["tool_calls"].as_array() {
        for c in calls {
            let index = c["index"].as_u64().unwrap_or(0) as usize;
            while acc.len() <= index {
                acc.push(ToolCallOut::default());
            }
            let slot = &mut acc[index];
            let id = c["id"].as_str().filter(|s| !s.is_empty());
            let name = c["function"]["name"].as_str().filter(|s| !s.is_empty());
            let args = c["function"]["arguments"].as_str().unwrap_or_default();
            if let Some(id) = id {
                slot.id = id.to_string();
            }
            if let Some(name) = name {
                slot.name = name.to_string();
            }
            slot.arguments.push_str(args);
            on_delta(Delta::ToolCall {
                index: index as u32,
                id: id.map(str::to_string),
                name: name.map(str::to_string),
                arguments: args.to_string(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> ChatParams {
        ChatParams {
            base_url: "https://api.example.com/v1/".into(),
            api_key: "sk-test".into(),
            model: "m".into(),
            messages: vec![json!({"role":"system","content":"hi"})],
            tools: json!([]),
            max_tokens: Some(100),
            temperature: 0.2,
            reasoning_effort: Some("low".into()),
            prompt_cache_key: Some("s1".into()),
            stream: true,
        }
    }

    #[test]
    fn endpoint_and_body() {
        assert_eq!(
            endpoint("https://api.example.com/v1/"),
            "https://api.example.com/v1/chat/completions"
        );
        assert_eq!(
            endpoint("https://x/v1/chat/completions"),
            "https://x/v1/chat/completions"
        );
        let b = request_body(&params());
        assert_eq!(b["stream"], json!(true));
        assert_eq!(b["stream_options"]["include_usage"], json!(true));
        assert_eq!(b["reasoning_effort"], json!("low"));
        assert_eq!(b["prompt_cache_key"], json!("s1"));
        assert_eq!(b["max_tokens"], json!(100));
        assert!(b.get("tools").is_none());
        let mut unlimited = params();
        unlimited.max_tokens = None;
        let b = request_body(&unlimited);
        assert!(b.get("max_tokens").is_none());
    }

    #[test]
    fn accumulates_tool_calls() {
        let mut out = ChatOutput::default();
        let mut acc = Vec::new();
        let mut noop = |_: Delta| {};
        handle_event(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read","arguments":"{\"pa"}}]},"finish_reason":null}]}"#,
            &mut out,
            &mut acc,
            &mut noop,
        )
        .unwrap();
        handle_event(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a\"}"}}]},"finish_reason":"tool_calls"}]}"#,
            &mut out,
            &mut acc,
            &mut noop,
        )
        .unwrap();
        assert_eq!(acc[0].id, "c1");
        assert_eq!(acc[0].name, "read");
        assert_eq!(acc[0].arguments, "{\"path\":\"a\"}");
        assert_eq!(out.finish_reason.as_deref(), Some("tool_calls"));
    }

    #[test]
    fn parses_cached_tokens() {
        let u = parse_usage(&json!({
            "prompt_tokens": 100,
            "completion_tokens": 10,
            "total_tokens": 110,
            "prompt_tokens_details": {"cached_tokens": 80}
        }))
        .unwrap();
        assert_eq!(u.cached_tokens, Some(80));
        assert_eq!(u.total_tokens, 110);
    }
}
