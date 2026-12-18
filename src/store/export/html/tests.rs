use super::*;
use crate::model::ids::{CallId, MessageId, SessionId};
use crate::model::session::SessionKind;
use serde_json::json;

fn session() -> Session {
    Session {
        id: SessionId::from_db("00000000000000000000000000000001".into()),
        kind: SessionKind::Root,
        parent_session_id: None,
        project_id: None,
        cwd: "/tmp/<work>".into(),
        title: Some("修复 <script>alert(1)</script>".into()),
        created_at: 0,
        updated_at: 0,
        leaf_message_id: None,
        archived: false,
        pinned: false,
        proxy_id: None,
        meta: json!({}),
    }
}

fn message(id: &str, payload: MessagePayload, created_at: i64) -> Message {
    Message {
        id: MessageId::from_db(format!("{id:0>32}")),
        session_id: SessionId::from_db("00000000000000000000000000000001".into()),
        parent_id: None,
        kind: payload.kind().into(),
        payload,
        created_at,
    }
}

#[test]
fn exports_standalone_html_with_escaped_conversation_and_tools() {
    let s = session();
    let call = CallId::from_db("00000000000000000000000000000009".into());
    let user = message(
        "2",
        MessagePayload::Message {
            role: Role::User,
            content: vec![
                ContentBlock::Text {
                    text: "请检查 <b>文件</b> & 输出".into(),
                },
                ContentBlock::Image {
                    mime: "image/png\"><script>x</script>".into(),
                    data: "AAAA".into(),
                },
            ],
            usage: None,
        },
        1000,
    );
    let assistant = message(
        "3",
        MessagePayload::Message {
            role: Role::Assistant,
            content: vec![
                ContentBlock::Thinking {
                    text: "先看 <目录>".into(),
                },
                ContentBlock::Text {
                    text: "好的，我来检查。".into(),
                },
                ContentBlock::ToolCall {
                    id: call.clone(),
                    name: "bash".into(),
                    arguments: json!({"command": "ls -la"}),
                },
            ],
            usage: Some(Usage {
                prompt_tokens: 10,
                completion_tokens: 2,
                total_tokens: 12,
                cached_tokens: Some(0),
            }),
        },
        2000,
    );
    let result = message(
        "4",
        MessagePayload::ToolResult {
            call_id: call,
            output: "<script>evil()</script> & done".into(),
            prompt_output: None,
            ok: false,
            duration_ms: 7,
            timeout_ms: 0,
        },
        3000,
    );
    let html = export_session_html(&s, &[user, assistant, result]);
    assert!(html.starts_with("<!DOCTYPE html>"));
    assert!(html.contains("<html lang=\"zh-CN\">"));
    assert!(html.contains("修复 &lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(!html.contains("<script>alert(1)</script>"));
    assert!(html.contains("请检查 &lt;b&gt;文件&lt;/b&gt; &amp; 输出"));
    assert!(html.contains("思考过程"));
    assert!(html.contains("bash"));
    assert!(html.contains("ls -la"));
    assert!(html.contains("失败"));
    assert!(html.contains("7 ms"));
    assert!(html.contains("&lt;script&gt;evil()&lt;/script&gt; &amp; done"));
    assert!(!html.contains("<script>evil()"));
    assert!(html.contains("data:image/png;base64,AAAA"));
    assert!(!html.contains("onerror"));
    assert_eq!(html.matches("工具结果").count(), 0);
}

#[test]
fn renders_orphan_results_and_meta_events() {
    let s = session();
    let call = CallId::from_db("00000000000000000000000000000009".into());
    let result = message(
        "2",
        MessagePayload::ToolResult {
            call_id: call,
            output: "standalone output".into(),
            prompt_output: None,
            ok: true,
            duration_ms: 3,
            timeout_ms: 0,
        },
        1000,
    );
    let change = message(
        "3",
        MessagePayload::ModelChange {
            provider: "openai".into(),
            id: "gpt-4.1".into(),
        },
        2000,
    );
    let html = export_session_html(&s, &[result, change]);
    assert!(html.contains("standalone output"));
    assert!(html.contains("成功"));
    assert!(html.contains("模型切换"));
    assert!(html.contains("gpt-4.1"));
}
