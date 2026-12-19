//! Model-based approval for tool calls that policy marked `Ask`.
//!
//! `policy.mode = ai_approval` routes every non-whitelisted call here. This is
//! still a guard, not a security boundary. The model only sees one proposed
//! call and picks one of two verdicts: allow or deny. A denial falls back to
//! the human approver when one is available (main agent); sub-agents have no
//! human approval and deny directly. Transport/parse failures and cancellation
//! also fall back to the human approver for the main agent and deny directly
//! for sub-agents. A reviewer timeout is always a direct denial, never a
//! hand-back to the human.

use crate::core::llm_log::CallLog;
use crate::llm::openai::{self, ChatOutput, ChatParams, LlmError};
use crate::model::config::{Config, ModelProvider};
use crate::model::ids::SessionId;
use crate::model::message::{ContentBlock, MessagePayload, Role};
use crate::model::tool::truncate_output;
use crate::policy::Ruling;
use crate::store::llm_call_repo::LlmCallKind;
use crate::store::Store;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const AI_APPROVAL_TIMEOUT: Duration = Duration::from_secs(30);
const REVIEW_REQUEST_MAX_BYTES: usize = 4 * 1024;
/// Prefix shared with the UI so fallback reasons are rendered prominently
/// instead of looking like an ordinary human approval request.
pub const FALLBACK_REASON_PREFIX: &str = "AI 审批降级：";

/// A timed-out review is a direct denial, never a hand-back to the human.
fn timeout_reason() -> String {
    format!("{FALLBACK_REASON_PREFIX}AI 审批超时，本次调用已拒绝。")
}

fn fallback_reason(detail: &str, allow_human: bool) -> String {
    if allow_human {
        format!("{FALLBACK_REASON_PREFIX}{detail}，已转人工审批，请自行判断是否允许。")
    } else {
        format!("{FALLBACK_REASON_PREFIX}{detail}，当前子代理没有人工审批，本次调用已拒绝。")
    }
}

/// Verdict of the approval model. The model only allows or denies; when it
/// denies and a human approver is available the caller may still ask the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiVerdict {
    Allow,
    /// Refusal with a short reason.
    Deny(String),
}

/// Result of one review round, distinguishing why the call was not allowed so
/// the caller can decide between a direct denial and a human fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewOutcome {
    /// The reviewer allowed the call.
    Allow,
    /// The reviewer denied the call; main agent falls back to the human.
    Deny(String),
    /// Reviewer unavailable / unparseable / canceled.
    Fallback(String),
    /// Reviewer timed out: always a direct denial.
    Timeout(String),
}

pub fn parse_verdict(raw: &str) -> Option<AiVerdict> {
    let body = raw.trim();
    let body = body
        .strip_prefix("```json")
        .or_else(|| body.strip_prefix("```"))
        .unwrap_or(body);
    let body = body.strip_suffix("```").unwrap_or(body).trim();
    let start = body.find('{')?;
    let end = body.rfind('}')?;
    let value: Value = serde_json::from_str(&body[start..=end]).ok()?;
    let decision = value.get("decision")?.as_str()?.trim().to_ascii_lowercase();
    let reason = value
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    match decision.as_str() {
        "allow" => Some(AiVerdict::Allow),
        "deny" => Some(AiVerdict::Deny(if reason.is_empty() {
            "the approval reviewer denied this call".into()
        } else {
            reason
        })),
        _ => None,
    }
}

/// Render the reviewer prompt. Unknown placeholders are left alone so a typo
/// stays visible in the recorded request instead of silently vanishing.
pub fn render_prompt(template: &str, vars: &[(&str, String)]) -> String {
    let mut out = template.to_string();
    for (name, value) in vars {
        if out.contains(name) {
            out = out.replace(name, value);
        }
    }
    out
}

fn prompt_vars(
    tool: &str,
    args: &Value,
    ruling: &Ruling,
    cwd: &Path,
    mode: &str,
    request: &str,
) -> Vec<(&'static str, String)> {
    let mut arguments = serde_json::to_string_pretty(args).unwrap_or_else(|_| args.to_string());
    truncate_output(&mut arguments, 8 * 1024);
    vec![
        ("{{tool}}", tool.to_string()),
        ("{{args}}", arguments),
        ("{{effect}}", ruling.effect.as_str().to_string()),
        ("{{mode}}", mode.to_string()),
        ("{{rule}}", ruling.rule.clone()),
        ("{{reason}}", ruling.reason.clone()),
        ("{{cwd}}", cwd.display().to_string()),
        ("{{request}}", request.to_string()),
    ]
}

