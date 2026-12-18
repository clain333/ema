//! Resolve effective config: defaults -> global -> project, recording sources.

use crate::config::schema::{default_value, is_open_map, set_known_path, ConfigError};
use crate::model::config::{Config, ConfigEntrySource, ConfigSource, ConfigView};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigRow {
    pub scope: String,
    pub project_id: String,
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone)]
pub struct Resolved {
    pub config: Config,
    pub sources: Vec<ConfigEntrySource>,
}

pub fn resolve(rows: &[ConfigRow]) -> Result<Resolved, ConfigError> {
    let mut root = default_value()?;
    // (key, source) in application order.
    let mut applied: Vec<(String, ConfigSource)> = Vec::new();
    let mut project_rows: Vec<&ConfigRow> = Vec::new();

    let apply_row = |root: &mut Value,
                         applied: &mut Vec<(String, ConfigSource)>,
                         row: &ConfigRow|
     -> Result<(), ConfigError> {
        let parsed: Value =
            serde_json::from_str(&row.value).map_err(|e| ConfigError::InvalidValue {
                key: row.key.clone(),
                reason: format!("not valid JSON: {e}"),
            })?;
        set_known_path(root, &row.key, parsed)?;
        let source = if row.scope == "project" {
            ConfigSource::Project
        } else {
            ConfigSource::Global
        };
        applied.retain(|(k, _)| k != &row.key);
        applied.push((row.key.clone(), source));
        Ok(())
    };

    for row in rows {
        // Policy mode is configured per project. A legacy global row must not
        // leak into every workspace.
        if row.key == "policy.mode" && row.scope != "project" {
            continue;
        }
        // Removed config keys stay ignored so existing databases do not fail
        // config resolution.
        if matches!(
            row.key.as_str(),
            "context.compact_target_at"
                | "context.summary_compact_at"
                | "roles.profiles"
                | "roles.active"
                | "roles.enabled"
                | "roles.max_per_session"
                | "roles.max_concurrent"
                | "roles.max_depth"
                | "roles.max_tokens_per_run"
                | "roles.max_wall_clock_ms"
                | "telemetry.enabled"
                | "telemetry.log_level"
                | "policy.readonly_commands"
                | "subagents.skills"
        ) {
            continue;
        }
        if row.scope == "project" {
            project_rows.push(row);
            continue;
        }
        apply_row(&mut root, &mut applied, row)?;
    }

    // Global values must always be valid. A project override, however, can be
    // invalidated later by a global change (for example removing a model from
    // model.providers). Degrade just that override instead of locking the
    // whole workspace out of GET/PATCH config.
    let base: Config = serde_json::from_value(root.clone())?;
    base.validate().map_err(ConfigError::Invalid)?;
    for row in project_rows {
        let mut candidate = root.clone();
        let mut candidate_applied = applied.clone();
        let applied_ok = apply_row(&mut candidate, &mut candidate_applied, row)
            .and_then(|()| {
                let config: Config = serde_json::from_value(candidate.clone())?;
                config.validate().map_err(ConfigError::Invalid)
            })
            .is_ok();
        if applied_ok {
            root = candidate;
            applied = candidate_applied;
        } else {
            tracing::warn!(
                project = %row.project_id,
                key = %row.key,
                "ignoring invalid project config override"
            );
        }
    }

    let config: Config = serde_json::from_value(root.clone())?;
    config.validate().map_err(ConfigError::Invalid)?;
    let mut sources = Vec::new();
    let mut leaves = Vec::new();
    collect_leaves(&root, "", &mut leaves);
    for key in leaves {
        let source = applied
            .iter()
            .rev()
            .find(|(k, _)| k == &key)
            .map(|(_, s)| *s)
            .unwrap_or(ConfigSource::Default);
        sources.push(ConfigEntrySource { key, source });
    }
    sources.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(Resolved { config, sources })
}

fn collect_leaves(value: &Value, prefix: &str, out: &mut Vec<String>) {
    match value {
        Value::Object(map) if !is_open_map(prefix) => {
            for (k, v) in map {
                if k == "has_key" {
                    continue;
                }
                let p = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                collect_leaves(v, &p, out);
            }
        }
        _ => {
            if !prefix.is_empty() {
                out.push(prefix.to_string());
            }
        }
    }
}

