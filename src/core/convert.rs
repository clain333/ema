//! ChatMessage -> OpenAI Chat Completions wire format (pure).

use crate::model::message::{ChatMessage, Role};
use serde_json::{json, Value};

pub fn to_openai(system: &[String], messages: &[ChatMessage]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len() + system.len());
    for section in system {
        out.push(json!({"role": "system", "content": section}));
    }
    for m in messages {
        match m.role {
            Role::Tool => out.push(json!({
                "role": "tool",
                "tool_call_id": m.tool_call_id.as_ref().map(|c| c.as_str()).unwrap_or_default(),
                "content": if m.content.is_empty() { "(no output)" } else { m.content.as_str() },
            })),
            Role::Assistant => {
                let mut msg = json!({
                    "role": "assistant",
                    "content": if m.content.is_empty() { Value::Null } else { json!(m.content) },
                });
                if !m.tool_calls.is_empty() {
                    let calls: Vec<Value> = m
                        .tool_calls
                        .iter()
                        .map(|c| {
                            json!({
                                "id": c.id.as_str(),
                                "type": "function",
                                "function": {
                                    "name": c.name,
                                    "arguments": c.arguments.to_string(),
                                }
                            })
                        })
                        .collect();
                    msg["tool_calls"] = Value::Array(calls);
                }
                out.push(msg);
            }
            Role::System => out.push(json!({"role": "system", "content": m.content})),
            Role::User => {
                if m.images.is_empty() {
                    out.push(json!({"role": "user", "content": m.content}));
                } else {
                    let mut parts = Vec::new();
                    if !m.content.is_empty() {
                        parts.push(json!({"type": "text", "text": m.content}));
                    }
                    for img in &m.images {
                        parts.push(json!({
                            "type": "image_url",
                            "image_url": {"url": format!("data:{};base64,{}", img.mime, img.data)}
                        }));
                    }
                    out.push(json!({"role": "user", "content": parts}));
                }
            }
        }
    }
    out
}

/// Place the per-turn context (`AGENTS.md`) right after the last user message,
/// one `system` message per block. Doing it after the projection instead of
/// inside the frozen system prefix keeps the cacheable prefix byte-stable
/// across turns.
pub fn with_turn_context(messages: &mut Vec<Value>, blocks: &[String]) {
    let at = messages
        .iter()
        .rposition(|m| m["role"] == "user")
        .map(|i| i + 1)
        .unwrap_or(messages.len());
    for (offset, block) in blocks.iter().enumerate() {
        messages.insert(at + offset, json!({"role": "system", "content": block}));
    }
}

/// Largest complete image data URL kept intact in tool results and live events.
pub const MAX_IMAGE_DATA_URL_BYTES: usize = 8 * 1024 * 1024;

/// Borrow the mime and base64 payload of a `data:<mime>;base64,<payload>`
/// image URL without copying the (potentially multi-megabyte) payload.
/// Leading/trailing whitespace (for example a trailing newline from a shell
/// command) is ignored, but the payload itself must be a single base64 string.
pub fn parse_image_data_url(output: &str) -> Option<(&str, &str)> {
    let output = output.trim();
    let rest = output.strip_prefix("data:")?;
    let (mime, data) = rest.split_once(";base64,")?;
    if !mime.starts_with("image/")
        || mime.len() <= "image/".len()
        || !mime
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'+' | b'-'))
    {
        return None;
    }
    if data.is_empty() || !data.bytes().all(is_base64_byte) {
        return None;
    }
    Some((mime, data))
}

fn is_base64_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')
}

/// Whether `output` is a complete image data URL. Used to keep image payloads
/// intact when generic tool-output byte limits are applied.
pub fn is_image_data_url(output: &str) -> bool {
    parse_image_data_url(output).is_some()
}

/// Whether `output` is a complete image data URL small enough to keep intact
/// in stored tool results and live tool events.
pub fn is_keepable_image_data_url(output: &str) -> bool {
    is_image_data_url(output) && output.trim().len() <= MAX_IMAGE_DATA_URL_BYTES
}

