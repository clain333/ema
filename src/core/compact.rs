//! Summary-only context compaction.
//!
//! Old tool exchanges are no longer hidden with synthetic `ContextEdit`
//! nodes. When the projected context reaches the configured threshold, the
//! entire visible context (any earlier summary plus raw messages) is sent to
//! the model once and replaced by a single new summary node.

use crate::core::compact_summarize::summarize;
use crate::model::config::Config;
use crate::model::ids::MessageId;
use crate::model::message::{
    estimate_tokens, ChatMessage, CompactionKind, Message, MessagePayload, Role,
};
use crate::model::session::Session;
use crate::store::projection::project_slice;
use crate::store::Store;
use tokio_util::sync::CancellationToken;

pub const SUMMARY_PROMPT: &str = r#"你是 EMA 上下文压缩助手。将「已有摘要（如有）」与「新增对话/工具记录」合并为最新增量状态快照。严禁输出前言、解释或代码块围栏。
核心规则：
- 严禁把读过的文件内容和命令结果压成“已查看某文件”等空话；必须保留防重读的事实锚点。
- 若含旧摘要：被推翻决策直接覆盖，已解决报错删除；未见返回结果的动作禁写入“进度”。
- 不重复 `AGENTS.md` 已有的静态约定、目录结构或命令，相关内容写“见 AGENTS.md”。
# 目标
- 当前任务目标、最新用户请求与硬约束。
# 进度
- 已完成动作、修改路径、关键命令与退出状态/核心输出。
# 事实锚点
- 已核对的文件路径、关键符号/函数/接口、行号范围、配置项与检索结论（短句，禁贴长源码）；无则写“无”。
# 注意事项
- 报错原文片段、风险、限制、未决阻塞、已排除的无效尝试（注明原因）；无则写“无”。
# 子agent
- 仅留未完成/未取回结果的子agent（任务名、占用文件/模块边界、状态）；已验收合并的仅留 1 行结论（含关键路径/行号）并丢弃过程日志；结论冲突写入“注意事项”；无则写“无”。
# 下一步
- 按优先级列可执行步骤（附最小必要读取目标，禁全量重读）。
要求：简洁中文条目；禁时间戳、轮次编号、随机 ID 或工具调用 ID；无内容保留标题写“无”。"#;

/// Previous built-in summary prompt, still stored in existing databases. The
/// v67 migration deletes rows that still equal this exact text so they fall
/// back to the new built-in default.
pub(crate) const PREVIOUS_SUMMARY_PROMPT: &str = r#"你是一名上下文压缩助手。请阅读下面的对话记录，将其压缩为一份供后续 AI 继续工作的结构化摘要。

严格按以下 Markdown 格式输出，不要输出任何前言、解释或代码块围栏：

# 目标
- 当前任务目标、最新用户请求与必须遵守的用户约束。

# 进度
- 已完成的关键工作、修改或涉及的文件路径、执行过的关键命令及其结果、已确认的关键事实与决策。

# 注意事项
- 关键错误、风险、限制、未决问题与阻塞项；没有则写“无”。

# 子agent
- 已派发或需要派发的子agent/子任务、各自职责与当前状态；没有则写“无”。

# 下一步
- 按优先级列出后续可执行的具体步骤。

要求：
- 只记录当前对话和任务状态，不要重复 AGENTS.md 中已有的项目约定、目录结构、构建命令或长期进度；如相关，写“见 AGENTS.md”。
- 保留最新用户请求、文件路径、关键命令与报错、关键决策、下一步和阻塞项，尽量具体、可直接执行。
- 使用简洁的中文条目，避免空话和重复；不要包含时间戳、轮次编号、随机 ID 或工具调用 ID。
- 如果某一部分没有内容，保留该标题并写“无”。"#;

fn rendered_summary(summary: &str) -> String {
    format!("以下是较早对话的压缩摘要：\n\n{summary}")
}

fn rendered_summary_tokens(summary: &str) -> usize {
    estimate_tokens(&rendered_summary(summary)) + 4
}

