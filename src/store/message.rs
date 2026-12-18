//! Append-only message tree: append, path projection, fork.

use crate::model::ids::{MessageId, SessionId};
use crate::model::message::{Message, MessagePayload};
use crate::store::{now_ms, Store, StoreError};

const PATH_CTE: &str = "WITH RECURSIVE path(id, parent_id, kind, payload, created_at, depth) AS ( \
     SELECT id, parent_id, kind, payload, created_at, 0 FROM messages \
      WHERE id = ?1 AND session_id = ?2 \
     UNION ALL \
     SELECT m.id, m.parent_id, m.kind, m.payload, m.created_at, p.depth + 1 \
       FROM messages m JOIN path p ON m.id = p.parent_id \
      WHERE m.session_id = ?2 AND p.depth < 100000 \
   ) SELECT id, parent_id, kind, payload, created_at, depth FROM path ORDER BY depth DESC";

pub fn decode_payload(kind: &str, payload: &str) -> Result<MessagePayload, StoreError> {
    let p: MessagePayload = serde_json::from_str(payload)?;
    if p.kind() != kind {
        return Err(StoreError::Invalid(format!(
            "message kind {kind} does not match payload kind {}",
            p.kind()
        )));
    }
    Ok(p)
}

impl Store {
    /// Append one message and move the session leaf, in one transaction.
    pub async fn append_message(
        &self,
        session_id: &SessionId,
        parent_id: Option<&MessageId>,
        payload: MessagePayload,
    ) -> Result<Message, StoreError> {
        let mut out = self
            .append_messages(session_id, parent_id, vec![payload])
            .await?;
        out.pop()
            .ok_or_else(|| StoreError::Invalid("append produced no message".into()))
    }

    /// Append a batch, chaining each message to the previous one.
    pub async fn append_messages(
        &self,
        session_id: &SessionId,
        parent_id: Option<&MessageId>,
        payloads: Vec<MessagePayload>,
    ) -> Result<Vec<Message>, StoreError> {
        if payloads.is_empty() {
            return Ok(Vec::new());
        }
        let sid = session_id.clone();
        let parent = parent_id.cloned();
        self.call(move |conn| {
            let tx = conn.transaction()?;
            let now = now_ms();
            let mut prev = parent.clone();
            let mut out = Vec::with_capacity(payloads.len());
            for (i, payload) in payloads.into_iter().enumerate() {
                let id = MessageId::from_db(crate::model::ids::new_hex_id());
                let kind = payload.kind().to_string();
                let json = serde_json::to_string(&payload)?;
                tx.execute(
                    "INSERT INTO messages (id, session_id, parent_id, kind, payload, created_at) \
                     VALUES (?1,?2,?3,?4,?5,?6)",
                    rusqlite::params![
                        id.as_str(),
                        sid.as_str(),
                        prev.as_ref().map(|p| p.as_str()),
                        kind,
                        json,
                        now + i as i64,
                    ],
                )?;
                prev = Some(id.clone());
                out.push(Message {
                    id,
                    session_id: sid.clone(),
                    parent_id: None,
                    kind,
                    payload,
                    created_at: now + i as i64,
                });
            }
            // Fill parents now that the chain is known.
            let mut cursor = parent;
            for m in out.iter_mut() {
                m.parent_id = cursor.clone();
                cursor = Some(m.id.clone());
            }
            if let Some(leaf) = cursor {
                tx.execute(
                    "UPDATE sessions SET leaf_message_id = ?2, updated_at = ?3 WHERE id = ?1",
                    rusqlite::params![sid.as_str(), leaf.as_str(), now],
                )?;
            }
            tx.commit()?;
            Ok(out)
        })
        .await
    }