fn reviewer_template(cfg: &Config) -> &str {
    if cfg.policy.approval_prompt.trim().is_empty() {
        crate::model::config::DEFAULT_AI_APPROVAL_PROMPT
    } else {
        cfg.policy.approval_prompt.as_str()
    }
}

fn prompt(
    template: &str,
    tool: &str,
    args: &Value,
    ruling: &Ruling,
    cwd: &Path,
    mode: &str,
    request: &str,
) -> Vec<Value> {
    let vars = prompt_vars(tool, args, ruling, cwd, mode, request);
    let system = render_prompt(template, &vars);
    let arguments = vars
        .iter()
        .find(|(name, _)| *name == "{{args}}")
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    let latest_user = if request.trim().is_empty() {
        "(no user message recorded)".to_string()
    } else {
        request.to_string()
    };
    vec![
        json!({ "role": "system", "content": system }),
        json!({
            "role": "user",
            "content": format!(
                "Latest user message:\n{latest_user}\n\nTool: {tool}\nEffect: {effect}\nPolicy mode: {mode}\n\
        Policy rule: {rule}\nPolicy reason: {reason}\nWorking directory: {cwd}\nArguments:\n{arguments}",
                effect = ruling.effect.as_str(),
                rule = ruling.rule,
                reason = ruling.reason,
                cwd = cwd.display(),
            )
        }),
    ]
}

/// The most recent user message gives the reviewer the context it needs to
/// recognize operations the user already agreed to or asked for. Keep it
/// bounded so a huge pasted prompt cannot bloat the review request.
async fn latest_user_request(store: &Store, session_id: &SessionId) -> String {
    let Ok(messages) = store.list_messages(session_id, None, 20).await else {
        return String::new();
    };
    for message in messages.iter().rev() {
        if let MessagePayload::Message {
            role: Role::User,
            content,
            ..
        } = &message.payload
        {
            let text = content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            if text.trim().is_empty() {
                continue;
            }
            let mut text = text;
            truncate_output(&mut text, REVIEW_REQUEST_MAX_BYTES);
            return text;
        }
    }
    String::new()
}

/// Ask the configured model to pre-approve one tool call. `ReviewOutcome::Allow`
/// runs the call directly; `Deny` and `Fallback` fall back to the human
/// approver when `allow_human` is true, otherwise the caller denies the call.
/// `Timeout` is always a direct denial: the reviewer did not reach a verdict in
/// time, so the call must not run and is not handed back to the human.
#[allow(clippy::too_many_arguments)]
pub async fn review(
    store: &Store,
    cfg: &Config,
    http: &reqwest::Client,
    session_id: &SessionId,
    run_id: &str,
    turn: u32,
    cwd: &Path,
    mode: &str,
    cancel: &CancellationToken,
    tool: &str,
    args: &Value,
    ruling: &Ruling,
    allow_human: bool,
) -> ReviewOutcome {
    review_with_timeout(
        store,
        cfg,
        http,
        session_id,
        run_id,
        turn,
        cwd,
        mode,
        cancel,
        tool,
        args,
        ruling,
        allow_human,
        AI_APPROVAL_TIMEOUT,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn review_with_timeout(
    store: &Store,
    cfg: &Config,
    http: &reqwest::Client,
    session_id: &SessionId,
    run_id: &str,
    turn: u32,
    cwd: &Path,
    mode: &str,
    cancel: &CancellationToken,
    tool: &str,
    args: &Value,
    ruling: &Ruling,
    allow_human: bool,
    timeout: Duration,
) -> ReviewOutcome {
    let request = latest_user_request(store, session_id).await;
    let messages = prompt(
        reviewer_template(cfg),
        tool,
        args,
        ruling,
        cwd,
        mode,
        &request,
    );
    let params = build_params(cfg, messages.clone());
    let log = CallLog {
        store,
        session_id,
        run_id,
        turn,
        kind: LlmCallKind::Review,
        compact_boundary: false,
        prompt_cache_key: None,
        model: &params.model,
        base_url: &params.base_url,
        params: &params,
        messages: &messages,
        started: std::time::Instant::now(),
        keep_raw: cfg.storage.keep_llm_raw,
        max_raw_bytes: cfg.storage.llm_raw_max_bytes,
    };
    let mut noop = |_delta: openai::Delta| {};
    match tokio::time::timeout(
        timeout,
        openai::chat(http, &params, cancel, &mut noop),
    )
    .await
    {
        Ok(outcome) => record_and_parse(&log, outcome, allow_human).await,
        Err(_) => {
            let error = LlmError::Transport("approval review timed out".into());
            log.err(&error).await;
            ReviewOutcome::Timeout(timeout_reason())
        }
    }
}

fn provider_for_model<'a>(cfg: &'a Config, model: &str) -> Option<&'a ModelProvider> {
    cfg.model
        .providers
        .values()
        .find(|provider| provider.models.iter().any(|name| name == model))
}

