//! Config key schema: every writable path is a leaf of the default config
//! tree, plus the open-ended provider map.

use crate::model::config::Config;
use serde_json::{Map, Value};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("unknown config key: {key}")]
    UnknownKey {
        key: String,
        suggestion: Option<String>,
    },
    #[error("invalid value for {key}: {reason}")]
    InvalidValue { key: String, reason: String },
    #[error("config does not validate: {0}")]
    Invalid(String),
    #[error("config json error: {0}")]
    Json(#[from] serde_json::Error),
}

pub const OPEN_MAPS: [&str; 1] = ["model.providers"];

/// Paths that are leaves even though their value is an object.
pub fn is_open_map(path: &str) -> bool {
    OPEN_MAPS.contains(&path)
}

pub fn default_value() -> Result<Value, ConfigError> {
    let mut v = serde_json::to_value(Config::default())?;
    // `model.has_key` is derived from `model.api_key` and is never writable.
    if let Some(model) = v.get_mut("model").and_then(Value::as_object_mut) {
        model.remove("has_key");
    }
    Ok(v)
}

pub fn default_config() -> Result<Config, ConfigError> {
    Ok(serde_json::from_value(default_value()?)?)
}

fn walk_leaves(value: &Value, prefix: &str, out: &mut Vec<String>) {
    match value {
        Value::Object(map) if !is_open_map(prefix) => {
            for (k, v) in map {
                // `has_key` is derived from `api_key`, not a writable setting.
                if k == "has_key" {
                    continue;
                }
                let p = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                walk_leaves(v, &p, out);
            }
        }
        _ => {
            if !prefix.is_empty() {
                out.push(prefix.to_string());
            }
        }
    }
}

pub fn known_paths() -> Result<Vec<String>, ConfigError> {
    let mut out = Vec::new();
    walk_leaves(&default_value()?, "", &mut out);
    out.sort();
    Ok(out)
}

/// True when `key` is a writable config path. Open maps accept arbitrary
/// suffixes, and the maps themselves accept a whole object.
pub fn is_known_key(key: &str) -> Result<bool, ConfigError> {
    let paths = known_paths()?;
    Ok(is_known_key_in(key, &paths))
}

fn is_known_key_in(key: &str, paths: &[String]) -> bool {
    if paths.iter().any(|p| p == key) {
        return true;
    }
    OPEN_MAPS.iter().any(|m| {
        key.strip_prefix(m)
            .is_some_and(|rest| rest.starts_with('.'))
    })
}

pub fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

pub fn suggest(key: &str) -> Result<Option<String>, ConfigError> {
    let paths = known_paths()?;
    let mut best: Option<(usize, String)> = None;
    for p in paths {
        let d = levenshtein(key, &p);
        if d <= 3 && best.as_ref().is_none_or(|(bd, _)| d < *bd) {
            best = Some((d, p));
        }
    }
    Ok(best.map(|(_, p)| p))
}

/// Set `key` inside a JSON tree, creating intermediate objects.
pub fn set_path(root: &mut Value, key: &str, value: Value) -> Result<(), ConfigError> {
    let parts: Vec<&str> = key.split('.').collect();
    if parts.is_empty() || parts.iter().any(|p| p.is_empty()) {
        return Err(ConfigError::UnknownKey {
            key: key.to_string(),
            suggestion: None,
        });
    }
    set_in(root, &parts, value, key)
}