    /// True when `message_id` belongs to the session and lies on the path
    /// from the current leaf to the root.
    pub async fn is_on_active_branch(
        &self,
        session_id: &SessionId,
        message_id: &MessageId,
    ) -> Result<bool, StoreError> {
        let sid = session_id.clone();
        let mid = message_id.clone();
        self.call(move |conn| {
            let leaf: Option<String> = match conn.query_row(
                "SELECT leaf_message_id FROM sessions WHERE id = ?1",
                rusqlite::params![sid.as_str()],
                |row| row.get(0),
            ) {
                Ok(leaf) => leaf,
                Err(rusqlite::Error::QueryReturnedNoRows) => {
                    return Err(StoreError::NotFound(format!("session {sid}")));
                }
                Err(e) => return Err(e.into()),
            };
            let Some(leaf) = leaf else {
                return Ok(false);
            };
            let mut stmt = conn.prepare(
                "WITH RECURSIVE anc(id, parent_id, depth) AS ( \
                     SELECT id, parent_id, 0 FROM messages \
                      WHERE id = ?2 AND session_id = ?1 \
                     UNION ALL \
                     SELECT m.id, m.parent_id, a.depth + 1 FROM messages m \
                       JOIN anc a ON m.id = a.parent_id \
                      WHERE m.session_id = ?1 AND a.depth < 100000 \
                 ) SELECT 1 FROM anc WHERE id = ?3 LIMIT 1",
            )?;
            let mut rows = stmt.query(rusqlite::params![
                sid.as_str(),
                leaf.as_str(),
                mid.as_str()
            ])?;
            Ok(rows.next()?.is_some())
        })
        .await
    }

