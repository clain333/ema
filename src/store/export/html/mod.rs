//! Standalone HTML export that opens directly in a browser and shows the
//! conversation together with complete tool calls and results.

use crate::model::message::{
    CompactionKind, ContentBlock, Decision, Message, MessagePayload, Role, Usage,
};
use crate::model::session::Session;
use crate::model::time::iso8601;

mod style;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use style::STYLE;

struct ToolOutcome<'a> {
    output: &'a str,
    ok: bool,
    duration_ms: u64,
}

struct ProvenanceInfo<'a> {
    decision: Decision,
    rule: &'a str,
    detail: Option<&'a str>,
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn json_pretty(value: &serde_json::Value) -> String {
    match serde_json::to_string_pretty(value) {
        Ok(text) => text,
        Err(_) => value.to_string(),
    }
}

fn collect_tool_outcomes<'a>(messages: &'a [Message]) -> HashMap<&'a str, ToolOutcome<'a>> {
    let mut outcomes = HashMap::new();
    for message in messages {
        if let MessagePayload::ToolResult {
            call_id,
            output,
            ok,
            duration_ms,
            ..
        } = &message.payload
        {
            outcomes.insert(
                call_id.as_str(),
                ToolOutcome {
                    output,
                    ok: *ok,
                    duration_ms: *duration_ms,
                },
            );
        }
    }
    outcomes
}

fn collect_provenance<'a>(messages: &'a [Message]) -> HashMap<&'a str, ProvenanceInfo<'a>> {
    let mut map = HashMap::new();
    for message in messages {
        if let MessagePayload::Provenance {
            call_id,
            rule,
            decision,
            detail,
        } = &message.payload
        {
            map.insert(
                call_id.as_str(),
                ProvenanceInfo {
                    decision: *decision,
                    rule,
                    detail: detail.as_deref(),
                },
            );
        }
    }
    map
}

fn collect_call_ids(messages: &[Message]) -> HashSet<&str> {
    let mut ids = HashSet::new();
    for message in messages {
        if let MessagePayload::Message { content, .. } = &message.payload {
            for block in content {
                if let ContentBlock::ToolCall { id, .. } = block {
                    ids.insert(id.as_str());
                }
            }
        }
    }
    ids
}

fn role_label(role: Role) -> &'static str {
    match role {
        Role::System => "系统",
        Role::User => "用户",
        Role::Assistant => "助手",
        Role::Tool => "工具",
    }
}

fn role_class(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn decision_label(decision: Decision) -> &'static str {
    match decision {
        Decision::Allow => "允许",
        Decision::Ask => "询问",
        Decision::Deny => "拒绝",
    }
}

fn render_status(outcome: Option<&ToolOutcome<'_>>) -> String {
    match outcome {
        Some(o) if o.ok => "<span class=\"badge ok\">成功</span>".to_string(),
        Some(_) => "<span class=\"badge error\">失败</span>".to_string(),
        None => "<span class=\"badge pending\">无结果</span>".to_string(),
    }
}

fn render_duration(outcome: Option<&ToolOutcome<'_>>) -> String {
    match outcome {
        Some(o) => format!("<span class=\"tool-duration\">{} ms</span>", o.duration_ms),
        None => String::new(),
    }
}

fn safe_image_mime(mime: &str) -> &str {
    let valid = mime.starts_with("image/")
        && mime.len() <= 64
        && mime
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '+' | '-' | '.'));
    if valid {
        mime
    } else {
        "image/png"
    }
}

fn render_image(mime: &str, data: &str) -> String {
    let mime = safe_image_mime(mime);
    let src = format!("data:{mime};base64,{data}");
    format!(
        "<figure class=\"image\"><img src=\"{}\" alt=\"图片附件\" loading=\"lazy\"></figure>\n",
        escape_html(&src)
    )
}

fn render_tool_call(
    id: &str,
    name: &str,
    arguments: &serde_json::Value,
    outcome: Option<&ToolOutcome<'_>>,
    provenance: Option<&ProvenanceInfo<'_>>,
) -> String {
    let mut out = String::new();
    out.push_str("<details class=\"tool\" open>\n<summary class=\"tool-head\">");
    out.push_str(&format!(
        "<span class=\"tool-name\">{}</span>{}",
        escape_html(name),
        render_status(outcome)
    ));
    out.push_str(&render_duration(outcome));
    out.push_str("</summary>\n<div class=\"tool-body\">\n");
    out.push_str(&format!(
        "<div class=\"tool-id\">调用 ID: <code>{}</code></div>\n",
        escape_html(id)
    ));
    if let Some(prov) = provenance {
        let mut audit = format!(
            "决策: {} · 规则: <code>{}</code>",
            decision_label(prov.decision),
            escape_html(prov.rule)
        );
        if let Some(detail) = prov.detail.filter(|d| !d.trim().is_empty()) {
            audit.push_str(&format!(" · {}", escape_html(detail)));
        }
        out.push_str(&format!("<div class=\"tool-audit\">{audit}</div>\n"));
    }
    out.push_str("<div class=\"label\">参数</div>\n<pre class=\"code\">");
    out.push_str(&escape_html(&json_pretty(arguments)));
    out.push_str("</pre>\n");
    out.push_str("<div class=\"label\">结果</div>\n");
    match outcome {
        Some(o) if o.output.trim().is_empty() => {
            out.push_str("<div class=\"muted\">(无输出)</div>\n");
        }
        Some(o) => {
            let class = if o.ok { "code" } else { "code is-error" };
            out.push_str(&format!("<pre class=\"{class}\">"));
            out.push_str(&escape_html(o.output));
            out.push_str("</pre>\n");
        }
        None => out.push_str("<div class=\"muted\">未找到对应的工具结果。</div>\n"),
    }
    out.push_str("</div>\n</details>\n");
    out
}