/// Pull a `data:<mime>;base64,<payload>` tool output back into an image part.
pub fn split_data_url(output: &str) -> Option<(String, String)> {
    parse_image_data_url(output).map(|(mime, data)| (mime.to_string(), data.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::{CallId, MessageId};
    use crate::model::message::ToolCall;

    fn msg(role: Role, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            thinking: None,
        }
    }

    #[test]
    fn turn_context_follows_the_last_user_message() {
        let mut out = to_openai(&["sys".into()], &[msg(Role::User, "hi")]);
        with_turn_context(&mut out, &["project".to_string()]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[1]["role"], "user");
        assert_eq!(out[2], json!({"role": "system", "content": "project"}));

        let a = msg(Role::Assistant, "one");
        let t = ChatMessage {
            role: Role::Tool,
            content: "ok".into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: Some(CallId::new()),
            thinking: None,
        };
        let mut out = to_openai(&["sys".into()], &[msg(Role::User, "hi"), a, t]);
        with_turn_context(&mut out, &["ctx".to_string()]);
        assert_eq!(out[2], json!({"role": "system", "content": "ctx"}));
        assert_eq!(out[3]["role"], "assistant");
    }

    #[test]
    fn turn_context_without_a_user_message_goes_last() {
        let mut out = to_openai(&["sys".into()], &[]);
        with_turn_context(&mut out, &["a".to_string(), "b".to_string()]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[1], json!({"role": "system", "content": "a"}));
        assert_eq!(out[2], json!({"role": "system", "content": "b"}));
    }

    #[test]
    fn serializes_roles() {
        let mut a = msg(Role::Assistant, "");
        a.tool_calls.push(ToolCall {
            id: CallId::new(),
            name: "read".into(),
            arguments: json!({"path": "a"}),
        });
        let mut t = msg(Role::Tool, "done");
        t.tool_call_id = Some(a.tool_calls[0].id.clone());
        let out = to_openai(&["sys".into()], &[msg(Role::User, "hi"), a, t]);
        assert_eq!(out[0]["role"], "system");
        assert_eq!(out[1]["content"], "hi");
        assert_eq!(out[2]["tool_calls"][0]["function"]["name"], "read");
        assert!(out[2]["content"].is_null());
        assert_eq!(out[3]["role"], "tool");
        let _ = MessageId::new();
    }

    #[test]
    fn each_system_section_stays_separate() {
        let out = to_openai(&["first".into(), "second".into()], &[msg(Role::User, "hi")]);
        assert_eq!(out[0]["role"], "system");
        assert_eq!(out[0]["content"], "first");
        assert_eq!(out[1]["role"], "system");
        assert_eq!(out[1]["content"], "second");
        assert_eq!(out[2]["role"], "user");
    }

    #[test]
    fn images_become_parts() {
        let mut m = msg(Role::User, "look");
        m.images.push(crate::model::message::ImagePart {
            mime: "image/png".into(),
            data: "AAA".into(),
        });
        let out = to_openai(&["s".into()], &[m]);
        assert_eq!(out[1]["content"][1]["type"], "image_url");
        assert!(out[1]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
    }

    #[test]
    fn data_urls_roundtrip() {
        assert_eq!(
            split_data_url("data:image/png;base64,AAA"),
            Some(("image/png".into(), "AAA".into()))
        );
        assert_eq!(
            split_data_url("  data:image/png;base64,AAA\n"),
            Some(("image/png".into(), "AAA".into()))
        );
        assert_eq!(split_data_url("plain"), None);
        assert_eq!(split_data_url("data:image/png;base64,"), None);
        assert_eq!(split_data_url("data:text/plain;base64,AAA"), None);
        assert_eq!(
            split_data_url("data:image/jpeg;base64,AA+/=="),
            Some(("image/jpeg".into(), "AA+/==".into()))
        );
        assert_eq!(
            split_data_url("[image data: image/png (3 base64 chars)]"),
            None
        );
        assert_eq!(split_data_url("data:image/png;base64,not base64!"), None);
        assert_eq!(split_data_url("data:image/png;base64,AAA\nBBB"), None);
        assert!(is_image_data_url("data:image/png;base64,AAA"));
        assert!(is_image_data_url("data:image/png;base64,AAA\n"));
        assert!(!is_image_data_url("data:text/plain;base64,AAA"));
        assert!(!is_image_data_url("plain"));
        assert!(is_keepable_image_data_url("data:image/png;base64,AAA"));
    }

    #[test]
    fn empty_tool_content_gets_a_placeholder() {
        let mut t = msg(Role::Tool, "");
        t.tool_call_id = Some(CallId::new());
        let out = to_openai(&["s".into()], &[t]);
        assert_eq!(out[1]["content"], "(no output)");
    }
}
