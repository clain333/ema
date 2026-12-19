//! SQLite persistence. This is the only module allowed to import `rusqlite`.

pub mod audit_repo;
pub mod config_repo;
pub mod export;
pub mod llm_call_repo;
pub mod login_repo;
pub mod mcp_repo;
pub mod message;
pub mod migrate;
pub mod project_repo;

pub mod projection;
pub mod prompt_repo;
pub mod proxy_repo;
pub mod role_repo;
pub mod schedule_repo;
pub mod session;
pub mod skill_repo;
pub mod tool_audit_repo;

use crate::model::ids::new_hex_id;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sql(String),
    #[error("database is busy")]
    Busy,
    #[error("database schema version {found} is newer than this build ({supported})")]
    VersionTooNew { found: u32, supported: u32 },
    #[error("migration failed: {0}")]
    Migrate(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("limit exceeded: {0}")]
    Limit(String),
    #[error("invalid data: {0}")]
    Invalid(String),
    #[error("json error: {0}")]
    Json(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("store is closed")]
    Closed,
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        if let rusqlite::Error::SqliteFailure(f, _) = &e {
            if matches!(
                f.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) {
                return StoreError::Busy;
            }
        }
        StoreError::Sql(e.to_string())
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        StoreError::Json(e.to_string())
    }
}

impl From<tokio_rusqlite::Error> for StoreError {
    fn from(e: tokio_rusqlite::Error) -> Self {
        match e {
            tokio_rusqlite::Error::ConnectionClosed => StoreError::Closed,
            tokio_rusqlite::Error::Close((_, e)) => StoreError::from(e),
            tokio_rusqlite::Error::Error(e) => StoreError::from(e),
            _ => StoreError::Closed,
        }
    }
}

impl From<tokio_rusqlite::Error<StoreError>> for StoreError {
    fn from(e: tokio_rusqlite::Error<StoreError>) -> Self {
        match e {
            tokio_rusqlite::Error::ConnectionClosed => StoreError::Closed,
            tokio_rusqlite::Error::Close((_, e)) => StoreError::from(e),
            tokio_rusqlite::Error::Error(e) => e,
            _ => StoreError::Closed,
        }
    }
}

#[derive(Clone)]
pub struct Store {
    /// Session records, messages, LLM calls and audits (`ema.db`).
    conn: Arc<tokio_rusqlite::Connection>,
    /// Configuration, prompts, skills, proxies, projects, MCP and login state
    /// (`ema-config.db`).
    config_conn: Arc<tokio_rusqlite::Connection>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").finish_non_exhaustive()
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `<exe dir>/ema.db`, or `<CARGO_MANIFEST_DIR>/ema.db` for debug builds.
pub fn default_db_path() -> PathBuf {
    if cfg!(debug_assertions) {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ema.db")
    } else {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("ema.db")
    }
}

/// Configuration database stored alongside the session database:
/// `ema.db` -> `ema-config.db`.
pub fn config_db_path(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("ema");
    path.with_file_name(format!("{stem}-config.db"))
}

fn ensure_parent_dir(path: &Path) -> Result<(), StoreError> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)
                .map_err(|e| StoreError::Io(format!("cannot create {}: {e}", dir.display())))?;
            set_dir_permissions(dir);
        }
    }
    Ok(())
}

