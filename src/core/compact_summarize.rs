//! Model-backed summarization for context compaction.
//!
//! The full visible context is sent to the model in one request without hard
//! chunk or truncation caps. If the model returns unusable output the
//! compaction step is skipped rather than silently dropping content.
//!
//! Reasoning models can spend the entire output budget on hidden reasoning
//! and return an empty answer with `finish_reason="length"`. In that case the
//! summarizer retries once without `max_tokens` so the provider can use its
//! own output limit; if the retry still yields no usable summary, the step is
//! skipped as before.

use crate::core::llm_log::CallLog;
use crate::llm::openai::{self, ChatParams};
use crate::model::config::Config;
use crate::model::session::Session;
use crate::store::Store;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

struct SummaryCtx<'a> {
    store: &'a Store,
    cfg: &'a Config,
    http: &'a reqwest::Client,
    session: &'a Session,
    model: &'a str,
    turn: u32,
    cancel: &'a CancellationToken,
}

/// Summarize `body` with the given prompt in a single request.
#[allow(clippy::too_many_arguments)]
pub async fn summarize(
    store: &Store,
    cfg: &Config,
    http: &reqwest::Client,
    session: &Session,
    model: &str,
    prompt: &str,
    body: &str,
    turn: u32,
    cancel: &CancellationToken,
) -> Result<Option<String>, String> {
    let ctx = SummaryCtx {
        store,
        cfg,
        http,
        session,
        model,
        turn,
        cancel,
    };
    let messages = vec![serde_json::json!({
        "role": "user",
        "content": format!("{prompt}\n\n{body}"),
    })];
    let base_max_tokens = cfg.model.max_output_tokens_for(model).max(1);
    let first = ctx.request(&messages, Some(base_max_tokens)).await?;
    if let Some(summary) = usable_summary(&first) {
        return Ok(Some(summary));
    }
    // A reasoning model can burn the whole budget on hidden reasoning and
    // return `finish_reason="length"` with empty content. Retry once without
    // `max_tokens` so the provider applies its own output limit.
    if first.finish_reason.as_deref() == Some("length") {
        tracing::warn!(
            max_tokens = base_max_tokens,
            thinking_chars = first.thinking.chars().count(),
            "compaction summary hit the output limit; retrying without max_tokens"
        );
        let retry = ctx.request(&messages, None).await?;
        if let Some(summary) = usable_summary(&retry) {
            return Ok(Some(summary));
        }
        tracing::warn!(
            finish_reason = retry.finish_reason.as_deref().unwrap_or("none"),
            thinking_chars = retry.thinking.chars().count(),
            "compaction returned an unusable summary after retry"
        );
        return Ok(None);
    }
    tracing::warn!(
        finish_reason = first.finish_reason.as_deref().unwrap_or("none"),
        thinking_chars = first.thinking.chars().count(),
        "compaction returned an unusable summary"
    );
    Ok(None)
}

/// Trimmed summary text, or `None` when the model returned no usable answer
/// (empty content or a leaked `<think` block).
fn usable_summary(out: &openai::ChatOutput) -> Option<String> {
    let summary = out.text.trim();
    if summary.is_empty() || summary.contains("<think") {
        return None;
    }
    Some(summary.to_string())
}

