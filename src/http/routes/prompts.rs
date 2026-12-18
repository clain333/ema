//! Prompt segment editor and assembled-prompt preview.

use crate::core::prompt::build_snapshot;
use crate::http::error::ApiError;
use crate::http::AppState;
use crate::model::ids::{ProjectId, SegmentId, SessionId};
use crate::model::prompt::{
    is_locked_title, prompt_variables, PatchPromptSegment, PromptPreview, PromptReorder,
    PromptScope, PromptSegment, PromptSegmentInput,
};
use axum::extract::{Path, Query, State};
use axum::routing::{get, patch, post};
use crate::http::extract::Json;
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/prompts", get(list).post(create))
        .route("/prompts/reorder", post(reorder))
        .route("/prompts/preview", get(preview))
        .route("/prompts/reset", post(reset))
        .route("/prompts/inherit", post(inherit_global))
        .route("/prompts/clear", post(clear_project))
        .route("/prompts/{id}", patch(patch_segment).delete(remove))
        .route("/prompts/variables", get(variables))
}

#[derive(Deserialize)]
struct ScopeQuery {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    offset: Option<u32>,
}

fn pid(q: &ScopeQuery) -> Option<String> {
    q.project_id.clone().filter(|s| !s.is_empty())
}

async fn list(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ScopeQuery>,
) -> Result<Json<Vec<PromptSegment>>, ApiError> {
    let scope = q.scope.as_deref().unwrap_or("global");
    check_scope(scope)?;
    let rows = state.store.list_segments(scope, pid(&q).as_deref()).await?;
    let skip = q.offset.unwrap_or(0) as usize;
    let take = q.limit.unwrap_or(100).clamp(1, 1000) as usize;
    Ok(Json(rows.into_iter().skip(skip).take(take).collect()))
}

fn check_tag(tag: &str, first: bool) -> Result<(), ApiError> {
    if !crate::model::prompt::tag_is_valid(tag) {
        return Err(ApiError::bad(
            "EMA_PROMPT_TAG",
            "tag must match ^[a-z][a-z0-9_-]*$",
        ));
    }
    if tag.is_empty() && !first {
        return Err(ApiError::bad(
            "EMA_PROMPT_TAG",
            "an empty tag is only allowed for the first (preamble) segment",
        ));
    }
    Ok(())
}

fn check_variables(content: &str) -> Result<(), ApiError> {
    for name in crate::prompt::assemble::variables_in(content) {
        if !crate::prompt::assemble::VARIABLES.contains(&name.as_str()) {
            return Err(ApiError::bad(
                "EMA_PROMPT_VARIABLE",
                format!("unknown prompt variable: {name}"),
            ));
        }
    }
    Ok(())
}

/// `tools` and `cwd` are injected by the runtime; a custom segment with the
/// same title would shadow them (project overrides global by title).
fn check_title(title: &str) -> Result<(), ApiError> {
    if is_locked_title(title) {
        return Err(ApiError::bad(
            "EMA_PROMPT_LOCKED",
            format!("`{title}` is injected automatically and cannot be used as a custom title"),
        ));
    }
    if title.trim().is_empty() {
        return Err(ApiError::bad("EMA_PROMPT_TITLE", "title is required"));
    }
    Ok(())
}

fn check_scope(scope: &str) -> Result<(), ApiError> {
    if scope != "global" && scope != "project" {
        return Err(ApiError::bad(
            "EMA_PROMPT_SCOPE",
            "scope must be global or project",
        ));
    }
    Ok(())
}

/// Project-scoped writes must point at a project that exists; otherwise the row
/// would belong to a workspace nobody can open.
async fn check_project(state: &Arc<AppState>, project_id: &str) -> Result<(), ApiError> {
    state
        .store
        .get_project(&ProjectId::from_db(project_id.to_string()))
        .await
        .map(|_| ())
        .map_err(|_| ApiError::bad("EMA_BAD_PROJECT", format!("unknown project: {project_id}")))
}

async fn create(
    State(state): State<Arc<AppState>>,
    Json(body): Json<PromptSegmentInput>,
) -> Result<Json<PromptSegment>, ApiError> {
    check_scope(&body.scope)?;
    check_title(&body.title)?;
    check_variables(&body.content)?;
    let existing = state
        .store
        .list_segments(&body.scope, body.project_id.as_ref().map(|p| p.as_str()))
        .await?;
    check_tag(body.tag.as_deref().unwrap_or(""), existing.is_empty())?;
    if body.scope == "project" {
        let pid = body
            .project_id
            .as_ref()
            .map(|p| p.as_str())
            .filter(|p| !p.is_empty())
            .ok_or_else(|| ApiError::bad("EMA_BAD_PROJECT", "project_id is required"))?;
        check_project(&state, pid).await?;
    }
    let seg = state
        .store
        .insert_segment(
            &body.scope,
            body.project_id.as_ref().map(|p| p.as_str()),
            &body.title,
            body.tag.as_deref().unwrap_or(""),
            &body.content,
            body.position,
            false,
        )
        .await?;
    Ok(Json(seg))
}

