//! File DTOs plus the pure path guard shared by tools and the file API.

use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    /// Path relative to the session cwd, `/` separated.
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: i64,
    pub mime: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileList {
    pub path: String,
    pub entries: Vec<FileEntry>,
    pub total: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileStat {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: i64,
    pub mime: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilePreview {
    pub stat: FileStat,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_url: Option<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffResult {
    pub path: String,
    pub unified: String,
    pub binary: bool,
    /// `tracked`, `untracked`, `not_git`, or `binary` describes what the
    /// unified text represents so the UI does not present a raw file as a diff.
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UploadResult {
    pub files: Vec<FileStat>,
}

/// One child directory in the host filesystem picker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsDirEntry {
    pub name: String,
    pub path: String,
}

/// Absolute-path directory listing used to choose a workspace root.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsDirListing {
    pub path: String,
    pub parent: Option<String>,
    pub home: Option<String>,
    pub cwd: String,
    pub entries: Vec<FsDirEntry>,
    pub total: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("path must not contain '..' components")]
    ParentComponent,
    #[error("path escapes the session working directory")]
    EscapesCwd,
    #[error("path is in a reserved directory: {0}")]
    Denied(String),
    #[error("path is not valid utf-8")]
    NotUtf8,
    #[error("io error: {0}")]
    Io(String),
}

/// Normalize a client supplied path to a relative, `/` separated path.
pub fn normalize_rel(path: &str) -> Result<String, PathError> {
    let trimmed = path.trim();
    let stripped = trimmed.strip_prefix("./").unwrap_or(trimmed);
    let p = Path::new(stripped);
    let mut parts: Vec<String> = Vec::new();
    for comp in p.components() {
        match comp {
            Component::ParentDir => return Err(PathError::ParentComponent),
            Component::CurDir => {}
            Component::Normal(s) => parts.push(s.to_string_lossy().to_string()),
            // All client paths are relative to the session cwd.
            Component::RootDir | Component::Prefix(_) => return Err(PathError::EscapesCwd),
        }
    }
    Ok(parts.join("/"))
}

/// Join a client path onto the session cwd, rejecting escapes.
///
/// There is no path denylist any more: the only refusals are `..`, absolute
/// paths, anything that resolves outside `cwd`, and EMA's own `.ema/` state
/// directory.
///
/// The returned path is canonicalized when it exists; for new files the parent
/// is canonicalized instead. The result is always inside `cwd`.
pub fn safe_join(cwd: &Path, path: &str) -> Result<PathBuf, PathError> {
    let rel = normalize_rel(path)?;
    let cwd_canon = crate::platform::canonicalize(cwd).map_err(|e| PathError::Io(e.to_string()))?;

    // EMA's own state directory is never part of the workspace.
    if rel == ".ema" || rel.starts_with(".ema/") {
        return Err(PathError::Denied(".ema".into()));
    }

    let joined = if rel.is_empty() {
        cwd_canon.clone()
    } else {
        cwd_canon.join(&rel)
    };

    // Walk up to the nearest existing ancestor, then rebuild the tail. This
    // keeps paths for files that do not exist yet (write/create) while still
    // resolving symlinks in every existing component.
    let mut anchor = joined.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let resolved = loop {
        match crate::platform::canonicalize(anchor) {
            Ok(base) => {
                let mut out = base;
                for part in tail.iter().rev() {
                    out.push(part);
                }
                break out;
            }
            Err(_) => {
                let Some(name) = anchor.file_name() else {
                    return Err(PathError::EscapesCwd);
                };
                tail.push(name.to_os_string());
                let Some(parent) = anchor.parent() else {
                    return Err(PathError::EscapesCwd);
                };
                anchor = parent;
            }
        }
    };

    if !resolved.starts_with(&cwd_canon) {
        return Err(PathError::EscapesCwd);
    }

    // Re-check after resolving symlinks: `.ema` must stay unreachable even when
    // it is only reachable through a link or a nested path.
    let rel_resolved = resolved.strip_prefix(&cwd_canon).unwrap_or(&resolved);
    let rel_text = rel_resolved.to_string_lossy().replace('\\', "/");
    if rel_text == ".ema" || rel_text.starts_with(".ema/") {
        return Err(PathError::Denied(".ema".into()));
    }

    Ok(resolved)
}

/// Like `safe_join`, but never resolves a symlink in the final component.
/// Used by operations that act on the directory entry itself (delete/rename)
/// so a symlink inside the workspace cannot redirect the operation onto its
/// target. Every ancestor is still resolved and must stay inside `cwd`.
pub fn safe_join_nofollow(cwd: &Path, path: &str) -> Result<PathBuf, PathError> {
    let rel = normalize_rel(path)?;
    if rel.is_empty() {
        return safe_join(cwd, path);
    }
    if rel == ".ema" || rel.starts_with(".ema/") {
        return Err(PathError::Denied(".ema".into()));
    }
    let p = Path::new(&rel);
    let parent_rel = p
        .parent()
        .map(|parent| parent.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let name = p.file_name().ok_or(PathError::EscapesCwd)?;
    let parent = safe_join(cwd, &parent_rel)?;
    let out = parent.join(name);
    let cwd_canon = crate::platform::canonicalize(cwd).map_err(|e| PathError::Io(e.to_string()))?;
    if !parent.starts_with(&cwd_canon) {
        return Err(PathError::EscapesCwd);
    }
    let rel_resolved = out.strip_prefix(&cwd_canon).unwrap_or(&out);
    let rel_text = rel_resolved.to_string_lossy().replace('\\', "/");
    if rel_text == ".ema" || rel_text.starts_with(".ema/") {
        return Err(PathError::Denied(".ema".into()));
    }
    Ok(out)
}

/// Render a path relative to `cwd` with `/` separators.
pub fn display_rel(cwd: &Path, path: &Path) -> String {
    match path.strip_prefix(cwd) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => path.to_string_lossy().replace('\\', "/"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_rejects_parent() {
        assert_eq!(normalize_rel("a/b").unwrap(), "a/b");
        assert_eq!(normalize_rel("./a/b").unwrap(), "a/b");
        assert!(normalize_rel("../etc/passwd").is_err());
        assert!(normalize_rel("a/../../b").is_err());
        assert!(normalize_rel("/etc/passwd").is_err());
    }

    #[test]
    fn safe_join_rejects_escapes_but_has_no_path_denylist() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        std::fs::write(cwd.join("ok.txt"), "x").unwrap();
        std::fs::create_dir_all(cwd.join(".git")).unwrap();
        std::fs::write(cwd.join(".git/config"), "x").unwrap();

        assert!(safe_join(cwd, "ok.txt").is_ok());
        // `.git` is an ordinary directory now.
        assert!(safe_join(cwd, ".git/config").is_ok());
        assert!(safe_join(cwd, "../x").is_err());
        assert!(safe_join(cwd, "new/file.txt").is_ok());
        // EMA's own state directory stays reserved.
        assert!(safe_join(cwd, ".ema/state").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn safe_join_blocks_symlink_escape() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        std::os::unix::fs::symlink(outside.path(), cwd.join("link")).unwrap();
        std::fs::write(outside.path().join("secret"), "x").unwrap();
        assert!(safe_join(cwd, "link/secret").is_err());
    }
}
