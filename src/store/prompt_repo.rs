//! Prompt segment storage and the built-in defaults.

use crate::model::ids::SegmentId;
use crate::model::prompt::{
    is_locked_title, tag_is_valid, PromptSegment, DEFAULT_BUILTIN_TOOLS, DEFAULT_DEFINITION,
};
use crate::store::{bool_int, int_bool, now_ms, Store, StoreError};
use std::collections::HashSet;

/// The built-in prefix is only what must stay byte-stable: the merged
/// definition, the built-in tool guide, the tool list and the working
/// directory. `AGENTS.md` content itself is not here — it is injected as a
/// `system` message after each user turn (`core::inject`), so editing the
/// definition does not invalidate the cached prefix.
pub const DEFAULT_SEGMENTS: &[(i64, &str, &str, &str)] = &[
    (10, "definition", "definition", DEFAULT_DEFINITION),
    (20, "tools", "tools", "{{tools_list}}"),
    (30, "builtin_tools", "builtin_tools", DEFAULT_BUILTIN_TOOLS),
    (50, "cwd", "cwd", "{{cwd}}"),
];

const LIST_SCOPED: &str = "SELECT id, scope, project_id, position, title, tag, content, \
     enabled, builtin, updated_at FROM prompt_segments \
     WHERE scope = ?1 AND project_id = ?2 ORDER BY position, id";
const GET_BY_ID: &str = "SELECT id, scope, project_id, position, title, tag, content, \
     enabled, builtin, updated_at FROM prompt_segments WHERE id = ?1";

