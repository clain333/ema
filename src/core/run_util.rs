//! Small pure helpers shared by the agent loop.

use crate::core::run::RunOptions;
use crate::model::config::Config;
use crate::model::event::EmaEvent;
use crate::model::event::RunEndReason;
use crate::model::ids::{CallId, MessageId, RunId};
use crate::model::message::{ContentBlock, Message, MessagePayload, Role, Usage};
use crate::model::session::Session;
use crate::model::tool::Effect;
use crate::policy::{bash_effect, Subject};
use crate::store::projection::{project_slice, MISSING_TOOL_RESULT};
use crate::store::Store;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

pub async fn load_path(
    store: &Store,
    session: &Session,
    leaf: Option<&MessageId>,
) -> Result<Vec<crate::model::message::Message>, crate::store::StoreError> {
    match leaf {
        Some(id) => store.path_to_leaf(&session.id, id).await,
        None => Ok(Vec::new()),
    }
}

/// Close trailing assistant tool calls that never received a result (for
/// example because the previous process was stopped while a tool was running).
/// Returns the new leaf when synthetic failed results were appended.
pub async fn repair_trailing_tool_calls(
    store: &Store,
    session: &Session,
    leaf: Option<&MessageId>,
) -> Result<Option<MessageId>, crate::store::StoreError> {
    let Some(leaf_id) = leaf else {
        return Ok(None);
    };
    let path = store.path_to_leaf(&session.id, leaf_id).await?;
    let mut results_after: Vec<CallId> = Vec::new();
    let mut assistant_calls: Option<Vec<CallId>> = None;
    for message in path.iter().rev() {
        match &message.payload {
            MessagePayload::ToolResult { call_id, .. } => {
                results_after.push(call_id.clone());
            }
            MessagePayload::Message {
                role: Role::Assistant,
                content,
                ..
            } => {
                let calls: Vec<CallId> = content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::ToolCall { id, .. } => Some(id.clone()),
                        _ => None,
                    })
                    .collect();
                if !calls.is_empty() {
                    assistant_calls = Some(calls);
                }
                break;
            }
            MessagePayload::Message { .. } => break,
            MessagePayload::ModelChange { .. }
            | MessagePayload::ReasoningEffortChange { .. }
            | MessagePayload::Compaction { .. }
            | MessagePayload::ContextEdit { .. }
            | MessagePayload::Custom { .. }
            | MessagePayload::Provenance { .. } => {}
        }
    }
    let Some(calls) = assistant_calls else {
        return Ok(None);
    };
    let missing: Vec<CallId> = calls
        .into_iter()
        .filter(|id| !results_after.contains(id))
        .collect();
    if missing.is_empty() {
        return Ok(None);
    }
    let payloads: Vec<MessagePayload> = missing
        .into_iter()
        .map(|call_id| MessagePayload::ToolResult {
            call_id,
            output: MISSING_TOOL_RESULT.to_string(),
            prompt_output: None,
            ok: false,
            duration_ms: 0,
            timeout_ms: 0,
        })
        .collect();
    let appended = store.append_messages(&session.id, leaf, payloads).await?;
    Ok(appended.last().map(|message| message.id.clone()))
}

pub fn tool_effect(name: &str, args: &Value, cfg: &Config, declared: Effect) -> Effect {
    if name == "bash" {
        if let Some(cmd) = args.get("command").and_then(|v| v.as_str()) {
            return bash_effect(cmd, &cfg.tools.readonly_commands);
        }
        return Effect::Exec;
    }
    declared
}

pub fn subject_for<'a>(name: &'a str, args: &'a Value) -> Subject<'a> {
    match name {
        "bash" => args
            .get("command")
            .and_then(|v| v.as_str())
            .map(Subject::Command)
            .unwrap_or(Subject::Tool(name)),
        _ => Subject::Tool(name),
    }
}

pub fn truncate_raw(raw: &str, max: usize) -> String {
    let max = max.max(1);
    if raw.len() <= max {
        return raw.to_string();
    }
    let mut cut = max;
    while cut > 0 && !raw.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n[truncated {} bytes]", &raw[..cut], raw.len() - cut)
}

pub fn truncate_tool_output(s: &str) -> String {
    const MAX: usize = 64 * 1024;
    if s.len() <= MAX {
        return s.to_string();
    }
    let mut cut = MAX;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n[truncated {} bytes]", &s[..cut], s.len() - cut)
}

/// Rough prompt size used by the UI loop indicator.
pub fn prompt_tokens(system: &str, path: &[crate::model::message::Message]) -> usize {
    let Ok(p) = project_slice(path) else {
        return 0;
    };
    crate::model::message::estimate_tokens(system)
        + crate::model::message::estimate_messages_tokens(&p.messages)
}

impl RunOptions {
    pub fn new() -> Self {
        Self {
            run_id: RunId::new(),
            user_text: None,
            cancel: CancellationToken::new(),
            role_prompt: None,
            tools: None,
            depth: 0,
            images: Vec::new(),
            max_tokens: None,
            max_wall_clock_ms: None,
            limit_reason: RunEndReason::TimeLimit,
        }
    }
}

impl Default for RunOptions {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub run_id: RunId,
    pub reason: RunEndReason,
    pub error: Option<String>,
    pub turns: u32,
    pub usage: Usage,
    pub text: String,
}

pub fn finish(emit: &(dyn Fn(crate::model::event::EmaEvent) + Send + Sync), outcome: &RunOutcome) {
    emit(crate::model::event::EmaEvent::RunEnd {
        run_id: outcome.run_id.clone(),
        reason: outcome.reason,
        error: outcome.error.clone(),
    });
}

/// Build the UI event for a freshly written compaction message.
pub fn compaction_event(msg: &Message) -> Option<EmaEvent> {
    match &msg.payload {
        MessagePayload::Compaction {
            tokens_before,
            tokens_after,
            first_kept_message_id,
            ..
        } => Some(EmaEvent::Compaction {
            tokens_before: *tokens_before,
            tokens_after: *tokens_after,
            kept_from: first_kept_message_id.clone(),
        }),
        _ => None,
    }
}
