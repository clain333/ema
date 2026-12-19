//! Scheduled tasks: cron triggers or external webhook events that start a
//! fresh session in a workspace and send a multi-turn prompt.
//!
//! Webhook schedules are matched by `event_type` and authenticated with a
//! per-schedule `webhook_secret`; incoming event messages can be injected into
//! prompt messages through the `{{msg}}` template placeholder.

use crate::model::ids::{ProjectId, ScheduleId, ScheduleRunId, SessionId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    Cron,
    Webhook,
}

impl TriggerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TriggerKind::Cron => "cron",
            TriggerKind::Webhook => "webhook",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "cron" => Some(TriggerKind::Cron),
            "webhook" => Some(TriggerKind::Webhook),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleMessage {
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: ScheduleId,
    pub name: String,
    pub enabled: bool,
    pub project_id: ProjectId,
    pub cwd: String,
    pub trigger_kind: TriggerKind,
    pub cron_expr: String,
    pub event_type: String,
    pub webhook_secret: String,
    pub model_provider: String,
    pub model: String,
    pub reasoning_effort: String,
    pub messages: Vec<ScheduleMessage>,
    pub next_run_at: Option<i64>,
    pub last_run_at: Option<i64>,
    pub last_status: Option<String>,
    pub last_session_id: Option<SessionId>,
    pub last_error: Option<String>,
    /// Runtime-only: a run for this schedule is currently active.
    #[serde(default)]
    pub running: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleRun {
    pub id: ScheduleRunId,
    pub schedule_id: ScheduleId,
    pub trigger: String,
    pub status: String,
    pub session_id: Option<SessionId>,
    pub detail: Option<String>,
    pub error: Option<String>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
}

/// Fields accepted on create/update. Missing fields on PATCH keep old values.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ScheduleInput {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub project_id: Option<String>,
    pub cwd: Option<String>,
    pub trigger_kind: Option<String>,
    pub cron_expr: Option<String>,
    pub event_type: Option<String>,
    pub rotate_secret: Option<bool>,
    pub model_provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub messages: Option<Vec<ScheduleMessage>>,
}

pub const MAX_MESSAGES: usize = 50;
pub const MAX_MESSAGE_CHARS: usize = 32_000;
pub const MAX_EVENT_TYPE_CHARS: usize = 64;
pub const MAX_EVENT_MSG_CHARS: usize = 16_000;

/// Generate a 32-byte random webhook secret rendered as 64 lowercase hex chars.
pub fn generate_webhook_secret() -> String {
    use rand::RngCore;
    let mut buf = [0u8; 32];
    rand::rng().fill_bytes(&mut buf);
    let mut out = String::with_capacity(64);
    for b in buf {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
        out.push(char::from_digit((b & 0x0f) as u32, 16).unwrap_or('0'));
    }
    out
}

/// A valid event type is non-empty after trimming, at most
/// `MAX_EVENT_TYPE_CHARS` characters, and only contains ASCII alphanumerics
/// plus `-`, `_` and `.`.
pub fn valid_event_type(s: &str) -> bool {
    let t = s.trim();
    let len = t.chars().count();
    (1..=MAX_EVENT_TYPE_CHARS).contains(&len)
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Truncate an incoming event message to `MAX_EVENT_MSG_CHARS` characters
/// (UTF-8 safe).
pub fn truncate_event_msg(msg: &str) -> String {
    msg.chars().take(MAX_EVENT_MSG_CHARS).collect()
}

/// Replace every `{{msg}}` placeholder in `content` with `msg` (empty when
/// absent), then truncate the result to `MAX_MESSAGE_CHARS` characters.
pub fn render_message_template(content: &str, msg: Option<&str>) -> String {
    let replaced = content.replace("{{msg}}", msg.unwrap_or(""));
    replaced.chars().take(MAX_MESSAGE_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_kind_roundtrips() {
        assert_eq!(TriggerKind::Cron.as_str(), "cron");
        assert_eq!(TriggerKind::Webhook.as_str(), "webhook");
        assert_eq!(TriggerKind::parse("cron"), Some(TriggerKind::Cron));
        assert_eq!(TriggerKind::parse("webhook"), Some(TriggerKind::Webhook));
        assert_eq!(TriggerKind::parse("command"), None);
        assert_eq!(
            serde_json::to_string(&TriggerKind::Webhook).unwrap(),
            "\"webhook\""
        );
    }

    #[test]
    fn webhook_secret_is_64_lowercase_hex_chars() {
        let a = generate_webhook_secret();
        let b = generate_webhook_secret();
        assert_eq!(a.len(), 64);
        assert!(a
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
        assert_ne!(a, b);
    }

    #[test]
    fn event_type_validation() {
        assert!(valid_event_type("deploy"));
        assert!(valid_event_type("  push.main-v1_x  "));
        assert!(valid_event_type(&"a".repeat(MAX_EVENT_TYPE_CHARS)));
        assert!(!valid_event_type(""));
        assert!(!valid_event_type("   "));
        assert!(!valid_event_type(&"a".repeat(MAX_EVENT_TYPE_CHARS + 1)));
        assert!(!valid_event_type("has space"));
        assert!(!valid_event_type("中文"));
        assert!(!valid_event_type("a/b"));
    }

    #[test]
    fn event_msg_truncates_by_chars() {
        assert_eq!(truncate_event_msg("hello"), "hello");
        let long = "汉".repeat(MAX_EVENT_MSG_CHARS + 10);
        let cut = truncate_event_msg(&long);
        assert_eq!(cut.chars().count(), MAX_EVENT_MSG_CHARS);
        assert!(cut.chars().all(|c| c == '汉'));
    }

    #[test]
    fn message_template_replaces_all_placeholders_and_truncates() {
        assert_eq!(
            render_message_template("事件：{{msg}} / {{msg}}", Some("hello")),
            "事件：hello / hello"
        );
        assert_eq!(render_message_template("事件：{{msg}}!", None), "事件：!");
        assert_eq!(render_message_template("无占位符", Some("x")), "无占位符");
        let big = "a".repeat(MAX_MESSAGE_CHARS + 100);
        assert_eq!(
            render_message_template("{{msg}}", Some(&big)).chars().count(),
            MAX_MESSAGE_CHARS
        );
        // Replacement happens before truncation.
        let huge = "x".repeat(MAX_MESSAGE_CHARS);
        let rendered = render_message_template("前缀-{{msg}}", Some(&huge));
        assert_eq!(rendered.chars().count(), MAX_MESSAGE_CHARS);
        assert!(rendered.starts_with("前缀-xxx"));
    }
}
