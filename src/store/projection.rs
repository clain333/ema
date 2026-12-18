//! Tree -> conversation projection. Pure: same input, same output.

use crate::model::ids::{CallId, MessageId};
use crate::model::message::{
    estimate_messages_tokens, ChatMessage, CompactionCheckpoint, CompactionKind, ContentBlock,
    ImagePart, Message, MessagePayload, Projection, Role, ToolCall,
};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectionError {
    #[error("message path is cyclic or too deep")]
    CycleDetected,
    #[error("leaf message not found in path")]
    LeafNotFound,
}

/// Synthetic failed result used when a persisted assistant tool call has no
/// matching `ToolResult` (for example because the process stopped mid-tool).
pub const MISSING_TOOL_RESULT: &str = "tool call was interrupted before a result was recorded";

fn missing_tool_message(call_id: &CallId) -> ChatMessage {
    ChatMessage {
        role: Role::Tool,
        content: format!("ERROR: {MISSING_TOOL_RESULT}\n(duration 0ms)"),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: Some(call_id.clone()),
        thinking: None,
    }
}

fn flush_missing_tool_results(out: &mut Vec<ChatMessage>, pending: &mut Vec<CallId>) {
    for call_id in pending.drain(..) {
        out.push(missing_tool_message(&call_id));
    }
}

/// Project the path `msgs` (root first) up to `leaf` into LLM chat messages.
pub fn project(msgs: &[Message], leaf: &MessageId) -> Result<Projection, ProjectionError> {
    let end = msgs
        .iter()
        .position(|m| &m.id == leaf)
        .ok_or(ProjectionError::LeafNotFound)?;
    project_slice(&msgs[..=end])
}

fn summary_message(summary: &str) -> ChatMessage {
    ChatMessage {
        role: Role::User,
        content: format!("以下是较早对话的压缩摘要：\n\n{summary}"),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        thinking: None,
    }
}

