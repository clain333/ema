//! Session DTOs.

use crate::model::event::{LoopState, RunStatus};
use crate::model::ids::{MessageId, ProjectId, ProxyId, SessionId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Root,
    Role,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionKind::Root => "root",
            SessionKind::Role => "role",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "root" => Some(Self::Root),
            "role" => Some(Self::Role),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub kind: SessionKind,
    pub parent_session_id: Option<SessionId>,
    pub project_id: Option<ProjectId>,
    pub cwd: String,
    pub title: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub leaf_message_id: Option<MessageId>,
    pub archived: bool,
    pub pinned: bool,
    pub proxy_id: Option<ProxyId>,
    pub meta: serde_json::Value,
}

/// One message waiting in the "send after this run" queue, stored in
/// `sessions.meta.queued_after_run` so a page refresh does not lose it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueuedPrompt {
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<crate::model::message::ImagePart>,
}

impl Session {
    /// Unsent composer text stored in `meta.draft`.
    pub fn draft(&self) -> String {
        self.meta
            .get("draft")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string()
    }

    /// Messages queued to be sent after the current run ends, stored in
    /// `meta.queued_after_run`. Malformed entries are ignored rather than
    /// breaking the snapshot.
    pub fn queued_after_run(&self) -> Vec<QueuedPrompt> {
        self.meta
            .get("queued_after_run")
            .and_then(|v| serde_json::from_value::<Vec<QueuedPrompt>>(v.clone()).ok())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: SessionId,
    pub kind: SessionKind,
    pub parent_session_id: Option<SessionId>,
    pub project_id: Option<ProjectId>,
    pub cwd: String,
    pub title: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub archived: bool,
    pub pinned: bool,
    pub proxy_id: Option<ProxyId>,
    pub message_count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    pub cwd: String,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    #[serde(default)]
    pub proxy_id: Option<ProxyId>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PatchSessionRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub archived: Option<bool>,
    #[serde(default, deserialize_with = "crate::model::deserialize_present")]
    pub proxy_id: Option<Option<ProxyId>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionStatusView {
    pub status: RunStatus,
    pub loop_state: LoopState,
    pub last_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionDetail {
    pub session: Session,
    pub status: SessionStatusView,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_roundtrip() {
        assert_eq!(
            SessionKind::parse(SessionKind::Root.as_str()),
            Some(SessionKind::Root)
        );
        assert_eq!(SessionKind::parse("nope"), None);
    }

    #[test]
    fn draft_defaults_to_empty() {
        let mut session = Session {
            id: SessionId::new(),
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
            meta: serde_json::json!({}),
        };
        assert_eq!(session.draft(), "");
        session.meta = serde_json::json!({"draft": "hello"});
        assert_eq!(session.draft(), "hello");
        assert!(session.queued_after_run().is_empty());
        session.meta = serde_json::json!({
            "queued_after_run": [
                {"text": "next", "images": [{"mime": "image/png", "data": "abc"}]},
                {"text": "plain"}
            ]
        });
        let q = session.queued_after_run();
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].text, "next");
        assert_eq!(q[0].images.len(), 1);
        assert_eq!(q[0].images[0].data, "abc");
        assert!(q[1].images.is_empty());
        session.meta = serde_json::json!({"queued_after_run": "not an array"});
        assert!(session.queued_after_run().is_empty());
    }
}
