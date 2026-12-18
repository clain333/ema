//! Events are the single source of truth for the UI. Every state change of a
//! run is emitted here; the frontend only reduces events.

use crate::model::ids::{CallId, MessageId, RunId, SessionId};
use crate::model::message::{Decision, Usage};
use crate::model::tool::Effect;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunEndReason {
    Done,
    Stalled,
    TurnLimit,
    TimeLimit,
    BudgetExceeded,
    Canceled,
    Error,
    Overflow,
}

impl RunEndReason {
    /// Stable snake_case name, matching the serialized form.
    pub fn as_str(self) -> &'static str {
        match self {
            RunEndReason::Done => "done",
            RunEndReason::Stalled => "stalled",
            RunEndReason::TurnLimit => "turn_limit",
            RunEndReason::TimeLimit => "time_limit",
            RunEndReason::BudgetExceeded => "budget_exceeded",
            RunEndReason::Canceled => "canceled",
            RunEndReason::Error => "error",
            RunEndReason::Overflow => "overflow",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Idle,
    Running,
    WaitingApproval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleStatus {
    Queued,
    Running,
    Settled,
    Failed,
    Aborted,
    BudgetExceeded,
}

impl RoleStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Settled => "settled",
            Self::Failed => "failed",
            Self::Aborted => "aborted",
            Self::BudgetExceeded => "budget_exceeded",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "settled" => Some(Self::Settled),
            "failed" => Some(Self::Failed),
            "aborted" => Some(Self::Aborted),
            "budget_exceeded" => Some(Self::BudgetExceeded),
            _ => None,
        }
    }

    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }

    pub fn outcome(self) -> Option<RoleOutcome> {
        match self {
            Self::Settled => Some(RoleOutcome::Settled),
            Self::Failed => Some(RoleOutcome::Failed),
            Self::Aborted => Some(RoleOutcome::Aborted),
            Self::BudgetExceeded => Some(RoleOutcome::BudgetExceeded),
            Self::Queued | Self::Running => None,
        }
    }
}

impl RoleOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settled => "settled",
            Self::Failed => "failed",
            Self::Aborted => "aborted",
            Self::BudgetExceeded => "budget_exceeded",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleOutcome {
    Settled,
    Failed,
    Aborted,
    BudgetExceeded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EmaEvent {
    RunStart {
        run_id: RunId,
        session_id: SessionId,
        at_ms: i64,
    },
    TurnStart {
        turn: u32,
        /// `0` means unlimited (no turn cap).
        max_turns: u32,
    },
    /// A queued steering message was appended to the transcript at a turn
    /// boundary. The UI uses this to replace the pending bubble with the
    /// persisted user message.
    SteerApplied {
        text: String,
    },
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    ToolStart {
        call_id: CallId,
        name: String,
        input: serde_json::Value,
        /// Effective timeout for this call in milliseconds.
        #[serde(default)]
        timeout_ms: u64,
    },
    ToolUpdate {
        call_id: CallId,
        partial: String,
    },
    ToolEnd {
        call_id: CallId,
        ok: bool,
        output: String,
        duration_ms: u64,
    },
    PolicyDecision {
        call_id: CallId,
        decision: Decision,
        rule: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        input: serde_json::Value,
        #[serde(default)]
        effect: Option<Effect>,
        #[serde(default)]
        reason: String,
    },
    RoleStart {
        run_id: RunId,
        child_session_id: SessionId,
        role: String,
        task: String,
    },
    RoleUpdate {
        run_id: RunId,
        status: RoleStatus,
        turns: u32,
        tokens: u32,
    },
    RoleEnd {
        run_id: RunId,
        status: RoleOutcome,
        report: String,
    },
    Compaction {
        tokens_before: usize,
        tokens_after: usize,
        kept_from: MessageId,
    },
    TurnEnd {
        turn: u32,
        usage: Usage,
    },
    RunEnd {
        run_id: RunId,
        reason: RunEndReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeqEvent {
    pub seq: u64,
    pub session_id: SessionId,
    pub event: EmaEvent,
}

/// Loop progress shown in the top bar / loop status component.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopState {
    pub run_id: Option<RunId>,
    pub turn: u32,
    pub max_turns: u32,
    pub started_at_ms: i64,
    pub stalled: bool,
}

impl Default for LoopState {
    fn default() -> Self {
        Self {
            run_id: None,
            turn: 0,
            max_turns: 0,
            started_at_ms: 0,
            stalled: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_serialize() {
        let ev = EmaEvent::TextDelta { text: "hi".into() };
        let s = serde_json::to_string(&ev).unwrap();
        assert!(s.contains("\"type\":\"text_delta\""));
    }

    #[test]
    fn steer_applied_serializes() {
        let ev = EmaEvent::SteerApplied {
            text: "look at tests first".into(),
        };
        let s = serde_json::to_string(&ev).unwrap();
        assert!(s.contains("\"type\":\"steer_applied\""));
    }

    #[test]
    fn run_end_reason_is_closed() {
        let ev = EmaEvent::RunEnd {
            run_id: RunId::new(),
            reason: RunEndReason::Done,
            error: None,
        };
        assert!(serde_json::to_string(&ev).is_ok());
    }
}
