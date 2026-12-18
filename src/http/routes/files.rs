//! File browser API. Every path goes through the same guard as the tools.

use crate::http::error::ApiError;
use crate::http::AppState;
use crate::model::file::{
    normalize_rel, safe_join, safe_join_nofollow, DiffResult, FileEntry, FileList, FilePreview,
    FileStat, PathError,
};
use crate::model::ids::{RunId, SessionId};
use crate::model::message::Decision;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use crate::http::extract::Json;
use axum::Router;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

const GIT_TIMEOUT: Duration = Duration::from_secs(10);
/// Upload limits shared with the web UI. A single file is capped at 64 MiB,
/// a request at 256 MiB total and at most 8 files.
pub const MAX_UPLOAD_FILE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_UPLOAD_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_UPLOAD_FILES: usize = 8;
const MULTIPART_OVERHEAD_BYTES: u64 = 1024 * 1024;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/files", get(files))
        .route("/files/download", get(download))
        .route("/files/diff", get(diff))
        .route(
            "/files/upload",
            post(upload).layer(DefaultBodyLimit::max(
                (MAX_UPLOAD_TOTAL_BYTES + MULTIPART_OVERHEAD_BYTES) as usize,
            )),
        )
        .route("/files/write", post(write))
        .route("/files/mkdir", post(mkdir))
        .route("/files/rename", post(rename))
        .route("/files/delete", post(delete))
}

fn path_error(e: PathError) -> ApiError {
    match e {
        PathError::Denied(_) | PathError::EscapesCwd | PathError::ParentComponent => {
            ApiError::Forbidden(e.to_string())
        }
        other => ApiError::bad("EMA_BAD_PATH", other.to_string()),
    }
}

async fn ctx(
    state: &Arc<AppState>,
    session_id: &str,
    path: &str,
) -> Result<(crate::model::session::Session, PathBuf, String), ApiError> {
    let session = state
        .store
        .get_session(&SessionId::from_db(session_id.to_string()))
        .await?;
    let cwd = PathBuf::from(&session.cwd);
    let rel = normalize_rel(path).map_err(path_error)?;
    let full = safe_join(&cwd, path).map_err(path_error)?;
    Ok((session, full, rel))
}

/// Same as `ctx`, but the final path component is not dereferenced. Used by
/// delete/rename so a symlink inside the workspace removes or moves the link
/// itself instead of its target.
async fn ctx_nofollow(
    state: &Arc<AppState>,
    session_id: &str,
    path: &str,
) -> Result<(crate::model::session::Session, PathBuf, String), ApiError> {
    let session = state
        .store
        .get_session(&SessionId::from_db(session_id.to_string()))
        .await?;
    let cwd = PathBuf::from(&session.cwd);
    let rel = normalize_rel(path).map_err(path_error)?;
    let full = safe_join_nofollow(&cwd, path).map_err(path_error)?;
    Ok((session, full, rel))
}

#[derive(Deserialize)]
struct FileQuery {
    session_id: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    op: Option<String>,
}

async fn files(
    State(state): State<Arc<AppState>>,
    Query(q): Query<FileQuery>,
) -> Result<Json<Value>, ApiError> {
    let (_session, full, rel) = ctx(&state, &q.session_id, &q.path).await?;
    match q.op.as_deref().unwrap_or("list") {
        "list" => Ok(Json(serde_json::to_value(list_dir(&full, &rel).await?)?)),
        "stat" => Ok(Json(serde_json::to_value(stat_of(&full, &rel).await?)?)),
        "read" => Ok(Json(serde_json::to_value(preview(&full, &rel).await?)?)),
        other => Err(ApiError::bad(
            "EMA_BAD_OP",
            format!("unknown file op: {other}"),
        )),
    }
}

/// A multipart filename or a path basename is not a safe header value.
fn safe_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || c == '"' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "download".into()
    } else {
        cleaned
    }
}

fn mime_of(p: &std::path::Path) -> Option<String> {
    mime_guess::from_path(p).first_raw().map(|s| s.to_string())
}

async fn stat_of(full: &std::path::Path, rel: &str) -> Result<FileStat, ApiError> {
    let meta = tokio::fs::metadata(full)
        .await
        .map_err(|_| ApiError::NotFound(format!("file {rel}")))?;
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    Ok(FileStat {
        path: rel.to_string(),
        is_dir: meta.is_dir(),
        size: meta.len(),
        modified_ms,
        mime: mime_of(full),
    })
}

