//! Session CRUD, message pages, forks, exports and request logs.

use crate::http::error::ApiError;
use crate::http::AppState;
use crate::model::event::{LoopState, RunStatus};
use crate::model::ids::{CallId, MessageId, ProjectId, RunId, SessionId};
use crate::model::session::{
    CreateSessionRequest, PatchSessionRequest, Session, SessionDetail, SessionKind,
    SessionStatusView,
};
use crate::store::export::{export_session_html, export_session_jsonl};
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use crate::http::extract::Json;
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/sessions", get(list).post(create))
        .route("/sessions/{id}", get(detail).patch(patch).delete(remove))
        .route("/sessions/{id}/messages", get(messages))
        .route("/sessions/{id}/draft", get(get_draft).put(put_draft))
        .route("/sessions/{id}/queued", get(get_queued).put(put_queued))
        .route("/sessions/{id}/stats", get(stats))
        .route("/sessions/{id}/fork", post(fork))
        .route("/sessions/{id}/audit", get(audit))
        .route("/sessions/{id}/tool-audit", get(tool_audit))
        .route(
            "/sessions/{id}/tool-audit/call/{call_id}",
            get(tool_audit_call),
        )
        .route(
            "/sessions/{id}/llm-calls",
            get(llm_calls).delete(clear_llm_calls),
        )
        .route("/sessions/{id}/export", get(export))
        .route("/llm-calls/{id}", get(llm_call))
        .route("/roles", get(roles))
        .route("/roles/{id}", get(role_run))
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    all: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    offset: Option<u32>,
}

async fn list(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let all = q.all.as_deref() == Some("1") || q.all.as_deref() == Some("true");
    let rows = state
        .store
        .list_sessions(all, q.limit.unwrap_or(50), q.offset.unwrap_or(0))
        .await?;
    Ok(Json(json!(rows)))
}

async fn create(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateSessionRequest>,
) -> Result<Json<Session>, ApiError> {
    let cwd = std::path::Path::new(&body.cwd);
    if !cwd.is_dir() {
        return Err(ApiError::bad("EMA_BAD_CWD", "cwd is not a directory"));
    }
    let canonical = crate::platform::canonicalize(cwd)
        .map_err(|_| ApiError::bad("EMA_BAD_CWD", "cannot resolve cwd"))?;
    let project = match body.project_id.clone() {
        Some(p) => {
            let project = state.store.get_project(&p).await?;
            let root = crate::platform::canonicalize(std::path::Path::new(&project.root))
                .map_err(|_| ApiError::bad("EMA_BAD_CWD", "cannot resolve project root"))?;
            if !canonical.starts_with(&root) {
                return Err(ApiError::bad(
                    "EMA_BAD_CWD",
                    "cwd must be inside the project root",
                ));
            }
            project
        }
        None => state.store.ensure_project(&canonical).await?,
    };
    if let Some(p) = body.proxy_id.as_ref() {
        state
            .store
            .get_proxy(p)
            .await
            .map_err(|_| ApiError::bad("EMA_BAD_PROXY", format!("unknown proxy: {}", p.as_str())))?;
    }
    let session = state
        .store
        .create_session(
            SessionKind::Root,
            Some(&project.id),
            None,
            &canonical.to_string_lossy(),
            body.title.as_deref(),
        )
        .await?;
    if let Some(p) = body.proxy_id.clone() {
        state
            .store
            .patch_session(&session.id, None, None, None, Some(Some(p)))
            .await?;
    }
    Ok(Json(state.store.get_session(&session.id).await?))
}

#[derive(Deserialize)]
struct DraftBody {
    text: String,
}

async fn get_draft(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let sid = SessionId::from_db(id);
    let session = state.store.get_session(&sid).await?;
    Ok(Json(json!({"text": session.draft()})))
}

