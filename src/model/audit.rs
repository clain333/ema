//! Provenance DTOs.

use crate::model::ids::{CallId, MessageId, RunId, SessionId};
pub use crate::model::message::Decision;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProvenanceEntry {
    pub id: i64,
    pub session_id: SessionId,
    pub message_id: Option<MessageId>,
    pub run_id: RunId,
    pub call_id: Option<CallId>,
    pub tool: Option<String>,
    pub decision: Decision,
    pub rule: String,
    pub detail: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionAuditView {
    pub provenance: Vec<ProvenanceEntry>,
}