async fn list_dir(full: &std::path::Path, rel: &str) -> Result<FileList, ApiError> {
    let mut rd = tokio::fs::read_dir(full)
        .await
        .map_err(|_| ApiError::NotFound(format!("file {rel}")))?;
    let mut entries = Vec::new();
    let mut total = 0usize;
    while let Ok(Some(entry)) = rd.next_entry().await {
        let name = entry.file_name().to_string_lossy().to_string();
        // EMA's own state directory is not part of the browsable workspace,
        // even when it exists on disk.
        if name == ".ema" {
            continue;
        }
        total += 1;
        if entries.len() >= 2000 {
            continue;
        }
        let meta = match entry.metadata().await {
            Ok(m) => m,
            Err(_) => continue,
        };
        let child_rel = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        entries.push(FileEntry {
            name,
            path: child_rel,
            is_dir: meta.is_dir(),
            size: meta.len(),
            modified_ms,
            mime: if meta.is_dir() {
                None
            } else {
                mime_of(&entry.path())
            },
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
    Ok(FileList {
        path: rel.to_string(),
        truncated: total > entries.len(),
        total,
        entries,
    })
}

/// Shared binary heuristic: NUL bytes or invalid UTF-8 in the inspected window.
fn looks_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
}

async fn preview(full: &std::path::Path, rel: &str) -> Result<FilePreview, ApiError> {
    let stat = stat_of(full, rel).await?;
    if stat.is_dir {
        return Err(ApiError::bad("EMA_IS_DIR", "path is a directory"));
    }
    const TEXT_MAX: usize = 256 * 1024;
    const IMAGE_MAX: usize = 4 * 1024 * 1024;
    let mime = stat.mime.clone().unwrap_or_default();
    if mime.starts_with("image/") {
        if stat.size as usize > IMAGE_MAX {
            return Ok(FilePreview {
                stat,
                kind: "image".into(),
                text: None,
                data_url: None,
                truncated: true,
            });
        }
        let bytes = tokio::fs::read(full)
            .await
            .map_err(|_| ApiError::NotFound(format!("file {rel}")))?;
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        return Ok(FilePreview {
            stat,
            kind: "image".into(),
            text: None,
            data_url: Some(format!("data:{mime};base64,{data}")),
            truncated: false,
        });
    }
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(full)
        .await
        .map_err(|_| ApiError::NotFound(format!("file {rel}")))?;
    let mut bytes = Vec::with_capacity(TEXT_MAX.min(stat.size as usize));
    file.take(TEXT_MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| ApiError::NotFound(format!("file {rel}")))?;
    let truncated = bytes.len() > TEXT_MAX || stat.size as usize > TEXT_MAX;
    let slice = &bytes[..bytes.len().min(TEXT_MAX)];
    let text = if looks_binary(slice) {
        if truncated && !slice.contains(&0) {
            // The read window may have cut a multi-byte character in half.
            let mut end = slice.len();
            let mut found = None;
            for _ in 0..3 {
                if end == 0 {
                    break;
                }
                end -= 1;
                if let Ok(text) = std::str::from_utf8(&slice[..end]) {
                    found = Some(text.to_string());
                    break;
                }
            }
            found
        } else {
            None
        }
    } else {
        Some(String::from_utf8_lossy(slice).into_owned())
    };
    match text {
        Some(text) => Ok(FilePreview {
            stat,
            kind: "text".into(),
            text: Some(text),
            data_url: None,
            truncated,
        }),
        None => Ok(FilePreview {
            stat,
            kind: "binary".into(),
            text: None,
            data_url: None,
            truncated,
        }),
    }
}

async fn download(
    State(state): State<Arc<AppState>>,
    Query(q): Query<FileQuery>,
) -> Result<Response, ApiError> {
    let (_session, full, rel) = ctx(&state, &q.session_id, &q.path).await?;
    let meta = tokio::fs::metadata(&full)
        .await
        .map_err(|_| ApiError::NotFound(format!("file {rel}")))?;
    if meta.is_dir() {
        return Err(ApiError::bad("EMA_IS_DIR", "cannot download a directory"));
    }
    let file = tokio::fs::File::open(&full)
        .await
        .map_err(|_| ApiError::NotFound(format!("file {rel}")))?;
    let name = safe_filename(&rel);
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(file));
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                mime_of(&full).unwrap_or_else(|| "application/octet-stream".into()),
            ),
            (
                header::CONTENT_DISPOSITION,
                crate::http::content_disposition(&name),
            ),
            (header::CONTENT_LENGTH, meta.len().to_string()),
        ],
        body,
    )
        .into_response())
}