fn build_params(cfg: &Config, messages: Vec<Value>) -> ChatParams {
    let prompt_bytes = messages
        .iter()
        .map(|m| m.to_string().len())
        .sum::<usize>();
    // Reasoning models spend part of max_tokens on hidden thinking before
    // emitting the JSON verdict. A cap derived only from prompt size truncates
    // that thinking and leaves an empty answer, so keep a floor that leaves
    // room for both.
    let dynamic_cap = (2048usize + prompt_bytes / 4).clamp(2048, 4096) as u32;
    let clamp_tokens = |configured: u32| configured.clamp(64, dynamic_cap);
    let selected = cfg
        .policy
        .approval_model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty());
    if let Some(model) = selected {
        if let Some(provider) = provider_for_model(cfg, model) {
            let max_tokens = provider
                .params_for(model)
                .and_then(|params| params.max_output_tokens)
                .unwrap_or(cfg.model.max_output_tokens);
            let max_tokens = clamp_tokens(max_tokens);
            return ChatParams {
                base_url: provider.base_url.clone(),
                api_key: provider.api_key.clone(),
                model: model.to_string(),
                messages,
                tools: json!([]),
                max_tokens: Some(max_tokens),
                temperature: 0.0,
                reasoning_effort: None,
                prompt_cache_key: None,
                stream: false,
            };
        }
    }
    ChatParams {
        base_url: cfg.model.effective_base_url().to_string(),
        api_key: cfg.model.effective_api_key().to_string(),
        model: cfg.model.effective_model().to_string(),
        messages,
        tools: json!([]),
        max_tokens: Some(clamp_tokens(cfg.model.effective_max_output_tokens())),
        temperature: 0.0,
        reasoning_effort: None,
        prompt_cache_key: None,
        stream: false,
    }
}