fn set_in(value: &mut Value, parts: &[&str], val: Value, full: &str) -> Result<(), ConfigError> {
    if parts.len() == 1 {
        let obj = value
            .as_object_mut()
            .ok_or_else(|| ConfigError::InvalidValue {
                key: full.to_string(),
                reason: "parent is not an object".into(),
            })?;
        obj.insert(parts[0].to_string(), val);
        return Ok(());
    }
    let obj = value
        .as_object_mut()
        .ok_or_else(|| ConfigError::InvalidValue {
            key: full.to_string(),
            reason: "parent is not an object".into(),
        })?;
    let entry = obj
        .entry(parts[0].to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    set_in(entry, &parts[1..], val, full)
}

/// Set a key by path, but only after validating the key is known.
pub fn set_known_path(root: &mut Value, key: &str, value: Value) -> Result<(), ConfigError> {
    if !is_known_key(key)? {
        return Err(ConfigError::UnknownKey {
            key: key.to_string(),
            suggestion: suggest(key)?,
        });
    }
    set_path(root, key, value)
}

/// Validate a single key/value pair against the schema by building a full config.
pub fn validate_pair(key: &str, value: &Value) -> Result<Config, ConfigError> {
    let base = default_value()?;
    validate_pair_with_base(key, value, &base)
}

/// Serialize a live config into the JSON shape accepted by `validate_pair_with_base`.
pub fn config_to_value(config: &Config) -> Result<Value, ConfigError> {
    let mut value = serde_json::to_value(config)?;
    strip_derived(&mut value);
    Ok(value)
}

fn strip_derived(value: &mut Value) {
    let Some(model) = value.get_mut("model").and_then(Value::as_object_mut) else {
        return;
    };
    model.remove("has_key");
    if let Some(providers) = model.get_mut("providers").and_then(Value::as_object_mut) {
        for provider in providers.values_mut() {
            if let Some(obj) = provider.as_object_mut() {
                obj.remove("has_key");
            }
        }
    }
}

/// Validate one key against an existing config root. The HTTP patch endpoint
/// uses this so replacing `model.providers` is checked against the active
/// model/provider instead of the built-in defaults.
pub fn validate_pair_with_base(
    key: &str,
    value: &Value,
    base: &Value,
) -> Result<Config, ConfigError> {
    let mut root = base.clone();
    set_known_path(&mut root, key, value.clone())?;
    if key == "model.providers" || key.starts_with("model.providers.") {
        reconcile_model_selection(&mut root);
    }
    let config: Config = serde_json::from_value(root).map_err(|e| ConfigError::InvalidValue {
        key: key.to_string(),
        reason: e.to_string(),
    })?;
    config
        .validate()
        .map_err(|reason| ConfigError::InvalidValue {
            key: key.to_string(),
            reason,
        })?;
    Ok(config)
}

/// A provider-map edit can leave the default/active provider or model absent.
/// Pick a valid first entry for validation instead of rejecting the map solely
/// because the built-in default model is not in it. The patch endpoint
/// persists the reconciled selection alongside the map.
fn reconcile_model_selection(root: &mut Value) {
    let Some(model) = root.get_mut("model").and_then(Value::as_object_mut) else {
        return;
    };
    let providers = model
        .get("providers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if providers.is_empty() {
        return;
    }
    let current_provider = model
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let provider_id = if providers.contains_key(&current_provider) {
        current_provider.clone()
    } else {
        providers.keys().next().cloned().unwrap_or_default()
    };
    if provider_id != current_provider {
        model.insert("provider".into(), Value::String(provider_id.clone()));
    }
    let models = providers
        .get(&provider_id)
        .and_then(|p| p.get("models"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let current_model = model
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let valid = models
        .iter()
        .any(|candidate| candidate.as_str() == Some(current_model.as_str()));
    if !valid {
        if let Some(first) = models.first().and_then(Value::as_str) {
            model.insert("model".into(), Value::String(first.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_paths_cover_defaults() {
        let paths = known_paths().unwrap();
        assert!(paths.contains(&"web.port".to_string()));
        assert!(paths.contains(&"model.base_url".to_string()));
        assert!(paths.contains(&"tools.enabled".to_string()));
        assert!(paths.contains(&"tools.mcp_servers".to_string()));
        assert!(paths.contains(&"subagents.allowed_models".to_string()));
        assert!(paths.contains(&"model.providers".to_string()));
        assert!(is_known_key("model.providers.openai.models").unwrap());
        assert!(!is_known_key("tools.proxy_overrides.bash").unwrap());
        assert!(!is_known_key("web.portt").unwrap());
        for removed in [
            "roles.profiles",
            "roles.active",
            "roles.max_concurrent",
            "roles.max_depth",
            "roles.max_tokens_per_run",
            "roles.max_wall_clock_ms",
            "telemetry.enabled",
            "telemetry.log_level",
            "context.summary_compact_at",
            "policy.readonly_commands",
            "subagents.skills",
        ] {
            assert!(!is_known_key(removed).unwrap());
            assert!(validate_pair(removed, &serde_json::json!(1)).is_err());
        }
    }

    #[test]
    fn suggestions_are_close() {
        assert_eq!(suggest("web.portt").unwrap().as_deref(), Some("web.port"));
        assert_eq!(suggest("nonsense.key.here").unwrap(), None);
    }

    #[test]
    fn validates_types() {
        assert!(validate_pair("web.port", &serde_json::json!(7790)).is_ok());
        assert!(validate_pair("web.port", &serde_json::json!("nope")).is_err());
        assert!(validate_pair("web.portt", &serde_json::json!(1)).is_err());
        assert!(validate_pair("subagents.allowed_models", &serde_json::json!([])).is_ok());
        assert!(validate_pair("subagents.allowed_models", &serde_json::json!("nope")).is_err());
        assert!(validate_pair("policy.approval_prompt", &serde_json::json!("  ")).is_err());
    }

    #[test]
    fn provider_map_patch_reconciles_default_selection() {
        let providers = serde_json::json!({
            "custom": {
                "name": "Custom",
                "base_url": "https://example.test/v1",
                "models": ["m1", "m2"]
            }
        });
        let cfg = validate_pair("model.providers", &providers).unwrap();
        assert_eq!(cfg.model.provider, "custom");
        assert_eq!(cfg.model.model, "m1");
    }

    #[test]
    fn set_path_nested() {
        let mut v = serde_json::json!({});
        set_path(&mut v, "a.b.c", serde_json::json!(1)).unwrap();
        assert_eq!(v["a"]["b"]["c"], 1);
    }

    #[test]
    fn levenshtein_basics() {
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("abc", "abc"), 0);
    }
}