async fn git_output(cwd: &Path, args: &[&str]) -> Option<std::process::Output> {
    let mut cmd = tokio::process::Command::new(crate::platform::resolve_program("git"));
    cmd.arg("-C")
        .arg(cwd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .env_clear();
    crate::platform::apply_base_env(&mut cmd);
    tokio::time::timeout(GIT_TIMEOUT, cmd.output())
        .await
        .ok()
        .and_then(|result| result.ok())
}

async fn diff(
    State(state): State<Arc<AppState>>,
    Query(q): Query<FileQuery>,
) -> Result<Json<DiffResult>, ApiError> {
    let (session, _full, rel) = ctx(&state, &q.session_id, &q.path).await?;
    let cwd = PathBuf::from(&session.cwd);
    let inside_git = git_output(&cwd, &["rev-parse", "--is-inside-work-tree"])
        .await
        .map(|out| out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true")
        .unwrap_or(false);
    let tracked = inside_git
        && git_output(&cwd, &["ls-files", "--error-unmatch", "--", &rel])
            .await
            .map(|out| out.status.success())
            .unwrap_or(false);
    let result = if !inside_git {
        let (text, binary) = read_text_file(&cwd.join(&rel)).await;
        DiffResult {
            path: rel,
            unified: text,
            binary,
            status: if binary { "binary" } else { "not_git" }.to_string(),
        }
    } else if tracked {
        let (text, binary) = read_text_file(&cwd.join(&rel)).await;
        if binary {
            DiffResult {
                path: rel,
                unified: String::new(),
                binary: true,
                status: "binary".to_string(),
            }
        } else {
            let unified = git_output(&cwd, &["diff", "--no-color", "HEAD", "--", &rel])
                .await
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
                .unwrap_or_default();
            let git_binary = unified.contains("Binary files ") && unified.contains(" differ");
            let _ = text;
            DiffResult {
                path: rel,
                unified: if git_binary { String::new() } else { unified },
                binary: git_binary,
                status: if git_binary { "binary" } else { "tracked" }.to_string(),
            }
        }
    } else {
        let (text, binary) = read_text_file(&cwd.join(&rel)).await;
        if binary {
            DiffResult {
                path: rel,
                unified: String::new(),
                binary: true,
                status: "binary".to_string(),
            }
        } else {
            let mut unified = format!("--- /dev/null\n+++ b/{rel}\n");
            let count = text.lines().count();
            unified.push_str(&format!("@@ -0,0 +1,{count} @@\n"));
            for line in text.split_inclusive('\n') {
                unified.push('+');
                unified.push_str(line);
            }
            if !text.is_empty() && !text.ends_with('\n') {
                unified.push('\n');
            }
            DiffResult {
                path: rel,
                unified,
                binary: false,
                status: "untracked".to_string(),
            }
        }
    };
    Ok(Json(result))
}

async fn read_text_file(path: &Path) -> (String, bool) {
    const PROBE_MAX: usize = 256 * 1024;
    use tokio::io::AsyncReadExt;
    let Ok(file) = tokio::fs::File::open(path).await else {
        return (String::new(), false);
    };
    let mut bytes = Vec::new();
    if file
        .take(PROBE_MAX as u64)
        .read_to_end(&mut bytes)
        .await
        .is_err()
    {
        return (String::new(), false);
    }
    if looks_binary(&bytes) {
        (String::new(), true)
    } else {
        (String::from_utf8_lossy(&bytes).into_owned(), false)
    }
}

async fn upload(
    State(state): State<Arc<AppState>>,
    Query(q): Query<UploadQuery>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Json<Value>, ApiError> {
    if let Some(length) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
    {
        if length > MAX_UPLOAD_TOTAL_BYTES + MULTIPART_OVERHEAD_BYTES {
            return Err(ApiError::new(
                "EMA_TOO_LARGE",
                format!(
                    "upload request exceeds {} MB",
                    MAX_UPLOAD_TOTAL_BYTES / (1024 * 1024)
                ),
                StatusCode::PAYLOAD_TOO_LARGE,
            ));
        }
    }
    let mut session_id = q.session_id.clone();
    let mut base_path = String::new();
    let mut saved: Vec<FileStat> = Vec::new();
    let mut pending: Vec<PendingUpload> = Vec::new();
    let mut total = 0u64;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(e) => {
                cleanup_pending(&pending).await;
                return Err(ApiError::bad("EMA_BAD_MULTIPART", e.to_string()));
            }
        };
        match field.name() {
            Some("session_id") => {
                let text = match field.text().await {
                    Ok(text) => text,
                    Err(e) => {
                        cleanup_pending(&pending).await;
                        return Err(ApiError::bad("EMA_BAD_MULTIPART", e.to_string()));
                    }
                };
                session_id = Some(text);
            }
            Some("path") => {
                base_path = match field.text().await {
                    Ok(text) => text,
                    Err(e) => {
                        cleanup_pending(&pending).await;
                        return Err(ApiError::bad("EMA_BAD_MULTIPART", e.to_string()));
                    }
                };
            }
            Some("file") => {
                if pending.len() >= MAX_UPLOAD_FILES {
                    cleanup_pending(&pending).await;
                    return Err(ApiError::new(
                        "EMA_TOO_LARGE",
                        format!("at most {MAX_UPLOAD_FILES} files per upload"),
                        StatusCode::PAYLOAD_TOO_LARGE,
                    ));
                }
                let filename = field
                    .file_name()
                    .filter(|n| !n.trim().is_empty())
                    .map(safe_filename)
                    .unwrap_or_else(|| "upload.bin".into());
                let temp = std::env::temp_dir().join(format!(
                    "ema-upload-{}-{}.part",
                    std::process::id(),
                    crate::model::ids::new_hex_id()
                ));
                let size = match stream_field(field, &temp).await {
                    Ok(n) => n,
                    Err(e) => {
                        cleanup_pending(&pending).await;
                        return Err(e);
                    }
                };
                total += size;
                if total > MAX_UPLOAD_TOTAL_BYTES {
                    let _ = tokio::fs::remove_file(&temp).await;
                    cleanup_pending(&pending).await;
                    return Err(ApiError::new(
                        "EMA_TOO_LARGE",
                        format!(
                            "upload exceeds {} MB",
                            MAX_UPLOAD_TOTAL_BYTES / (1024 * 1024)
                        ),
                        StatusCode::PAYLOAD_TOO_LARGE,
                    ));
                }
                pending.push(PendingUpload { filename, temp });
            }
            _ => {}
        }
    }

    if pending.is_empty() {
        return Err(ApiError::bad("EMA_NO_FILES", "no files were uploaded"));
    }
    let Some(sid) = session_id else {
        cleanup_pending(&pending).await;
        return Err(ApiError::bad("EMA_BAD_SESSION", "session_id is required"));
    };
    let session = match state.store.get_session(&SessionId::from_db(sid)).await {
        Ok(s) => s,
        Err(e) => {
            cleanup_pending(&pending).await;
            return Err(e.into());
        }
    };
    for (index, item) in pending.iter().enumerate() {
        match place_upload(&state, &session, &base_path, item, q.overwrite).await {
            Ok(stat) => saved.push(stat),
            Err(e) => {
                cleanup_pending(&pending[index..]).await;
                return Err(e);
            }
        }
    }
    Ok(Json(json!({ "files": saved })))
}

struct PendingUpload {
    filename: String,
    temp: PathBuf,
}

async fn cleanup_pending(items: &[PendingUpload]) {
    for item in items {
        let _ = tokio::fs::remove_file(&item.temp).await;
    }
}

/// Stream one multipart file to disk without buffering it in memory.
async fn stream_field(
    mut field: axum::extract::multipart::Field<'_>,
    path: &std::path::Path,
) -> Result<u64, ApiError> {
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::File::create(path)
        .await
        .map_err(|e| ApiError::bad("EMA_IO", e.to_string()))?;
    let mut total = 0u64;
    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|e| ApiError::bad("EMA_BAD_MULTIPART", e.to_string()))?
    {
        total += chunk.len() as u64;
        if total > MAX_UPLOAD_FILE_BYTES {
            let _ = tokio::fs::remove_file(path).await;
            return Err(ApiError::new(
                "EMA_TOO_LARGE",
                format!(
                    "single upload exceeds {} MB",
                    MAX_UPLOAD_FILE_BYTES / (1024 * 1024)
                ),
                StatusCode::PAYLOAD_TOO_LARGE,
            ));
        }
        if let Err(e) = file.write_all(&chunk).await {
            let _ = tokio::fs::remove_file(path).await;
            return Err(ApiError::bad("EMA_IO", e.to_string()));
        }
    }
    if let Err(e) = file.flush().await {
        let _ = tokio::fs::remove_file(path).await;
        return Err(ApiError::bad("EMA_IO", e.to_string()));
    }
    Ok(total)
}