fn row_to_segment(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptSegment> {
    let title: String = row.get(4)?;
    let builtin = int_bool(row.get(8)?);
    Ok(PromptSegment {
        id: SegmentId::from_db(row.get(0)?),
        scope: row.get(1)?,
        project_id: row.get(2)?,
        position: row.get(3)?,
        locked: builtin && is_locked_title(&title),
        title,
        tag: row.get(5)?,
        content: row.get(6)?,
        enabled: int_bool(row.get(7)?),
        builtin,
        updated_at: row.get(9)?,
    })
}

fn validate(tag: &str, title: &str, first: bool) -> Result<(), StoreError> {
    if !tag_is_valid(tag) {
        return Err(StoreError::Invalid(
            "tag must match ^[a-z][a-z0-9_-]*$".into(),
        ));
    }
    if tag.is_empty() && !first {
        return Err(StoreError::Invalid(
            "an empty tag is only allowed for the first (preamble) segment".into(),
        ));
    }
    if title.trim().is_empty() {
        return Err(StoreError::Invalid("title is required".into()));
    }
    Ok(())
}

impl Store {
    pub async fn list_segments(
        &self,
        scope: &str,
        project_id: Option<&str>,
    ) -> Result<Vec<PromptSegment>, StoreError> {
        let scope = scope.to_string();
        let pid = project_id.unwrap_or("").to_string();
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(LIST_SCOPED)?;
            let rows = stmt.query_map(rusqlite::params![scope, pid], row_to_segment)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    /// Global + project segments, ordered for assembly (project first on ties).
    ///
    /// A project segment overrides the global segment with the same title. This
    /// keeps a project page focused on project-specific overrides while every
    /// title the project does not override still comes from global defaults.
    pub async fn assembly_segments(
        &self,
        project_id: Option<&str>,
    ) -> Result<Vec<PromptSegment>, StoreError> {
        let pid = project_id.unwrap_or("").to_string();
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT ps.id, ps.scope, ps.project_id, ps.position, ps.title, ps.tag, ps.content, \
                 ps.enabled, ps.builtin, ps.updated_at FROM prompt_segments ps \
                 WHERE (ps.scope = 'global' AND ps.project_id = '' AND NOT EXISTS ( \
                     SELECT 1 FROM prompt_segments p \
                     WHERE p.scope = 'project' AND p.project_id = ?1 AND p.title = ps.title)) \
                    OR (ps.scope = 'project' AND ps.project_id = ?1) \
                 ORDER BY ps.position, CASE ps.scope WHEN 'project' THEN 0 ELSE 1 END, ps.id",
            )?;
            let rows = stmt.query_map(rusqlite::params![pid], row_to_segment)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    /// Copy every global segment into the project.
    ///
    /// With `replace = false` only titles the project does not override yet are
    /// copied, so the operation is idempotent and safe to repeat. With
    /// `replace = true` the project's own rows are dropped first: the project
    /// ends up holding an exact copy of the global segments (the workspace
    /// "恢复默认" button).
    pub async fn inherit_global_segments(
        &self,
        project_id: &str,
        replace: bool,
    ) -> Result<Vec<PromptSegment>, StoreError> {
        let pid = project_id.to_string();
        self.call_config(move |conn| {
            let tx = conn.transaction()?;
            if replace {
                tx.execute(
                    "DELETE FROM prompt_segments WHERE scope = 'project' AND project_id = ?1",
                    rusqlite::params![pid.as_str()],
                )?;
            }
            let globals: Vec<(i64, String, String, String, bool, bool)> = {
                let mut stmt = tx.prepare(
                    "SELECT position, title, tag, content, enabled, builtin \
                     FROM prompt_segments WHERE scope = 'global' AND project_id = '' \
                     ORDER BY position, id",
                )?;
                let rows = stmt.query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        int_bool(r.get(4)?),
                        int_bool(r.get(5)?),
                    ))
                })?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                out
            };
            let existing: HashSet<String> = {
                let mut stmt = tx.prepare(
                    "SELECT title FROM prompt_segments WHERE scope = 'project' AND project_id = ?1",
                )?;
                let rows = stmt.query_map(rusqlite::params![pid.as_str()], |r| r.get(0))?;
                let mut out = HashSet::new();
                for r in rows {
                    out.insert(r?);
                }
                out
            };
            let now = now_ms();
            for (position, title, tag, content, enabled, builtin) in globals {
                if existing.contains(&title) {
                    continue;
                }
                tx.execute(
                    "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
                     content, enabled, builtin, updated_at) \
                     VALUES (?1,'project',?2,?3,?4,?5,?6,?7,?8,?9)",
                    rusqlite::params![
                        crate::model::ids::new_hex_id(),
                        pid.as_str(),
                        position,
                        title,
                        tag,
                        content,
                        bool_int(enabled),
                        bool_int(builtin),
                        now
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
        self.list_segments("project", Some(project_id)).await
    }

    /// Remove all project overrides so the project falls back to global
    /// segments again.
    pub async fn clear_project_segments(&self, project_id: &str) -> Result<(), StoreError> {
        let pid = project_id.to_string();
        self.call_config(move |conn| {
            conn.execute(
                "DELETE FROM prompt_segments WHERE scope = 'project' AND project_id = ?1",
                rusqlite::params![pid],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn get_segment(&self, id: &SegmentId) -> Result<PromptSegment, StoreError> {
        let id = id.clone();
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(GET_BY_ID)?;
            let mut rows = stmt.query(rusqlite::params![id.as_str()])?;
            match rows.next()? {
                Some(row) => Ok(row_to_segment(row)?),
                None => Err(StoreError::NotFound(format!("segment {id}"))),
            }
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_segment(
        &self,
        scope: &str,
        project_id: Option<&str>,
        title: &str,
        tag: &str,
        content: &str,
        position: Option<i64>,
        builtin: bool,
    ) -> Result<PromptSegment, StoreError> {
        if is_locked_title(title) {
            // A custom segment titled `tools` or `cwd` would shadow the
            // injected one (project overrides global by title), which is the
            // same as editing it. Only the seeded rows may use these titles.
            return Err(StoreError::Invalid(format!(
                "`{title}` is injected automatically and cannot be used as a custom title"
            )));
        }
        let existing = self.list_segments(scope, project_id).await?;
        let pos = position.unwrap_or_else(|| {
            existing
                .iter()
                .map(|s| s.position)
                .max()
                .map(|p| p + 10)
                .unwrap_or(10)
        });
        let first = pos
            <= existing
                .iter()
                .map(|s| s.position)
                .min()
                .unwrap_or(i64::MAX);
        validate(tag, title, first)?;
        let id = SegmentId::new();
        let pid = project_id.unwrap_or("").to_string();
        let scope = scope.to_string();
        let title = title.to_string();
        let tag = tag.to_string();
        let content = content.to_string();
        let id2 = id.clone();
        let now = now_ms();
        self.call_config(move |conn| {
            conn.execute(
                "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, content, \
                 enabled, builtin, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,1,?8,?9)",
                rusqlite::params![
                    id2.as_str(),
                    scope,
                    pid,
                    pos,
                    title,
                    tag,
                    content,
                    bool_int(builtin),
                    now
                ],
            )?;
            Ok(())
        })
        .await?;
        self.get_segment(&id).await
    }

    pub async fn patch_segment(
        &self,
        id: &SegmentId,
        title: Option<String>,
        tag: Option<String>,
        content: Option<String>,
        enabled: Option<bool>,
        position: Option<i64>,
    ) -> Result<PromptSegment, StoreError> {
        let current = self.get_segment(id).await?;
        if current.locked {
            // The runtime injects these two segments on every request; letting
            // a client blank, disable or retag them would silently remove the
            // tool list or the working directory from the prompt.
            let touches_content = title.is_some() || tag.is_some() || content.is_some();
            let disables = enabled == Some(false);
            if touches_content || disables {
                return Err(StoreError::Invalid(format!(
                    "the built-in segment `{}` is injected automatically and cannot be edited",
                    current.title
                )));
            }
        }
        if title.as_deref().is_some_and(is_locked_title) && !current.locked {
            return Err(StoreError::Invalid(
                "`tools` and `cwd` are injected automatically and cannot be used as custom titles"
                    .into(),
            ));
        }
        let next_title = title.clone().unwrap_or_else(|| current.title.clone());
        let next_tag = tag.clone().unwrap_or_else(|| current.tag.clone());
        let siblings = self
            .list_segments(&current.scope, Some(&current.project_id))
            .await?;
        let first = siblings
            .iter()
            .filter(|s| s.id != current.id)
            .map(|s| s.position)
            .min()
            .is_none_or(|min| current.position <= min);
        validate(&next_tag, &next_title, first)?;
        let id2 = id.clone();
        self.call_config(move |conn| {
            if let Some(t) = title {
                conn.execute(
                    "UPDATE prompt_segments SET title = ?2, updated_at = ?3 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), t, now_ms()],
                )?;
            }
            if let Some(t) = tag {
                conn.execute(
                    "UPDATE prompt_segments SET tag = ?2, updated_at = ?3 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), t, now_ms()],
                )?;
            }
            if let Some(c) = content {
                conn.execute(
                    "UPDATE prompt_segments SET content = ?2, updated_at = ?3 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), c, now_ms()],
                )?;
            }
            if let Some(e) = enabled {
                conn.execute(
                    "UPDATE prompt_segments SET enabled = ?2, updated_at = ?3 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), bool_int(e), now_ms()],
                )?;
            }
            if let Some(p) = position {
                conn.execute(
                    "UPDATE prompt_segments SET position = ?2, updated_at = ?3 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), p, now_ms()],
                )?;
            }
            Ok(())
        })
        .await?;
        self.get_segment(id).await
    }

    pub async fn delete_segment(&self, id: &SegmentId) -> Result<(), StoreError> {
        let current = self.get_segment(id).await?;
        if current.locked {
            return Err(StoreError::Invalid(format!(
                "the built-in segment `{}` is injected automatically and cannot be deleted",
                current.title
            )));
        }
        let id = id.clone();
        self.call_config(move |conn| {
            conn.execute(
                "DELETE FROM prompt_segments WHERE id = ?1",
                rusqlite::params![id.as_str()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn reorder_segments(
        &self,
        scope: &str,
        project_id: Option<&str>,
        ids: Vec<SegmentId>,
    ) -> Result<(), StoreError> {
        let scope = scope.to_string();
        let pid = project_id.unwrap_or("").to_string();
        self.call_config(move |conn| {
            let tx = conn.transaction()?;
            // The editor no longer lists the locked segments, so it only sends
            // the visible ids. Their slots (20 and 50 by default) stay reserved
            // and the rest is numbered around them.
            let reserved: Vec<i64> = {
                let mut stmt = tx.prepare(
                    "SELECT position, title FROM prompt_segments \
                     WHERE scope = ?1 AND project_id = ?2 AND builtin = 1",
                )?;
                let rows = stmt
                    .query_map(rusqlite::params![scope.as_str(), pid.as_str()], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                    })?;
                let mut out = Vec::new();
                for row in rows {
                    let (position, title) = row?;
                    if is_locked_title(&title) {
                        out.push(position);
                    }
                }
                out
            };
            let mut slot = 0i64;
            for id in ids.iter() {
                slot += 10;
                while reserved.contains(&slot) {
                    slot += 10;
                }
                tx.execute(
                    "UPDATE prompt_segments SET position = ?3, updated_at = ?4 \
                     WHERE id = ?1 AND scope = ?2 AND project_id = ?5",
                    rusqlite::params![id.as_str(), scope, slot, now_ms(), pid],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn reset_default_segments(
        &self,
        scope: &str,
        project_id: Option<&str>,
    ) -> Result<Vec<PromptSegment>, StoreError> {
        let scope = scope.to_string();
        let pid = project_id.unwrap_or("").to_string();
        let global = scope == "global";
        let scope_after = scope.clone();
        let pid_after = pid.clone();
        self.call_config(move |conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM prompt_segments WHERE scope = ?1 AND project_id = ?2",
                rusqlite::params![scope, pid],
            )?;
            let now = now_ms();
            for (pos, title, tag, content) in DEFAULT_SEGMENTS {
                // Global defaults keep deterministic ids so a reset is idempotent.
                let id = if global {
                    format!("{pos:0>32}")
                } else {
                    crate::model::ids::new_hex_id()
                };
                tx.execute(
                    "INSERT INTO prompt_segments (id, scope, project_id, position, title, tag, \
                     content, enabled, builtin, updated_at) \
                     VALUES (?1,?2,?3,?4,?5,?6,?7,1,1,?8)",
                    rusqlite::params![id, scope, pid, pos, title, tag, content, now],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
        self.list_segments(scope_after.as_str(), Some(pid_after.as_str()))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn seeds_are_present() {
        let store = Store::open_in_memory().await.unwrap();
        let segs = store.list_segments("global", None).await.unwrap();
        assert_eq!(segs.len(), DEFAULT_SEGMENTS.len());
        assert_eq!(
            segs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(),
            vec!["definition", "tools", "builtin_tools", "cwd"]
        );
        for (seg, (pos, title, tag, content)) in segs.iter().zip(DEFAULT_SEGMENTS) {
            assert_eq!(seg.position, *pos);
            assert_eq!(seg.title, *title);
            assert_eq!(seg.tag, *tag);
            assert_eq!(seg.content, *content);
        }
        assert_eq!(segs[0].tag, "definition");
    }

    #[tokio::test]
    async fn builtin_segments_are_chinese() {
        let store = Store::open_in_memory().await.unwrap();
        let segs = store.list_segments("global", None).await.unwrap();
        for (title, expected) in [
            ("definition", DEFAULT_DEFINITION),
            ("builtin_tools", DEFAULT_BUILTIN_TOOLS),
        ] {
            let seg = segs.iter().find(|s| s.title == title).unwrap();
            assert_eq!(seg.content, expected);
            assert_eq!(seg.tag, title);
        }
        let tools = segs.iter().find(|s| s.title == "tools").unwrap();
        assert_eq!(tools.content, "{{tools_list}}");
        assert!(segs.iter().all(|s| s.title != "project_context"));
        assert!(segs.iter().all(|s| s.title != "memory"));
        let cwd = segs.iter().find(|s| s.title == "cwd").unwrap();
        assert_eq!(cwd.content, "{{cwd}}");
    }

    #[tokio::test]
    async fn crud_and_validation() {
        let store = Store::open_in_memory().await.unwrap();
        let seg = store
            .insert_segment("global", None, "extra", "extra", "hello", None, false)
            .await
            .unwrap();
        assert_eq!(seg.position, 60);
        assert!(store
            .insert_segment("global", None, "bad", "Bad Tag", "x", None, false)
            .await
            .is_err());
        let patched = store
            .patch_segment(&seg.id, None, None, Some("bye".into()), Some(false), None)
            .await
            .unwrap();
        assert!(!patched.enabled);
        assert_eq!(patched.content, "bye");
        store.delete_segment(&seg.id).await.unwrap();
        assert!(store.get_segment(&seg.id).await.is_err());
    }

    #[tokio::test]
    async fn locked_segments_cannot_be_edited_disabled_or_deleted() {
        let store = Store::open_in_memory().await.unwrap();
        let segs = store.list_segments("global", None).await.unwrap();
        let tools = segs.iter().find(|s| s.title == "tools").unwrap();
        let role = segs.iter().find(|s| s.title == "definition").unwrap();
        // The runtime injects the tool list and the cwd on every request; the
        // default guidance stays editable because it is ordinary prompt text.
        assert!(tools.locked);
        assert!(segs.iter().find(|s| s.title == "cwd").unwrap().locked);
        assert!(!role.locked);

        for content in [Some("rewritten".to_string()), None] {
            let enabled = if content.is_some() { None } else { Some(false) };
            let err = store
                .patch_segment(&tools.id, None, None, content, enabled, None)
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("injected automatically"),
                "unexpected error: {err}"
            );
        }
        assert!(store
            .patch_segment(&tools.id, Some("tools2".into()), None, None, None, None)
            .await
            .is_err());
        let err = store.delete_segment(&tools.id).await.unwrap_err();
        assert!(err.to_string().contains("cannot be deleted"));

        // Ordering is still adjustable, and a normal segment is untouched.
        let moved = store
            .patch_segment(&tools.id, None, None, None, None, Some(35))
            .await
            .unwrap();
        assert_eq!(moved.position, 35);
        store
            .patch_segment(&role.id, None, None, Some("new subagent".into()), None, None)
            .await
            .unwrap();
        assert_eq!(
            store.get_segment(&role.id).await.unwrap().content,
            "new subagent"
        );
    }

    #[tokio::test]
    async fn reorder_keeps_locked_slots_reserved() {
        let store = Store::open_in_memory().await.unwrap();
        let a = store
            .insert_segment("global", None, "a", "a", "a", None, false)
            .await
            .unwrap();
        let b = store
            .insert_segment("global", None, "b", "b", "b", None, false)
            .await
            .unwrap();
        let segs = store.list_segments("global", None).await.unwrap();
        let role = segs.iter().find(|s| s.title == "definition").unwrap();
        // The editor sends only the visible ids; 20 and 50 stay with the
        // injected segments.
        store
            .reorder_segments(
                "global",
                None,
                vec![role.id.clone(), a.id.clone(), b.id.clone()],
            )
            .await
            .unwrap();
        let segs = store.list_segments("global", None).await.unwrap();
        let pos = |title: &str| segs.iter().find(|s| s.title == title).unwrap().position;
        assert_eq!(pos("definition"), 10);
        assert_eq!(pos("a"), 30);
        assert_eq!(pos("b"), 40);
        assert_eq!(pos("tools"), 20);
        assert_eq!(pos("cwd"), 50);
    }

    #[tokio::test]
    async fn custom_segments_cannot_shadow_locked_titles() {
        let store = Store::open_in_memory().await.unwrap();
        for title in ["tools", "cwd"] {
            let err = store
                .insert_segment("global", None, title, title, "x", None, false)
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("cannot be used as a custom title"),
                "unexpected error: {err}"
            );
        }
        let extra = store
            .insert_segment("global", None, "extra", "extra", "hello", None, false)
            .await
            .unwrap();
        let err = store
            .patch_segment(&extra.id, Some("tools".into()), None, None, None, None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("cannot be used as custom titles"));
    }

    #[tokio::test]
    async fn reset_is_idempotent() {
        let store = Store::open_in_memory().await.unwrap();
        store
            .insert_segment("global", None, "x", "x", "x", None, false)
            .await
            .unwrap();
        let a = store.reset_default_segments("global", None).await.unwrap();
        let b = store.reset_default_segments("global", None).await.unwrap();
        assert_eq!(a.len(), DEFAULT_SEGMENTS.len());
        assert_eq!(a[0].id, b[0].id);
    }

    #[tokio::test]
    async fn project_segments_override_global_by_title() {
        let store = Store::open_in_memory().await.unwrap();
        let global = store.list_segments("global", None).await.unwrap();
        store
            .insert_segment("project", Some("p1"), "definition", "definition", "custom", None, false)
            .await
            .unwrap();
        let assembly = store.assembly_segments(Some("p1")).await.unwrap();
        assert_eq!(assembly.len(), global.len());
        let roles: Vec<_> = assembly.iter().filter(|s| s.title == "definition").collect();
        assert_eq!(roles.len(), 1);
        assert_eq!(roles[0].scope, "project");
        assert_eq!(roles[0].content, "custom");
    }

    #[tokio::test]
    async fn inherit_global_copies_only_missing_titles() {
        let store = Store::open_in_memory().await.unwrap();
        let global_count = store.list_segments("global", None).await.unwrap().len();
        store
            .insert_segment("project", Some("p1"), "definition", "definition", "custom", None, false)
            .await
            .unwrap();
        let first = store.inherit_global_segments("p1", false).await.unwrap();
        assert_eq!(first.len(), global_count);
        let roles: Vec<_> = first.iter().filter(|s| s.title == "definition").collect();
        assert_eq!(roles.len(), 1);
        assert_eq!(roles[0].content, "custom");
        let second = store.inherit_global_segments("p1", false).await.unwrap();
        assert_eq!(second.len(), global_count);
    }

    #[tokio::test]
    async fn inherit_with_replace_drops_project_rows_and_copies_global() {
        let store = Store::open_in_memory().await.unwrap();
        let global = store.list_segments("global", None).await.unwrap();
        let global_role = global
            .iter()
            .find(|s| s.title == "definition")
            .map(|s| s.content.clone())
            .unwrap_or_default();
        store
            .insert_segment("project", Some("p1"), "definition", "definition", "custom", None, false)
            .await
            .unwrap();
        store
            .insert_segment("project", Some("p1"), "extra", "extra", "mine", None, false)
            .await
            .unwrap();
        let rows = store.inherit_global_segments("p1", true).await.unwrap();
        assert_eq!(rows.len(), global.len());
        assert!(rows.iter().all(|s| s.scope == "project"));
        let titles: Vec<_> = rows.iter().map(|s| s.title.as_str()).collect();
        assert!(!titles.contains(&"extra"));
        let roles: Vec<_> = rows.iter().filter(|s| s.title == "definition").collect();
        assert_eq!(roles.len(), 1);
        assert_eq!(roles[0].content, global_role);
        assert!(roles[0].builtin);
    }

    #[tokio::test]
    async fn inherit_with_replace_syncs_global_even_when_project_is_empty() {
        let store = Store::open_in_memory().await.unwrap();
        let global = store.list_segments("global", None).await.unwrap();
        let rows = store.inherit_global_segments("p1", true).await.unwrap();
        assert_eq!(rows.len(), global.len());
        assert!(rows.iter().all(|s| s.scope == "project"));
        assert_eq!(
            rows.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(),
            global.iter().map(|s| s.title.as_str()).collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn clearing_project_segments_reverts_to_global() {
        let store = Store::open_in_memory().await.unwrap();
        let global_count = store.list_segments("global", None).await.unwrap().len();
        store.inherit_global_segments("p1", false).await.unwrap();
        assert!(!store
            .list_segments("project", Some("p1"))
            .await
            .unwrap()
            .is_empty());
        store.clear_project_segments("p1").await.unwrap();
        assert!(store
            .list_segments("project", Some("p1"))
            .await
            .unwrap()
            .is_empty());
        let assembly = store.assembly_segments(Some("p1")).await.unwrap();
        assert_eq!(assembly.len(), global_count);
        assert!(assembly.iter().all(|s| s.scope == "global"));
    }
}
