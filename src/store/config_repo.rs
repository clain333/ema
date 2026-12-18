//! `config` table access.

use crate::config::resolve::{resolve, Resolved};
use crate::config::schema::{set_known_path, ConfigError};
use crate::config::ConfigRow;
use crate::model::ids::ProjectId;
use crate::store::{now_ms, Store, StoreError};

impl Store {
    pub async fn config_rows(
        &self,
        project_id: Option<&ProjectId>,
    ) -> Result<Vec<ConfigRow>, StoreError> {
        let pid = project_id
            .map(|p| p.as_str().to_string())
            .unwrap_or_default();
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT scope, project_id, key, value FROM config \
                 WHERE (scope = 'global' AND project_id = '') \
                    OR (scope = 'project' AND project_id = ?1) \
                 ORDER BY CASE scope WHEN 'global' THEN 0 ELSE 1 END, key",
            )?;
            let rows = stmt.query_map(rusqlite::params![pid], |r| {
                Ok(ConfigRow {
                    scope: r.get(0)?,
                    project_id: r.get(1)?,
                    key: r.get(2)?,
                    value: r.get(3)?,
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

    pub async fn resolve_config(
        &self,
        project_id: Option<&ProjectId>,
    ) -> Result<Resolved, StoreError> {
        let rows = self.config_rows(project_id).await?;
        resolve(&rows).map_err(|e| StoreError::Invalid(e.to_string()))
    }

    pub async fn set_config(
        &self,
        scope: &str,
        project_id: Option<&ProjectId>,
        key: &str,
        value_json: &str,
    ) -> Result<(), StoreError> {
        let value: serde_json::Value =
            serde_json::from_str(value_json).map_err(|e| StoreError::Invalid(e.to_string()))?;
        self.set_config_many(scope, project_id, vec![(key.to_string(), value)])
            .await
    }

    /// Apply several config keys in one validated transaction. This is used
    /// when a change spans keys that only validate together, such as the
    /// provider map and the active provider/model.
    pub async fn set_config_many(
        &self,
        scope: &str,
        project_id: Option<&ProjectId>,
        entries: Vec<(String, serde_json::Value)>,
    ) -> Result<(), StoreError> {
        if scope != "global" && scope != "project" {
            return Err(StoreError::Invalid(
                "scope must be global or project".into(),
            ));
        }
        if entries.is_empty() {
            return Ok(());
        }
        let pid = if scope == "project" {
            project_id
                .map(|p| p.as_str().to_string())
                .ok_or_else(|| StoreError::Invalid("project_id is required".into()))?
        } else {
            String::new()
        };
        // Validate against the *effective* config, not just defaults: a key
        // can be individually valid but invalid combined with a value from
        // another scope (e.g. project model override against the global provider).
        let current = self
            .resolve_config(if scope == "project" { project_id } else { None })
            .await?;
        let mut root =
            serde_json::to_value(current.config).map_err(|e| StoreError::Invalid(e.to_string()))?;
        // `has_key` is derived from `api_key`; it is not an input field.
        strip_derived(&mut root);
        let mut stored = Vec::with_capacity(entries.len());
        for (key, mut value) in entries {
            strip_derived_value(&key, &mut value);
            set_known_path(&mut root, &key, value.clone())
                .map_err(|e| StoreError::Invalid(config_error_message(&e)))?;
            stored.push((key, value.to_string()));
        }
        strip_derived(&mut root);
        let candidate: crate::model::config::Config =
            serde_json::from_value(root).map_err(|e| StoreError::Invalid(e.to_string()))?;
        candidate.validate().map_err(StoreError::Invalid)?;
        let scope = scope.to_string();
        self.call_config(move |conn| {
            let tx = conn.transaction()?;
            let now = now_ms();
            for (key, value) in stored {
                tx.execute(
                    "INSERT INTO config (scope, project_id, key, value, updated_at) \
                     VALUES (?1,?2,?3,?4,?5) \
                     ON CONFLICT(scope, project_id, key) DO UPDATE SET value = ?4, updated_at = ?5",
                    rusqlite::params![scope, pid, key, value, now],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn delete_config(&self, scope: &str, key: &str) -> Result<(), StoreError> {
        let scope = scope.to_string();
        let key = key.to_string();
        self.call_config(move |conn| {
            conn.execute(
                "DELETE FROM config WHERE scope = ?1 AND key = ?2",
                rusqlite::params![scope, key],
            )?;
            Ok(())
        })
        .await
    }

    /// Drop one row so the key falls back to the next scope in the chain.
    pub async fn delete_config_scoped(
        &self,
        scope: &str,
        project_id: Option<&ProjectId>,
        key: &str,
    ) -> Result<(), StoreError> {
        let scope = scope.to_string();
        let key = key.to_string();
        let pid = if scope == "project" {
            project_id
                .map(|p| p.as_str().to_string())
                .ok_or_else(|| StoreError::Invalid("project_id is required".into()))?
        } else {
            String::new()
        };
        self.call_config(move |conn| {
            let tx = conn.transaction()?;
            // Validate the post-delete effective config before committing so a
            // failed DELETE never leaves the database in an unresolvable state.
            let load_rows = |tx: &rusqlite::Transaction<'_>, pid: &str| -> Result<Vec<ConfigRow>, StoreError> {
                let mut stmt = tx.prepare(
                    "SELECT scope, project_id, key, value FROM config \
                     WHERE (scope = 'global' AND project_id = '') \
                        OR (scope = 'project' AND project_id = ?1) \
                     ORDER BY CASE scope WHEN 'global' THEN 0 ELSE 1 END, key",
                )?;
                let mapped = stmt.query_map(rusqlite::params![pid], |r| {
                    Ok(ConfigRow {
                        scope: r.get(0)?,
                        project_id: r.get(1)?,
                        key: r.get(2)?,
                        value: r.get(3)?,
                    })
                })?;
                let mut rows = Vec::new();
                for row in mapped {
                    rows.push(row?);
                }
                Ok(rows)
            };
            let mut rows = load_rows(&tx, &pid)?;
            rows.retain(|r| !(r.scope == scope && r.project_id == pid && r.key == key));
            resolve(&rows).map_err(|e| StoreError::Invalid(e.to_string()))?;
            if scope == "global" {
                let mut stmt = tx.prepare(
                    "SELECT DISTINCT project_id FROM config WHERE scope = 'project'",
                )?;
                let projects: Vec<String> = stmt
                    .query_map([], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                for project in projects {
                    let project_rows = load_rows(&tx, &project)?;
                    resolve(&project_rows)
                        .map_err(|e| StoreError::Invalid(e.to_string()))?;
                }
            }
            tx.execute(
                "DELETE FROM config WHERE scope = ?1 AND project_id = ?2 AND key = ?3",
                rusqlite::params![scope, pid, key],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    /// Validate a whole config value and return it as JSON text.
    pub fn validate_config_value(
        key: &str,
        value: &serde_json::Value,
    ) -> Result<String, ConfigError> {
        let mut root = crate::config::schema::default_value()?;
        set_known_path(&mut root, key, value.clone())?;
        let _: crate::model::config::Config = serde_json::from_value(root)?;
        Ok(value.to_string())
    }
}

fn strip_derived_value(key: &str, value: &mut serde_json::Value) {
    if key == "model.providers" {
        if let Some(providers) = value.as_object_mut() {
            for provider in providers.values_mut() {
                if let Some(provider) = provider.as_object_mut() {
                    provider.remove("has_key");
                }
            }
        }
    } else if key == "model" {
        if let Some(model) = value.as_object_mut() {
            model.remove("has_key");
            strip_derived_value("model.providers", value);
        }
    }
}

fn strip_derived(root: &mut serde_json::Value) {
    if let Some(model) = root
        .get_mut("model")
        .and_then(serde_json::Value::as_object_mut)
    {
        model.remove("has_key");
        if let Some(providers) = model
            .get_mut("providers")
            .and_then(serde_json::Value::as_object_mut)
        {
            for provider in providers.values_mut() {
                if let Some(provider) = provider.as_object_mut() {
                    provider.remove("has_key");
                }
            }
        }
    }
}

pub fn config_error_message(e: &ConfigError) -> String {
    match e {
        ConfigError::UnknownKey {
            key,
            suggestion: Some(s),
        } => format!("unknown config key: {key} (did you mean {s}?)"),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn config_roundtrip() {
        let store = Store::open_in_memory().await.unwrap();
        let resolved = store.resolve_config(None).await.unwrap();
        assert_eq!(resolved.config.web.port, 3000);
        store
            .set_config("global", None, "web.port", "7790")
            .await
            .unwrap();
        let resolved = store.resolve_config(None).await.unwrap();
        assert_eq!(resolved.config.web.port, 7790);
        assert!(store
            .set_config("global", None, "web.port", "\"nope\"")
            .await
            .is_err());
        assert!(store
            .set_config("global", None, "web.nope", "1")
            .await
            .is_err());
    }

    #[tokio::test]
    async fn provider_map_accepts_serialized_has_key() {
        let store = Store::open_in_memory().await.unwrap();
        let provider = crate::model::config::ModelProvider {
            name: "OpenAI".into(),
            base_url: "https://api.openai.com/v1".into(),
            api_key: "secret".into(),
            has_key: true,
            models: vec!["gpt-4.1-mini".into()],
            model_params: std::collections::BTreeMap::new(),
        };
        let mut providers = std::collections::BTreeMap::new();
        providers.insert("openai".to_string(), provider);
        store
            .set_config_many(
                "global",
                None,
                vec![
                    (
                        "model.providers".into(),
                        serde_json::to_value(providers).unwrap(),
                    ),
                    ("model.provider".into(), serde_json::json!("openai")),
                    ("model.model".into(), serde_json::json!("gpt-4.1-mini")),
                ],
            )
            .await
            .unwrap();
        let resolved = store.resolve_config(None).await.unwrap();
        let provider = &resolved.config.model.providers["openai"];
        assert_eq!(provider.api_key, "secret");
        assert_eq!(resolved.config.model.effective_model(), "gpt-4.1-mini");
    }
}