async fn place_upload(
    state: &Arc<AppState>,
    session: &crate::model::session::Session,
    base_path: &str,
    item: &PendingUpload,
    overwrite: bool,
) -> Result<FileStat, ApiError> {
    let target_rel = if base_path.is_empty() {
        item.filename.clone()
    } else {
        format!("{}/{}", base_path.trim_end_matches('/'), item.filename)
    };
    let (_session, full, rel) = ctx(state, session.id.as_str(), &target_rel).await?;
    if full.exists() && !overwrite {
        return Err(ApiError::Conflict(format!(
            "{} already exists; pass overwrite=true or overwrite=1",
            rel
        )));
    }
    if let Some(parent) = full.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| ApiError::bad("EMA_IO", e.to_string()))?;
    }
    // Try an atomic rename first; fall back to a streaming copy when the
    // temporary directory lives on another filesystem.
    if tokio::fs::rename(&item.temp, &full).await.is_err() {
        tokio::fs::copy(&item.temp, &full)
            .await
            .map_err(|e| ApiError::bad("EMA_IO", e.to_string()))?;
        let _ = tokio::fs::remove_file(&item.temp).await;
    }
    provenance(state, session, "upload", &rel).await;
    stat_of(&full, &rel).await
}

#[derive(Deserialize)]
struct UploadQuery {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_boolish")]
    overwrite: bool,
}