/// Active summary chain, in order. Legacy compaction rows reset the chain to a
/// single checkpoint; incremental summaries append; full-context compaction
/// nodes (including legacy merge nodes) replace it.
pub fn active_summaries(path: &[Message]) -> Vec<String> {
    let mut active: Vec<String> = Vec::new();
    for m in path {
        if let MessagePayload::Compaction {
            summary,
            compaction_kind,
            ..
        } = &m.payload
        {
            match compaction_kind {
                None => {
                    active.clear();
                    active.push(summary.clone());
                }
                Some(CompactionKind::Summary) => active.push(summary.clone()),
                Some(CompactionKind::Merge) | Some(CompactionKind::Full) => {
                    active.clear();
                    active.push(summary.clone());
                }
            }
        }
    }
    active
}

/// Replace inline base64 data URLs with a short placeholder before sending
/// the transcript to the summarizer. The summarizer only needs to know an
/// image was present, not its raw bytes.
fn redact_data_urls(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len().min(4096));
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"data:") {
            if let Some(rel) = s[i..].find(";base64,") {
                if (5..=128).contains(&rel) {
                    let mime = &s[i + 5..i + rel];
                    let header_end = i + rel + ";base64,".len();
                    let mut j = header_end;
                    while j < bytes.len()
                        && (bytes[j].is_ascii_alphanumeric()
                            || matches!(bytes[j], b'+' | b'/' | b'='))
                    {
                        j += 1;
                    }
                    if j > header_end {
                        out.push_str(&format!(
                            "[image data: {mime} ({} base64 chars)]",
                            j - header_end
                        ));
                        i = j;
                        continue;
                    }
                }
            }
        }
        if let Some(ch) = s[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn transcript_from_projected(messages: &[ChatMessage]) -> String {
    let mut out = String::new();
    for m in messages {
        let role = match m.role {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
            Role::System => "system",
        };
        out.push_str(&format!("{role}: {}\n", redact_data_urls(&m.content)));
        for c in &m.tool_calls {
            out.push_str(&format!("{role} called {} {}\n", c.name, c.arguments));
        }
    }
    out
}

fn compact_model(cfg: &Config) -> String {
    cfg.context
        .compact_model
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| cfg.model.effective_model().to_string())
}

/// Result of one compaction step. `message` is the new compaction node used
/// for the UI event; `leaf_message_id` is the final session leaf (which can be
/// later than the compaction node when pending messages were preserved).
pub struct CompactionOutcome {
    pub message: Message,
    pub leaf_message_id: MessageId,
}

/// One compaction step: once the projection exceeds `compact_at`, send the
/// entire visible context to the model and replace it with a single summary.
#[allow(clippy::too_many_arguments)]
pub async fn maybe_compact(
    store: &Store,
    cfg: &Config,
    http: &reqwest::Client,
    session: &Session,
    path: &[Message],
    system_tokens: usize,
    observed_prompt_tokens: usize,
    run_id: &str,
    turn: u32,
    cancel: &CancellationToken,
) -> Result<Option<CompactionOutcome>, String> {
    if path.is_empty() {
        return Ok(None);
    }
    let proj = project_slice(path).map_err(|e| e.to_string())?;
    // The provider-reported prompt size is a lower bound on the next request
    // and catches tokenizer mismatches (base64, tool schemas, images, ...).
    let tokens = (system_tokens + proj.token_estimate).max(observed_prompt_tokens);
    let window = context_window(cfg);
    let compact_threshold = (window as f32 * cfg.context.compact_at) as usize;
    if tokens < compact_threshold {
        return Ok(None);
    }
    // Send everything the model currently sees: earlier summaries and all
    // visible raw messages in one request.
    let body = transcript_from_projected(&proj.messages);
    if body.trim().is_empty() {
        return Ok(None);
    }
    let model = compact_model(cfg);
    let Some(summary) = summarize(
        store,
        cfg,
        http,
        session,
        &model,
        cfg.context
            .compact_prompt
            .as_deref()
            .unwrap_or(SUMMARY_PROMPT),
        &body,
        turn,
        cancel,
    )
    .await?
    else {
        return Ok(None);
    };
    let tokens_after = system_tokens + rendered_summary_tokens(&summary);
    let boundary = path
        .last()
        .map(|m| m.id.clone())
        .ok_or_else(|| "message path is empty".to_string())?;
    let payload = MessagePayload::Compaction {
        summary,
        first_kept_message_id: boundary,
        tokens_before: tokens,
        tokens_after,
        cache_miss_expected: true,
        compaction_kind: Some(CompactionKind::Full),
    };
    let leaf = path.last().map(|m| m.id.clone());
    let msg = store
        .append_message(&session.id, leaf.as_ref(), payload)
        .await
        .map_err(|e| e.to_string())?;
    let leaf_id = msg.id.clone();
    let _ = run_id;
    Ok(Some(CompactionOutcome {
        message: msg,
        leaf_message_id: leaf_id,
    }))
}

