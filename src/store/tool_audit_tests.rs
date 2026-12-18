//! Tool audit repository tests (kept out of the main file).

use super::*;
use crate::model::message::Role;
use crate::model::session::SessionKind;

fn tool_call_message(id: &str, name: &str, args: serde_json::Value) -> MessagePayload {
    MessagePayload::Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolCall {
            id: CallId::from_db(id.to_string()),
            name: name.to_string(),
            arguments: args,
        }],
        usage: None,
    }
}

#[tokio::test]
async fn audit_joins_calls_results_and_provenance() {
    let store = Store::open_in_memory().await.unwrap();
    let session = store
        .create_session(SessionKind::Root, None, None, "/tmp", Some("t"))
        .await
        .unwrap();
    let run = RunId::new();
    let first = store
        .append_message(
            &session.id,
            None,
            tool_call_message("call_a", "read", serde_json::json!({"path": "src/main.rs"})),
        )
        .await
        .unwrap();
    store
        .add_provenance(
            &session.id,
            &run,
            Some(&first.id),
            Some(&CallId::from_db("call_a".to_string())),
            Some("read"),
            crate::model::message::Decision::Allow,
            "mode:ask/read",
            Some("reads are always allowed"),
        )
        .await
        .unwrap();
    store
        .append_message(
            &session.id,
            Some(&first.id),
            MessagePayload::ToolResult {
                call_id: CallId::from_db("call_a".to_string()),
                output: "fn main() {}".to_string(),
                prompt_output: None,
                ok: true,
                duration_ms: 12,
                timeout_ms: 0,
            },
        )
        .await
        .unwrap();
    let second = store
        .append_message(
            &session.id,
            None,
            tool_call_message(
                "call_b",
                "bash",
                serde_json::json!({"command": "cargo test"}),
            ),
        )
        .await
        .unwrap();
    store
        .add_provenance(
            &session.id,
            &run,
            Some(&second.id),
            Some(&CallId::from_db("call_b".to_string())),
            Some("bash"),
            crate::model::message::Decision::Deny,
            "mode:read_only/exec",
            Some("read-only project"),
        )
        .await
        .unwrap();

    let audit = store.session_tool_audit(&session.id, 100).await.unwrap();
    assert_eq!(audit.total, 2);
    assert_eq!(audit.ok, 1);
    assert_eq!(audit.denied, 1);
    assert_eq!(audit.total_duration_ms, 12);
    assert_eq!(audit.tools.len(), 2);
    let read = audit.calls.iter().find(|c| c.name == "read").unwrap();
    assert_eq!(read.status, ToolCallStatus::Ok);
    assert_eq!(read.output.as_deref(), Some("fn main() {}"));
    assert_eq!(read.duration_ms, Some(12));
    assert_eq!(read.rule.as_deref(), Some("mode:ask/read"));
    assert_eq!(read.args_summary, "src/main.rs");
    let bash = audit.calls.iter().find(|c| c.name == "bash").unwrap();
    assert_eq!(bash.status, ToolCallStatus::Denied);
    assert_eq!(bash.args_summary, "cargo test");
    assert!(bash.output.is_none());
}

#[tokio::test]
async fn audit_reports_missing_results_and_limits() {
    let store = Store::open_in_memory().await.unwrap();
    let session = store
        .create_session(SessionKind::Root, None, None, "/tmp", None)
        .await
        .unwrap();
    for i in 0..5 {
        store
            .append_message(
                &session.id,
                None,
                tool_call_message(
                    &format!("call_{i}"),
                    "read",
                    serde_json::json!({"path": "a"}),
                ),
            )
            .await
            .unwrap();
    }
    let audit = store.session_tool_audit(&session.id, 2).await.unwrap();
    assert_eq!(audit.total, 2, "limit keeps the newest calls");
    assert_eq!(audit.missing, 2);
    assert_eq!(audit.calls[0].call_id.as_str(), "call_4");
}

#[tokio::test]
async fn later_provenance_wins_so_human_verdicts_replace_ask() {
    // `authorize` records `ask`, then the reviewer or a person records the
    // final verdict for the same call. The audit must report the last one,
    // otherwise every human decision would still read as "pending".
    let store = Store::open_in_memory().await.unwrap();
    let session = store
        .create_session(SessionKind::Root, None, None, "/tmp", None)
        .await
        .unwrap();
    let run = RunId::new();
    let call = CallId::from_db("call_h".to_string());
    let message = store
        .append_message(
            &session.id,
            None,
            tool_call_message("call_h", "bash", serde_json::json!({"command": "rm -rf x"})),
        )
        .await
        .unwrap();
    for (decision, rule, detail) in [
        (
            crate::model::message::Decision::Ask,
            "mode:ai_approval/exec",
            "needs approval",
        ),
        (
            crate::model::message::Decision::Allow,
            "human:allow",
            "the user approved this call",
        ),
    ] {
        store
            .add_provenance(
                &session.id,
                &run,
                Some(&message.id),
                Some(&call),
                Some("bash"),
                decision,
                rule,
                Some(detail),
            )
            .await
            .unwrap();
    }
    let audit = store.session_tool_audit(&session.id, 10).await.unwrap();
    let row = &audit.calls[0];
    assert_eq!(row.decision.as_deref(), Some("allow"));
    assert_eq!(row.rule.as_deref(), Some("human:allow"));
    assert_eq!(row.detail.as_deref(), Some("the user approved this call"));
}

