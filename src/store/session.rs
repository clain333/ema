//! Session CRUD.

use crate::model::ids::{MessageId, ProjectId, ProxyId, SessionId};
use crate::model::session::{Session, SessionKind, SessionSummary};
use crate::store::{bool_int, int_bool, now_ms, Store, StoreError};

const SELECT_SESSION: &str = "SELECT id, kind, parent_session_id, project_id, cwd, title, \
     created_at, updated_at, leaf_message_id, archived, pinned, proxy_id, meta \
     FROM sessions WHERE id = ?1";

/// Upper bound for an unsent composer draft stored in `sessions.meta`.
pub const MAX_DRAFT_BYTES: usize = 1024 * 1024;

/// Upper bound for the serialized "send after this run" queue stored in
/// `sessions.meta.queued_after_run`. Larger than the draft limit because
/// queued prompts may carry base64 images.
pub const MAX_QUEUED_AFTER_RUN_BYTES: usize = 16 * 1024 * 1024;

/// Upper bound for the number of entries in `meta.queued_after_run`.
pub const MAX_QUEUED_AFTER_RUN_ITEMS: usize = 50;

fn row_to_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    let kind: String = row.get(1)?;
    let meta: String = row.get(12)?;
    Ok(Session {
        id: SessionId::from_db(row.get(0)?),
        kind: SessionKind::parse(&kind).unwrap_or(SessionKind::Root),
        parent_session_id: row.get::<_, Option<String>>(2)?.map(SessionId::from_db),
        project_id: row.get::<_, Option<String>>(3)?.map(ProjectId::from_db),
        cwd: row.get(4)?,
        title: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        leaf_message_id: row.get::<_, Option<String>>(8)?.map(MessageId::from_db),
        archived: int_bool(row.get(9)?),
        pinned: int_bool(row.get(10)?),
        proxy_id: row.get::<_, Option<String>>(11)?.map(ProxyId::from_db),
        meta: serde_json::from_str(&meta).unwrap_or(serde_json::Value::Object(Default::default())),
    })
}

/// Insert one session row inside an existing connection/transaction.
pub(crate) fn insert_session_row(
    conn: &rusqlite::Connection,
    s: &Session,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO sessions (id, kind, parent_session_id, project_id, cwd, title, \
         created_at, updated_at, leaf_message_id, archived, pinned, proxy_id, meta) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        rusqlite::params![
            s.id.as_str(),
            s.kind.as_str(),
            s.parent_session_id.as_ref().map(|v| v.as_str()),
            s.project_id.as_ref().map(|v| v.as_str()),
            &s.cwd,
            s.title.as_deref(),
            s.created_at,
            s.updated_at,
            s.leaf_message_id.as_ref().map(|v| v.as_str()),
            bool_int(s.archived),
            bool_int(s.pinned),
            s.proxy_id.as_ref().map(|v| v.as_str()),
            s.meta.to_string(),
        ],
    )?;
    Ok(())
}