fn render_orphan_tool_result(created_at: i64, call_id: &str, outcome: &ToolOutcome<'_>) -> String {
    let mut out = format!(
        "<li class=\"event\"><article class=\"card tool\">\n<header class=\"card-head\"><span class=\"role\">工具结果</span><time>{}</time></header>\n<div class=\"card-body\">\n",
        escape_html(&iso8601(created_at))
    );
    out.push_str(&format!(
        "<div class=\"tool-id\">调用 ID: <code>{}</code> {} {}</div>\n",
        escape_html(call_id),
        render_status(Some(outcome)),
        render_duration(Some(outcome))
    ));
    if outcome.output.trim().is_empty() {
        out.push_str("<div class=\"muted\">(无输出)</div>\n");
    } else {
        let class = if outcome.ok { "code" } else { "code is-error" };
        out.push_str(&format!(
            "<pre class=\"{class}\">{}</pre>\n",
            escape_html(outcome.output)
        ));
    }
    out.push_str("</div>\n</article>\n</li>\n");
    out
}

fn render_usage(usage: &Usage) -> String {
    let mut parts = vec![
        format!("输入 {}", usage.prompt_tokens),
        format!("输出 {}", usage.completion_tokens),
    ];
    if let Some(cached) = usage.cached_tokens {
        parts.push(format!("缓存 {}", cached));
    }
    parts.push(format!("合计 {}", usage.total_tokens));
    format!("<footer class=\"usage\">{}</footer>\n", parts.join(" · "))
}

