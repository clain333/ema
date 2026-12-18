//! Message tree payloads and the LLM-facing chat projection types.

use crate::model::ids::{CallId, MessageId, SessionId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        /// MIME type, e.g. `image/png`.
        mime: String,
        /// base64 payload without the data-url prefix.
        data: String,
    },
    Thinking {
        text: String,
    },
    /// An assistant-issued tool call. Stored inline so the payload shape stays
    /// one `Message` row per model turn.
    ToolCall {
        id: CallId,
        name: String,
        arguments: serde_json::Value,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u32>,
}

impl Usage {
    pub fn cache_hit_ratio(&self) -> Option<f32> {
        match (self.cached_tokens, self.prompt_tokens) {
            (Some(c), p) if p > 0 => Some(c as f32 / p as f32),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
}

impl ReasoningEffort {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReasoningEffort::Low => "low",
            ReasoningEffort::Medium => "medium",
            ReasoningEffort::High => "high",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

impl Decision {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "allow" => Some(Self::Allow),
            "ask" => Some(Self::Ask),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }
}

/// Distinguishes legacy incremental summaries from full-context compaction
/// nodes (and legacy summary-chain merges). Older `Compaction` rows have no
/// kind and keep the legacy single-checkpoint projection semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionKind {
    Summary,
    Merge,
    Full,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessagePayload {
    Message {
        role: Role,
        content: Vec<ContentBlock>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    ToolResult {
        call_id: CallId,
        /// Full tool output kept for the UI and audit.
        output: String,
        /// Stable head+tail preview captured when the result was first
        /// written. `None` means the model sees `output` unchanged.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt_output: Option<String>,
        ok: bool,
        duration_ms: u64,
        /// Effective timeout for this call in milliseconds. Missing on old rows.
        #[serde(default)]
        timeout_ms: u64,
    },
    ModelChange {
        provider: String,
        id: String,
    },
    ReasoningEffortChange {
        effort: ReasoningEffort,
    },
    Compaction {
        summary: String,
        first_kept_message_id: MessageId,
        tokens_before: usize,
        tokens_after: usize,
        cache_miss_expected: bool,
        /// `None` marks a legacy checkpoint; `Some(Summary)` is an old
        /// incremental summary, while `Full` (and legacy `Merge`) replaces the
        /// whole active context with one summary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compaction_kind: Option<CompactionKind>,
    },
    ContextEdit {
        removed_message_ids: Vec<MessageId>,
    },
    Custom {
        namespace: String,
        value: serde_json::Value,
    },
    Provenance {
        call_id: CallId,
        rule: String,
        decision: Decision,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

impl MessagePayload {
    pub fn kind(&self) -> &'static str {
        match self {
            MessagePayload::Message { .. } => "message",
            MessagePayload::ToolResult { .. } => "tool_result",
            MessagePayload::ModelChange { .. } => "model_change",
            MessagePayload::ReasoningEffortChange { .. } => "reasoning_effort_change",
            MessagePayload::Compaction { .. } => "compaction",
            MessagePayload::ContextEdit { .. } => "context_edit",
            MessagePayload::Custom { .. } => "custom",
            MessagePayload::Provenance { .. } => "provenance",
        }
    }

    pub fn role(&self) -> Option<Role> {
        match self {
            MessagePayload::Message { role, .. } => Some(*role),
            MessagePayload::ToolResult { .. } => Some(Role::Tool),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub session_id: SessionId,
    pub parent_id: Option<MessageId>,
    pub kind: String,
    pub payload: MessagePayload,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: CallId,
    pub name: String,
    pub arguments: serde_json::Value,
}

/// One entry of the projected conversation, ready to be serialized for the LLM.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImagePart>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<CallId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImagePart {
    pub mime: String,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionCheckpoint {
    pub summary: String,
    pub first_kept_message_id: MessageId,
    pub tokens_before: usize,
    pub tokens_after: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Projection {
    pub messages: Vec<ChatMessage>,
    pub checkpoint: Option<CompactionCheckpoint>,
    pub token_estimate: usize,
}

/// Number of base64 payload bytes inside `data:...;base64,` URLs.
fn base64_payload_bytes(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut total = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b";base64,") {
            let mut j = i + b";base64,".len();
            while j < bytes.len() {
                let b = bytes[j];
                if b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=' {
                    total += 1;
                    j += 1;
                } else {
                    break;
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    total
}

/// Conservative token estimate (1.15x words/chars heuristic). Base64 data
/// URLs tokenize much denser than prose (~1.5 chars per token), so their
/// payload is counted separately to avoid underestimating image-heavy runs.
pub fn estimate_tokens(s: &str) -> usize {
    // ~4 chars per token for latin text, ~1.5 chars per token for CJK. Count
    // bytes rather than chars so the estimate never undershoots badly.
    let base64 = if s.contains(";base64,") {
        base64_payload_bytes(s)
    } else {
        0
    };
    let plain_bytes = s.len().saturating_sub(base64);
    let plain = ((plain_bytes as f64 / 3.6) * 1.15).ceil() as usize;
    let dense = if base64 == 0 {
        0
    } else {
        (base64 as f64 / 1.5).ceil() as usize
    };
    plain + dense
}

/// Rough token cost of an inline image part (the provider bills image tokens,
/// not the base64 text length).
pub fn estimate_image_tokens(data: &str) -> usize {
    ((data.len() as f64 / 64.0).ceil() as usize).max(256)
}

pub fn estimate_messages_tokens(messages: &[ChatMessage]) -> usize {
    messages
        .iter()
        .map(|m| {
            estimate_tokens(&m.content)
                + m.images
                    .iter()
                    .map(|img| estimate_image_tokens(&img.data))
                    .sum::<usize>()
                + m.tool_calls
                    .iter()
                    .map(|c| estimate_tokens(&c.name) + estimate_tokens(&c.arguments.to_string()))
                    .sum::<usize>()
                + 4
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_kind_matches_serde_tag() {
        let p = MessagePayload::ToolResult {
            call_id: CallId::new(),
            output: "ok".into(),
            prompt_output: None,
            ok: true,
            duration_ms: 3,
            timeout_ms: 0,
        };
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["kind"], "tool_result");
        assert_eq!(p.kind(), "tool_result");
    }

    #[test]
    fn usage_ratio() {
        let u = Usage {
            prompt_tokens: 100,
            completion_tokens: 10,
            total_tokens: 110,
            cached_tokens: Some(50),
        };
        assert_eq!(u.cache_hit_ratio(), Some(0.5));
    }

    #[test]
    fn token_estimate_is_monotonic() {
        assert!(estimate_tokens("hello world") > 0);
        assert!(estimate_tokens(&"a".repeat(1000)) > estimate_tokens("a"));
    }

    #[test]
    fn token_estimate_counts_base64_and_images_conservatively() {
        let plain = "a".repeat(30_000);
        let payload = "A".repeat(30_000);
        let data_url = format!("data:image/png;base64,{payload}");
        assert!(estimate_tokens(&data_url) > estimate_tokens(&plain) * 2);
        let msg = ChatMessage {
            role: Role::User,
            content: "look".into(),
            images: vec![ImagePart {
                mime: "image/png".into(),
                data: payload,
            }],
            tool_calls: Vec::new(),
            tool_call_id: None,
            thinking: None,
        };
        assert!(estimate_messages_tokens(&[msg]) >= 256);
    }
}
