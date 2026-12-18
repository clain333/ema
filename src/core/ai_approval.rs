//! Model-based approval for tool calls that policy marked `Ask`.
//!
//! `policy.mode = ai_approval` routes every non-whitelisted call here. This is
//! still a guard, not a security boundary. The model only sees one proposed
//! call and picks one of three verdicts: allow it, deny it directly, or hand
//! it back to the user for manual approval. When no human approval is
//! available (sub-agents), any `Ask` or transport/parse failure becomes a
//! direct denial instead.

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
/// instead of looking like an ordinary reviewer `ask` verdict.
pub const FALLBACK_REASON_PREFIX: &str = "AI 审批降级：";

fn fallback_reason(detail: &str, allow_human: bool) -> String {
    if allow_human {
        format!("{FALLBACK_REASON_PREFIX}{detail}，已转人工审批，请自行判断是否允许。")
    } else {
        format!("{FALLBACK_REASON_PREFIX}{detail}，当前子代理没有人工审批，本次调用已拒绝。")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiVerdict {
    Allow,
    /// Direct refusal: the call fails without asking the human.
    Deny(String),
    /// Hand the call back to the human approval bar, or deny it when no
    /// human approval is available.
    Ask(String),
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
        "ask" => Some(AiVerdict::Ask(if reason.is_empty() {
            "the approval reviewer asked the user to decide".into()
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
    allow_human: bool,
) -> Vec<Value> {
    let vars = prompt_vars(tool, args, ruling, cwd, mode, request);
    let mut system = render_prompt(template, &vars);
    if !allow_human {
        system.push_str("\n\n当前运行没有人工审批：不要选择 ask；无法放行时直接选择 deny。");
    }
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

/// Ask the configured model to pre-approve one tool call. `Allow` runs the
/// call directly; `Deny` fails it without asking the human; `Ask` and any
/// error/timeout fall back to the human approver when `allow_human` is true,
/// otherwise the caller denies the call.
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
) -> AiVerdict {
    let request = latest_user_request(store, session_id).await;
    let messages = prompt(
        reviewer_template(cfg),
        tool,
        args,
        ruling,
        cwd,
        mode,
        &request,
        allow_human,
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
        AI_APPROVAL_TIMEOUT,
        openai::chat(http, &params, cancel, &mut noop),
    )
    .await
    {
        Ok(outcome) => record_and_parse(&log, outcome, allow_human).await,
        Err(_) => {
            let error = LlmError::Transport("approval review timed out".into());
            log.err(&error).await;
            AiVerdict::Ask(fallback_reason("AI 审批超时", allow_human))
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
                max_tokens,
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
        max_tokens: clamp_tokens(cfg.model.effective_max_output_tokens()),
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
) -> AiVerdict {
    match outcome {
        Ok(out) => {
            if let Some(verdict) = parse_verdict(&out.text) {
                log.ok(&out).await;
                verdict
            } else {
                let mut snippet = out.text.clone();
                truncate_output(&mut snippet, 500);
                tracing::warn!(
                    output = %snippet,
                    "approval reviewer returned an unparseable decision; falling back"
                );
                log.ok_with_diagnostic(&out, Some("parse_error")).await;
                AiVerdict::Ask(fallback_reason("AI 审批返回无法解析", allow_human))
            }
        }
        Err(error) => {
            log.err(&error).await;
            if matches!(error, LlmError::Canceled) {
                AiVerdict::Ask(fallback_reason("AI 审批被取消", allow_human))
            } else {
                let mut detail = error.to_string();
                truncate_output(&mut detail, 240);
                tracing::warn!(
                    error = %detail,
                    "approval reviewer is unavailable; falling back"
                );
                AiVerdict::Ask(fallback_reason(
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
            params.max_tokens >= 2048,
            "reasoning models need headroom beyond the tiny JSON verdict: {}",
            params.max_tokens
        );
        let huge = vec![json!({"role": "user", "content": "x".repeat(32 * 1024)})];
        let params = build_params(&cfg, huge);
        assert_eq!(params.max_tokens, 4096);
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
            true,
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
            true,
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
    fn builtin_prompt_spells_out_the_three_verdicts() {
        let text = crate::model::config::DEFAULT_AI_APPROVAL_PROMPT;
        for needle in ["allow", "deny", "ask", "只输出 JSON"] {
            assert!(text.contains(needle), "default prompt lost {needle}");
        }
        // Three verdicts: deny is a direct refusal, while ask hands the call
        // back to the user for manual approval.
        assert!(text.contains("allow（通过）"));
        assert!(text.contains("deny（直接拒绝，不交回用户）"));
        assert!(text.contains("ask（交回用户审批）"));
        assert!(text.contains("默认选择"));
        assert!(text.contains("大量删除"));
        assert!(text.contains("发往外部"));
        assert!(text.contains("明确要求手动审批"));
        assert!(text.contains("\"allow\"|\"deny\"|\"ask\""));
        assert!(text.chars().count() <= 500);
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
    fn parses_all_three_verdicts() {
        assert_eq!(
            parse_verdict("{\"decision\":\"allow\",\"reason\":\"read only\"}"),
            Some(AiVerdict::Allow)
        );
        assert_eq!(
            parse_verdict("```json\n{\"decision\":\"deny\",\"reason\":\"destructive\"}\n```"),
            Some(AiVerdict::Deny("destructive".into()))
        );
        assert_eq!(
            parse_verdict("{\"decision\":\"ask\",\"reason\":\"unclear\"}"),
            Some(AiVerdict::Ask("unclear".into()))
        );
        assert!(parse_verdict("not json").is_none());
        assert!(parse_verdict("{\"decision\":\"maybe\"}").is_none());
    }
}
