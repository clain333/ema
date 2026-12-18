//! Projects: one row per repository root.

use crate::model::ids::{project_id_for_root, ProjectId};
use crate::model::project::Project;
use crate::store::{now_ms, Store, StoreError};
use std::collections::HashMap;
use std::path::Path;

const LIST_PROJECTS: &str = "SELECT id, root, created_at \
     FROM projects ORDER BY created_at DESC";
const GET_PROJECT: &str = "SELECT id, root, created_at FROM projects WHERE id = ?1";

fn row_to_project(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: ProjectId::from_db(row.get(0)?),
        root: row.get(1)?,
        created_at: row.get(2)?,
        session_count: 0,
    })
}

impl Store {
    /// Register (or re-open) the project rooted at `root`. The id is derived
    /// from the canonical root path so it is stable across restarts.
    pub async fn ensure_project(&self, root: &Path) -> Result<Project, StoreError> {
        let canonical = crate::platform::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let root_str = canonical.to_string_lossy().to_string();
        let id = project_id_for_root(&root_str);
        let id2 = id.clone();
        self.call_config(move |conn| {
            conn.execute(
                "INSERT INTO projects (id, root, created_at) VALUES (?1,?2,?3) \
                 ON CONFLICT(id) DO NOTHING",
                rusqlite::params![id2.as_str(), root_str, now_ms()],
            )?;
            Ok(())
        })
        .await?;
        self.get_project(&id).await
    }

    pub async fn list_projects(&self) -> Result<Vec<Project>, StoreError> {
        let mut projects = self
            .call_config(|conn| {
                let mut stmt = conn.prepare(LIST_PROJECTS)?;
                let rows = stmt.query_map([], row_to_project)?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                Ok(out)
            })
            .await?;
        let counts: HashMap<String, u32> = self
            .call(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT project_id, COUNT(*) FROM sessions \
                     WHERE project_id IS NOT NULL AND archived = 0 GROUP BY project_id",
                )?;
                let rows = stmt.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u32))
                })?;
                let mut map = HashMap::new();
                for row in rows {
                    let (id, count) = row?;
                    map.insert(id, count);
                }
                Ok(map)
            })
            .await?;
        for project in &mut projects {
            project.session_count = counts.get(project.id.as_str()).copied().unwrap_or(0);
        }
        Ok(projects)
    }

    pub async fn get_project(&self, id: &ProjectId) -> Result<Project, StoreError> {
        let id2 = id.clone();
        let mut project = self
            .call_config(move |conn| {
                let mut stmt = conn.prepare(GET_PROJECT)?;
                let mut rows = stmt.query(rusqlite::params![id2.as_str()])?;
                match rows.next()? {
                    Some(row) => Ok(row_to_project(row)?),
                    None => Err(StoreError::NotFound(format!("project {id2}"))),
                }
            })
            .await?;
        let id3 = id.clone();
        project.session_count = self
            .call(move |conn| {
                let count: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM sessions \
                     WHERE project_id = ?1 AND archived = 0",
                    rusqlite::params![id3.as_str()],
                    |r| r.get(0),
                )?;
                Ok(count as u32)
            })
            .await?;
        Ok(project)
    }

    pub async fn delete_project(&self, id: &ProjectId) -> Result<(), StoreError> {
        let id_config = id.clone();
        self.call_config(move |conn| {
            let id = id_config;
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM projects WHERE id = ?1",
                rusqlite::params![id.as_str()],
            )?;
            // Project-scoped config and prompt overrides live in the config
            // database; drop them with the project so re-registering the same
            // root cannot resurrect stale settings.
            tx.execute(
                "DELETE FROM config WHERE scope = 'project' AND project_id = ?1",
                rusqlite::params![id.as_str()],
            )?;
            tx.execute(
                "DELETE FROM prompt_segments WHERE scope = 'project' AND project_id = ?1",
                rusqlite::params![id.as_str()],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await?;
        // There is no cross-database FK any more; clear dangling references.
        let id = id.clone();
        self.call(move |conn| {
            conn.execute(
                "UPDATE sessions SET project_id = NULL WHERE project_id = ?1",
                rusqlite::params![id.as_str()],
            )?;
            Ok(())
        })
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn project_ids_are_stable() {
        let store = Store::open_in_memory().await.unwrap();
        let root = std::env::temp_dir();
        let a = store.ensure_project(&root).await.unwrap();
        let b = store.ensure_project(&root).await.unwrap();
        assert_eq!(a.id, b.id);
        assert_eq!(store.list_projects().await.unwrap().len(), 1);
        let canonical = crate::platform::canonicalize(&root).unwrap_or(root);
        assert_eq!(
            a.id.as_str(),
            project_id_for_root(&canonical.to_string_lossy()).as_str()
        );
    }
}
