//! Session tool audit: every tool call the session ever made, joined with its
//! stored result and the policy decision that allowed it.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::ids::{CallId, RunId, SessionId};
use crate::model::message::{ContentBlock, MessagePayload};
use crate::model::time::iso8601;
use crate::store::{now_ms, Store, StoreError};

/// How a tool call ended, as far as the transcript is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    /// A result row exists and reports success.
    Ok,
    /// A result row exists and reports failure.
    Failed,
    /// The call was approved but never produced a result (crash or abort).
    Missing,
    /// Policy denied the call, so the tool itself never ran.
    Denied,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub call_id: CallId,
    pub run_id: RunId,
    pub name: String,
    /// Compact, single-line rendering of the arguments for list views.
    pub args_summary: String,
    /// Full argument object, for the detail panel. Omitted in light list mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<serde_json::Value>,
    pub status: ToolCallStatus,
    /// Full tool output, for the detail panel. Omitted in light list mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub duration_ms: Option<u64>,
    /// Policy decision that authorised the call, when one was recorded.
    pub decision: Option<String>,
    pub rule: Option<String>,
    pub detail: Option<String>,
    pub created_at: i64,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionToolAudit {
    pub session_id: SessionId,
    pub generated_at: i64,
    pub total: u64,
    pub ok: u64,
    pub failed: u64,
    pub denied: u64,
    pub missing: u64,
    pub total_duration_ms: u64,
    /// Per-tool totals, sorted by call count descending.
    pub tools: Vec<ToolUsage>,
    /// Newest first.
    pub calls: Vec<ToolCallRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolUsage {
    pub name: String,
    pub calls: u64,
    pub failed: u64,
    pub denied: u64,
    pub duration_ms: u64,
}

/// Longest argument preview kept for the list view.
const SUMMARY_CHARS: usize = 160;

/// One-line, human-readable rendering of a tool call's arguments.
pub fn args_summary(name: &str, args: &serde_json::Value) -> String {
    let primary = match name {
        "bash" => args.get("command").and_then(|v| v.as_str()),
        "agent" | "role" => match args.get("op").and_then(|v| v.as_str()) {
            Some("spawn") => args.get("task").and_then(|v| v.as_str()),
            Some("steer") | Some("abort") => args.get("run_id").and_then(|v| v.as_str()),
            _ => args.get("op").and_then(|v| v.as_str()),
        },
        "toolbox" => match args.get("op").and_then(|v| v.as_str()) {
            Some("tools") | Some("describe") => args.get("server").or_else(|| args.get("tool")).and_then(|v| v.as_str()),
            Some("enable") | Some("disable") => args.get("server").and_then(|v| v.as_str()),
            Some("add") => args.get("name").and_then(|v| v.as_str()),
            _ => args.get("op").and_then(|v| v.as_str()),
        },
        "skill" => match args.get("op").and_then(|v| v.as_str()) {
            Some("get") => args.get("name").and_then(|v| v.as_str()),
            Some("add") => args.get("name").and_then(|v| v.as_str()),
            _ => args.get("op").and_then(|v| v.as_str()),
        },
        // Retired names that still appear in older audit rows.
        "read" | "write" | "edit" => args.get("path").and_then(|v| v.as_str()),
        // Retired names that still appear in older audit rows.
        "role_steer" | "role_abort" | "agent_steer" | "agent_abort" => {
            args.get("run_id").and_then(|v| v.as_str())
        }
        _ => None,
    };
    let text = match primary {
        Some(v) => v.to_string(),
        None => match args {
            serde_json::Value::Object(map) if !map.is_empty() => {
                serde_json::to_string(args).unwrap_or_default()
            }
            serde_json::Value::Null => String::new(),
            other => other.to_string(),
        },
    };
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= SUMMARY_CHARS {
        return flat;
    }
    let mut out: String = flat.chars().take(SUMMARY_CHARS).collect();
    out.push('…');
    out
}

fn row_to_call(
    id: String,
    name: String,
    args: serde_json::Value,
    created_at: i64,
    light: bool,
) -> ToolCallRecord {
    let summary = args_summary(&name, &args);
    ToolCallRecord {
        call_id: CallId::from_db(id),
        run_id: RunId::default(),
        name,
        args_summary: summary,
        args: if light { None } else { Some(args) },
        status: ToolCallStatus::Missing,
        output: None,
        duration_ms: None,
        decision: None,
        rule: None,
        detail: None,
        created_at,
        at: iso8601(created_at),
    }
}

// Newest first: the caller stops as soon as it has `limit` calls, so older
// tool-call payloads (which may contain large file contents) are never parsed.
const CALLS_SQL: &str = "SELECT m.id, m.payload, m.created_at \
     FROM messages m \
     WHERE m.session_id = ?1 AND m.kind = 'message' AND m.payload LIKE '%\"tool_call\"%' \
     ORDER BY m.created_at DESC, m.rowid DESC";

const PROVENANCE_SQL: &str = "SELECT p.call_id, p.decision, p.rule, p.detail, p.run_id \
     FROM provenance p JOIN json_each(?2) s ON s.value = p.call_id \
     WHERE p.session_id = ?1 ORDER BY p.id ASC";

const RESULTS_SQL: &str = "SELECT m.payload \
     FROM messages m JOIN json_each(?2) s \
       ON s.value = CASE WHEN json_valid(m.payload) \
           THEN json_extract(m.payload, '$.call_id') END \
     WHERE m.session_id = ?1 AND m.kind = 'tool_result'";

const RESULTS_LIGHT_SQL: &str = "SELECT \
       CASE WHEN json_valid(m.payload) THEN json_extract(m.payload, '$.call_id') END, \
       CASE WHEN json_valid(m.payload) THEN json_extract(m.payload, '$.ok') END, \
       CASE WHEN json_valid(m.payload) THEN json_extract(m.payload, '$.duration_ms') END \
     FROM messages m JOIN json_each(?2) s \
       ON s.value = CASE WHEN json_valid(m.payload) \
           THEN json_extract(m.payload, '$.call_id') END \
     WHERE m.session_id = ?1 AND m.kind = 'tool_result' AND json_valid(m.payload)";

impl Store {
    /// Every tool call in the session's own message tree, joined with results
    /// and policy provenance. `limit` keeps the newest calls and is applied
    /// after sorting, so totals always describe the returned slice.
    pub async fn session_tool_audit(
        &self,
        session_id: &SessionId,
        limit: u32,
    ) -> Result<SessionToolAudit, StoreError> {
        self.session_tool_audit_inner(session_id, limit, false).await
    }

    /// Same audit without full argument objects or tool output bodies. Used by
    /// the chat/requests views, which only need decisions, status and timing.
    pub async fn session_tool_audit_light(
        &self,
        session_id: &SessionId,
        limit: u32,
    ) -> Result<SessionToolAudit, StoreError> {
        self.session_tool_audit_inner(session_id, limit, true).await
    }

    async fn session_tool_audit_inner(
        &self,
        session_id: &SessionId,
        limit: u32,
        light: bool,
    ) -> Result<SessionToolAudit, StoreError> {
        let sid = session_id.clone();
        let limit = limit.clamp(1, 2000) as usize;
        self.call(move |conn| {
            let mut calls: Vec<ToolCallRecord> = Vec::with_capacity(limit.min(256));
            {
                let mut stmt = conn.prepare(CALLS_SQL)?;
                let mut rows = stmt.query(rusqlite::params![sid.as_str()])?;
                'outer: while let Some(row) = rows.next()? {
                    let id: String = row.get(0)?;
                    let payload: String = row.get(1)?;
                    let created_at: i64 = row.get(2)?;
                    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&payload) else {
                        continue;
                    };
                    let Some(blocks) = parsed.get("content").and_then(|v| v.as_array()) else {
                        continue;
                    };
                    for block in blocks.iter().rev() {
                        if block.get("type").and_then(|v| v.as_str()) != Some("tool_call") {
                            continue;
                        }
                        let Some(name) = block.get("name").and_then(|v| v.as_str()) else {
                            continue;
                        };
                        let args = block
                            .get("arguments")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        let call_id = block
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or(id.as_str())
                            .to_string();
                        calls.push(row_to_call(
                            call_id,
                            name.to_string(),
                            args,
                            created_at,
                            light,
                        ));
                        if calls.len() >= limit {
                            break 'outer;
                        }
                    }
                }
            }

            if calls.is_empty() {
                return Ok(SessionToolAudit {
                    session_id: sid,
                    generated_at: now_ms(),
                    total: 0,
                    ok: 0,
                    failed: 0,
                    denied: 0,
                    missing: 0,
                    total_duration_ms: 0,
                    tools: Vec::new(),
                    calls: Vec::new(),
                });
            }

            let ids: Vec<&str> = calls.iter().map(|c| c.call_id.as_str()).collect();
            let ids_json = serde_json::to_string(&ids)?;

            let mut results: HashMap<String, (bool, u64, Option<String>)> = HashMap::new();
            if light {
                let mut stmt = conn.prepare(RESULTS_LIGHT_SQL)?;
                let mut rows =
                    stmt.query(rusqlite::params![sid.as_str(), ids_json.as_str()])?;
                while let Some(row) = rows.next()? {
                    let Some(call_id) = row.get::<_, Option<String>>(0)? else {
                        continue;
                    };
                    let ok = row.get::<_, Option<i64>>(1)?.unwrap_or(0) != 0;
                    let duration = row.get::<_, Option<i64>>(2)?.unwrap_or(0).max(0) as u64;
                    results.insert(call_id, (ok, duration, None));
                }
            } else {
                let mut stmt = conn.prepare(RESULTS_SQL)?;
                let mut rows =
                    stmt.query(rusqlite::params![sid.as_str(), ids_json.as_str()])?;
                while let Some(row) = rows.next()? {
                    let payload: String = row.get(0)?;
                    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&payload) else {
                        continue;
                    };
                    let Some(call_id) = parsed.get("call_id").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let ok = parsed.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                    let duration = parsed
                        .get("duration_ms")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let output = parsed
                        .get("output")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    results.insert(call_id.to_string(), (ok, duration, Some(output)));
                }
            }

            let mut provenance: HashMap<String, (String, String, Option<String>, String)> =
                HashMap::new();
            {
                let mut stmt = conn.prepare(PROVENANCE_SQL)?;
                let mut rows =
                    stmt.query(rusqlite::params![sid.as_str(), ids_json.as_str()])?;
                while let Some(row) = rows.next()? {
                    let call_id: String = row.get(0)?;
                    provenance.insert(
                        call_id,
                        (
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, Option<String>>(3)?,
                            row.get::<_, String>(4)?,
                        ),
                    );
                }
            }

            for call in calls.iter_mut() {
                if let Some((decision, rule, detail, run_id)) =
                    provenance.get(call.call_id.as_str())
                {
                    call.decision = Some(decision.clone());
                    call.rule = Some(rule.clone());
                    call.detail = detail.clone();
                    call.run_id = RunId::from_db(run_id.clone());
                }
                if let Some((ok, duration, output)) = results.get(call.call_id.as_str()) {
                    call.status = if *ok {
                        ToolCallStatus::Ok
                    } else {
                        ToolCallStatus::Failed
                    };
                    call.duration_ms = Some(*duration);
                    call.output = output.clone();
                }
                // A policy refusal still writes a synthetic error result for the
                // model, but the tool itself never ran: keep the row classified
                // as denied so the UI does not report it as an execution failure.
                if call.decision.as_deref() == Some("deny") {
                    call.status = ToolCallStatus::Denied;
                }
            }

            let mut usage: HashMap<String, ToolUsage> = HashMap::new();
            let mut audit = SessionToolAudit {
                session_id: sid.clone(),
                generated_at: now_ms(),
                total: 0,
                ok: 0,
                failed: 0,
                denied: 0,
                missing: 0,
                total_duration_ms: 0,
                tools: Vec::new(),
                calls: Vec::new(),
            };
            for call in &calls {
                audit.total += 1;
                audit.total_duration_ms += call.duration_ms.unwrap_or(0);
                match call.status {
                    ToolCallStatus::Ok => audit.ok += 1,
                    ToolCallStatus::Failed => audit.failed += 1,
                    ToolCallStatus::Denied => audit.denied += 1,
                    ToolCallStatus::Missing => audit.missing += 1,
                }
                let entry = usage.entry(call.name.clone()).or_insert(ToolUsage {
                    name: call.name.clone(),
                    calls: 0,
                    failed: 0,
                    denied: 0,
                    duration_ms: 0,
                });
                entry.calls += 1;
                entry.duration_ms += call.duration_ms.unwrap_or(0);
                match call.status {
                    ToolCallStatus::Failed => entry.failed += 1,
                    ToolCallStatus::Denied => entry.denied += 1,
                    _ => {}
                }
            }
            let mut tools: Vec<ToolUsage> = usage.into_values().collect();
            tools.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.name.cmp(&b.name)));
            audit.tools = tools;
            audit.calls = calls;
            Ok(audit)
        })
        .await
    }

    /// Full details (args + output) for one tool call. The audit list omits
    /// these bodies so opening the page does not load every historical output.
    pub async fn session_tool_audit_call(
        &self,
        session_id: &SessionId,
        call_id: &CallId,
    ) -> Result<ToolCallRecord, StoreError> {
        let sid = session_id.clone();
        let cid = call_id.as_str().to_string();
        self.call(move |conn| {
            let mut found: Option<ToolCallRecord> = None;
            {
                let mut stmt = conn.prepare(
                    "SELECT m.id, m.payload, m.created_at FROM messages m \
                     WHERE m.session_id = ?1 AND m.kind = 'message' \
                       AND m.payload LIKE '%' || ?2 || '%' \
                     ORDER BY m.created_at DESC, m.rowid DESC",
                )?;
                let mut rows = stmt.query(rusqlite::params![sid.as_str(), cid.as_str()])?;
                while let Some(row) = rows.next()? {
                    let msg_id: String = row.get(0)?;
                    let payload: String = row.get(1)?;
                    let created_at: i64 = row.get(2)?;
                    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&payload) else {
                        continue;
                    };
                    let Some(blocks) = parsed.get("content").and_then(|v| v.as_array()) else {
                        continue;
                    };
                    for block in blocks.iter().rev() {
                        if block.get("type").and_then(|v| v.as_str()) != Some("tool_call") {
                            continue;
                        }
                        let Some(name) = block.get("name").and_then(|v| v.as_str()) else {
                            continue;
                        };
                        let block_id = block
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or(msg_id.as_str());
                        if block_id != cid {
                            continue;
                        }
                        let args = block
                            .get("arguments")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        found = Some(row_to_call(
                            block_id.to_string(),
                            name.to_string(),
                            args,
                            created_at,
                            false,
                        ));
                        break;
                    }
                    if found.is_some() {
                        break;
                    }
                }
            }
            let Some(mut call) = found else {
                return Err(StoreError::NotFound(format!("tool call {cid}")));
            };

            {
                let mut stmt = conn.prepare(
                    "SELECT decision, rule, detail, run_id FROM provenance \
                     WHERE session_id = ?1 AND call_id = ?2 ORDER BY id ASC",
                )?;
                let mut rows = stmt.query(rusqlite::params![sid.as_str(), cid.as_str()])?;
                while let Some(row) = rows.next()? {
                    call.decision = Some(row.get(0)?);
                    call.rule = Some(row.get(1)?);
                    call.detail = row.get(2)?;
                    call.run_id = RunId::from_db(row.get::<_, String>(3)?);
                }
            }

            {
                let mut stmt = conn.prepare(
                    "SELECT m.payload FROM messages m \
                     WHERE m.session_id = ?1 AND m.kind = 'tool_result' \
                       AND (CASE WHEN json_valid(m.payload) \
                           THEN json_extract(m.payload, '$.call_id') END) = ?2 \
                     ORDER BY m.created_at DESC, m.rowid DESC LIMIT 1",
                )?;
                let mut rows = stmt.query(rusqlite::params![sid.as_str(), cid.as_str()])?;
                if let Some(row) = rows.next()? {
                    let payload: String = row.get(0)?;
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&payload) {
                        let ok = parsed.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                        let duration = parsed
                            .get("duration_ms")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let output = parsed
                            .get("output")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        call.status = if ok {
                            ToolCallStatus::Ok
                        } else {
                            ToolCallStatus::Failed
                        };
                        call.duration_ms = Some(duration);
                        call.output = Some(output);
                    }
                }
            }
            if call.decision.as_deref() == Some("deny") {
                call.status = ToolCallStatus::Denied;
            }
            Ok(call)
        })
        .await
    }
}

/// Decode a stored tool_result payload. Kept public for tests.
pub fn decode_result(payload: &MessagePayload) -> Option<(CallId, bool, u64, String)> {
    match payload {
        MessagePayload::ToolResult {
            call_id,
            output,
            ok,
            duration_ms,
            ..
        } => Some((call_id.clone(), *ok, *duration_ms, output.clone())),
        _ => None,
    }
}

/// True when the block is a tool call. Kept public for tests.
pub fn is_tool_call(block: &ContentBlock) -> bool {
    matches!(block, ContentBlock::ToolCall { .. })
}

#[cfg(test)]
#[path = "tool_audit_tests.rs"]
mod tests;