    pub async fn get_message(&self, id: &MessageId) -> Result<Message, StoreError> {
        let id = id.clone();
        self.call(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, parent_id, kind, payload, created_at \
                 FROM messages WHERE id = ?1",
            )?;
            let mut rows = stmt.query(rusqlite::params![id.as_str()])?;
            match rows.next()? {
                Some(row) => row_to_message(row),
                None => Err(StoreError::NotFound(format!("message {id}"))),
            }
        })
        .await
    }

    /// Full root -> leaf path. Corrupt rows are skipped, not fatal.
    pub async fn path_to_leaf(
        &self,
        session_id: &SessionId,
        leaf: &MessageId,
    ) -> Result<Vec<Message>, StoreError> {
        let sid = session_id.clone();
        let leaf = leaf.clone();
        self.call(move |conn| {
            let mut stmt = conn.prepare(PATH_CTE)?;
            let rows = stmt.query_map(rusqlite::params![leaf.as_str(), sid.as_str()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                let (id, parent, kind, payload, created_at) = r?;
                if let Ok(p) = decode_payload(&kind, &payload) {
                    out.push(Message {
                        id: MessageId::from_db(id),
                        session_id: sid.clone(),
                        parent_id: parent.map(MessageId::from_db),
                        kind,
                        payload: p,
                        created_at,
                    });
                }
            }
            Ok(out)
        })
        .await
    }

    /// Message page for the UI: the active branch tail, newest last.
    ///
    /// Only the requested slice is loaded and decoded. The cursor is checked
    /// against the active branch by walking ids from the leaf (no payloads),
    /// then the page itself is walked backwards from the cursor parent.
    pub async fn list_messages(
        &self,
        session_id: &SessionId,
        before: Option<&MessageId>,
        limit: u32,
    ) -> Result<Vec<Message>, StoreError> {
        let limit = limit.clamp(1, 200) as i64;
        let sid = session_id.clone();
        let before = before.map(|b| b.as_str().to_string());
        self.call(move |conn| {
            let leaf: Option<String> = match conn.query_row(
                "SELECT leaf_message_id FROM sessions WHERE id = ?1",
                rusqlite::params![sid.as_str()],
                |row| row.get(0),
            ) {
                Ok(leaf) => leaf,
                Err(rusqlite::Error::QueryReturnedNoRows) => {
                    return Err(StoreError::NotFound(format!("session {sid}")));
                }
                Err(e) => return Err(e.into()),
            };
            let Some(leaf) = leaf else {
                return Ok(Vec::new());
            };

            let anchor = match before {
                Some(before) => {
                    // Verify the cursor is on the active branch and stop the
                    // recursive walk as soon as it is reached.
                    let mut stmt = conn.prepare(
                        "WITH RECURSIVE anc(id, parent_id, depth) AS ( \
                             SELECT id, parent_id, 0 FROM messages \
                              WHERE id = ?2 AND session_id = ?1 \
                             UNION ALL \
                             SELECT m.id, m.parent_id, a.depth + 1 FROM messages m \
                               JOIN anc a ON m.id = a.parent_id \
                              WHERE m.session_id = ?1 AND a.depth < 100000 \
                         ) SELECT parent_id FROM anc WHERE id = ?3 LIMIT 1",
                    )?;
                    let mut rows = stmt.query(rusqlite::params![
                        sid.as_str(),
                        leaf.as_str(),
                        before.as_str()
                    ])?;
                    match rows.next()? {
                        Some(row) => row.get::<_, Option<String>>(0)?,
                        None => return Ok(Vec::new()),
                    }
                }
                None => Some(leaf),
            };
            let Some(anchor) = anchor else {
                return Ok(Vec::new());
            };

            let mut stmt = conn.prepare(
                "WITH RECURSIVE chain(id, parent_id, kind, payload, created_at, depth) AS ( \
                     SELECT id, parent_id, kind, payload, created_at, 0 FROM messages \
                      WHERE id = ?2 AND session_id = ?1 \
                     UNION ALL \
                     SELECT m.id, m.parent_id, m.kind, m.payload, m.created_at, c.depth + 1 \
                       FROM messages m JOIN chain c ON m.id = c.parent_id \
                      WHERE m.session_id = ?1 AND c.depth + 1 < ?3 \
                 ) SELECT id, parent_id, kind, payload, created_at \
                     FROM chain ORDER BY depth DESC",
            )?;
            let mut rows = stmt.query(rusqlite::params![sid.as_str(), anchor.as_str(), limit])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let parent: Option<String> = row.get(1)?;
                let kind: String = row.get(2)?;
                let payload: String = row.get(3)?;
                let created_at: i64 = row.get(4)?;
                if let Ok(p) = decode_payload(&kind, &payload) {
                    out.push(Message {
                        id: MessageId::from_db(id),
                        session_id: sid.clone(),
                        parent_id: parent.map(MessageId::from_db),
                        kind,
                        payload: p,
                        created_at,
                    });
                }
            }
            Ok(out)
        })
        .await
    }

    /// Delete an active-branch message and its whole subtree, then point the
    /// session leaf at the message's parent. Used by edit-and-resend: the
    /// replacement user message is appended to the returned parent next.
    pub async fn rewind_from_message(
        &self,
        session_id: &SessionId,
        message_id: &MessageId,
    ) -> Result<Option<MessageId>, StoreError> {
        let sid = session_id.clone();
        let mid = message_id.clone();
        self.call(move |conn| {
            let tx = conn.transaction()?;
            let parent: Option<String> = match tx.query_row(
                "SELECT parent_id FROM messages WHERE id = ?1 AND session_id = ?2",
                rusqlite::params![mid.as_str(), sid.as_str()],
                |row| row.get(0),
            ) {
                Ok(p) => p,
                Err(rusqlite::Error::QueryReturnedNoRows) => {
                    return Err(StoreError::NotFound(format!("message {mid} in {sid}")));
                }
                Err(e) => return Err(e.into()),
            };
            let sub = "WITH RECURSIVE sub(id, depth) AS ( \
                 SELECT id, 0 FROM messages WHERE id = ?1 AND session_id = ?2 \
                 UNION ALL \
                 SELECT m.id, s.depth + 1 FROM messages m JOIN sub s ON m.parent_id = s.id \
                  WHERE m.session_id = ?2 AND s.depth < 100000 \
               )";
            tx.execute(
                &format!("{sub} DELETE FROM provenance WHERE message_id IN (SELECT id FROM sub)"),
                rusqlite::params![mid.as_str(), sid.as_str()],
            )?;
            tx.execute(
                &format!("{sub} DELETE FROM messages WHERE id IN (SELECT id FROM sub)"),
                rusqlite::params![mid.as_str(), sid.as_str()],
            )?;
            tx.execute(
                "UPDATE sessions SET leaf_message_id = ?2, updated_at = ?3 WHERE id = ?1",
                rusqlite::params![sid.as_str(), parent.as_deref(), now_ms()],
            )?;
            tx.commit()?;
            Ok(parent.map(MessageId::from_db))
        })
        .await
    }

    /// Copy the branch ending at `at` into a new session. Returns the new leaf.
    pub async fn fork_branch(
        &self,
        source: &SessionId,
        at: Option<&MessageId>,
        target: &SessionId,
    ) -> Result<Option<MessageId>, StoreError> {
        let src = source.clone();
        let target = target.clone();
        let at = at.cloned();
        let explicit = at.is_some();
        let leaf = match at {
            Some(id) => id,
            None => self
                .get_session(source)
                .await?
                .leaf_message_id
                .ok_or_else(|| StoreError::NotFound("source leaf".into()))?,
        };
        let path = self.path_to_leaf(&src, &leaf).await?;
        if path.is_empty() {
            if explicit {
                return Err(StoreError::NotFound(format!("message {leaf} in {src}")));
            }
            return Ok(None);
        }
        self.call(move |conn| {
            let tx = conn.transaction()?;
            let now = now_ms();
            let mut prev: Option<String> = None;
            let mut last = None;
            for m in path {
                let new_id = crate::model::ids::new_hex_id();
                let json = serde_json::to_string(&m.payload)?;
                tx.execute(
                    "INSERT INTO messages (id, session_id, parent_id, kind, payload, created_at) \
                     VALUES (?1,?2,?3,?4,?5,?6)",
                    rusqlite::params![new_id, target.as_str(), prev, m.kind, json, now,],
                )?;
                prev = Some(new_id.clone());
                last = Some(new_id);
            }
            if let Some(leaf) = &last {
                tx.execute(
                    "UPDATE sessions SET leaf_message_id = ?2, updated_at = ?3 WHERE id = ?1",
                    rusqlite::params![target.as_str(), leaf, now],
                )?;
            }
            tx.commit()?;
            Ok(last.map(MessageId::from_db))
        })
        .await
    }

    pub async fn count_bad_messages(&self) -> Result<u32, StoreError> {
        self.call(|conn| {
            let n: u32 = conn.query_row(
                "SELECT COUNT(*) FROM messages WHERE json_valid(payload) = 0",
                [],
                |r| r.get(0),
            )?;
            Ok(n)
        })
        .await
    }
}