/// Prefer the active model's context window; fall back to the global setting.
pub fn context_window(cfg: &Config) -> usize {
    cfg.model
        .context_window_for(cfg.model.effective_model())
        .map(|window| window as usize)
        .unwrap_or(cfg.context.window)
        .max(1)
}

fn tokens_now(system_tokens: usize, path: &[Message]) -> usize {
    let body = project_slice(path)
        .map(|p| p.token_estimate)
        .unwrap_or_default();
    system_tokens + body
}

pub fn over_threshold(
    cfg: &Config,
    system_tokens: usize,
    path: &[Message],
    observed_prompt_tokens: usize,
) -> bool {
    let threshold = (context_window(cfg) as f32 * cfg.context.compact_at) as usize;
    tokens_now(system_tokens, path).max(observed_prompt_tokens) >= threshold
}

/// Hard safety limit: the model context window itself, used only to decide
/// whether a run must stop after compaction can no longer shrink the context.
pub fn over_window(
    cfg: &Config,
    system_tokens: usize,
    path: &[Message],
    observed_prompt_tokens: usize,
) -> bool {
    tokens_now(system_tokens, path).max(observed_prompt_tokens) >= context_window(cfg)
}

/// Run one compaction step at a turn boundary. There is no cooldown or
/// per-run cap; the run loop repeats this (bounded within one turn) while
/// summarizing still makes sense.
#[allow(clippy::too_many_arguments)]
pub async fn compact_turn(
    store: &Store,
    cfg: &Config,
    http: &reqwest::Client,
    session: &Session,
    path: &[Message],
    system_tokens: usize,
    observed_prompt_tokens: usize,
    run_id: &str,
    turn: u32,
    cancel: &CancellationToken,
) -> Option<CompactionOutcome> {
    match maybe_compact(
        store,
        cfg,
        http,
        session,
        path,
        system_tokens,
        observed_prompt_tokens,
        run_id,
        turn,
        cancel,
    )
    .await
    {
        Ok(msg) => msg,
        Err(e) => {
            tracing::warn!(error = %e, "compaction skipped");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::{MessageId, SessionId};
    use crate::model::message::ContentBlock;

    fn user(id: &str) -> Message {
        Message {
            id: MessageId::from_db(id.into()),
            session_id: SessionId::from_db("s".into()),
            parent_id: None,
            kind: "message".into(),
            payload: MessagePayload::Message {
                role: Role::User,
                content: vec![ContentBlock::Text { text: id.into() }],
                usage: None,
            },
            created_at: 0,
        }
    }

    fn compaction(id: &str, summary: &str, kind: Option<CompactionKind>) -> Message {
        Message {
            id: MessageId::from_db(id.into()),
            session_id: SessionId::from_db("s".into()),
            parent_id: None,
            kind: "compaction".into(),
            payload: MessagePayload::Compaction {
                summary: summary.into(),
                first_kept_message_id: MessageId::from_db(id.into()),
                tokens_before: 1000,
                tokens_after: 100,
                cache_miss_expected: true,
                compaction_kind: kind,
            },
            created_at: 0,
        }
    }

    #[test]
    fn per_model_context_window_overrides_global() {
        let mut cfg = Config::default();
        cfg.context.window = 1_000;
        assert_eq!(context_window(&cfg), 1_000);

        let mut params = std::collections::BTreeMap::new();
        params.insert(
            "gpt-4.1".into(),
            crate::model::config::ModelParams {
                context_window: Some(10_000),
                ..Default::default()
            },
        );
        cfg.model.providers.insert(
            "openai".into(),
            crate::model::config::ModelProvider {
                name: "OpenAI".into(),
                base_url: "https://example.test/v1".into(),
                api_key: String::new(),
                has_key: false,
                models: vec!["gpt-4.1".into()],
                model_params: params,
            },
        );
        cfg.model.provider = "openai".into();
        cfg.model.model = "gpt-4.1".into();
        assert_eq!(context_window(&cfg), 10_000);
    }

    #[test]
    fn threshold_uses_compact_at_without_cooldown() {
        let mut cfg = Config::default();
        cfg.context.window = 1_000;
        cfg.context.compact_at = 0.5;
        assert!(!over_threshold(&cfg, 0, &[user("small")], 0));
        let mut large = user("large");
        if let MessagePayload::Message { content, .. } = &mut large.payload {
            content.push(ContentBlock::Text {
                text: "x".repeat(3_000),
            });
        }
        assert!(over_threshold(&cfg, 0, &[large.clone()], 0));
        assert!(!over_window(&cfg, 0, &[large.clone()], 0));
        // Provider-reported prompt tokens trigger compaction even when the
        // local heuristic estimate is far below the threshold.
        assert!(over_threshold(&cfg, 0, &[user("small")], 600));
        assert!(over_window(&cfg, 0, &[user("small")], 1000));
    }

    #[test]
    fn active_summary_chain_tracks_full_and_legacy_nodes() {
        let msgs = vec![
            user("a"),
            compaction("c1", "first", Some(CompactionKind::Summary)),
            user("b"),
            compaction("c2", "second", Some(CompactionKind::Summary)),
            compaction("c3", "full", Some(CompactionKind::Full)),
            user("c"),
        ];
        assert_eq!(active_summaries(&msgs), vec!["full".to_string()]);
        let proj = project_slice(&msgs).unwrap();
        assert_eq!(proj.messages.len(), 2);
        assert!(proj.messages[0].content.contains("full"));
        assert_eq!(proj.messages[1].content, "c");

        let legacy = vec![
            user("a"),
            compaction("keep", "old", None),
            user("b"),
            compaction("c2", "new", Some(CompactionKind::Summary)),
        ];
        assert_eq!(
            active_summaries(&legacy),
            vec!["old".to_string(), "new".to_string()]
        );
    }

    #[test]
    fn full_context_body_includes_prior_summary_and_messages() {
        let msgs = vec![
            user("a"),
            compaction("c1", "earlier summary", Some(CompactionKind::Full)),
            user("b"),
        ];
        let proj = project_slice(&msgs).unwrap();
        let body = transcript_from_projected(&proj.messages);
        assert!(body.contains("earlier summary"));
        assert!(body.contains("user: b"));
    }

    #[test]
    fn summary_prompt_has_required_sections() {
        assert!(SUMMARY_PROMPT.contains("AGENTS.md"));
        for heading in [
            "# 目标",
            "# 进度",
            "# 事实锚点",
            "# 注意事项",
            "# 子agent",
            "# 下一步",
        ] {
            assert!(SUMMARY_PROMPT.contains(heading), "missing {heading}");
        }
        assert!(SUMMARY_PROMPT.contains("增量状态快照"));
        assert!(SUMMARY_PROMPT.contains("严禁把读过的文件内容和命令结果压成"));
        assert!(SUMMARY_PROMPT.contains("禁贴长源码"));
        assert!(SUMMARY_PROMPT.contains("已排除的无效尝试"));
        assert!(SUMMARY_PROMPT.contains("禁全量重读"));
        assert!(!SUMMARY_PROMPT.contains("严格按以下 Markdown 格式输出"));
    }

    #[test]
    fn transcript_redacts_inline_image_data_urls() {
        let payload = "A".repeat(4000);
        let raw = format!("before data:image/png;base64,{payload} after");
        let redacted = redact_data_urls(&raw);
        assert!(redacted.starts_with("before "));
        assert!(redacted.ends_with(" after"));
        assert!(redacted.contains("[image data: image/png (4000 base64 chars)]"));
        assert!(!redacted.contains("AAAA"));
        assert!(redacted.len() < 100);
    }
}
