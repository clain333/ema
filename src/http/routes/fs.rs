//! Host filesystem directory picker used when creating a workspace.

use crate::http::error::ApiError;
use crate::http::AppState;
use crate::model::file::{FsDirEntry, FsDirListing};
use axum::extract::Query;
use axum::http::StatusCode;
use axum::routing::{get, post};
use crate::http::extract::Json;
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/fs/dirs", get(fs_dirs))
        .route("/fs/mkdir", post(fs_mkdir))
}

#[derive(Deserialize)]
struct FsQuery {
    #[serde(default)]
    path: Option<String>,
}

/// Expand `~` and `~/...` (or `~\...` on Windows) using the server process's
/// home directory.
fn expand_home(path: &str) -> Option<PathBuf> {
    let trimmed = path.trim();
    if trimmed == "~" {
        return crate::platform::home_dir();
    }
    let rest = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))?;
    crate::platform::home_dir().map(|home| home.join(rest))
}

fn default_browse_root() -> PathBuf {
    crate::platform::home_dir()
        .filter(|path| path.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from(std::path::MAIN_SEPARATOR.to_string()))
}

fn path_text(path: &std::path::Path) -> String {
    path.to_string_lossy().to_string()
}

/// A new directory must be one plain path component. The picker creates a
/// child of the directory currently being browsed, never an arbitrary path.
fn valid_dir_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.chars().any(|c| matches!(c, '/' | '\\' | '\0'))
}

#[derive(Deserialize)]
struct MkdirBody {
    parent: String,
    name: String,
}

async fn fs_mkdir(Json(body): Json<MkdirBody>) -> Result<Json<Value>, ApiError> {
    let name = body.name.trim();
    if !valid_dir_name(name) {
        return Err(ApiError::bad(
            "EMA_BAD_NAME",
            "folder name must be a single path component",
        ));
    }
    let requested = body.parent.trim();
    let parent = if requested.is_empty() {
        default_browse_root()
    } else {
        expand_home(requested).unwrap_or_else(|| PathBuf::from(requested))
    };
    let full = crate::platform::canonicalize_async(&parent)
        .await
        .map_err(|_| ApiError::bad("EMA_BAD_CWD", "directory does not exist"))?;
    let meta = tokio::fs::metadata(&full)
        .await
        .map_err(|_| ApiError::NotFound(format!("directory {}", full.display())))?;
    if !meta.is_dir() {
        return Err(ApiError::bad("EMA_NOT_DIR", "path is not a directory"));
    }
    let target = full.join(name);
    match tokio::fs::create_dir(&target).await {
        Ok(()) => Ok(Json(json!({"ok": true, "path": path_text(&target)}))),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(ApiError::new(
            "EMA_FS_EXISTS",
            "a file or folder with that name already exists",
            StatusCode::CONFLICT,
        )),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => Err(ApiError::new(
            "EMA_FS_DENIED",
            "permission denied",
            StatusCode::FORBIDDEN,
        )),
        Err(_) => Err(ApiError::bad("EMA_FS_WRITE", "cannot create directory")),
    }
}

/// List directories on the host so the UI can pick a real workspace root.
///
/// This is deliberately separate from the session-relative file API: before a
/// workspace exists there is no cwd to anchor `safe_join` to. Authentication is
/// the same as every other `/api/*` route.
async fn fs_dirs(Query(q): Query<FsQuery>) -> Result<Json<FsDirListing>, ApiError> {
    let requested = q.path.unwrap_or_default();
    let requested = requested.trim();
    let start = if requested.is_empty() {
        default_browse_root()
    } else {
        expand_home(requested).unwrap_or_else(|| PathBuf::from(requested))
    };
    let full = crate::platform::canonicalize_async(&start)
        .await
        .map_err(|_| ApiError::bad("EMA_BAD_CWD", "directory does not exist"))?;
    let meta = tokio::fs::metadata(&full)
        .await
        .map_err(|_| ApiError::NotFound(format!("directory {}", full.display())))?;
    if !meta.is_dir() {
        return Err(ApiError::bad("EMA_NOT_DIR", "path is not a directory"));
    }
    let mut rd = tokio::fs::read_dir(&full).await.map_err(|error| {
        ApiError::new(
            "EMA_FS_DENIED",
            format!("cannot read directory: {error}"),
            StatusCode::FORBIDDEN,
        )
    })?;
    let mut entries = Vec::new();
    let mut total = 0usize;
    while let Ok(Some(entry)) = rd.next_entry().await {
        let Ok(meta) = entry.metadata().await else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        total += 1;
        if entries.len() >= 2000 {
            continue;
        }
        entries.push(FsDirEntry {
            name: entry.file_name().to_string_lossy().to_string(),
            path: path_text(&entry.path()),
        });
    }
    entries.sort_by_key(|entry| entry.name.to_lowercase());
    let home = crate::platform::home_dir()
        .and_then(|path| crate::platform::canonicalize(&path).ok())
        .map(|path| path_text(&path));
    let cwd = std::env::current_dir()
        .map(|path| path_text(&crate::platform::simplify(&path)))
        .unwrap_or_else(|_| path_text(&full));
    Ok(Json(FsDirListing {
        path: path_text(&full),
        parent: full.parent().map(path_text),
        home,
        cwd,
        entries,
        total,
        truncated: total > 2000,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_names_are_single_components() {
        assert!(valid_dir_name("notes"));
        assert!(valid_dir_name("my project"));
        assert!(!valid_dir_name(""));
        assert!(!valid_dir_name("."));
        assert!(!valid_dir_name(".."));
        assert!(!valid_dir_name("a/b"));
        assert!(!valid_dir_name("a\\b"));
    }

    #[test]
    fn home_expansion_is_limited_to_the_home_prefix() {
        if let Some(home) = crate::platform::home_dir() {
            assert_eq!(expand_home("~"), Some(home.clone()));
            assert_eq!(expand_home("~/work"), Some(home.join("work")));
            assert_eq!(expand_home("~\\work"), Some(home.join("work")));
        }
        assert_eq!(expand_home("/tmp"), None);
        assert_eq!(expand_home("~user"), None);
    }
}