async fn put_draft(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<DraftBody>,
) -> Result<Json<Value>, ApiError> {
    let sid = SessionId::from_db(id);
    state.store.set_session_draft(&sid, &body.text).await?;
    let frame = json!({
        "type": "draft",
        "session_id": sid.as_str(),
        "text": body.text,
    });
    state.hub.broadcast(&sid, frame).await;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct QueuedBody {
    #[serde(default)]
    items: Vec<crate::model::session::QueuedPrompt>,
}

async fn get_queued(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let sid = SessionId::from_db(id);
    let session = state.store.get_session(&sid).await?;
    Ok(Json(json!({"items": session.queued_after_run()})))
}

async fn put_queued(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<QueuedBody>,
) -> Result<Json<Value>, ApiError> {
    let sid = SessionId::from_db(id);
    state
        .store
        .set_session_queued_after_run(&sid, &body.items)
        .await?;
    Ok(Json(json!({"ok": true})))
}

async fn detail(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<SessionDetail>, ApiError> {
    let sid = SessionId::from_db(id);
    let session = state.store.get_session(&sid).await?;
    let hub_status = state.hub.status(&sid).await;
    let running = state.run_running(&sid).await;
    let status = SessionStatusView {
        status: if running.is_some() {
            RunStatus::Running
        } else {
            RunStatus::Idle
        },
        loop_state: LoopState {
            run_id: hub_status.run_id.map(crate::model::ids::RunId::from_db),
            turn: hub_status.turn,
            max_turns: 0,
            started_at_ms: 0,
            stalled: false,
        },
        last_seq: 0,
    };
    Ok(Json(SessionDetail { session, status }))
}

async fn patch(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<PatchSessionRequest>,
) -> Result<Json<Session>, ApiError> {
    let sid = SessionId::from_db(id);
    if let Some(Some(p)) = body.proxy_id.as_ref() {
        state
            .store
            .get_proxy(p)
            .await
            .map_err(|_| ApiError::bad("EMA_BAD_PROXY", format!("unknown proxy: {}", p.as_str())))?;
    }
    let s = state
        .store
        .patch_session(&sid, body.title, body.pinned, body.archived, body.proxy_id)
        .await?;
    Ok(Json(s))
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let sid = SessionId::from_db(id);
    state.delete_session(&sid).await?;
    Ok(Json(json!({"ok": true})))
}

/// Token counters for the chat header: lifetime usage plus the live context
/// size and the model's window.
async fn stats(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let sid = SessionId::from_db(id);
    let session = state.store.get_session(&sid).await?;
    let (prompt_tokens, completion_tokens, cached_tokens) =
        state.store.session_token_totals(&sid).await?;
    let latest = state.store.latest_prompt_tokens(&sid).await?;
    let estimated = match session.leaf_message_id.as_ref() {
        Some(leaf) => {
            let path = state.store.path_to_leaf(&sid, leaf).await?;
            crate::store::projection::project_slice(&path)
                .map(|p| p.token_estimate as i64)
                .unwrap_or(0)
        }
        None => 0,
    };
    let cfg = state.config_for(session.project_id.as_ref()).await?;
    let context_window = cfg
        .model
        .context_window_for(cfg.model.effective_model())
        .map(|v| v as i64)
        .unwrap_or(cfg.context.window as i64);
    let cache_hit_ratio = if prompt_tokens > 0 {
        cached_tokens as f64 / prompt_tokens as f64
    } else {
        0.0
    };
    Ok(Json(json!({
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
        "cached_tokens": cached_tokens,
        "cache_hit_ratio": cache_hit_ratio,
        "context_tokens": latest.unwrap_or(estimated),
        "context_window": context_window,
    })))
}

#[derive(Deserialize)]
struct PageQuery {
    before: Option<String>,
    limit: Option<u32>,
}

async fn messages(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<PageQuery>,
) -> Result<Json<Value>, ApiError> {
    let sid = SessionId::from_db(id);
    let before = q.before.map(MessageId::from_db);
    let rows = state
        .store
        .list_messages(&sid, before.as_ref(), q.limit.unwrap_or(50))
        .await?;
    Ok(Json(json!(rows)))
}

#[derive(Deserialize, Default)]
struct ForkBody {
    message_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

async fn fork(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<ForkBody>,
) -> Result<Json<Session>, ApiError> {
    let src = state.store.get_session(&SessionId::from_db(id)).await?;
    let at = body.message_id.map(MessageId::from_db);
    // Resolve the fork point before writing anything: creating the session first
    // would leave an empty orphan row behind when the branch cannot be copied.
    let point = at.as_ref().or(src.leaf_message_id.as_ref());
    let Some(point) = point else {
        return Err(ApiError::bad(
            "EMA_BAD_SESSION",
            "cannot fork a session that has no messages",
        ));
    };
    if !state
        .store
        .is_on_active_branch(&src.id, point)
        .await
        .map_err(ApiError::from)?
    {
        return Err(ApiError::bad(
            "EMA_BAD_SESSION",
            "message is not on the active branch",
        ));
    }
    let title = body.title.or_else(|| src.title.clone());
    let new = state
        .store
        .create_session(
            src.kind,
            src.project_id.as_ref(),
            src.parent_session_id.as_ref(),
            &src.cwd,
            title.as_deref(),
        )
        .await?;
    let leaf = match state.store.fork_branch(&src.id, at.as_ref(), &new.id).await {
        Ok(leaf) => leaf,
        Err(e) => {
            // Drop the empty fork instead of leaving a session nobody asked for.
            let _ = state.delete_session(&new.id).await;
            return Err(e.into());
        }
    };
    if let Some(leaf) = leaf {
        state.store.set_leaf(&new.id, &leaf).await?;
    }
    Ok(Json(state.store.get_session(&new.id).await?))
}

async fn audit(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let view = state
        .store
        .session_audit_view(&SessionId::from_db(id), 200)
        .await?;
    Ok(Json(serde_json::to_value(view)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditQuery {
    limit: Option<u32>,
    /// Omit full argument objects and output bodies for list views.
    light: Option<bool>,
}

/// Every tool call the session made, joined with its stored result and the
/// policy decision that authorised it.
async fn tool_audit(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<AuditQuery>,
) -> Result<Json<Value>, ApiError> {
    let sid = SessionId::from_db(id);
    let limit = q.limit.unwrap_or(500);
    let audit = if q.light.unwrap_or(false) {
        state.store.session_tool_audit_light(&sid, limit).await?
    } else {
        state.store.session_tool_audit(&sid, limit).await?
    };
    Ok(Json(serde_json::to_value(audit)?))
}

async fn tool_audit_call(
    State(state): State<Arc<AppState>>,
    Path((id, call_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let call = state
        .store
        .session_tool_audit_call(&SessionId::from_db(id), &CallId::from_db(call_id))
        .await?;
    Ok(Json(serde_json::to_value(call)?))
}

#[derive(Deserialize)]
struct LlmQuery {
    run_id: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

async fn llm_calls(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<LlmQuery>,
) -> Result<Json<Value>, ApiError> {
    let rows = state
        .store
        .list_llm_call_summaries_filtered(
            &SessionId::from_db(id),
            q.run_id.as_deref(),
            q.limit.unwrap_or(100),
            q.offset.unwrap_or(0),
        )
        .await?;
    Ok(Json(json!(rows)))
}

async fn llm_call(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let call = state
        .store
        .get_llm_call(&crate::model::ids::LlmCallId::from_db(id))
        .await?;
    Ok(Json(serde_json::to_value(call)?))
}

async fn clear_llm_calls(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state.store.clear_llm_calls(&SessionId::from_db(id)).await?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct ExportQuery {
    #[serde(default)]
    format: Option<String>,
}

async fn export(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<ExportQuery>,
) -> Result<Response, ApiError> {
    if let Some(f) = q.format.as_deref() {
        if f != "html" && f != "pi-jsonl" {
            return Err(ApiError::bad(
                "EMA_BAD_FORMAT",
                "only html and pi-jsonl are supported",
            ));
        }
    }
    let session = state.store.get_session(&SessionId::from_db(id)).await?;
    let path = match session.leaf_message_id.as_ref() {
        Some(leaf) => state.store.path_to_leaf(&session.id, leaf).await?,
        None => Vec::new(),
    };
    if q.format.as_deref() == Some("pi-jsonl") {
        let body = export_session_jsonl(&session, &path);
        let name = format!("ema-{}.jsonl", session.id.as_str());
        return Ok((
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/x-ndjson".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    crate::http::content_disposition(&name),
                ),
            ],
            body,
        )
            .into_response());
    }
    let body = export_session_html(&session, &path);
    let name = format!("ema-{}.html", session.id.as_str());
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
            (
                header::CONTENT_DISPOSITION,
                crate::http::content_disposition(&name),
            ),
        ],
        body,
    )
        .into_response())
}

#[derive(Deserialize)]
struct RolesQuery {
    session_id: Option<String>,
    project_id: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

async fn role_run(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let run = state.store.get_role_run(&RunId::from_db(id)).await?;
    Ok(Json(serde_json::to_value(run)?))
}

async fn roles(
    State(state): State<Arc<AppState>>,
    Query(q): Query<RolesQuery>,
) -> Result<Json<Value>, ApiError> {
    let RolesQuery {
        session_id,
        project_id,
        limit,
        offset,
    } = q;
    let offset = offset.unwrap_or(0);
    if let Some(project_id) = project_id {
        let pid = ProjectId::from_db(project_id);
        let limit = limit.unwrap_or(100).clamp(1, 300);
        // Ensure the workspace exists so a stale URL gets a clear 404.
        state.store.get_project(&pid).await?;
        let cfg = state.config_for(Some(&pid)).await?;
        let runs = state
            .store
            .list_role_runs_for_project(pid.as_str(), limit, offset)
            .await?;
        let mut grouped: BTreeMap<String, Vec<crate::store::role_repo::RoleRun>> = BTreeMap::new();
        for run in runs {
            grouped.entry(run.role.clone()).or_default().push(run);
        }
        let models: Vec<Value> = grouped
            .into_iter()
            .map(|(model, runs)| json!({ "model": model, "runs": runs }))
            .collect();
        return Ok(Json(json!({
            "project_id": pid,
            "allowed_models": cfg.subagents.allowed_models,
            "limit": limit,
            "offset": offset,
            "models": models,
        })));
    }
    let Some(sid) = session_id else {
        return Ok(Json(json!([])));
    };
    let limit = limit.unwrap_or(50).clamp(1, 200);
    let rows = state
        .store
        .list_role_runs_page(&SessionId::from_db(sid), limit, offset)
        .await?;
    Ok(Json(serde_json::to_value(rows)?))
}
