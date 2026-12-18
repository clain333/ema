//! Session export: standalone HTML (default) and legacy pi JSONL.

mod html;

pub use html::export_session_html;

use crate::model::ids::MessageId;
use crate::model::message::{ContentBlock, Message, MessagePayload, Role};
use crate::model::session::Session;
use serde_json::json;

pub use crate::model::time::iso8601;

fn content_to_pi(content: &[ContentBlock]) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    for block in content {
        match block {
            ContentBlock::Text { text } => out.push(json!({"type":"text","text":text})),
            ContentBlock::Thinking { text } => out.push(json!({"type":"thinking","thinking":text})),
            ContentBlock::Image { mime, data } => {
                out.push(json!({"type":"image","mimeType":mime,"data":data}))
            }
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => out.push(json!({
                "type":"toolCall",
                "id":id.as_str(),
                "name":name,
                "arguments":arguments
            })),
        }
    }
    out
}

fn role_str(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn payload_to_pi(payload: &MessagePayload) -> Option<serde_json::Value> {
    match payload {
        MessagePayload::Message {
            role,
            content,
            usage,
        } => {
            let mut msg = json!({
                "role": role_str(*role),
                "content": content_to_pi(content),
                "timestamp": 0,
            });
            if let Some(u) = usage {
                msg["usage"] = json!({
                    "input": u.prompt_tokens,
                    "output": u.completion_tokens,
                    "cacheRead": u.cached_tokens.unwrap_or(0),
                    "totalTokens": u.total_tokens,
                });
            }
            Some(msg)
        }
        MessagePayload::ToolResult {
            call_id,
            output,
            ok,
            ..
        } => Some(json!({
            "role": "toolResult",
            "toolCallId": call_id.as_str(),
            "toolName": "",
            "content": [{"type":"text","text":output}],
            "isError": !ok,
            "timestamp": 0,
        })),
        MessagePayload::Compaction { summary, .. } => Some(json!({
            "role":"user",
            "content":[{"type":"text","text":format!("[compaction summary]\n{summary}")}],
            "timestamp":0,
        })),
        MessagePayload::Custom { namespace, value } => Some(json!({
            "role":"user",
            "content":[{"type":"text","text":format!("[{namespace}] {value}")}],
            "timestamp":0,
        })),
        MessagePayload::ModelChange { .. }
        | MessagePayload::ReasoningEffortChange { .. }
        | MessagePayload::ContextEdit { .. }
        | MessagePayload::Provenance { .. } => None,
    }
}

/// Legacy pi `SessionManager` JSONL: one line per message, header first.
pub fn export_session_jsonl(session: &Session, messages: &[Message]) -> String {
    let mut out = String::new();
    let header = json!({
        "type":"session",
        "version":1,
        "id":session.id.as_str(),
        "timestamp":iso8601(session.created_at),
        "cwd":session.cwd,
    });
    out.push_str(&header.to_string());
    out.push('\n');
    for m in messages {
        let Some(mut msg) = payload_to_pi(&m.payload) else {
            continue;
        };
        msg["timestamp"] = json!(iso8601(m.created_at));
        let entry = json!({
            "type":"message",
            "id":m.id.as_str(),
            "parentId":m.parent_id.as_ref().map(MessageId::as_str),
            "timestamp":iso8601(m.created_at),
            "message":msg,
        });
        out.push_str(&entry.to_string());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::{CallId, SessionId};
    use crate::model::message::Usage;
    use crate::model::session::SessionKind;

    #[test]
    fn iso_format() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso8601(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
    }

    fn session() -> Session {
        Session {
            id: SessionId::from_db("00000000000000000000000000000001".into()),
            kind: SessionKind::Root,
            parent_session_id: None,
            project_id: None,
            cwd: "/tmp".into(),
            title: None,
            created_at: 0,
            updated_at: 0,
            leaf_message_id: None,
            archived: false,
            pinned: false,
            proxy_id: None,
            meta: json!({}),
        }
    }

    #[test]
    fn exports_header_and_messages() {
        let s = session();
        let call = CallId::from_db("00000000000000000000000000000009".into());
        let m1 = Message {
            id: MessageId::from_db("00000000000000000000000000000002".into()),
            session_id: s.id.clone(),
            parent_id: None,
            kind: "message".into(),
            payload: MessagePayload::Message {
                role: Role::User,
                content: vec![ContentBlock::Text { text: "hi".into() }],
                usage: None,
            },
            created_at: 1000,
        };
        let m2 = Message {
            id: MessageId::from_db("00000000000000000000000000000003".into()),
            session_id: s.id.clone(),
            parent_id: Some(m1.id.clone()),
            kind: "message".into(),
            payload: MessagePayload::Message {
                role: Role::Assistant,
                content: vec![ContentBlock::ToolCall {
                    id: call.clone(),
                    name: "bash".into(),
                    arguments: json!({"command":"ls"}),
                }],
                usage: Some(Usage {
                    prompt_tokens: 10,
                    completion_tokens: 2,
                    total_tokens: 12,
                    cached_tokens: Some(0),
                }),
            },
            created_at: 2000,
        };
        let m3 = Message {
            id: MessageId::from_db("00000000000000000000000000000004".into()),
            session_id: s.id.clone(),
            parent_id: Some(m2.id.clone()),
            kind: "tool_result".into(),
            payload: MessagePayload::ToolResult {
                call_id: call,
                output: "a".into(),
                prompt_output: None,
                ok: true,
                duration_ms: 5,
                timeout_ms: 0,
            },
            created_at: 3000,
        };
        let m2_id = m2.id.clone();
        let text = export_session_jsonl(&s, &[m1, m2, m3]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        let header: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(header["type"], "session");
        let second: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(second["message"]["content"][0]["text"], "hi");
        let third: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(third["message"]["content"][0]["type"], "toolCall");
        let fourth: serde_json::Value = serde_json::from_str(lines[3]).unwrap();
        assert_eq!(fourth["message"]["role"], "toolResult");
        assert_eq!(fourth["parentId"], m2_id.as_str());
    }
}
