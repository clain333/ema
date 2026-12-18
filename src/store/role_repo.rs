//! Role run bookkeeping and crash recovery.

use crate::model::event::RoleStatus;
use crate::model::ids::{ProjectId, ProxyId, RunId, SessionId};
use crate::model::session::{Session, SessionKind};
use crate::store::session::insert_session_row;
use crate::store::{now_ms, Store, StoreError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoleRun {
    pub id: RunId,
    pub parent_session_id: SessionId,
    pub child_session_id: SessionId,
    pub role: String,
    pub task: String,
    pub status: RoleStatus,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub tokens: i64,
    pub turns: i64,
    pub proxy_id: Option<ProxyId>,
    pub error: Option<String>,
    pub report: Option<String>,
}

const GET: &str = "SELECT id, parent_session_id, child_session_id, role, task, status, \
     created_at, started_at, ended_at, tokens, turns, proxy_id, error, report \
     FROM role_runs WHERE id = ?1";
const LIST: &str = "SELECT id, parent_session_id, child_session_id, role, \
     CASE WHEN length(task) > 512 THEN substr(task, 1, 512) || '...' ELSE task END, \
     status, created_at, started_at, ended_at, tokens, turns, proxy_id, error, NULL \
     FROM role_runs WHERE parent_session_id = ?1 ORDER BY created_at DESC";
const LIST_PAGE: &str = "SELECT id, parent_session_id, child_session_id, role, \
     CASE WHEN length(task) > 512 THEN substr(task, 1, 512) || '...' ELSE task END, \
     status, created_at, started_at, ended_at, tokens, turns, proxy_id, error, NULL \
     FROM role_runs WHERE parent_session_id = ?1 ORDER BY created_at DESC LIMIT ?2 OFFSET ?3";
const LIST_PROJECT: &str = "SELECT r.id, r.parent_session_id, r.child_session_id, r.role, \
     CASE WHEN length(r.task) > 512 THEN substr(r.task, 1, 512) || '...' ELSE r.task END, \
     r.status, r.created_at, r.started_at, r.ended_at, r.tokens, r.turns, r.proxy_id, r.error, NULL \
     FROM role_runs r JOIN sessions p ON p.id = r.parent_session_id \
     WHERE p.project_id = ?1 ORDER BY r.created_at DESC LIMIT ?2 OFFSET ?3";

fn row_to_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoleRun> {
    let status: String = row.get(5)?;
    Ok(RoleRun {
        id: RunId::from_db(row.get(0)?),
        parent_session_id: SessionId::from_db(row.get(1)?),
        child_session_id: SessionId::from_db(row.get(2)?),
        role: row.get(3)?,
        task: row.get(4)?,
        status: RoleStatus::parse(&status).unwrap_or(RoleStatus::Failed),
        created_at: row.get(6)?,
        started_at: row.get(7)?,
        ended_at: row.get(8)?,
        tokens: row.get(9)?,
        turns: row.get(10)?,
        proxy_id: row.get::<_, Option<String>>(11)?.map(ProxyId::from_db),
        error: row.get(12)?,
        report: row.get(13)?,
    })
}

impl Store {
    /// Atomically create the child session and insert its run row. A failed
    /// insert leaves no orphan session behind.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_role_run_with_session(
        &self,
        parent_session_id: &SessionId,
        project_id: Option<&ProjectId>,
        cwd: &str,
        title: Option<&str>,
        role: &str,
        task: &str,
        proxy_id: Option<&ProxyId>,
        max_per_session: usize,
    ) -> Result<(Session, RoleRun), StoreError> {
        let now = now_ms();
        let session = Session {
            id: SessionId::new(),
            kind: SessionKind::Role,
            parent_session_id: Some(parent_session_id.clone()),
            project_id: project_id.cloned(),
            cwd: cwd.to_string(),
            title: title.map(|s| s.to_string()),
            created_at: now,
            updated_at: now,
            leaf_message_id: None,
            archived: false,
            pinned: false,
            proxy_id: None,
            meta: serde_json::json!({}),
        };
        let run = RoleRun {
            id: RunId::new(),
            parent_session_id: parent_session_id.clone(),
            child_session_id: session.id.clone(),
            role: role.to_string(),
            task: task.to_string(),
            status: RoleStatus::Queued,
            created_at: now,
            started_at: None,
            ended_at: None,
            tokens: 0,
            turns: 0,
            proxy_id: proxy_id.cloned(),
            error: None,
            report: None,
        };
        self.call(move |conn| {
            let tx = conn.transaction()?;
            let active: i64 = tx.query_row(
                "SELECT COUNT(*) FROM role_runs WHERE parent_session_id = ?1 \
                 AND status IN ('queued','running')",
                rusqlite::params![run.parent_session_id.as_str()],
                |r| r.get(0),
            )?;
            if active as usize >= max_per_session.max(1) {
                return Err(StoreError::Limit(format!(
                    "session sub-agent limit reached ({max_per_session})"
                )));
            }
            insert_session_row(&tx, &session)?;
            tx.execute(
                "INSERT INTO role_runs (id, parent_session_id, child_session_id, role, \
                 task, status, created_at, proxy_id) VALUES (?1,?2,?3,?4,?5,'queued',?6,?7)",
                rusqlite::params![
                    run.id.as_str(),
                    run.parent_session_id.as_str(),
                    run.child_session_id.as_str(),
                    run.role.as_str(),
                    run.task.as_str(),
                    run.created_at,
                    run.proxy_id.as_ref().map(|p| p.as_str().to_string()),
                ],
            )?;
            tx.commit()?;
            Ok((session, run))
        })
        .await
    }

    pub async fn insert_role_run(
        &self,
        parent_session_id: &SessionId,
        child_session_id: &SessionId,
        role: &str,
        task: &str,
        proxy_id: Option<&ProxyId>,
    ) -> Result<RoleRun, StoreError> {
        let id = RunId::new();
        let parent = parent_session_id.clone();
        let child = child_session_id.clone();
        let role = role.to_string();
        let task = task.to_string();
        let proxy = proxy_id.cloned();
        let id2 = id.clone();
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO role_runs (id, parent_session_id, child_session_id, role, \
                 task, status, created_at, proxy_id) VALUES (?1,?2,?3,?4,?5,'queued',?6,?7)",
                rusqlite::params![
                    id2.as_str(),
                    parent.as_str(),
                    child.as_str(),
                    role,
                    task,
                    now_ms(),
                    proxy.as_ref().map(|p| p.as_str().to_string())
                ],
            )?;
            Ok(())
        })
        .await?;
        self.get_role_run(&id).await
    }

    pub async fn get_role_run(&self, id: &RunId) -> Result<RoleRun, StoreError> {
        let id = id.clone();
        self.call(move |conn| {
            let mut stmt = conn.prepare(GET)?;
            let mut rows = stmt.query(rusqlite::params![id.as_str()])?;
            match rows.next()? {
                Some(row) => Ok(row_to_run(row)?),
                None => Err(StoreError::NotFound(format!("role run {id}"))),
            }
        })
        .await
    }

    /// Live run ids whose parent session is `session_id` or any descendant of
    /// it. A run's own manager uses this to cancel descendants without
    /// canceling itself.
    pub async fn active_role_runs_under(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<String>, StoreError> {
        let sid = session_id.as_str().to_string();
        self.call(move |conn| {
            let mut stmt = conn.prepare(
                "WITH RECURSIVE tree(id) AS (\
                   SELECT id FROM sessions WHERE id = ?1 \
                   UNION ALL \
                   SELECT s.id FROM sessions s JOIN tree t ON s.parent_session_id = t.id \
                   WHERE t.id IS NOT NULL\
                 ) \
                 SELECT r.id FROM role_runs r JOIN tree t ON r.parent_session_id = t.id \
                 WHERE r.status IN ('queued','running')",
            )?;
            let rows = stmt.query_map(rusqlite::params![sid], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    /// Live run ids that involve `session_id` or any session in its subtree:
    /// runs spawned by those sessions, plus the run that created the session
    /// itself when it is a role session. Deleting a session uses this so
    /// canceling the whole branch also stops the run writing into it.
    pub async fn active_role_runs_involving(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<String>, StoreError> {
        let sid = session_id.as_str().to_string();
        self.call(move |conn| {
            let mut stmt = conn.prepare(
                "WITH RECURSIVE tree(id) AS (\
                   SELECT id FROM sessions WHERE id = ?1 \
                   UNION ALL \
                   SELECT s.id FROM sessions s JOIN tree t ON s.parent_session_id = t.id \
                   WHERE t.id IS NOT NULL\
                 ) \
                 SELECT DISTINCT r.id FROM role_runs r \
                 JOIN tree t ON r.parent_session_id = t.id OR r.child_session_id = t.id \
                 WHERE r.status IN ('queued','running')",
            )?;
            let rows = stmt.query_map(rusqlite::params![sid], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn list_role_runs(
        &self,
        parent_session_id: &SessionId,
    ) -> Result<Vec<RoleRun>, StoreError> {
        let parent = parent_session_id.clone();
        self.call(move |conn| {
            let mut stmt = conn.prepare(LIST)?;
            let rows = stmt.query_map(rusqlite::params![parent.as_str()], row_to_run)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    /// One page of role runs for a parent session, newest first, using the
    /// lightweight projection (no report, task truncated).
    pub async fn list_role_runs_page(
        &self,
        parent_session_id: &SessionId,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<RoleRun>, StoreError> {
        let parent = parent_session_id.clone();
        self.call(move |conn| {
            let mut stmt = conn.prepare(LIST_PAGE)?;
            let rows = stmt.query_map(
                rusqlite::params![parent.as_str(), limit.clamp(1, 200), offset],
                row_to_run,
            )?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    /// Recent role runs across every session in a workspace, newest first.
    pub async fn list_role_runs_for_project(
        &self,
        project_id: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<RoleRun>, StoreError> {
        let project_id = project_id.to_string();
        self.call(move |conn| {
            let mut stmt = conn.prepare(LIST_PROJECT)?;
            let rows = stmt.query_map(
                rusqlite::params![project_id, limit.clamp(1, 300), offset],
                row_to_run,
            )?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn update_role_run(
        &self,
        id: &RunId,
        status: RoleStatus,
        tokens: i64,
        turns: i64,
        error: Option<&str>,
        report: Option<&str>,
    ) -> Result<(), StoreError> {
        let id = id.clone();
        let error = error.map(|s| s.to_string());
        let report = report.map(|s| s.to_string());
        let terminal = status.is_terminal();
        self.call(move |conn| {
            let now = now_ms();
            if status == RoleStatus::Running {
                conn.execute(
                    "UPDATE role_runs SET status = ?2, started_at = COALESCE(started_at, ?3) \
                     WHERE id = ?1",
                    rusqlite::params![id.as_str(), status.as_str(), now],
                )?;
            }
            conn.execute(
                "UPDATE role_runs SET status = ?2, tokens = ?3, turns = ?4, error = ?5, \
                 report = COALESCE(?6, report), \
                 ended_at = CASE WHEN ?7 THEN ?8 ELSE ended_at END WHERE id = ?1",
                rusqlite::params![
                    id.as_str(),
                    status.as_str(),
                    tokens,
                    turns,
                    error,
                    report,
                    terminal,
                    now
                ],
            )?;
            Ok(())
        })
        .await
    }

    /// Mark runs left behind by a previous process as aborted.
    pub async fn recover_interrupted_roles(&self) -> Result<usize, StoreError> {
        self.call(|conn| {
            let n = conn.execute(
                "UPDATE role_runs SET status = 'aborted', ended_at = ?1, \
                 error = 'interrupted by restart' WHERE status IN ('queued','running')",
                rusqlite::params![now_ms()],
            )?;
            Ok(n)
        })
        .await
    }

    pub async fn count_active_roles(
        &self,
        parent_session_id: &SessionId,
    ) -> Result<u32, StoreError> {
        let parent = parent_session_id.clone();
        self.call(move |conn| {
            let n: i64 = conn.query_row(
                "SELECT COUNT(*) FROM role_runs WHERE parent_session_id = ?1 \
                 AND status IN ('queued','running')",
                rusqlite::params![parent.as_str()],
                |r| r.get(0),
            )?;
            Ok(n as u32)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lifecycle_and_recovery() {
        let store = Store::open_in_memory().await.unwrap();
        let parent = store
            .create_session(
                crate::model::session::SessionKind::Root,
                None,
                None,
                "/tmp",
                Some("p"),
            )
            .await
            .unwrap();
        let child = store
            .create_session(
                crate::model::session::SessionKind::Role,
                None,
                Some(&parent.id),
                "/tmp",
                Some("c"),
            )
            .await
            .unwrap();
        let run = store
            .insert_role_run(&parent.id, &child.id, "explore", "look around", None)
            .await
            .unwrap();
        assert_eq!(run.status, RoleStatus::Queued);
        store
            .update_role_run(&run.id, RoleStatus::Running, 0, 0, None, None)
            .await
            .unwrap();
        assert_eq!(store.count_active_roles(&parent.id).await.unwrap(), 1);
        store
            .update_role_run(&run.id, RoleStatus::Settled, 120, 3, None, Some("done"))
            .await
            .unwrap();
        let done = store.get_role_run(&run.id).await.unwrap();
        assert!(done.ended_at.is_some());
        assert_eq!(done.tokens, 120);
        assert_eq!(done.report.as_deref(), Some("done"));
        assert_eq!(store.count_active_roles(&parent.id).await.unwrap(), 0);
        assert_eq!(store.recover_interrupted_roles().await.unwrap(), 0);
    }

    #[tokio::test]
    async fn active_runs_are_scoped_to_subtree() {
        let store = Store::open_in_memory().await.unwrap();
        let root = store
            .create_session(
                crate::model::session::SessionKind::Root,
                None,
                None,
                "/tmp",
                Some("root"),
            )
            .await
            .unwrap();
        let child = store
            .create_session(
                crate::model::session::SessionKind::Role,
                None,
                Some(&root.id),
                "/tmp",
                Some("child"),
            )
            .await
            .unwrap();
        let sibling = store
            .create_session(
                crate::model::session::SessionKind::Role,
                None,
                Some(&root.id),
                "/tmp",
                Some("sibling"),
            )
            .await
            .unwrap();
        let grandchild = store
            .create_session(
                crate::model::session::SessionKind::Role,
                None,
                Some(&child.id),
                "/tmp",
                Some("grandchild"),
            )
            .await
            .unwrap();
        let child_run = store
            .insert_role_run(&root.id, &child.id, "explore", "c", None)
            .await
            .unwrap();
        let sibling_run = store
            .insert_role_run(&root.id, &sibling.id, "explore", "s", None)
            .await
            .unwrap();
        let grandchild_run = store
            .insert_role_run(&child.id, &grandchild.id, "explore", "g", None)
            .await
            .unwrap();

        let all = store.active_role_runs_under(&root.id).await.unwrap();
        assert_eq!(all.len(), 3);
        let child_only = store.active_role_runs_under(&child.id).await.unwrap();
        assert_eq!(child_only, vec![grandchild_run.id.as_str().to_string()]);
        assert!(!child_only.contains(&child_run.id.as_str().to_string()));
        assert!(!child_only.contains(&sibling_run.id.as_str().to_string()));
        let involving_child = store.active_role_runs_involving(&child.id).await.unwrap();
        assert!(involving_child.contains(&child_run.id.as_str().to_string()));
        assert!(involving_child.contains(&grandchild_run.id.as_str().to_string()));
        assert!(!involving_child.contains(&sibling_run.id.as_str().to_string()));
    }

    #[tokio::test]
    async fn create_role_run_creates_child_session_without_a_limit() {
        let store = Store::open_in_memory().await.unwrap();
        let parent = store
            .create_session(
                crate::model::session::SessionKind::Root,
                None,
                None,
                "/tmp",
                Some("parent"),
            )
            .await
            .unwrap();
        let (child, run) = store
            .create_role_run_with_session(
                &parent.id,
                None,
                "/tmp",
                Some("child"),
                "model-a",
                "one",
                None,
                2,
            )
            .await
            .unwrap();
        assert_eq!(child.kind, SessionKind::Role);
        assert_eq!(child.parent_session_id.as_ref(), Some(&parent.id));
        assert_eq!(run.child_session_id, child.id);
        assert_eq!(run.status, RoleStatus::Queued);

        let (_second, run2) = store
            .create_role_run_with_session(
                &parent.id,
                None,
                "/tmp",
                Some("second"),
                "model-b",
                "two",
                None,
                2,
            )
            .await
            .unwrap();

        let sessions = store.list_sessions(true, 100, 0).await.unwrap();
        assert_eq!(sessions.len(), 3);
        let runs = store.list_role_runs(&parent.id).await.unwrap();
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().any(|r| r.id == run.id));
        assert!(runs.iter().any(|r| r.id == run2.id));
    }

    #[tokio::test]
    async fn role_run_list_omits_report_and_truncates_task() {
        let store = Store::open_in_memory().await.unwrap();
        let parent = store
            .create_session(
                crate::model::session::SessionKind::Root,
                None,
                None,
                "/tmp",
                Some("parent"),
            )
            .await
            .unwrap();
        let task = "x".repeat(700);
        let (child, run) = store
            .create_role_run_with_session(
                &parent.id,
                None,
                "/tmp",
                Some("child"),
                "explore",
                &task,
                None,
                3,
            )
            .await
            .unwrap();
        store
            .update_role_run(&run.id, RoleStatus::Settled, 1, 1, None, Some("full report"))
            .await
            .unwrap();

        let listed = store.list_role_runs(&parent.id).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].report.is_none());
        assert!(listed[0].task.len() < task.len());
        assert!(listed[0].task.ends_with("..."));

        let paged = store.list_role_runs_page(&parent.id, 10, 0).await.unwrap();
        assert_eq!(paged.len(), 1);
        assert!(paged[0].report.is_none());

        let full = store.get_role_run(&run.id).await.unwrap();
        assert_eq!(full.task, task);
        assert_eq!(full.report.as_deref(), Some("full report"));
        assert_eq!(full.child_session_id, child.id);
    }

    #[tokio::test]
    async fn create_role_run_enforces_per_session_limit() {
        let store = Store::open_in_memory().await.unwrap();
        let parent = store
            .create_session(
                crate::model::session::SessionKind::Root,
                None,
                None,
                "/tmp",
                Some("parent"),
            )
            .await
            .unwrap();
        let (_child, run) = store
            .create_role_run_with_session(
                &parent.id,
                None,
                "/tmp",
                Some("child"),
                "model-a",
                "one",
                None,
                2,
            )
            .await
            .unwrap();
        store
            .create_role_run_with_session(
                &parent.id,
                None,
                "/tmp",
                Some("second"),
                "model-b",
                "two",
                None,
                2,
            )
            .await
            .unwrap();

        let blocked = store
            .create_role_run_with_session(
                &parent.id,
                None,
                "/tmp",
                Some("third"),
                "model-c",
                "three",
                None,
                2,
            )
            .await;
        assert!(matches!(blocked, Err(StoreError::Limit(_))));
        // A rejected spawn must not leave an orphan child session behind.
        let sessions = store.list_sessions(true, 100, 0).await.unwrap();
        assert_eq!(sessions.len(), 3);
        assert_eq!(store.list_role_runs(&parent.id).await.unwrap().len(), 2);

        // Once one run reaches a terminal state a new spawn is allowed.
        store
            .update_role_run(&run.id, RoleStatus::Settled, 1, 1, None, Some("done"))
            .await
            .unwrap();
        store
            .create_role_run_with_session(
                &parent.id,
                None,
                "/tmp",
                Some("third"),
                "model-c",
                "three",
                None,
                2,
            )
            .await
            .unwrap();
    }
}