impl Store {
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        let config_path = config_db_path(path);
        ensure_parent_dir(path)?;
        ensure_parent_dir(&config_path)?;
        let conn = tokio_rusqlite::Connection::open(path).await?;
        let config_conn = tokio_rusqlite::Connection::open(&config_path).await?;
        let store = Self {
            conn: Arc::new(conn),
            config_conn: Arc::new(config_conn),
        };
        store.configure().await?;
        store.configure_config().await?;
        store.initialize_schema(path, &config_path).await?;
        set_file_permissions(path);
        set_sidecar_permissions(path);
        set_file_permissions(&config_path);
        set_sidecar_permissions(&config_path);
        Ok(store)
    }

    pub async fn open_in_memory() -> Result<Self, StoreError> {
        let conn = tokio_rusqlite::Connection::open_in_memory().await?;
        let config_conn = tokio_rusqlite::Connection::open_in_memory().await?;
        let store = Self {
            conn: Arc::new(conn),
            config_conn: Arc::new(config_conn),
        };
        store.configure().await?;
        store.configure_config().await?;
        store.migrate().await?;
        Ok(store)
    }

    async fn configure(&self) -> Result<(), StoreError> {
        self.call(|conn| {
            conn.execute_batch(
                "PRAGMA journal_mode=WAL;
                 PRAGMA synchronous=NORMAL;
                 PRAGMA foreign_keys=ON;
                 PRAGMA busy_timeout=5000;",
            )?;
            Ok(())
        })
        .await
    }

    async fn configure_config(&self) -> Result<(), StoreError> {
        self.call_config(|conn| {
            conn.execute_batch(
                "PRAGMA journal_mode=WAL;
                 PRAGMA synchronous=NORMAL;
                 PRAGMA foreign_keys=ON;
                 PRAGMA busy_timeout=5000;",
            )?;
            Ok(())
        })
        .await
    }

    /// Open a legacy single-file database (or an already split one) and move
    /// configuration tables into the companion config database.
    async fn initialize_schema(
        &self,
        main_path: &Path,
        _config_path: &Path,
    ) -> Result<(), StoreError> {
        let (current, legacy) = self
            .call(|conn| {
                let current: u32 =
                    conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
                let has_sessions =
                    crate::store::migrate::table_exists(conn, "sessions")?;
                let has_config = crate::store::migrate::table_exists(conn, "config")?;
                let legacy = has_sessions
                    && has_config
                    && current <= crate::store::migrate::LEGACY_VERSION;
                Ok((current, legacy))
            })
            .await?;
        let _ = current;
        if legacy {
            // First bring the old all-in-one schema to the last single-file
            // version, then copy config tables and strip them from the main db.
            self.call(crate::store::migrate::migrate_legacy_conn).await?;
            self.call_config(crate::store::migrate::migrate_config_conn)
                .await?;
            self.copy_legacy_config(main_path).await?;
            self.call(crate::store::migrate::migrate_split_main_conn)
                .await?;
        } else {
            self.call(crate::store::migrate::migrate_session_conn).await?;
            self.call_config(crate::store::migrate::migrate_config_conn)
                .await?;
        }
        Ok(())
    }

    /// Copy every configuration table from the legacy main database into the
    /// config database. The caller then removes those tables from the main db.
    async fn copy_legacy_config(&self, main_path: &Path) -> Result<(), StoreError> {
        let main = main_path.to_string_lossy().to_string();
        self.call_config(move |conn| {
            conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
            let result = (|| -> Result<(), StoreError> {
                conn.execute("ATTACH DATABASE ?1 AS legacy", rusqlite::params![main])?;
                let tx = conn.transaction()?;
                const TABLES: &[(&str, &str)] = &[
                    ("proxies", "id,name,url,no_proxy,username,password,created_at"),
                    ("projects", "id,root,created_at"),
                    ("config", "scope,project_id,key,value,updated_at"),
                    (
                        "prompt_segments",
                        "id,scope,project_id,position,title,tag,content,enabled,builtin,updated_at",
                    ),
                    (
                        "skills",
                        "id,name,description,prompt,script,enabled,created_at,updated_at",
                    ),
                    ("login_failures", "ip,failures,updated_at"),
                    (
                        "login_blacklist",
                        "ip,failures,created_at,last_attempt_at",
                    ),
                    (
                        "mcp_servers",
                        "id,name,transport,command,args,env,url,headers,enabled,proxy_id,created_at,description",
                    ),
                    (
                        "mcp_tools",
                        "server_id,name,description,input_schema,effect,fetched_at",
                    ),
                ];
                for table in [
                    "mcp_tools",
                    "mcp_servers",
                    "proxies",
                    "projects",
                    "prompt_segments",
                    "config",
                    "skills",
                    "login_failures",
                    "login_blacklist",
                ] {
                    tx.execute(&format!("DELETE FROM main.{table}"), [])?;
                }
                for (table, cols) in TABLES {
                    let exists: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM legacy.sqlite_master                          WHERE type = 'table' AND name = ?1)",
                        [table],
                        |r| r.get::<_, i64>(0),
                    )? != 0;
                    if !exists {
                        continue;
                    }
                    tx.execute(
                        &format!(
                            "INSERT INTO main.{table} ({cols}) SELECT {cols} FROM legacy.{table}"
                        ),
                        [],
                    )?;
                }
                tx.commit()?;
                Ok(())
            })();
            if let Err(e) = result {
                let _ = conn.execute_batch("DETACH DATABASE legacy");
                let _ = conn.execute_batch("PRAGMA foreign_keys=ON;");
                return Err(e);
            }
            conn.execute_batch("DETACH DATABASE legacy")?;
            conn.execute_batch("PRAGMA foreign_keys=ON;")?;
            Ok(())
        })
        .await
    }

    /// Run a closure on the dedicated database thread.
    pub async fn call<F, R>(&self, f: F) -> Result<R, StoreError>
    where
        F: FnOnce(&mut rusqlite::Connection) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        self.conn.call(f).await.map_err(StoreError::from)
    }

    /// Run a closure against the configuration database thread.
    pub async fn call_config<F, R>(&self, f: F) -> Result<R, StoreError>
    where
        F: FnOnce(&mut rusqlite::Connection) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        self.config_conn.call(f).await.map_err(StoreError::from)
    }

    pub async fn user_version(&self) -> Result<u32, StoreError> {
        self.call(|conn| {
            let v: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
            Ok(v)
        })
        .await
    }

    pub async fn backup(&self, path: &Path) -> Result<(), StoreError> {
        self.backup_conn(self.conn.clone(), path).await
    }

    pub async fn backup_config(&self, path: &Path) -> Result<(), StoreError> {
        self.backup_conn(self.config_conn.clone(), path).await
    }

    async fn backup_conn(
        &self,
        conn: Arc<tokio_rusqlite::Connection>,
        path: &Path,
    ) -> Result<(), StoreError> {
        ensure_parent_dir(path)?;
        let target = path.to_path_buf();
        conn.call(move |conn| -> Result<(), StoreError> {
            let mut dst = rusqlite::Connection::open(&target)?;
            let backup = rusqlite::backup::Backup::new(conn, &mut dst)?;
            backup
                .run_to_completion(64, std::time::Duration::from_millis(10), None)
                .map_err(|e| StoreError::Sql(e.to_string()))?;
            Ok(())
        })
        .await
        .map_err(StoreError::from)?;
        set_file_permissions(path);
        Ok(())
    }

    /// Delete expired `llm_calls` rows. `days == 0` keeps everything.
    pub async fn prune_llm_calls(&self, days: u32) -> Result<usize, StoreError> {
        if days == 0 {
            return Ok(0);
        }
        let cutoff = now_ms() - i64::from(days) * 86_400_000;
        self.call(move |conn| {
            let n = conn.execute(
                "DELETE FROM llm_calls WHERE created_at < ?1",
                rusqlite::params![cutoff],
            )?;
            Ok(n)
        })
        .await
    }

    /// Counts used by `/api/diagnostics` and the bad-row counter.
    pub async fn diagnostics(&self) -> Result<StoreDiagnostics, StoreError> {
        let mut diag = self.call(|conn| {
            let sessions: u32 =
                conn.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))?;
            let messages: u32 =
                conn.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?;
            let orphan_roles: u32 = conn.query_row(
                "SELECT COUNT(*) FROM role_runs s
                 WHERE s.status IN ('queued','running')
                   AND NOT EXISTS (SELECT 1 FROM sessions p WHERE p.id = s.parent_session_id)",
                [],
                |r| r.get(0),
            )?;
            let orphan_messages: u32 = conn.query_row(
                "SELECT COUNT(*) FROM messages m
                 WHERE m.parent_id IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM messages p WHERE p.id = m.parent_id)",
                [],
                |r| r.get(0),
            )?;
            let llm_calls: u32 =
                conn.query_row("SELECT COUNT(*) FROM llm_calls", [], |r| r.get(0))?;
            Ok(StoreDiagnostics {
                sessions,
                messages,
                orphan_roles,
                orphan_messages,
                mcp_servers: 0,
                llm_calls,
            })
        })
        .await?;
        let mcp_servers: u32 = self
            .call_config(|conn| {
                let n: u32 =
                    conn.query_row("SELECT COUNT(*) FROM mcp_servers", [], |r| r.get(0))?;
                Ok(n)
            })
            .await?;
        diag.mcp_servers = mcp_servers;
        Ok(diag)
    }

    pub async fn new_id(&self) -> Result<String, StoreError> {
        Ok(new_hex_id())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoreDiagnostics {
    pub sessions: u32,
    pub messages: u32,
    pub orphan_roles: u32,
    pub orphan_messages: u32,
    pub mcp_servers: u32,
    pub llm_calls: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::{ProjectId, ProxyId, SessionId};

    #[tokio::test]
    async fn open_migrates_legacy_single_file_into_split_databases() {
        let dir = tempfile::tempdir().unwrap();
        let main_path = dir.path().join("ema.db");
        {
            let mut conn = rusqlite::Connection::open(&main_path).unwrap();
            crate::store::migrate::migrate_legacy_conn(&mut conn).unwrap();
            conn.execute(
                "INSERT INTO proxies (id,name,url,no_proxy,username,password,created_at) \
                 VALUES ('px1','p','http://127.0.0.1:3128','','','',1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO projects (id,root,created_at) VALUES ('pr1','/tmp/ema-test',1)",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE config SET value = '4321', updated_at = 1 WHERE key = 'web.port'",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO prompt_segments (id,scope,project_id,position,title,tag,content,enabled,builtin,updated_at) \
                 VALUES ('custom1','global','',999,'custom','custom','hello',1,0,1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions (id,kind,parent_session_id,project_id,cwd,title,created_at,updated_at,leaf_message_id,archived,pinned,proxy_id,meta) \
                 VALUES ('s1','root',NULL,'pr1','/tmp/ema-test','t',1,1,NULL,0,0,'px1','{}')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO messages (id,session_id,parent_id,kind,payload,created_at) \
                 VALUES ('m1','s1',NULL,'user','{}',1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO role_runs (id,parent_session_id,child_session_id,role,task,status,created_at,started_at,ended_at,tokens,turns,proxy_id,error,report) \
                 VALUES ('r1','s1','s1','dev','task','done',1,1,2,0,0,'px1',NULL,NULL)",
                [],
            )
            .unwrap();
        }
        let config_path = config_db_path(&main_path);
        assert!(!config_path.exists());
        let store = Store::open(&main_path).await.unwrap();
        assert!(config_path.exists());
        assert_eq!(store.user_version().await.unwrap(), crate::store::migrate::LATEST_VERSION);

        let rows = store.config_rows(None).await.unwrap();
        assert!(rows
            .iter()
            .any(|r| r.key == "web.port" && r.value == "4321"));
        let prompts = store.list_segments("global", None).await.unwrap();
        assert!(prompts.iter().any(|p| p.title == "custom"));

        let project = store
            .get_project(&ProjectId::from_db("pr1".to_string()))
            .await
            .unwrap();
        assert_eq!(project.session_count, 1);
        let session_id = SessionId::from_db("s1".to_string());
        let session = store.get_session(&session_id).await.unwrap();
        assert_eq!(session.project_id.as_ref().map(|p| p.as_str()), Some("pr1"));
        assert_eq!(session.proxy_id.as_ref().map(|p| p.as_str()), Some("px1"));

        // Config tables were removed from the main database.
        let main_tables: Vec<String> = store
            .call(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' \
                     AND name NOT LIKE 'sqlite_%' ORDER BY name",
                )?;
                let rows = stmt.query_map([], |r| r.get(0))?;
                let mut out = Vec::new();
                for row in rows {
                    out.push(row?);
                }
                Ok(out)
            })
            .await
            .unwrap();
        assert_eq!(
            main_tables,
            vec![
                "llm_calls",
                "messages",
                "provenance",
                "role_runs",
                "schedule_runs",
                "schedules",
                "sessions",
            ]
        );
        let config_tables: Vec<String> = store
            .call_config(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' \
                     AND name NOT LIKE 'sqlite_%' ORDER BY name",
                )?;
                let rows = stmt.query_map([], |r| r.get(0))?;
                let mut out = Vec::new();
                for row in rows {
                    out.push(row?);
                }
                Ok(out)
            })
            .await
            .unwrap();
        assert_eq!(
            config_tables,
            vec![
                "config",
                "login_blacklist",
                "login_failures",
                "mcp_servers",
                "mcp_tools",
                "projects",
                "prompt_segments",
                "proxies",
                "skills",
            ]
        );

        // Cross-database references are cleared explicitly.
        store
            .delete_proxy(&ProxyId::from_db("px1".to_string()))
            .await
            .unwrap();
        assert!(store.get_session(&session_id).await.unwrap().proxy_id.is_none());
        store
            .delete_project(&ProjectId::from_db("pr1".to_string()))
            .await
            .unwrap();
        assert!(store
            .get_session(&session_id)
            .await
            .unwrap()
            .project_id
            .is_none());

        // Backups cover both databases independently.
        let b1 = dir.path().join("b1.db");
        let b2 = dir.path().join("b2.db");
        store.backup(&b1).await.unwrap();
        store.backup_config(&b2).await.unwrap();
        assert!(b1.exists() && b2.exists());
    }
}

pub(crate) fn bool_int(v: bool) -> i64 {
    if v {
        1
    } else {
        0
    }
}

pub(crate) fn int_bool(v: i64) -> bool {
    v != 0
}

#[cfg(unix)]
fn set_dir_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)) {
        tracing::warn!(path = %path.display(), error = %e, "failed to set data directory permissions to 0700");
    }
}

#[cfg(not(unix))]
fn set_dir_permissions(_path: &Path) {}

#[cfg(unix)]
fn set_file_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        tracing::warn!(path = %path.display(), error = %e, "failed to set database permissions to 0600");
    }
}

#[cfg(not(unix))]
fn set_file_permissions(_path: &Path) {}

#[cfg(unix)]
fn set_sidecar_permissions(path: &Path) {
    for suffix in ["-wal", "-shm"] {
        let mut os = path.as_os_str().to_os_string();
        os.push(suffix);
        set_file_permissions(Path::new(&os));
    }
}

#[cfg(not(unix))]
fn set_sidecar_permissions(_path: &Path) {}