pub fn view(resolved: &Resolved) -> ConfigView {
    let mut config = resolved.config.clone();
    config.model.has_key = !config.model.api_key.is_empty();
    config.model.api_key.clear();
    for provider in config.model.providers.values_mut() {
        provider.has_key = !provider.api_key.is_empty();
        provider.api_key.clear();
    }
    config.web.password_hash = config.web.password_hash.as_ref().map(|_| "set".to_string());
    ConfigView {
        config,
        sources: resolved.sources.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::config::PolicyMode;

    #[test]
    fn defaults_without_rows() {
        let r = resolve(&[]).unwrap();
        assert_eq!(r.config.web.port, 3000);
        assert!(r.sources.iter().all(|s| s.source == ConfigSource::Default));
    }

    #[test]
    fn global_then_project_wins() {
        let rows = vec![
            ConfigRow {
                scope: "global".into(),
                project_id: String::new(),
                key: "web.port".into(),
                value: "7790".into(),
            },
            ConfigRow {
                scope: "project".into(),
                project_id: "p".into(),
                key: "policy.mode".into(),
                value: "\"deny\"".into(),
            },
        ];
        let r = resolve(&rows).unwrap();
        assert_eq!(r.config.web.port, 7790);
        assert_eq!(r.config.policy.mode, PolicyMode::Deny);
        let port = r.sources.iter().find(|s| s.key == "web.port").unwrap();
        assert_eq!(port.source, ConfigSource::Global);
    }

    #[test]
    fn global_policy_mode_is_ignored() {
        let rows = vec![ConfigRow {
            scope: "global".into(),
            project_id: String::new(),
            key: "policy.mode".into(),
            value: "\"deny\"".into(),
        }];
        let r = resolve(&rows).unwrap();
        assert_eq!(r.config.policy.mode, PolicyMode::AiApproval);
        let source = r.sources.iter().find(|s| s.key == "policy.mode").unwrap();
        assert_eq!(source.source, ConfigSource::Default);
    }

    #[test]
    fn invalid_json_is_rejected() {
        let rows = vec![ConfigRow {
            scope: "global".into(),
            project_id: String::new(),
            key: "web.port".into(),
            value: "not-json".into(),
        }];
        assert!(resolve(&rows).is_err());
    }

    #[test]
    fn legacy_role_rows_are_ignored() {
        let rows: Vec<ConfigRow> = [
            "roles.profiles",
            "roles.active",
            "roles.enabled",
            "roles.max_per_session",
            "roles.max_concurrent",
            "roles.max_depth",
            "roles.max_tokens_per_run",
            "roles.max_wall_clock_ms",
        ]
        .into_iter()
        .map(|key| ConfigRow {
            scope: "global".into(),
            project_id: String::new(),
            key: key.into(),
            value: "{}".into(),
        })
        .collect();
        let r = resolve(&rows).unwrap();
        assert!(r.config.subagents.allowed_models.is_empty());
        assert_eq!(r.config.subagents.max_per_session, 3);
    }

    #[test]
    fn legacy_telemetry_rows_are_ignored() {
        let rows: Vec<ConfigRow> = ["telemetry.enabled", "telemetry.log_level"]
            .into_iter()
            .map(|key| ConfigRow {
                scope: "global".into(),
                project_id: String::new(),
                key: key.into(),
                value: "true".into(),
            })
            .collect();
        assert!(resolve(&rows).is_ok());
    }

    #[test]
    fn legacy_policy_readonly_commands_is_ignored() {
        let rows = vec![ConfigRow {
            scope: "global".into(),
            project_id: String::new(),
            key: "policy.readonly_commands".into(),
            value: "[\"ls\"]".into(),
        }];
        assert!(resolve(&rows).is_ok());
    }

    #[test]
    fn legacy_subagent_skills_row_is_ignored() {
        let rows = vec![ConfigRow {
            scope: "global".into(),
            project_id: String::new(),
            key: "subagents.skills".into(),
            value: "[\"review\"]".into(),
        }];
        assert!(resolve(&rows).is_ok());
    }

    #[test]
    fn legacy_summary_compact_ratio_is_ignored() {
        let rows = vec![ConfigRow {
            scope: "global".into(),
            project_id: String::new(),
            key: "context.summary_compact_at".into(),
            value: "0.2".into(),
        }];
        assert!(resolve(&rows).is_ok());
    }

    #[test]
    fn deny_paths_is_no_longer_a_config_key() {
        // The path denylist is gone; a leftover row must be rejected instead of
        // silently ignored.
        let rows = vec![ConfigRow {
            scope: "global".into(),
            project_id: String::new(),
            key: "policy.deny_paths".into(),
            value: "[]".into(),
        }];
        assert!(resolve(&rows).is_err());
    }

    #[test]
    fn view_masks_secrets() {
        let rows = vec![ConfigRow {
            scope: "global".into(),
            project_id: String::new(),
            key: "model.api_key".into(),
            value: "\"sk-test\"".into(),
        }];
        let r = resolve(&rows).unwrap();
        let v = view(&r);
        assert!(v.config.model.has_key);
        assert!(v.config.model.api_key.is_empty());
    }
}