/// Accept both the documented `overwrite=1` shorthand and the usual
/// `overwrite=true` spelling so old links, the UI and API clients agree.
fn deserialize_boolish<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" | "" => Ok(false),
        other => Err(serde::de::Error::custom(format!(
            "overwrite must be true/false or 1/0, got `{other}`"
        ))),
    }
}

async fn provenance(
    state: &Arc<AppState>,
    session: &crate::model::session::Session,
    rule: &str,
    path: &str,
) {
    let _ = state
        .store
        .add_provenance(
            &session.id,
            &RunId::new(),
            None,
            None,
            Some("file_api"),
            Decision::Allow,
            &format!("file_api:{rule}"),
            Some(path),
        )
        .await;
}

#[derive(Deserialize)]
struct PathBody {
    session_id: String,
    path: String,
}

async fn mkdir(
    State(state): State<Arc<AppState>>,
    Json(body): Json<PathBody>,
) -> Result<Json<FileStat>, ApiError> {
    let (session, full, rel) = ctx(&state, &body.session_id, &body.path).await?;
    tokio::fs::create_dir_all(&full)
        .await
        .map_err(|e| ApiError::bad("EMA_IO", e.to_string()))?;
    provenance(&state, &session, "mkdir", &rel).await;
    Ok(Json(stat_of(&full, &rel).await?))
}

#[derive(Deserialize)]
struct WriteBody {
    session_id: String,
    path: String,
    content: String,
}

/// Binary check for the head of an existing file. A multi-byte character cut
/// at the read boundary is not binary, so only mid-file UTF-8 errors count.
fn head_looks_binary(bytes: &[u8]) -> bool {
    if bytes.contains(&0) {
        return true;
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => false,
        Err(error) => error.error_len().is_some(),
    }
}

async fn write(
    State(state): State<Arc<AppState>>,
    Json(body): Json<WriteBody>,
) -> Result<Json<FileStat>, ApiError> {
    let (session, full, rel) = ctx(&state, &body.session_id, &body.path).await?;
    if full.is_dir() {
        return Err(ApiError::bad("EMA_IS_DIR", "path is a directory"));
    }
    if body.content.as_bytes().contains(&0) {
        return Err(ApiError::bad(
            "EMA_BAD_CONTENT",
            "binary content is not supported by the text write API; use upload instead",
        ));
    }
    if let Ok(meta) = tokio::fs::metadata(&full).await {
        if meta.is_file() && meta.len() > 0 {
            use tokio::io::AsyncReadExt;
            if let Ok(mut file) = tokio::fs::File::open(&full).await {
                let mut head = vec![0u8; 8192];
                let read = file.read(&mut head).await.unwrap_or(0);
                head.truncate(read);
                if head_looks_binary(&head) {
                    return Err(ApiError::bad(
                        "EMA_BAD_CONTENT",
                        "refusing to overwrite a binary file with text; use upload instead",
                    ));
                }
            }
        }
    }
    if let Some(parent) = full.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| ApiError::bad("EMA_IO", e.to_string()))?;
    }
    tokio::fs::write(&full, body.content.as_bytes())
        .await
        .map_err(|e| ApiError::bad("EMA_IO", e.to_string()))?;
    provenance(&state, &session, "write", &rel).await;
    Ok(Json(stat_of(&full, &rel).await?))
}