impl SummaryCtx<'_> {
    async fn request(
        &self,
        messages: &[serde_json::Value],
        max_tokens: Option<u32>,
    ) -> Result<openai::ChatOutput, String> {
        // The summarizer sees only the conversation transcript passed in: no
        // main system prompt and no tool schema.
        let params = ChatParams {
            base_url: self.cfg.model.effective_base_url().to_string(),
            api_key: self.cfg.model.effective_api_key().to_string(),
            model: self.model.to_string(),
            messages: messages.to_vec(),
            tools: serde_json::json!([]),
            max_tokens,
            temperature: 0.0,
            reasoning_effort: None,
            prompt_cache_key: None,
            stream: false,
        };
        let compact_run = format!("compact-{}", uuid::Uuid::new_v4().simple());
        let log = CallLog {
            store: self.store,
            session_id: &self.session.id,
            run_id: &compact_run,
            turn: self.turn,
            kind: crate::store::llm_call_repo::LlmCallKind::Compact,
            compact_boundary: true,
            prompt_cache_key: None,
            model: &params.model,
            base_url: self.cfg.model.effective_base_url(),
            params: &params,
            messages,
            started: Instant::now(),
            keep_raw: self.cfg.storage.keep_llm_raw,
            max_raw_bytes: self.cfg.storage.llm_raw_max_bytes,
        };
        let mut noop = |_d: openai::Delta| {};
        match openai::chat(self.http, &params, self.cancel, &mut noop).await {
            Ok(o) => {
                log.ok(&o).await;
                Ok(o)
            }
            Err(e) => {
                log.err(&e).await;
                tracing::warn!(error = %e, "compaction summary call failed");
                Err(e.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::session::SessionKind;

    #[tokio::test]
    async fn unusable_model_summary_is_skipped() {
        use crate::core::compact::SUMMARY_PROMPT;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": {"content": "", "reasoning_content": "thinking"},
                    "finish_reason": "length"
                }],
                "usage": {"prompt_tokens": 10, "completion_tokens": 100, "total_tokens": 110}
            })))
            .mount(&server)
            .await;
        let store = Store::open_in_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = store.ensure_project(dir.path()).await.unwrap();
        let session = store
            .create_session(
                SessionKind::Root,
                Some(&project.id),
                None,
                dir.path().to_str().unwrap(),
                Some("test"),
            )
            .await
            .unwrap();
        let mut cfg = Config::default();
        cfg.model.base_url = format!("{}/v1", server.uri());
        cfg.model.api_key = "sk-test".into();
        cfg.model.model = "mock".into();
        let cancel = CancellationToken::new();
        let out = summarize(
            &store,
            &cfg,
            &reqwest::Client::new(),
            &session,
            "mock",
            SUMMARY_PROMPT,
            "earlier transcript text",
            0,
            &cancel,
        )
        .await
        .unwrap();
        assert!(out.is_none());
        // First call carried the configured max_tokens; the retry omitted it.
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        let first: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(first["max_tokens"], serde_json::json!(8192));
        let second: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
        assert!(second.get("max_tokens").is_none());
    }

    #[tokio::test]
    async fn length_truncation_retries_without_max_tokens_and_succeeds() {
        use crate::core::compact::SUMMARY_PROMPT;
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({"max_tokens": 8192})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": {"content": "", "reasoning_content": "thinking"},
                    "finish_reason": "length"
                }],
                "usage": {"prompt_tokens": 10, "completion_tokens": 8192, "total_tokens": 8202}
            })))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": {"content": "# 目标\n- retried summary"},
                    "finish_reason": "stop"
                }],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
            })))
            .with_priority(2)
            .mount(&server)
            .await;
        let store = Store::open_in_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = store.ensure_project(dir.path()).await.unwrap();
        let session = store
            .create_session(
                SessionKind::Root,
                Some(&project.id),
                None,
                dir.path().to_str().unwrap(),
                Some("test"),
            )
            .await
            .unwrap();
        let mut cfg = Config::default();
        cfg.model.base_url = format!("{}/v1", server.uri());
        cfg.model.api_key = "sk-test".into();
        cfg.model.model = "mock".into();
        let cancel = CancellationToken::new();
        let out = summarize(
            &store,
            &cfg,
            &reqwest::Client::new(),
            &session,
            "mock",
            SUMMARY_PROMPT,
            "earlier transcript text",
            0,
            &cancel,
        )
        .await
        .unwrap();
        assert_eq!(out.as_deref(), Some("# 目标\n- retried summary"));
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        let first: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(first["max_tokens"], serde_json::json!(8192));
        let second: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
        assert!(second.get("max_tokens").is_none());
    }

    #[tokio::test]
    async fn unusable_summary_without_length_is_not_retried() {
        use crate::core::compact::SUMMARY_PROMPT;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": {"content": "", "reasoning_content": "thinking"},
                    "finish_reason": "stop"
                }],
                "usage": {"prompt_tokens": 10, "completion_tokens": 100, "total_tokens": 110}
            })))
            .mount(&server)
            .await;
        let store = Store::open_in_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = store.ensure_project(dir.path()).await.unwrap();
        let session = store
            .create_session(
                SessionKind::Root,
                Some(&project.id),
                None,
                dir.path().to_str().unwrap(),
                Some("test"),
            )
            .await
            .unwrap();
        let mut cfg = Config::default();
        cfg.model.base_url = format!("{}/v1", server.uri());
        cfg.model.api_key = "sk-test".into();
        cfg.model.model = "mock".into();
        let cancel = CancellationToken::new();
        let out = summarize(
            &store,
            &cfg,
            &reqwest::Client::new(),
            &session,
            "mock",
            SUMMARY_PROMPT,
            "earlier transcript text",
            0,
            &cancel,
        )
        .await
        .unwrap();
        assert!(out.is_none());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn large_input_is_sent_in_one_request() {
        use crate::core::compact::SUMMARY_PROMPT;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": {"content": "# 目标\n- summary"},
                    "finish_reason": "stop"
                }],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
            })))
            .mount(&server)
            .await;
        let store = Store::open_in_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = store.ensure_project(dir.path()).await.unwrap();
        let session = store
            .create_session(
                SessionKind::Root,
                Some(&project.id),
                None,
                dir.path().to_str().unwrap(),
                Some("test"),
            )
            .await
            .unwrap();
        let mut cfg = Config::default();
        cfg.model.base_url = format!("{}/v1", server.uri());
        cfg.model.api_key = "sk-test".into();
        cfg.model.model = "mock".into();
        let body = "x".repeat(100_000);
        let cancel = CancellationToken::new();
        let out = summarize(
            &store,
            &cfg,
            &reqwest::Client::new(),
            &session,
            "mock",
            SUMMARY_PROMPT,
            &body,
            0,
            &cancel,
        )
        .await
        .unwrap()
        .unwrap();
        assert!(out.contains("summary"));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}