/// The tool list and the working directory are injected on every request, so
/// the editor is not allowed to rewrite, disable or delete them. Returns the
/// dedicated `EMA_PROMPT_LOCKED` code instead of a generic bad request.
async fn reject_locked(state: &Arc<AppState>, id: &str, editing: bool) -> Result<(), ApiError> {
    let seg = state
        .store
        .get_segment(&SegmentId::from_db(id.to_string()))
        .await?;
    if !seg.locked {
        return Ok(());
    }
    let what = if editing { "edited" } else { "deleted" };
    Err(ApiError::bad(
        "EMA_PROMPT_LOCKED",
        format!(
            "the built-in segment `{}` is injected automatically and cannot be {what}",
            seg.title
        ),
    ))
}

async fn patch_segment(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<PatchPromptSegment>,
) -> Result<Json<PromptSegment>, ApiError> {
    if let Some(content) = body.content.as_deref() {
        check_variables(content)?;
    }
    let touches_content = body.title.is_some() || body.tag.is_some() || body.content.is_some();
    if touches_content || body.enabled == Some(false) {
        reject_locked(&state, &id, true).await?;
    }
    if let Some(title) = body.title.as_deref() {
        check_title(title)?;
    }
    if let Some(tag) = body.tag.as_deref() {
        let current = state
            .store
            .get_segment(&SegmentId::from_db(id.clone()))
            .await?;
        let existing = state
            .store
            .list_segments(&current.scope, Some(current.project_id.as_str()))
            .await?;
        let is_first = existing.first().is_some_and(|s| s.id == current.id);
        check_tag(tag, is_first)?;
    }
    let seg = state
        .store
        .patch_segment(
            &SegmentId::from_db(id),
            body.title,
            body.tag,
            body.content,
            body.enabled,
            body.position,
        )
        .await?;
    Ok(Json(seg))
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    reject_locked(&state, &id, false).await?;
    state.store.delete_segment(&SegmentId::from_db(id)).await?;
    Ok(Json(json!({"ok": true})))
}

async fn reorder(
    State(state): State<Arc<AppState>>,
    Json(body): Json<PromptReorder>,
) -> Result<Json<Value>, ApiError> {
    check_scope(&body.scope)?;
    if body.scope == "project" {
        let pid = body
            .project_id
            .as_ref()
            .map(|p| p.as_str())
            .filter(|p| !p.is_empty())
            .ok_or_else(|| ApiError::bad("EMA_BAD_PROJECT", "project_id is required"))?;
        check_project(&state, pid).await?;
    }
    state
        .store
        .reorder_segments(
            &body.scope,
            body.project_id.as_ref().map(|p| p.as_str()),
            body.ids,
        )
        .await?;
    Ok(Json(json!({"ok": true})))
}

async fn reset(
    State(state): State<Arc<AppState>>,
    Json(body): Json<PromptScope>,
) -> Result<Json<Vec<PromptSegment>>, ApiError> {
    check_scope(&body.scope)?;
    if body.scope == "project" {
        let pid = body
            .project_id
            .as_ref()
            .map(|p| p.as_str())
            .filter(|p| !p.is_empty())
            .ok_or_else(|| ApiError::bad("EMA_BAD_PROJECT", "project_id is required"))?;
        check_project(&state, pid).await?;
    }
    let rows = state
        .store
        .reset_default_segments(&body.scope, body.project_id.as_ref().map(|p| p.as_str()))
        .await?;
    Ok(Json(rows))
}

fn project_scope_parts<'a>(
    scope: &str,
    project_id: Option<&'a ProjectId>,
) -> Result<&'a str, ApiError> {
    if scope != "project" {
        return Err(ApiError::bad(
            "EMA_PROMPT_SCOPE",
            "only project-scoped prompt inheritance is supported",
        ));
    }
    project_id
        .map(|p| p.as_str())
        .filter(|p| !p.is_empty())
        .ok_or_else(|| ApiError::bad("EMA_BAD_PROJECT", "project_id is required"))
}

