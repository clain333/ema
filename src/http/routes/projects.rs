//! Projects: registered repository roots. Project state is not a database
//! concept — it lives in each project's `AGENTS.md`.

use crate::http::error::ApiError;
use crate::http::AppState;
use crate::model::ids::ProjectId;
use axum::extract::{Path, Query, State};
use axum::routing::{delete, get};
use crate::http::extract::Json;
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path as FsPath;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const FILE_COUNT_LIMIT: u64 = 200_000;
/// Walking a large tree costs hundreds of milliseconds. The landing page only
/// needs a rough number, so one walk per minute per root is plenty — and it
/// keeps `spawn_blocking` free for actual tool work.
const FILE_COUNT_TTL: Duration = Duration::from_secs(60);

fn count_cache() -> &'static Mutex<HashMap<String, (u64, Instant)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (u64, Instant)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/projects", get(list).post(create))
        .route("/projects/{id}", delete(remove))
        .route("/projects/{id}/sessions", delete(clear_sessions))
}

#[derive(Deserialize)]
struct PageQuery {
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Deserialize)]
struct CreateProjectInput {
    root: String,
}

async fn create(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateProjectInput>,
) -> Result<Json<Value>, ApiError> {
    let raw = body.root.trim();
    if raw.is_empty() {
        return Err(ApiError::bad("EMA_BAD_CWD", "directory path is required"));
    }
    let path = FsPath::new(raw);
    if !path.is_dir() {
        return Err(ApiError::bad("EMA_BAD_CWD", "cwd is not a directory"));
    }
    let canonical = crate::platform::canonicalize(path)
        .map_err(|_| ApiError::bad("EMA_BAD_CWD", "cannot resolve cwd"))?;
    let project = state.store.ensure_project(&canonical).await?;
    let files = file_count(&project.root).await;
    Ok(Json(json!({ "project": project, "file_count": files })))
}

async fn list(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PageQuery>,
) -> Result<Json<Value>, ApiError> {
    let projects = state.store.list_projects().await?;
    let skip = q.offset.unwrap_or(0) as usize;
    let take = q.limit.unwrap_or(100).clamp(1, 1000) as usize;
    let projects: Vec<_> = projects.into_iter().skip(skip).take(take).collect();
    let mut out = Vec::new();
    for p in projects {
        let root = p.root.clone();
        let file_count = file_count(&root).await;
        out.push(json!({
            "project": p,
            "file_count": file_count,
        }));
    }
    Ok(Json(json!(out)))
}

async fn file_count(root: &str) -> u64 {
    if let Ok(cache) = count_cache().lock() {
        if let Some((count, at)) = cache.get(root) {
            if at.elapsed() < FILE_COUNT_TTL {
                return *count;
            }
        }
    }
    let path = root.to_string();
    let count = tokio::task::spawn_blocking(move || {
        let mut count = 0;
        walk_files(FsPath::new(&path), &mut count);
        count
    })
    .await
    .unwrap_or(0);
    if let Ok(mut cache) = count_cache().lock() {
        cache.insert(root.to_string(), (count, Instant::now()));
    }
    count
}

fn walk_files(dir: &FsPath, count: &mut u64) {
    if *count >= FILE_COUNT_LIMIT {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *count >= FILE_COUNT_LIMIT {
            return;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == ".ema" {
            continue;
        }
        if file_type.is_dir() {
            walk_files(&entry.path(), count);
        } else if file_type.is_file() {
            *count += 1;
        }
    }
}

/// Remove a workspace from EMA. The directory on disk is deliberately left
/// untouched: deleting records is not the same as deleting the user's files.
async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let pid = ProjectId::from_db(id);
    let project = state.store.get_project(&pid).await?;
    for sid in state.store.session_ids_for_project(&pid).await? {
        state.delete_session(&sid).await?;
    }
    state.store.delete_project(&pid).await?;
    Ok(Json(json!({"ok": true, "root": project.root})))
}

/// Delete every session in a workspace while keeping the workspace itself and
/// the files on disk. Active runs and roles are cancelled by
/// `AppState::delete_session` before the rows cascade away.
async fn clear_sessions(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let pid = ProjectId::from_db(id);
    state.store.get_project(&pid).await?;
    let ids = state.store.session_ids_for_project(&pid).await?;
    for sid in &ids {
        state.delete_session(sid).await?;
    }
    Ok(Json(json!({"ok": true, "deleted": ids.len()})))
}