impl Store {
    /// Convenience constructor used by the HTTP layer and role dispatch.
    pub async fn create_session(
        &self,
        kind: SessionKind,
        project_id: Option<&ProjectId>,
        parent_session_id: Option<&SessionId>,
        cwd: &str,
        title: Option<&str>,
    ) -> Result<Session, StoreError> {
        let now = now_ms();
        let session = Session {
            id: SessionId::new(),
            kind,
            parent_session_id: parent_session_id.cloned(),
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
        self.insert_session(session.clone()).await?;
        Ok(session)
    }

    pub async fn insert_session(&self, s: Session) -> Result<(), StoreError> {
        self.call(move |conn| {
            insert_session_row(conn, &s)?;
            Ok(())
        })
        .await
    }

    pub async fn get_session(&self, id: &SessionId) -> Result<Session, StoreError> {
        let id = id.clone();
        self.call(move |conn| {
            let mut stmt = conn.prepare(SELECT_SESSION)?;
            let mut rows = stmt.query(rusqlite::params![id.as_str()])?;
            match rows.next()? {
                Some(row) => Ok(row_to_session(row)?),
                None => Err(StoreError::NotFound(format!("session {id}"))),
            }
        })
        .await
    }

    pub async fn session_exists(&self, id: &SessionId) -> Result<bool, StoreError> {
        let id = id.clone();
        self.call(move |conn| {
            let n: u32 = conn.query_row(
                "SELECT COUNT(*) FROM sessions WHERE id = ?1",
                rusqlite::params![id.as_str()],
                |r| r.get(0),
            )?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn list_sessions(
        &self,
        all: bool,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<SessionSummary>, StoreError> {
        let limit = limit.clamp(1, 1000);
        self.call(move |conn| {
            let sql = if all {
                "SELECT id, kind, parent_session_id, project_id, cwd, title, created_at, \
                 updated_at, archived, pinned, proxy_id, \
                 (SELECT COUNT(*) FROM messages m WHERE m.session_id = sessions.id) \
                 FROM sessions ORDER BY pinned DESC, updated_at DESC LIMIT ?1 OFFSET ?2"
            } else {
                "SELECT id, kind, parent_session_id, project_id, cwd, title, created_at, \
                 updated_at, archived, pinned, proxy_id, \
                 (SELECT COUNT(*) FROM messages m WHERE m.session_id = sessions.id) \
                 FROM sessions WHERE archived = 0 \
                 ORDER BY pinned DESC, updated_at DESC LIMIT ?1 OFFSET ?2"
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map(rusqlite::params![limit, offset], |row| {
                let kind: String = row.get(1)?;
                Ok(SessionSummary {
                    id: SessionId::from_db(row.get(0)?),
                    kind: SessionKind::parse(&kind).unwrap_or(SessionKind::Root),
                    parent_session_id: row.get::<_, Option<String>>(2)?.map(SessionId::from_db),
                    project_id: row.get::<_, Option<String>>(3)?.map(ProjectId::from_db),
                    cwd: row.get(4)?,
                    title: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                    archived: int_bool(row.get(8)?),
                    pinned: int_bool(row.get(9)?),
                    proxy_id: row.get::<_, Option<String>>(10)?.map(ProxyId::from_db),
                    message_count: row.get(11)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn touch_session(
        &self,
        id: &SessionId,
        title: Option<&str>,
    ) -> Result<(), StoreError> {
        let id = id.clone();
        let title = title.map(|s| s.to_string());
        let now = now_ms();
        self.call(move |conn| {
            match title {
                Some(t) => conn.execute(
                    "UPDATE sessions SET updated_at = ?2, title = COALESCE(title, ?3) WHERE id = ?1",
                    rusqlite::params![id.as_str(), now, t],
                )?,
                None => conn.execute(
                    "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
                    rusqlite::params![id.as_str(), now],
                )?,
            };
            Ok(())
        })
        .await
    }

    pub async fn patch_session(
        &self,
        id: &SessionId,
        title: Option<String>,
        pinned: Option<bool>,
        archived: Option<bool>,
        proxy_id: Option<Option<ProxyId>>,
    ) -> Result<Session, StoreError> {
        let id2 = id.clone();
        self.call(move |conn| {
            let tx = conn.transaction()?;
            if let Some(t) = title {
                tx.execute(
                    "UPDATE sessions SET title = ?2, updated_at = ?3 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), t, now_ms()],
                )?;
            }
            if let Some(p) = pinned {
                tx.execute(
                    "UPDATE sessions SET pinned = ?2 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), bool_int(p)],
                )?;
            }
            if let Some(a) = archived {
                tx.execute(
                    "UPDATE sessions SET archived = ?2 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), bool_int(a)],
                )?;
            }
            if let Some(p) = proxy_id {
                tx.execute(
                    "UPDATE sessions SET proxy_id = ?2 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), p.map(|v| v.into_string())],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
        self.get_session(id).await
    }

    /// Every session that belongs to a workspace, including role children.
    pub async fn session_ids_for_project(
        &self,
        project_id: &ProjectId,
    ) -> Result<Vec<SessionId>, StoreError> {
        let project = project_id.clone();
        self.call(move |conn| {
            let mut stmt = conn.prepare("SELECT id FROM sessions WHERE project_id = ?1")?;
            let rows = stmt.query_map(rusqlite::params![project.as_str()], |row| {
                Ok(SessionId::from_db(row.get(0)?))
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    /// Delete a session, its role children and everything cascading from them.
    pub async fn delete_session(&self, id: &SessionId) -> Result<(), StoreError> {
        let id = id.clone();
        self.call(move |conn| {
            let tx = conn.transaction()?;
            // Delete the whole descendant tree, not just direct children.
            tx.execute(
                "WITH RECURSIVE tree(id) AS (
                     SELECT id FROM sessions WHERE id = ?1
                     UNION ALL
                     SELECT s.id FROM sessions s JOIN tree t ON s.parent_session_id = t.id
                 )
                 DELETE FROM sessions WHERE id IN (SELECT id FROM tree)",
                rusqlite::params![id.as_str()],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn set_leaf(&self, id: &SessionId, leaf: &MessageId) -> Result<(), StoreError> {
        let id = id.clone();
        let leaf = leaf.clone();
        self.call(move |conn| {
            conn.execute(
                "UPDATE sessions SET leaf_message_id = ?2, updated_at = ?3 WHERE id = ?1",
                rusqlite::params![id.as_str(), leaf.as_str(), now_ms()],
            )?;
            Ok(())
        })
        .await
    }

    /// Update one key in `sessions.meta` (removing it when `value` is `None`),
    /// preserving every other key and leaving `updated_at` untouched so
    /// transient UI state does not reorder the session list.
    async fn set_session_meta_key(
        &self,
        id: &SessionId,
        key: &'static str,
        value: Option<serde_json::Value>,
    ) -> Result<(), StoreError> {
        let id = id.clone();
        self.call(move |conn| {
            let mut stmt = conn.prepare("SELECT meta FROM sessions WHERE id = ?1")?;
            let mut rows = stmt.query(rusqlite::params![id.as_str()])?;
            let Some(row) = rows.next()? else {
                return Err(StoreError::NotFound(format!("session {id}")));
            };
            let raw: String = row.get(0)?;
            let mut meta: serde_json::Value =
                serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({}));
            if !meta.is_object() {
                meta = serde_json::json!({});
            }
            if let Some(obj) = meta.as_object_mut() {
                match value {
                    Some(v) => {
                        obj.insert(key.to_string(), v);
                    }
                    None => {
                        obj.remove(key);
                    }
                }
            }
            conn.execute(
                "UPDATE sessions SET meta = ?2 WHERE id = ?1",
                rusqlite::params![id.as_str(), meta.to_string()],
            )?;
            Ok(())
        })
        .await
    }

    /// Store (or clear, when empty) the unsent composer draft in `meta.draft`.
    /// Other `meta` keys are preserved, and `updated_at` is left untouched so
    /// typing does not reorder the session list.
    pub async fn set_session_draft(&self, id: &SessionId, draft: &str) -> Result<(), StoreError> {
        if draft.len() > MAX_DRAFT_BYTES {
            return Err(StoreError::Invalid(format!(
                "draft exceeds {} bytes",
                MAX_DRAFT_BYTES
            )));
        }
        let value = if draft.is_empty() {
            None
        } else {
            Some(serde_json::Value::String(draft.to_string()))
        };
        self.set_session_meta_key(id, "draft", value).await
    }

    /// Store (or clear, when empty) the "send after this run" queue in
    /// `meta.queued_after_run` so a page refresh keeps the pending list.
    pub async fn set_session_queued_after_run(
        &self,
        id: &SessionId,
        queue: &[crate::model::session::QueuedPrompt],
    ) -> Result<(), StoreError> {
        if queue.is_empty() {
            return self
                .set_session_meta_key(id, "queued_after_run", None)
                .await;
        }
        if queue.len() > MAX_QUEUED_AFTER_RUN_ITEMS {
            return Err(StoreError::Invalid(format!(
                "queued prompt exceeds {} items",
                MAX_QUEUED_AFTER_RUN_ITEMS
            )));
        }
        let value = serde_json::to_value(queue).map_err(|e| StoreError::Json(e.to_string()))?;
        let encoded = value.to_string();
        if encoded.len() > MAX_QUEUED_AFTER_RUN_BYTES {
            return Err(StoreError::Invalid(format!(
                "queued prompt exceeds {} bytes",
                MAX_QUEUED_AFTER_RUN_BYTES
            )));
        }
        self.set_session_meta_key(id, "queued_after_run", Some(value))
            .await
    }

    pub async fn idle_sessions(&self, older_than_ms: i64) -> Result<Vec<SessionId>, StoreError> {
        self.call(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id FROM sessions WHERE updated_at < ?1 AND archived = 0 LIMIT 100",
            )?;
            let rows =
                stmt.query_map(rusqlite::params![older_than_ms], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(SessionId::from_db(r?));
            }
            Ok(out)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::now_ms;

    fn sample(cwd: &str) -> Session {
        let now = now_ms();
        Session {
            id: SessionId::new(),
            kind: SessionKind::Root,
            parent_session_id: None,
            project_id: None,
            cwd: cwd.to_string(),
            title: None,
            created_at: now,
            updated_at: now,
            leaf_message_id: None,
            archived: false,
            pinned: false,
            proxy_id: None,
            meta: serde_json::json!({}),
        }
    }

    #[tokio::test]
    async fn project_session_ids_include_role_children() {
        let store = Store::open_in_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = store.ensure_project(dir.path()).await.unwrap();
        let root = store
            .create_session(SessionKind::Root, Some(&project.id), None, "/tmp", None)
            .await
            .unwrap();
        let child = store
            .create_session(
                SessionKind::Role,
                Some(&project.id),
                Some(&root.id),
                "/tmp",
                None,
            )
            .await
            .unwrap();
        let other = store
            .create_session(SessionKind::Root, None, None, "/tmp", None)
            .await
            .unwrap();
        let mut ids = store.session_ids_for_project(&project.id).await.unwrap();
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        let mut expected = vec![root.id.clone(), child.id.clone()];
        expected.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        assert_eq!(ids, expected);
        assert!(!ids.contains(&other.id));
    }

    #[tokio::test]
    async fn session_roundtrip() {
        let store = Store::open_in_memory().await.unwrap();
        let s = sample("/tmp");
        let id = s.id.clone();
        store.insert_session(s).await.unwrap();
        let got = store.get_session(&id).await.unwrap();
        assert_eq!(got.cwd, "/tmp");
        let list = store.list_sessions(false, 100, 0).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].message_count, 0);
        store.delete_session(&id).await.unwrap();
        assert!(store.get_session(&id).await.is_err());
    }

    #[tokio::test]
    async fn session_draft_roundtrip_preserves_meta_and_updated_at() {
        let store = Store::open_in_memory().await.unwrap();
        let mut s = sample("/tmp");
        s.meta = serde_json::json!({"keep": "yes"});
        let id = s.id.clone();
        let updated_at = s.updated_at;
        store.insert_session(s).await.unwrap();

        store.set_session_draft(&id, "hello draft").await.unwrap();
        let got = store.get_session(&id).await.unwrap();
        assert_eq!(got.draft(), "hello draft");
        assert_eq!(got.meta["keep"], "yes");
        assert_eq!(got.updated_at, updated_at);

        store.set_session_draft(&id, "").await.unwrap();
        let got = store.get_session(&id).await.unwrap();
        assert_eq!(got.draft(), "");
        assert!(got.meta.get("draft").is_none());
        assert_eq!(got.meta["keep"], "yes");
        assert_eq!(got.updated_at, updated_at);

        let huge = "x".repeat(MAX_DRAFT_BYTES + 1);
        assert!(matches!(
            store.set_session_draft(&id, &huge).await,
            Err(StoreError::Invalid(_))
        ));
    }

    #[tokio::test]
    async fn session_queued_after_run_roundtrip_preserves_meta_and_updated_at() {
        use crate::model::message::ImagePart;
        use crate::model::session::QueuedPrompt;
        let store = Store::open_in_memory().await.unwrap();
        let mut s = sample("/tmp");
        s.meta = serde_json::json!({"keep": "yes", "draft": "hi"});
        let id = s.id.clone();
        let updated_at = s.updated_at;
        store.insert_session(s).await.unwrap();

        let queue = vec![
            QueuedPrompt {
                text: "after one".into(),
                images: vec![ImagePart {
                    mime: "image/png".into(),
                    data: "aGVsbG8=".into(),
                }],
            },
            QueuedPrompt {
                text: "after two".into(),
                images: Vec::new(),
            },
        ];
        store
            .set_session_queued_after_run(&id, &queue)
            .await
            .unwrap();
        let got = store.get_session(&id).await.unwrap();
        assert_eq!(got.queued_after_run(), queue);
        assert_eq!(got.draft(), "hi");
        assert_eq!(got.meta["keep"], "yes");
        assert_eq!(got.updated_at, updated_at);

        // Clearing removes the key but leaves other meta untouched.
        store.set_session_queued_after_run(&id, &[]).await.unwrap();
        let got = store.get_session(&id).await.unwrap();
        assert!(got.queued_after_run().is_empty());
        assert!(got.meta.get("queued_after_run").is_none());
        assert_eq!(got.draft(), "hi");
        assert_eq!(got.meta["keep"], "yes");
        assert_eq!(got.updated_at, updated_at);

        let huge = vec![QueuedPrompt {
            text: "x".repeat(MAX_QUEUED_AFTER_RUN_BYTES + 1),
            images: Vec::new(),
        }];
        assert!(matches!(
            store.set_session_queued_after_run(&id, &huge).await,
            Err(StoreError::Invalid(_))
        ));
    }
}