#[tokio::test]
async fn denied_call_stays_denied_even_with_an_error_result_row() {
    let store = Store::open_in_memory().await.unwrap();
    let session = store
        .create_session(SessionKind::Root, None, None, "/tmp", None)
        .await
        .unwrap();
    let run = RunId::new();
    let call = CallId::from_db("call_denied".to_string());
    let message = store
        .append_message(
            &session.id,
            None,
            tool_call_message(
                "call_denied",
                "bash",
                serde_json::json!({"command": "rm -rf x"}),
            ),
        )
        .await
        .unwrap();
    store
        .add_provenance(
            &session.id,
            &run,
            Some(&message.id),
            Some(&call),
            Some("bash"),
            crate::model::message::Decision::Deny,
            "ai_approval:deny",
            Some("clearly destructive"),
        )
        .await
        .unwrap();
    store
        .append_message(
            &session.id,
            Some(&message.id),
            MessagePayload::ToolResult {
                call_id: call,
                output: "policy denied this call".to_string(),
                prompt_output: None,
                ok: false,
                duration_ms: 0,
                timeout_ms: 0,
            },
        )
        .await
        .unwrap();
    let audit = store.session_tool_audit(&session.id, 10).await.unwrap();
    assert_eq!(audit.denied, 1);
    assert_eq!(audit.failed, 0);
    let row = &audit.calls[0];
    assert_eq!(row.status, ToolCallStatus::Denied);
    assert_eq!(row.output.as_deref(), Some("policy denied this call"));
    assert_eq!(row.rule.as_deref(), Some("ai_approval:deny"));
}

#[test]
fn summary_prefers_the_interesting_argument() {
    assert_eq!(
        args_summary("bash", &serde_json::json!({"command": "ls  -la"})),
        "ls -la"
    );
    assert_eq!(
        args_summary(
            "edit",
            &serde_json::json!({"path": "a.rs", "old_text": "x"})
        ),
        "a.rs"
    );
    assert_eq!(
        args_summary(
            "role",
            &serde_json::json!({"op": "spawn", "role": "general", "task": "do  it"})
        ),
        "do it"
    );
    assert_eq!(
        args_summary(
            "role",
            &serde_json::json!({"op": "steer", "run_id": "run_1", "message": "go"})
        ),
        "run_1"
    );
    assert_eq!(
        args_summary("role", &serde_json::json!({"op": "list"})),
        "list"
    );
    assert_eq!(
        args_summary("mcp__srv__tool", &serde_json::json!({"q": 1})),
        "{\"q\":1}"
    );
    let long = "x".repeat(400);
    let out = args_summary("bash", &serde_json::json!({ "command": long }));
    assert_eq!(out.chars().count(), SUMMARY_CHARS + 1);
}

#[test]
fn result_and_call_helpers() {
    let block = ContentBlock::ToolCall {
        id: CallId::from_db("c".to_string()),
        name: "read".to_string(),
        arguments: serde_json::json!({}),
    };
    assert!(is_tool_call(&block));
    let payload = MessagePayload::ToolResult {
        call_id: CallId::from_db("c".to_string()),
        output: "o".to_string(),
        prompt_output: None,
        ok: false,
        duration_ms: 3,
        timeout_ms: 0,
    };
    let (id, ok, dur, out) = decode_result(&payload).unwrap();
    assert_eq!(id.as_str(), "c");
    assert!(!ok);
    assert_eq!(dur, 3);
    assert_eq!(out, "o");
}

#[tokio::test]
async fn light_audit_omits_bodies_and_detail_fetches_one_call() {
    let store = Store::open_in_memory().await.unwrap();
    let session = store
        .create_session(SessionKind::Root, None, None, "/tmp", None)
        .await
        .unwrap();
    let run = RunId::new();
    let call = CallId::from_db("call_light".to_string());
    let msg = store
        .append_message(
            &session.id,
            None,
            tool_call_message(
                "call_light",
                "read",
                serde_json::json!({"path": "src/lib.rs"}),
            ),
        )
        .await
        .unwrap();
    store
        .add_provenance(
            &session.id,
            &run,
            Some(&msg.id),
            Some(&call),
            Some("read"),
            crate::model::message::Decision::Allow,
            "mode:ask/read",
            Some("ok"),
        )
        .await
        .unwrap();
    store
        .append_message(
            &session.id,
            Some(&msg.id),
            MessagePayload::ToolResult {
                call_id: call.clone(),
                output: "very large output".to_string(),
                prompt_output: None,
                ok: true,
                duration_ms: 7,
                timeout_ms: 0,
            },
        )
        .await
        .unwrap();

    let light = store.session_tool_audit_light(&session.id, 10).await.unwrap();
    assert_eq!(light.total, 1);
    let row = &light.calls[0];
    assert_eq!(row.status, ToolCallStatus::Ok);
    assert_eq!(row.args_summary, "src/lib.rs");
    assert!(row.args.is_none());
    assert!(row.output.is_none());
    assert_eq!(row.rule.as_deref(), Some("mode:ask/read"));

    let detail = store
        .session_tool_audit_call(&session.id, &call)
        .await
        .unwrap();
    assert_eq!(detail.args.as_ref().unwrap()["path"], "src/lib.rs");
    assert_eq!(detail.output.as_deref(), Some("very large output"));
    assert_eq!(detail.rule.as_deref(), Some("mode:ask/read"));
    assert!(store
        .session_tool_audit_call(&session.id, &CallId::from_db("missing".to_string()))
        .await
        .is_err());
}