#[derive(Deserialize)]
struct RenameBody {
    session_id: String,
    from: String,
    to: String,
}

async fn rename(
    State(state): State<Arc<AppState>>,
    Json(body): Json<RenameBody>,
) -> Result<Json<FileStat>, ApiError> {
    let (session, from, from_rel) =
        ctx_nofollow(&state, &body.session_id, &body.from).await?;
    let (_, to, to_rel) = ctx_nofollow(&state, &body.session_id, &body.to).await?;
    if from_rel.is_empty() {
        return Err(ApiError::bad(
            "EMA_BAD_PATH",
            "cannot rename the session working directory",
        ));
    }
    if tokio::fs::symlink_metadata(&to).await.is_ok() {
        return Err(ApiError::Conflict(format!("{} already exists", to_rel)));
    }
    if let Some(parent) = to.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| ApiError::bad("EMA_IO", e.to_string()))?;
    }
    tokio::fs::rename(&from, &to)
        .await
        .map_err(|e| ApiError::bad("EMA_IO", e.to_string()))?;
    provenance(&state, &session, "rename", &to_rel).await;
    Ok(Json(stat_of(&to, &to_rel).await?))
}

#[derive(Deserialize)]
struct DeleteBody {
    session_id: String,
    paths: Vec<String>,
    #[serde(default)]
    recursive: bool,
}

async fn delete(
    State(state): State<Arc<AppState>>,
    Json(body): Json<DeleteBody>,
) -> Result<Json<Value>, ApiError> {
    for p in &body.paths {
        let (session, full, rel) =
            ctx_nofollow(&state, &body.session_id, p).await?;
        if rel.is_empty() {
            return Err(ApiError::bad(
                "EMA_BAD_PATH",
                "cannot delete the session working directory",
            ));
        }
        let meta = tokio::fs::symlink_metadata(&full)
            .await
            .map_err(|_| ApiError::NotFound(format!("file {rel}")))?;
        if meta.file_type().is_symlink() {
            tokio::fs::remove_file(&full)
                .await
                .map_err(|e| ApiError::bad("EMA_IO", e.to_string()))?;
        } else if meta.is_dir() {
            if !body.recursive {
                return Err(ApiError::bad(
                    "EMA_NEED_RECURSIVE",
                    "deleting a directory needs recursive=true",
                ));
            }
            tokio::fs::remove_dir_all(&full)
                .await
                .map_err(|e| ApiError::bad("EMA_IO", e.to_string()))?;
        } else {
            tokio::fs::remove_file(&full)
                .await
                .map_err(|e| ApiError::bad("EMA_IO", e.to_string()))?;
        }
        provenance(&state, &session, "delete", &rel).await;
    }
    Ok(Json(json!({"ok": true, "deleted": body.paths.len()})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Query;
    use axum::http::Uri;

    fn parse(query: &str) -> Result<UploadQuery, ()> {
        let uri: Uri = format!("http://localhost/{query}")
            .parse()
            .map_err(|_| ())?;
        Query::<UploadQuery>::try_from_uri(&uri)
            .map(|q| q.0)
            .map_err(|_| ())
    }

    #[test]
    fn looks_binary_detects_nul_and_invalid_utf8() {
        assert!(!looks_binary(b"hello\n"));
        assert!(!looks_binary("中文".as_bytes()));
        assert!(looks_binary(b"abc\0def"));
        assert!(looks_binary(&[0xff, 0xfe, 0xfd]));
    }

    #[test]
    fn upload_query_accepts_both_overwrite_spellings() {
        assert!(parse("?overwrite=1").unwrap().overwrite);
        assert!(parse("?overwrite=true").unwrap().overwrite);
        assert!(parse("?overwrite=TRUE").unwrap().overwrite);
        assert!(!parse("?overwrite=0").unwrap().overwrite);
        assert!(!parse("?overwrite=false").unwrap().overwrite);
        assert!(!parse("").unwrap().overwrite);
        assert!(parse("?overwrite=maybe").is_err());
    }
}
