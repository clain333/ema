//! Persist every model request, including failures and cancellations.

use crate::core::run_util::truncate_raw;
use crate::llm::openai::{self, ChatOutput, ChatParams, LlmError};
use crate::model::ids::SessionId;
use crate::store::llm_call_repo::{LlmCallInput, LlmCallKind, LlmCallStatus};
use crate::store::Store;
use serde_json::Value;
use std::time::Instant;

pub struct CallLog<'a> {
    pub store: &'a Store,
    pub session_id: &'a SessionId,
    pub run_id: &'a str,
    pub turn: u32,
    pub kind: LlmCallKind,
    pub compact_boundary: bool,
    pub prompt_cache_key: Option<String>,
    pub model: &'a str,
    pub base_url: &'a str,
    pub params: &'a ChatParams,
    pub messages: &'a [Value],
    pub started: Instant,
    pub keep_raw: bool,
    pub max_raw_bytes: usize,
}

impl CallLog<'_> {
    fn raw(&self, text: &str) -> Option<String> {
        self.keep_raw
            .then(|| truncate_raw(text, self.max_raw_bytes))
    }

    fn base(&self) -> LlmCallInput {
        let request = openai::request_body(self.params);
        LlmCallInput {
            session_id: self.session_id.clone(),
            run_id: self.run_id.to_string(),
            turn: self.turn,
            kind: self.kind,
            provider: "openai".into(),
            model: self.model.to_string(),
            endpoint: format!("{}/chat/completions", self.base_url.trim_end_matches('/')),
            request_bytes: serde_json::to_vec(&request).map(|v| v.len()).unwrap_or(0) as i64,
            request,
            response_raw: None,
            response_parsed: None,
            status: LlmCallStatus::Ok,
            http_status: None,
            error: None,
            prompt_tokens: None,
            completion_tokens: None,
            cached_tokens: None,
            cache_hit_ratio: None,
            prompt_cache_key: self.prompt_cache_key.clone(),
            compact_boundary: self.compact_boundary,
            latency_ms: Some(self.started.elapsed().as_millis() as i64),
        }
    }

    pub async fn ok(&self, out: &ChatOutput) {
        self.ok_with_diagnostic(out, None).await;
    }

    /// Like [`Self::ok`], but records a diagnostic marker in `response_parsed`
    /// (e.g. an approval review whose output could not be parsed) while keeping
    /// the call's transport status as `ok`.
    pub async fn ok_with_diagnostic(&self, out: &ChatOutput, diagnostic: Option<&str>) {
        let mut input = self.base();
        input.response_raw = self.raw(&out.raw);
        let mut parsed = serde_json::json!({
            "finish_reason": out.finish_reason,
            "tool_calls": out.tool_calls.iter().map(|c| serde_json::json!({
                "id": c.id, "name": c.name, "arguments": c.arguments
            })).collect::<Vec<_>>(),
        });
        if let Some(marker) = diagnostic {
            if let Some(obj) = parsed.as_object_mut() {
                obj.insert("diagnostic".into(), serde_json::json!(marker));
            }
        }
        input.response_parsed = Some(parsed);
        input.http_status = Some(out.http_status as i64);
        input.prompt_tokens = Some(out.usage.prompt_tokens as i64);
        input.completion_tokens = Some(out.usage.completion_tokens as i64);
        input.cached_tokens = out.usage.cached_tokens.map(|c| c as i64);
        input.cache_hit_ratio = out.usage.cache_hit_ratio().map(|r| r as f64);
        let _ = self.store.insert_llm_call(input).await;
    }

    pub async fn err(&self, e: &LlmError) {
        let mut input = self.base();
        input.status = match e {
            LlmError::Canceled => LlmCallStatus::Canceled,
            _ => LlmCallStatus::Error,
        };
        input.error = Some(e.to_string());
        input.http_status = e.http_status().map(|s| s as i64);
        if let LlmError::Http(_, body) = e {
            input.response_raw = self.raw(body);
        }
        let _ = self.store.insert_llm_call(input).await;
    }
}
