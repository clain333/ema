//! WebSocket protocol (client ops and server messages).

use crate::model::event::{LoopState, RunStatus, SeqEvent};
use crate::model::ids::{CallId, MessageId, RunId, SessionId};
use crate::model::message::Message;
use crate::model::session::Session;
use serde::{Deserialize, Serialize};

pub const WS_PROTOCOL: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ClientOp {
    Hello {
        protocol: u32,
        #[serde(default)]
        client: String,
    },
    Subscribe {
        session_id: SessionId,
        #[serde(default)]
        after_seq: u64,
        #[serde(default)]
        verbose: bool,
    },
    Unsubscribe {
        session_id: SessionId,
    },
    Prompt {
        req_id: String,
        session_id: SessionId,
        text: String,
        #[serde(default)]
        images: Vec<ImageInput>,
        /// Optional per-run model selection. The values must be present in
        /// the active config's provider catalog.
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        model: Option<String>,
        /// `Some("")` explicitly clears the configured reasoning effort.
        #[serde(default)]
        reasoning_effort: Option<String>,
    },
    /// Replace an already-sent user message and rerun from its parent, dropping
    /// the old message and everything after it from the active branch.
    EditPrompt {
        req_id: String,
        session_id: SessionId,
        message_id: MessageId,
        text: String,
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        reasoning_effort: Option<String>,
    },
    Steer {
        req_id: String,
        session_id: SessionId,
        text: String,
    },
    EditSteer {
        req_id: String,
        session_id: SessionId,
        index: u32,
        text: String,
    },
    RemoveSteer {
        req_id: String,
        session_id: SessionId,
        index: u32,
    },
    Abort {
        req_id: String,
        session_id: SessionId,
    },
    Approve {
        req_id: String,
        session_id: SessionId,
        call_id: CallId,
        allow: bool,
    },
    Compact {
        req_id: String,
        session_id: SessionId,
    },
    Branch {
        req_id: String,
        session_id: SessionId,
        message_id: MessageId,
    },
    Ping,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageInput {
    pub mime: String,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamingSnapshot {
    pub blocks: Vec<StreamBlock>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamBlock {
    pub id: String,
    pub kind: String,
    pub content: String,
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub session: Session,
    pub status: RunStatus,
    pub loop_state: LoopState,
    pub messages_tail: Vec<Message>,
    pub streaming: Option<StreamingSnapshot>,
    pub last_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Hello {
        protocol: u32,
        server: String,
        heartbeat_ms: u64,
    },
    Ack {
        req_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<RunId>,
    },
    Snapshot {
        session_id: SessionId,
        snapshot: Box<SessionSnapshot>,
    },
    Event {
        session_id: SessionId,
        seq: u64,
        event: crate::model::event::EmaEvent,
    },
    Resync {
        session_id: SessionId,
        reason: String,
    },
    Error {
        req_id: String,
        code: String,
        message: String,
    },
    Pong,
}

impl ServerMsg {
    pub fn event(ev: SeqEvent) -> Self {
        ServerMsg::Event {
            session_id: ev.session_id,
            seq: ev.seq,
            event: ev.event,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_ops_parse() {
        let op: ClientOp = serde_json::from_str(r#"{"op":"ping"}"#).unwrap();
        assert_eq!(op, ClientOp::Ping);
        let op: ClientOp = serde_json::from_str(
            r#"{"op":"prompt","req_id":"c1","session_id":"00000000000000000000000000000001","text":"hi"}"#,
        )
        .unwrap();
        assert!(matches!(op, ClientOp::Prompt { .. }));
        let op: ClientOp = serde_json::from_str(
            r#"{"op":"edit_prompt","req_id":"c2","session_id":"00000000000000000000000000000001","message_id":"00000000000000000000000000000002","text":"hi"}"#,
        )
        .unwrap();
        assert!(matches!(op, ClientOp::EditPrompt { .. }));
    }

    #[test]
    fn server_msg_serializes_with_type() {
        let m = ServerMsg::Pong;
        assert_eq!(serde_json::to_string(&m).unwrap(), r#"{"type":"pong"}"#);
    }
}