fn row_to_message(row: &rusqlite::Row<'_>) -> Result<Message, StoreError> {
    let id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let parent_id: Option<String> = row.get(2)?;
    let kind: String = row.get(3)?;
    let payload: String = row.get(4)?;
    let created_at: i64 = row.get(5)?;
    let parsed = decode_payload(&kind, &payload)?;
    Ok(Message {
        id: MessageId::from_db(id),
        session_id: SessionId::from_db(session_id),
        parent_id: parent_id.map(MessageId::from_db),
        kind,
        payload: parsed,
        created_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::message::{ContentBlock, Role};
    use crate::model::session::{Session, SessionKind};

    async fn store_with_session() -> (Store, SessionId) {
        let store = Store::open_in_memory().await.unwrap();
        let now = now_ms();
        let s = Session {
            id: SessionId::new(),
            kind: SessionKind::Root,
            parent_session_id: None,
            project_id: None,
            cwd: "/tmp".into(),
            title: None,
            created_at: now,
            updated_at: now,
            leaf_message_id: None,
            archived: false,
            pinned: false,
            proxy_id: None,
            meta: serde_json::json!({}),
        };
        let id = s.id.clone();
        store.insert_session(s).await.unwrap();
        (store, id)
    }

    fn user(text: &str) -> MessagePayload {
        MessagePayload::Message {
            role: Role::User,
            content: vec![ContentBlock::Text { text: text.into() }],
            usage: None,
        }
    }

    #[tokio::test]
    async fn append_and_project() {
        let (store, sid) = store_with_session().await;
        let a = store.append_message(&sid, None, user("a")).await.unwrap();
        let b = store
            .append_message(&sid, Some(&a.id), user("b"))
            .await
            .unwrap();
        let path = store.path_to_leaf(&sid, &b.id).await.unwrap();
        assert_eq!(path.len(), 2);
        assert_eq!(path[0].id, a.id);
        let page = store.list_messages(&sid, None, 1).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].id, b.id);
    }

    #[tokio::test]
    async fn batch_is_chained() {
        let (store, sid) = store_with_session().await;
        let msgs = store
            .append_messages(&sid, None, vec![user("a"), user("b"), user("c")])
            .await
            .unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[1].parent_id, Some(msgs[0].id.clone()));
        let sess = store.get_session(&sid).await.unwrap();
        assert_eq!(sess.leaf_message_id, Some(msgs[2].id.clone()));
    }

    #[tokio::test]
    async fn list_messages_pages_with_cursor_and_rejects_inactive_branch() {
        let (store, sid) = store_with_session().await;
        let a = store.append_message(&sid, None, user("a")).await.unwrap();
        let b = store
            .append_message(&sid, Some(&a.id), user("b"))
            .await
            .unwrap();
        let c = store
            .append_message(&sid, Some(&b.id), user("c"))
            .await
            .unwrap();
        let page = store.list_messages(&sid, None, 2).await.unwrap();
        assert_eq!(page.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec![b.id.clone(), c.id.clone()]);
        let older = store.list_messages(&sid, Some(&b.id), 2).await.unwrap();
        assert_eq!(older.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec![a.id.clone()]);

        // A second branch moves the leaf away from b/c; old-branch ids are no longer valid cursors.
        let x = store
            .append_message(&sid, Some(&a.id), user("x"))
            .await
            .unwrap();
        assert!(store.list_messages(&sid, Some(&b.id), 2).await.unwrap().is_empty());
        let active = store.list_messages(&sid, None, 5).await.unwrap();
        assert_eq!(active.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec![a.id, x.id]);
    }

    #[tokio::test]
    async fn rewind_removes_subtree_and_moves_leaf() {
        let (store, sid) = store_with_session().await;
        let a = store.append_message(&sid, None, user("a")).await.unwrap();
        let b = store
            .append_message(&sid, Some(&a.id), user("b"))
            .await
            .unwrap();
        let c = store
            .append_message(&sid, Some(&b.id), user("c"))
            .await
            .unwrap();
        let parent = store.rewind_from_message(&sid, &b.id).await.unwrap();
        assert_eq!(parent, Some(a.id.clone()));
        let sess = store.get_session(&sid).await.unwrap();
        assert_eq!(sess.leaf_message_id, Some(a.id.clone()));
        assert!(store.get_message(&b.id).await.is_err());
        assert!(store.get_message(&c.id).await.is_err());
        let path = store.path_to_leaf(&sid, &a.id).await.unwrap();
        assert_eq!(path.len(), 1);
        assert_eq!(path[0].id, a.id);
    }

    #[tokio::test]
    async fn rewind_root_leaves_empty_session() {
        let (store, sid) = store_with_session().await;
        let a = store.append_message(&sid, None, user("a")).await.unwrap();
        let b = store
            .append_message(&sid, Some(&a.id), user("b"))
            .await
            .unwrap();
        let parent = store.rewind_from_message(&sid, &a.id).await.unwrap();
        assert_eq!(parent, None);
        let sess = store.get_session(&sid).await.unwrap();
        assert_eq!(sess.leaf_message_id, None);
        assert!(store.get_message(&a.id).await.is_err());
        assert!(store.get_message(&b.id).await.is_err());
        assert!(store.rewind_from_message(&sid, &a.id).await.is_err());
    }

    #[tokio::test]
    async fn fork_copies_path() {
        let (store, sid) = store_with_session().await;
        let a = store.append_message(&sid, None, user("a")).await.unwrap();
        let b = store
            .append_message(&sid, Some(&a.id), user("b"))
            .await
            .unwrap();
        let now = now_ms();
        let target = SessionId::new();
        store
            .insert_session(Session {
                id: target.clone(),
                kind: SessionKind::Root,
                parent_session_id: None,
                project_id: None,
                cwd: "/tmp".into(),
                title: None,
                created_at: now,
                updated_at: now,
                leaf_message_id: None,
                archived: false,
                pinned: false,
                proxy_id: None,
                meta: serde_json::json!({}),
            })
            .await
            .unwrap();
        let leaf = store.fork_branch(&sid, Some(&a.id), &target).await.unwrap();
        assert!(leaf.is_some());
        let path = store.path_to_leaf(&target, &leaf.unwrap()).await.unwrap();
        assert_eq!(path.len(), 1);
        assert_ne!(path[0].id, b.id);
    }
}