fn render_blocks(
    content: &[ContentBlock],
    outcomes: &HashMap<&str, ToolOutcome<'_>>,
    provenance: &HashMap<&str, ProvenanceInfo<'_>>,
) -> String {
    let mut body = String::new();
    for block in content {
        match block {
            ContentBlock::Text { text } => {
                if !text.trim().is_empty() {
                    body.push_str(&format!(
                        "<div class=\"text\">{}</div>\n",
                        escape_html(text)
                    ));
                }
            }
            ContentBlock::Thinking { text } => {
                if !text.trim().is_empty() {
                    body.push_str("<details class=\"thinking\" open><summary>思考过程</summary>");
                    body.push_str(&format!(
                        "<div class=\"thinking-body\">{}</div></details>\n",
                        escape_html(text)
                    ));
                }
            }
            ContentBlock::Image { mime, data } => {
                body.push_str(&render_image(mime, data));
            }
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => {
                body.push_str(&render_tool_call(
                    id.as_str(),
                    name,
                    arguments,
                    outcomes.get(id.as_str()).map(|o| o as &ToolOutcome<'_>),
                    provenance
                        .get(id.as_str())
                        .map(|p| p as &ProvenanceInfo<'_>),
                ));
            }
        }
    }
    body
}

fn render_message(
    created_at: i64,
    role: Role,
    content: &[ContentBlock],
    usage: Option<&Usage>,
    outcomes: &HashMap<&str, ToolOutcome<'_>>,
    provenance: &HashMap<&str, ProvenanceInfo<'_>>,
) -> String {
    let body = render_blocks(content, outcomes, provenance);
    let usage_html = usage.map(render_usage).unwrap_or_default();
    format!(
        "<li class=\"event\"><article class=\"card {}\">\n<header class=\"card-head\"><span class=\"role\">{}</span><time>{}</time></header>\n<div class=\"card-body\">\n{}</div>\n{}</article>\n</li>\n",
        role_class(role),
        role_label(role),
        escape_html(&iso8601(created_at)),
        body,
        usage_html
    )
}

fn render_compaction(
    created_at: i64,
    summary: &str,
    tokens_before: usize,
    tokens_after: usize,
    kind: Option<CompactionKind>,
) -> String {
    let title = if kind == Some(CompactionKind::Merge) {
        "上下文压缩（合并摘要）"
    } else {
        "上下文压缩"
    };
    format!(
        "<li class=\"event\"><article class=\"card notice\">\n<header class=\"card-head\"><span class=\"role\">{title}</span><time>{}</time></header>\n<footer class=\"usage\">压缩前 {} tokens · 压缩后 {} tokens</footer>\n<details class=\"thinking\" open><summary>摘要</summary><div class=\"thinking-body\">{}</div></details>\n</article>\n</li>\n",
        escape_html(&iso8601(created_at)),
        tokens_before,
        tokens_after,
        escape_html(summary)
    )
}

fn render_divider(created_at: i64, text: &str) -> String {
    format!(
        "<li class=\"event\"><div class=\"divider\">{text} · {}</div></li>\n",
        escape_html(&iso8601(created_at))
    )
}

fn render_custom(created_at: i64, namespace: &str, value: &serde_json::Value) -> String {
    format!(
        "<li class=\"event\"><article class=\"card notice\">\n<header class=\"card-head\"><span class=\"role\">{}</span><time>{}</time></header>\n<div class=\"card-body\"><pre class=\"code\">{}</pre></div>\n</article>\n</li>\n",
        escape_html(namespace),
        escape_html(&iso8601(created_at)),
        escape_html(&json_pretty(value))
    )
}

fn render_payload(
    message: &Message,
    outcomes: &HashMap<&str, ToolOutcome<'_>>,
    provenance: &HashMap<&str, ProvenanceInfo<'_>>,
    call_ids: &HashSet<&str>,
) -> String {
    match &message.payload {
        MessagePayload::Message {
            role,
            content,
            usage,
        } => render_message(
            message.created_at,
            *role,
            content,
            usage.as_ref(),
            outcomes,
            provenance,
        ),
        MessagePayload::ToolResult {
            call_id,
            output,
            ok,
            duration_ms,
            ..
        } => {
            if call_ids.contains(call_id.as_str()) {
                String::new()
            } else {
                let outcome = ToolOutcome {
                    output,
                    ok: *ok,
                    duration_ms: *duration_ms,
                };
                render_orphan_tool_result(message.created_at, call_id.as_str(), &outcome)
            }
        }
        MessagePayload::Compaction {
            summary,
            tokens_before,
            tokens_after,
            compaction_kind,
            ..
        } => render_compaction(
            message.created_at,
            summary,
            *tokens_before,
            *tokens_after,
            *compaction_kind,
        ),
        MessagePayload::Custom { namespace, value } => {
            render_custom(message.created_at, namespace, value)
        }
        MessagePayload::ModelChange { provider, id } => render_divider(
            message.created_at,
            &format!(
                "模型切换: <code>{}</code> / <code>{}</code>",
                escape_html(provider),
                escape_html(id)
            ),
        ),
        MessagePayload::ReasoningEffortChange { effort } => render_divider(
            message.created_at,
            &format!("推理强度: {}", effort.as_str()),
        ),
        MessagePayload::ContextEdit {
            removed_message_ids,
        } => render_divider(
            message.created_at,
            &format!("上下文编辑：移除 {} 条消息", removed_message_ids.len()),
        ),
        MessagePayload::Provenance { .. } => String::new(),
    }
}

/// Build a self-contained HTML document with inline CSS and escaped content.
pub fn export_session_html(session: &Session, messages: &[Message]) -> String {
    let title = session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("EMA 会话");
    let outcomes = collect_tool_outcomes(messages);
    let provenance = collect_provenance(messages);
    let call_ids = collect_call_ids(messages);
    let mut out = String::new();
    out.push_str("<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head>\n");
    out.push_str("<meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    out.push_str(&format!("<title>{} · EMA</title>\n", escape_html(title)));
    out.push_str("<style>");
    out.push_str(STYLE);
    out.push_str("</style>\n</head>\n<body>\n<main class=\"page\">\n");
    out.push_str("<header class=\"hero\">\n<p class=\"kicker\">EMA 会话导出</p>\n");
    out.push_str(&format!(
        "<h1>{}</h1>\n<div class=\"meta\">",
        escape_html(title)
    ));
    out.push_str(&format!(
        "<span>会话 <code>{}</code></span>",
        escape_html(session.id.as_str())
    ));
    out.push_str(&format!(
        "<span>工作目录 <code>{}</code></span>",
        escape_html(&session.cwd)
    ));
    out.push_str(&format!(
        "<span>创建于 {}</span>",
        escape_html(&iso8601(session.created_at))
    ));
    out.push_str(&format!("<span>消息 {} 条</span>", messages.len()));
    out.push_str("</div>\n</header>\n<ol class=\"timeline\">\n");
    for message in messages {
        out.push_str(&render_payload(message, &outcomes, &provenance, &call_ids));
    }
    out.push_str("</ol>\n");
    out.push_str(&format!(
        "<footer class=\"footer\">由 EMA 导出 · {}</footer>\n",
        escape_html(&iso8601(session.updated_at))
    ));
    out.push_str("</main>\n</body>\n</html>\n");
    out
}