fn project_scope(body: &PromptScope) -> Result<&str, ApiError> {
    project_scope_parts(&body.scope, body.project_id.as_ref())
}

#[derive(Deserialize)]
struct InheritBody {
    scope: String,
    #[serde(default)]
    project_id: Option<ProjectId>,
    /// `true` drops the project's own rows first, so the project ends up with
    /// an exact copy of the global segments (the workspace "恢复默认" button).
    #[serde(default)]
    replace: bool,
}

async fn inherit_global(
    State(state): State<Arc<AppState>>,
    Json(body): Json<InheritBody>,
) -> Result<Json<Vec<PromptSegment>>, ApiError> {
    let pid = project_scope_parts(&body.scope, body.project_id.as_ref())?;
    check_project(&state, pid).await?;
    let rows = state
        .store
        .inherit_global_segments(pid, body.replace)
        .await?;
    Ok(Json(rows))
}

async fn clear_project(
    State(state): State<Arc<AppState>>,
    Json(body): Json<PromptScope>,
) -> Result<Json<Vec<PromptSegment>>, ApiError> {
    let pid = project_scope(&body)?;
    check_project(&state, pid).await?;
    state.store.clear_project_segments(pid).await?;
    Ok(Json(Vec::new()))
}

#[derive(Deserialize)]
struct PreviewQuery {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
}

async fn preview(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PreviewQuery>,
) -> Result<Json<PromptPreview>, ApiError> {
    // A preview must work without an open session: the editor is also used
    // from global settings and before any conversation exists. Prefer an
    // explicit session, then `scope=project&project_id=...`, then global.
    let (project, cwd) = match q.session_id.as_deref().filter(|s| !s.is_empty()) {
        Some(id) => {
            let session = state
                .store
                .get_session(&SessionId::from_db(id.to_string()))
                .await?;
            let project = session
                .project_id
                .clone()
                .unwrap_or_else(|| ProjectId::from_db(String::new()));
            (project, std::path::PathBuf::from(session.cwd))
        }
        None => {
            let scope = q.scope.as_deref().unwrap_or_else(|| {
                if q.project_id.as_deref().is_some_and(|s| !s.is_empty()) {
                    "project"
                } else {
                    "global"
                }
            });
            check_scope(scope)?;
            if scope == "project" {
                let raw = q
                    .project_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ApiError::bad(
                            "EMA_BAD_PROJECT",
                            "project_id is required for project preview",
                        )
                    })?;
                let project = ProjectId::from_db(raw.to_string());
                let root = state
                    .store
                    .get_project(&project)
                    .await
                    .map_err(|_| {
                        ApiError::bad("EMA_BAD_PROJECT", format!("unknown project: {raw}"))
                    })?
                    .root;
                (project, std::path::PathBuf::from(root))
            } else {
                let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                (ProjectId::from_db(String::new()), cwd)
            }
        }
    };
    let cfg = state.config_for(Some(&project)).await?;
    // Only the tools this workspace enables reach the model, so the preview
    // must use the same subset instead of the whole catalog.
    let tools: Vec<_> = state
        .registry
        .infos_with(&cfg.tools.enabled, Some(&cfg))
        .into_iter()
        .filter(|t| t.enabled)
        .collect();
    // MCP is advertised as one line per server, exactly like a real run; the
    // per-tool schemas are fetched through `toolbox` at call time.
    let services = if tools.iter().any(|t| t.name == "toolbox") {
        state.mcp.briefs(cfg.tools.mcp_servers.as_deref()).await
    } else {
        Vec::new()
    };
    let snapshot = build_snapshot(&state.store, &cfg, &project, &cwd, &services, &[])
        .await
        .map_err(|e| ApiError::bad("EMA_PROMPT", e))?;
    let text = snapshot.system_text();
    let mut errors = Vec::new();
    for e in crate::prompt::assemble::variables_in(&text) {
        if !crate::prompt::assemble::VARIABLES.contains(&e.as_str()) {
            errors.push(format!("unknown variable: {e}"));
        }
    }
    let segments = state
        .store
        .assembly_segments(Some(project.as_str()))
        .await
        .unwrap_or_default();
    let turn_context = crate::core::inject::turn_context(&snapshot.vars.agents_md);
    Ok(Json(PromptPreview {
        bytes: text.len(),
        token_estimate: crate::model::message::estimate_tokens(&text),
        segments: segments.len(),
        errors,
        turn_context,
        text,
    }))
}

async fn variables() -> Json<Value> {
    Json(json!(prompt_variables()))
}