/// Project an already truncated path. Legacy incremental summaries form an
/// ordered active summary chain; full-context compaction nodes (and legacy
/// merge nodes) replace the chain; rows with no `compaction_kind` keep the
/// original single-checkpoint behavior.
pub fn project_slice(msgs: &[Message]) -> Result<Projection, ProjectionError> {
    let mut checkpoint: Option<CompactionCheckpoint> = None;
    let mut active_summaries: Vec<String> = Vec::new();
    let mut start = 0usize;
    for (idx, m) in msgs.iter().enumerate() {
        if let MessagePayload::Compaction {
            summary,
            first_kept_message_id,
            tokens_before,
            tokens_after,
            compaction_kind,
            ..
        } = &m.payload
        {
            checkpoint = Some(CompactionCheckpoint {
                summary: summary.clone(),
                first_kept_message_id: first_kept_message_id.clone(),
                tokens_before: *tokens_before,
                tokens_after: *tokens_after,
            });
            match compaction_kind {
                None => {
                    // Legacy single checkpoint: drop everything before the
                    // recorded kept message and render just this summary.
                    active_summaries.clear();
                    active_summaries.push(summary.clone());
                    start = msgs
                        .iter()
                        .position(|item| &item.id == first_kept_message_id)
                        .unwrap_or(0);
                }
                Some(CompactionKind::Summary) => {
                    active_summaries.push(summary.clone());
                    start = idx + 1;
                }
                Some(CompactionKind::Merge) | Some(CompactionKind::Full) => {
                    active_summaries.clear();
                    active_summaries.push(summary.clone());
                    start = idx + 1;
                }
            }
        }
    }

    // Cheap context edits remove individual tool results from the prompt.
    let mut removed: HashSet<MessageId> = HashSet::new();
    for m in msgs {
        if let MessagePayload::ContextEdit {
            removed_message_ids,
        } = &m.payload
        {
            for id in removed_message_ids {
                removed.insert(id.clone());
            }
        }
    }

    let mut out: Vec<ChatMessage> = Vec::new();
    let mut pending_calls: Vec<CallId> = Vec::new();
    for summary in &active_summaries {
        out.push(summary_message(summary));
    }

    for m in &msgs[start..] {
        if removed.contains(&m.id) {
            continue;
        }
        match &m.payload {
            MessagePayload::Message { role, content, .. } => {
                let mut text = String::new();
                let mut images = Vec::new();
                let mut tool_calls = Vec::new();
                let mut thinking: Option<String> = None;
                for block in content {
                    match block {
                        ContentBlock::Text { text: t } => {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(t);
                        }
                        ContentBlock::Image { mime, data } => images.push(ImagePart {
                            mime: mime.clone(),
                            data: data.clone(),
                        }),
                        ContentBlock::Thinking { text: t } => {
                            let buf = thinking.get_or_insert_with(String::new);
                            buf.push_str(t);
                        }
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                        } => tool_calls.push(ToolCall {
                            id: id.clone(),
                            name: name.clone(),
                            arguments: arguments.clone(),
                        }),
                    }
                }
                if text.is_empty() && images.is_empty() && tool_calls.is_empty() {
                    continue;
                }
                // A new conversational message closes any tool batch that was
                // left without results; the provider requires every call id
                // to have a matching tool message before the next turn.
                flush_missing_tool_results(&mut out, &mut pending_calls);
                let pending_ids: Vec<CallId> =
                    tool_calls.iter().map(|call| call.id.clone()).collect();
                out.push(ChatMessage {
                    role: *role,
                    content: text,
                    images,
                    tool_calls,
                    tool_call_id: None,
                    thinking,
                });
                if !pending_ids.is_empty() {
                    pending_calls = pending_ids;
                }
            }
            MessagePayload::ToolResult {
                call_id,
                output,
                prompt_output,
                ok,
                duration_ms,
                ..
            } => {
                if let Some(pos) = pending_calls.iter().position(|id| id == call_id) {
                    pending_calls.remove(pos);
                }
                let model_output = prompt_output.as_deref().unwrap_or(output);
                out.push(ChatMessage {
                    role: Role::Tool,
                    content: if *ok {
                        model_output.to_string()
                    } else {
                        format!("ERROR: {model_output}\n(duration {duration_ms}ms)")
                    },
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(call_id.clone()),
                    thinking: None,
                });
            }
            MessagePayload::ModelChange { .. }
            | MessagePayload::ReasoningEffortChange { .. }
            | MessagePayload::Compaction { .. }
            | MessagePayload::ContextEdit { .. }
            | MessagePayload::Custom { .. }
            | MessagePayload::Provenance { .. } => {}
        }
    }

    flush_missing_tool_results(&mut out, &mut pending_calls);
    let token_estimate = estimate_messages_tokens(&out);
    Ok(Projection {
        messages: out,
        checkpoint,
        token_estimate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::{CallId, SessionId};
    use crate::store::now_ms;

    fn msg(id: &str, payload: MessagePayload) -> Message {
        Message {
            id: MessageId::from_db(id.to_string()),
            session_id: SessionId::new(),
            parent_id: None,
            kind: payload.kind().to_string(),
            payload,
            created_at: now_ms(),
        }
    }

    fn user(text: &str) -> MessagePayload {
        MessagePayload::Message {
            role: Role::User,
            content: vec![ContentBlock::Text { text: text.into() }],
            usage: None,
        }
    }

    #[test]
    fn projects_text_and_tools() {
        let call = CallId::new();
        let msgs = vec![
            msg("00000000000000000000000000000001", user("hi")),
            msg(
                "00000000000000000000000000000002",
                MessagePayload::Message {
                    role: Role::Assistant,
                    content: vec![
                        ContentBlock::Text {
                            text: "running".into(),
                        },
                        ContentBlock::ToolCall {
                            id: call.clone(),
                            name: "bash".into(),
                            arguments: serde_json::json!({"command":"ls"}),
                        },
                    ],
                    usage: None,
                },
            ),
            msg(
                "00000000000000000000000000000003",
                MessagePayload::ToolResult {
                    call_id: call,
                    output: "a.txt".into(),
                    prompt_output: None,
                    ok: true,
                    duration_ms: 1,
                    timeout_ms: 0,
                },
            ),
        ];
        let leaf = msgs[2].id.clone();
        let p = project(&msgs, &leaf).unwrap();
        assert_eq!(p.messages.len(), 3);
        assert_eq!(p.messages[1].tool_calls.len(), 1);
        assert_eq!(p.messages[2].role, Role::Tool);
    }

    #[test]
    fn compaction_drops_prefix() {
        let keep = MessageId::from_db("00000000000000000000000000000003".into());
        let msgs = vec![
            msg("00000000000000000000000000000001", user("old")),
            msg(
                "00000000000000000000000000000002",
                MessagePayload::Compaction {
                    summary: "we did things".into(),
                    first_kept_message_id: keep.clone(),
                    tokens_before: 1000,
                    tokens_after: 100,
                    cache_miss_expected: true,
                    compaction_kind: None,
                },
            ),
            msg("00000000000000000000000000000003", user("new")),
        ];
        let p = project(&msgs, &keep).unwrap();
        assert!(p.checkpoint.is_some());
        assert_eq!(p.messages.len(), 2);
        assert!(p.messages[0].content.contains("we did things"));
        assert_eq!(p.messages[1].content, "new");
    }

    #[test]
    fn summary_chain_keeps_order_and_only_messages_after_last_summary() {
        let keep = MessageId::from_db("00000000000000000000000000000001".into());
        let msgs = vec![
            msg("00000000000000000000000000000001", user("old")),
            msg(
                "00000000000000000000000000000002",
                MessagePayload::Compaction {
                    summary: "first".into(),
                    first_kept_message_id: keep,
                    tokens_before: 1000,
                    tokens_after: 100,
                    cache_miss_expected: true,
                    compaction_kind: Some(CompactionKind::Summary),
                },
            ),
            msg("00000000000000000000000000000003", user("middle")),
            msg(
                "00000000000000000000000000000004",
                MessagePayload::Compaction {
                    summary: "second".into(),
                    first_kept_message_id: MessageId::from_db(
                        "00000000000000000000000000000003".into(),
                    ),
                    tokens_before: 1200,
                    tokens_after: 120,
                    cache_miss_expected: true,
                    compaction_kind: Some(CompactionKind::Summary),
                },
            ),
            msg("00000000000000000000000000000005", user("latest")),
        ];
        let leaf = msgs[4].id.clone();
        let p = project(&msgs, &leaf).unwrap();
        assert_eq!(p.messages.len(), 3);
        assert!(p.messages[0].content.contains("first"));
        assert!(p.messages[1].content.contains("second"));
        assert_eq!(p.messages[2].content, "latest");
    }

    #[test]
    fn merge_summary_replaces_the_whole_active_chain() {
        let msgs = vec![
            msg("00000000000000000000000000000001", user("old")),
            msg(
                "00000000000000000000000000000002",
                MessagePayload::Compaction {
                    summary: "first".into(),
                    first_kept_message_id: MessageId::from_db(
                        "00000000000000000000000000000001".into(),
                    ),
                    tokens_before: 1000,
                    tokens_after: 100,
                    cache_miss_expected: true,
                    compaction_kind: Some(CompactionKind::Summary),
                },
            ),
            msg(
                "00000000000000000000000000000003",
                MessagePayload::Compaction {
                    summary: "second".into(),
                    first_kept_message_id: MessageId::from_db(
                        "00000000000000000000000000000002".into(),
                    ),
                    tokens_before: 1200,
                    tokens_after: 120,
                    cache_miss_expected: true,
                    compaction_kind: Some(CompactionKind::Summary),
                },
            ),
            msg("00000000000000000000000000000004", user("between")),
            msg(
                "00000000000000000000000000000005",
                MessagePayload::Compaction {
                    summary: "merged".into(),
                    first_kept_message_id: MessageId::from_db(
                        "00000000000000000000000000000004".into(),
                    ),
                    tokens_before: 1400,
                    tokens_after: 130,
                    cache_miss_expected: true,
                    compaction_kind: Some(CompactionKind::Merge),
                },
            ),
            msg("00000000000000000000000000000006", user("after")),
        ];
        let leaf = msgs[5].id.clone();
        let p = project(&msgs, &leaf).unwrap();
        assert_eq!(p.messages.len(), 2);
        assert!(p.messages[0].content.contains("merged"));
        assert!(!p.messages[0].content.contains("first"));
        assert_eq!(p.messages[1].content, "after");
    }

    #[test]
    fn prompt_output_is_preferred_over_full_output() {
        let call = CallId::new();
        let msgs = vec![
            msg(
                "00000000000000000000000000000001",
                MessagePayload::Message {
                    role: Role::Assistant,
                    content: vec![ContentBlock::ToolCall {
                        id: call.clone(),
                        name: "bash".into(),
                        arguments: serde_json::json!({"command":"yes"}),
                    }],
                    usage: None,
                },
            ),
            msg(
                "00000000000000000000000000000002",
                MessagePayload::ToolResult {
                    call_id: call,
                    output: "FULL OUTPUT".into(),
                    prompt_output: Some("PREVIEW".into()),
                    ok: true,
                    duration_ms: 1,
                    timeout_ms: 0,
                },
            ),
        ];
        let p = project_slice(&msgs).unwrap();
        assert_eq!(p.messages[1].content, "PREVIEW");
    }

    #[test]
    fn context_edit_removes() {
        let removed = MessageId::from_db("00000000000000000000000000000002".into());
        let msgs = vec![
            msg("00000000000000000000000000000001", user("a")),
            msg(
                "00000000000000000000000000000002",
                MessagePayload::ToolResult {
                    call_id: CallId::new(),
                    output: "big".into(),
                    prompt_output: None,
                    ok: true,
                    duration_ms: 1,
                    timeout_ms: 0,
                },
            ),
            msg(
                "00000000000000000000000000000003",
                MessagePayload::ContextEdit {
                    removed_message_ids: vec![removed],
                },
            ),
            msg("00000000000000000000000000000004", user("b")),
        ];
        let leaf = msgs[3].id.clone();
        let p = project(&msgs, &leaf).unwrap();
        assert_eq!(p.messages.len(), 2);
    }

    #[test]
    fn missing_tool_results_are_synthesized_before_the_next_turn() {
        let call = CallId::new();
        let msgs = vec![
            msg("00000000000000000000000000000001", user("hi")),
            msg(
                "00000000000000000000000000000002",
                MessagePayload::Message {
                    role: Role::Assistant,
                    content: vec![ContentBlock::ToolCall {
                        id: call.clone(),
                        name: "bash".into(),
                        arguments: serde_json::json!({"command":"sleep 10"}),
                    }],
                    usage: None,
                },
            ),
            msg("00000000000000000000000000000003", user("continue")),
        ];
        let p = project_slice(&msgs).unwrap();
        assert_eq!(p.messages.len(), 4);
        assert_eq!(p.messages[1].role, Role::Assistant);
        assert_eq!(p.messages[2].role, Role::Tool);
        assert_eq!(p.messages[2].tool_call_id.as_ref(), Some(&call));
        assert!(p.messages[2].content.contains(MISSING_TOOL_RESULT));
        assert_eq!(p.messages[3].role, Role::User);
        assert_eq!(p.messages[3].content, "continue");
    }

    #[test]
    fn trailing_missing_tool_result_is_synthesized() {
        let call = CallId::new();
        let msgs = vec![
            msg("00000000000000000000000000000001", user("hi")),
            msg(
                "00000000000000000000000000000002",
                MessagePayload::Message {
                    role: Role::Assistant,
                    content: vec![ContentBlock::ToolCall {
                        id: call.clone(),
                        name: "bash".into(),
                        arguments: serde_json::json!({"command":"sleep 10"}),
                    }],
                    usage: None,
                },
            ),
        ];
        let p = project_slice(&msgs).unwrap();
        assert_eq!(p.messages.len(), 3);
        assert_eq!(p.messages[2].role, Role::Tool);
        assert_eq!(p.messages[2].tool_call_id.as_ref(), Some(&call));
        assert!(p.messages[2].content.contains(MISSING_TOOL_RESULT));
    }

    #[test]
    fn missing_leaf_errors() {
        let msgs = vec![msg("00000000000000000000000000000001", user("a"))];
        let other = MessageId::from_db("00000000000000000000000000000009".into());
        assert_eq!(project(&msgs, &other), Err(ProjectionError::LeafNotFound));
    }
}