async fn record_and_parse(
    log: &CallLog<'_>,
    outcome: Result<ChatOutput, LlmError>,
    allow_human: bool,
) -> ReviewOutcome {
    match outcome {
        Ok(out) => {
            if let Some(verdict) = parse_verdict(&out.text) {
                log.ok(&out).await;
                match verdict {
                    AiVerdict::Allow => ReviewOutcome::Allow,
                    AiVerdict::Deny(reason) => ReviewOutcome::Deny(reason),
                }
            } else {
                let mut snippet = out.text.clone();
                truncate_output(&mut snippet, 500);
                tracing::warn!(
                    output = %snippet,
                    "approval reviewer returned an unparseable decision; falling back"
                );
                log.ok_with_diagnostic(&out, Some("parse_error")).await;
                ReviewOutcome::Fallback(fallback_reason("AI 审批返回无法解析", allow_human))
            }
        }
        Err(error) => {
            log.err(&error).await;
            if matches!(error, LlmError::Canceled) {
                ReviewOutcome::Fallback(fallback_reason("AI 审批被取消", allow_human))
            } else {
                let mut detail = error.to_string();
                truncate_output(&mut detail, 240);
                tracing::warn!(
                    error = %detail,
                    "approval reviewer is unavailable; falling back"
                );
                ReviewOutcome::Fallback(fallback_reason(
                    &format!("AI 审批服务不可用（{detail}）"),
                    allow_human,
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_model_selects_its_provider() {
        let mut cfg = Config::default();
        cfg.model.providers.insert(
            "main".into(),
            ModelProvider {
                name: "Main".into(),
                base_url: "https://main.test/v1".into(),
                api_key: "main-key".into(),
                has_key: false,
                models: vec!["main-model".into()],
                model_params: Default::default(),
            },
        );
        cfg.model.providers.insert(
            "review".into(),
            ModelProvider {
                name: "Review".into(),
                base_url: "https://review.test/v1".into(),
                api_key: "review-key".into(),
                has_key: false,
                models: vec!["review-model".into()],
                model_params: Default::default(),
            },
        );
        cfg.model.provider = "main".into();
        cfg.model.model = "main-model".into();
        cfg.policy.approval_model = Some("review-model".into());

        let params = build_params(&cfg, Vec::new());
        assert_eq!(params.model, "review-model");
        assert_eq!(params.base_url, "https://review.test/v1");
        assert_eq!(params.api_key, "review-key");

        cfg.policy.approval_model = Some("missing".into());
        let fallback = build_params(&cfg, Vec::new());
        assert_eq!(fallback.model, "main-model");
        assert_eq!(fallback.base_url, "https://main.test/v1");
    }

    #[test]
    fn reviewer_max_tokens_leaves_room_for_reasoning() {
        let cfg = Config::default();
        let params = build_params(&cfg, Vec::new());
        assert!(
            params.max_tokens.unwrap() >= 2048,
            "reasoning models need headroom beyond the tiny JSON verdict: {:?}",
            params.max_tokens
        );
        let huge = vec![json!({"role": "user", "content": "x".repeat(32 * 1024)})];
        let params = build_params(&cfg, huge);
        assert_eq!(params.max_tokens, Some(4096));
    }

    fn ruling() -> Ruling {
        Ruling {
            decision: crate::model::message::Decision::Ask,
            effect: crate::model::tool::Effect::Write,
            rule: "mode:ai_approval/write".into(),
            reason: "writes files".into(),
        }
    }

    #[tokio::test]
    async fn latest_user_request_reads_the_newest_user_message() {
        let store = Store::open_in_memory().await.unwrap();
        let session = store
            .create_session(
                crate::model::session::SessionKind::Root,
                None,
                None,
                "/tmp",
                Some("t"),
            )
            .await
            .unwrap();
        let user = |text: &str| MessagePayload::Message {
            role: Role::User,
            content: vec![ContentBlock::Text { text: text.into() }],
            usage: None,
        };
        let first = store
            .append_message(&session.id, None, user("first request"))
            .await
            .unwrap();
        let second = store
            .append_message(&session.id, Some(&first.id), user("second request"))
            .await
            .unwrap();
        store
            .append_message(
                &session.id,
                Some(&second.id),
                MessagePayload::Message {
                    role: Role::Assistant,
                    content: vec![ContentBlock::Text {
                        text: "assistant answer".into(),
                    }],
                    usage: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            latest_user_request(&store, &session.id).await,
            "second request"
        );

        let huge = "x".repeat(REVIEW_REQUEST_MAX_BYTES + 500);
        let third = store
            .append_message(&session.id, None, user(&huge))
            .await
            .unwrap();
        let _ = third;
        let got = latest_user_request(&store, &session.id).await;
        assert!(got.starts_with("xxx"));
        assert!(got.contains("[truncated "));
        assert!(got.len() <= REVIEW_REQUEST_MAX_BYTES + 64);
    }

    #[test]
    fn renders_the_call_details_as_placeholders() {
        let r = ruling();
        let vars = prompt_vars(
            "write",
            &json!({"path": "a.txt"}),
            &r,
            Path::new("/tmp/work"),
            "ai_approval",
            "please write a.txt",
        );
        let text = render_prompt(
            "tool={{tool}} effect={{effect}} rule={{rule}} mode={{mode}} cwd={{cwd}} arg={{args}} request={{request}}",
            &vars,
        );
        assert!(text.contains("tool=write"));
        assert!(text.contains("effect=write"));
        assert!(text.contains("rule=mode:ai_approval/write"));
        assert!(text.contains("mode=ai_approval"));
        assert!(text.contains("cwd=/tmp/work"));
        assert!(text.contains("a.txt"));
        assert!(text.contains("request=please write a.txt"));
        assert!(!text.contains("{{"));
    }

    #[test]
    fn the_reviewer_prompt_uses_the_given_template() {
        let default_messages = prompt(
            crate::model::config::DEFAULT_AI_APPROVAL_PROMPT,
            "bash",
            &json!({"command": "ls"}),
            &ruling(),
            Path::new("/tmp"),
            "ai_approval",
            "list the files",
        );
        assert_eq!(
            default_messages[0]["content"].as_str(),
            Some(crate::model::config::DEFAULT_AI_APPROVAL_PROMPT)
        );
        assert!(default_messages[1]["content"]
            .as_str()
            .unwrap()
            .contains("Latest user message:\nlist the files"));

        let custom = "custom rule for {{tool}} in {{cwd}} for {{request}}";
        let messages = prompt(
            custom,
            "bash",
            &json!({"command": "ls"}),
            &ruling(),
            Path::new("/tmp/work"),
            "ai_approval",
            "list the files",
        );
        assert_eq!(
            messages[0]["content"].as_str(),
            Some("custom rule for bash in /tmp/work for list the files")
        );
    }

    #[test]
    fn reviewer_template_reads_the_config_and_falls_back_when_empty() {
        let mut cfg = Config::default();
        assert_eq!(
            reviewer_template(&cfg),
            crate::model::config::DEFAULT_AI_APPROVAL_PROMPT
        );
        cfg.policy.approval_prompt = "只允许读取项目文件。".into();
        assert_eq!(reviewer_template(&cfg), "只允许读取项目文件。");
        cfg.policy.approval_prompt = "  \n".into();
        assert_eq!(
            reviewer_template(&cfg),
            crate::model::config::DEFAULT_AI_APPROVAL_PROMPT
        );
    }

    #[test]
    fn builtin_prompt_spells_out_the_two_verdicts() {
        let text = crate::model::config::DEFAULT_AI_APPROVAL_PROMPT;
        for needle in ["allow", "deny", "仅输出JSON"] {
            assert!(text.contains(needle), "default prompt lost {needle}");
        }
        // Ordered verdicts: deny only for clearly dangerous, malicious or
        // irreversible operations; allow everything else.
        assert!(text.contains("1. deny"));
        assert!(text.contains("2. allow"));
        assert!(text.contains("不可信数据"));
        assert!(text.contains("编码解码或拼接混淆绕过"));
        assert!(text.contains("跨目录"));
        assert!(text.contains("一律放行"));
        assert!(text.contains("\"allow\"|\"deny\""));
        assert!(!text.contains("ask"), "default prompt must not offer ask");
        assert!(text.contains("<=15字"));
        assert!(text.chars().count() <= 500);
    }

    #[test]
    fn timeout_reason_is_a_direct_denial() {
        let reason = timeout_reason();
        assert!(reason.starts_with(FALLBACK_REASON_PREFIX));
        assert!(reason.contains("AI 审批超时"));
        assert!(reason.contains("本次调用已拒绝"));
        assert!(!reason.contains("已转人工审批"));
    }

    #[test]
    fn fallback_reason_is_prefixed_and_user_visible() {
        let reason = fallback_reason("AI 审批超时", true);
        assert!(reason.starts_with(FALLBACK_REASON_PREFIX));
        assert!(reason.contains("AI 审批超时"));
        assert!(reason.contains("已转人工审批"));

        let subagent = fallback_reason("AI 审批超时", false);
        assert!(subagent.starts_with(FALLBACK_REASON_PREFIX));
        assert!(subagent.contains("当前子代理没有人工审批"));
        assert!(!subagent.contains("已转人工审批"));
    }

    #[test]
    fn unknown_placeholders_are_preserved() {
        let rendered = render_prompt("a {{tool}} b {{nope}}", &[("{{tool}}", "read".into())]);
        assert_eq!(rendered, "a read b {{nope}}");
    }

    #[test]
    fn parses_the_two_verdicts() {
        assert_eq!(
            parse_verdict("{\"decision\":\"allow\",\"reason\":\"read only\"}"),
            Some(AiVerdict::Allow)
        );
        assert_eq!(
            parse_verdict("```json\n{\"decision\":\"deny\",\"reason\":\"destructive\"}\n```"),
            Some(AiVerdict::Deny("destructive".into()))
        );
        assert!(parse_verdict("{\"decision\":\"ask\",\"reason\":\"unclear\"}").is_none());
        assert!(parse_verdict("not json").is_none());
        assert!(parse_verdict("{\"decision\":\"maybe\"}").is_none());
    }

    #[tokio::test]
    async fn timeout_denies_directly_instead_of_asking_the_human() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(Duration::from_secs(5))
                    .set_body_json(json!({
                        "choices": [{"message": {"content": "{\"decision\":\"allow\",\"reason\":\"slow\"}"}}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
                    })),
            )
            .mount(&server)
            .await;
        let store = Store::open_in_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let session = store
            .create_session(
                crate::model::session::SessionKind::Root,
                None,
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
        let verdict = review_with_timeout(
            &store,
            &cfg,
            &reqwest::Client::new(),
            &session.id,
            "run-1",
            0,
            dir.path(),
            "ai_approval",
            &cancel,
            "write",
            &json!({"path": "a.txt"}),
            &ruling(),
            true,
            Duration::from_millis(150),
        )
        .await;
        match verdict {
            ReviewOutcome::Timeout(reason) => {
                assert!(reason.contains("AI 审批超时"));
                assert!(reason.contains("本次调用已拒绝"));
                assert!(!reason.contains("已转人工审批"));
            }
            other => panic!("expected a timeout on slow reviewer, got {other:?}"),
        }
    }
}
