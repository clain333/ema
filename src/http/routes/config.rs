//! Effective config read/write with provenance and edit-distance hints.

use crate::config::{schema, view};
use crate::http::error::ApiError;
use crate::http::AppState;
use crate::model::ids::ProjectId;
use axum::extract::{Query, State};
use axum::routing::get;
use crate::http::extract::Json;
use axum::Router;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/config",
            get(get_config).patch(patch_config).delete(delete_config),
        )
        .route(
            "/compact/prompts",
            get(compact_prompts)
                .patch(set_compact_prompt)
                .delete(reset_compact_prompt),
        )
}

/// Prompt sent to the model when compacting conversation context. A custom
/// value lives in `context.compact_prompt`; otherwise the built-in is returned.
async fn compact_prompts(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let cfg = state.cfg.read().await.clone();
    let custom = cfg.context.compact_prompt.clone();
    Ok(Json(serde_json::json!({
        "summary": custom.as_deref().unwrap_or(crate::core::compact::SUMMARY_PROMPT),
        "default": crate::core::compact::SUMMARY_PROMPT,
        "custom": custom.is_some(),
        "editable": true,
    })))
}

#[derive(Deserialize)]
pub struct CompactPromptBody {
    pub summary: String,
}

async fn set_compact_prompt(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CompactPromptBody>,
) -> Result<Json<Value>, ApiError> {
    let prompt = body.summary.trim().to_string();
    if prompt.is_empty() {
        return Err(ApiError::bad(
            "EMA_CONFIG_INVALID",
            "context.compact_prompt must not be empty",
        ));
    }
    if prompt.len() > 65_536 {
        return Err(ApiError::bad(
            "EMA_CONFIG_INVALID",
            "context.compact_prompt must be at most 65536 bytes",
        ));
    }
    state
        .store
        .set_config_many(
            "global",
            None,
            vec![(
                "context.compact_prompt".to_string(),
                serde_json::json!(prompt),
            )],
        )
        .await?;
    let resolved = state.store.resolve_config(None).await?;
    *state.cfg.write().await = resolved.config;
    compact_prompts(State(state)).await
}

async fn reset_compact_prompt(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    state
        .store
        .delete_config_scoped("global", None, "context.compact_prompt")
        .await?;
    let resolved = state.store.resolve_config(None).await?;
    *state.cfg.write().await = resolved.config;
    compact_prompts(State(state)).await
}

#[derive(Deserialize)]
pub struct ProjectQuery {
    pub project_id: Option<String>,
}

async fn get_config(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ProjectQuery>,
) -> Result<Json<Value>, ApiError> {
    let pid = q.project_id.map(ProjectId::from_db);
    let resolved = state.store.resolve_config(pid.as_ref()).await?;
    let v = view(&resolved);
    Ok(Json(serde_json::to_value(v)?))
}

/// Written per workspace only; the settings page shows them read-only or hides
/// them entirely.
const PROJECT_ONLY_KEYS: [&str; 4] = [
    "policy.mode",
    "tools.enabled",
    "tools.mcp_servers",
    "skills.enabled",
];

async fn ensure_project_exists(
    state: &AppState,
    project_id: Option<&ProjectId>,
) -> Result<(), ApiError> {
    if let Some(id) = project_id {
        state.store.get_project(id).await?;
    }
    Ok(())
}

/// Cross-row references that serde validation cannot check without the store.
async fn validate_config_refs(state: &AppState, cfg: &crate::model::config::Config) -> Result<(), ApiError> {
    let mut proxy_ids: Vec<&str> = Vec::new();
    if let Some(id) = cfg.net.proxy_id.as_deref() {
        proxy_ids.push(id);
    }
    for id in proxy_ids {
        let id = id.trim();
        if id.is_empty() || id == crate::model::proxy::PROXY_NONE {
            continue;
        }
        if state
            .store
            .get_proxy(&crate::model::ids::ProxyId::from_db(id.to_string()))
            .await
            .is_err()
        {
            return Err(ApiError::bad(
                "EMA_BAD_PROXY",
                format!("unknown proxy: {id}"),
            ));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct PatchBody {
    pub scope: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub key: String,
    pub value: Value,
}

async fn patch_config(
    State(state): State<Arc<AppState>>,
    Json(body): Json<PatchBody>,
) -> Result<Json<Value>, ApiError> {
    if body.scope != "global" && body.scope != "project" {
        return Err(ApiError::bad(
            "EMA_CONFIG_SCOPE",
            "scope must be global or project",
        ));
    }
    let known = schema::is_known_key(&body.key)
        .map_err(|e| ApiError::bad("EMA_CONFIG_INVALID", e.to_string()))?;
    if !known {
        return Err(ApiError::UnknownKey {
            key: body.key.clone(),
            candidates: suggestions(&body.key),
        });
    }
    let pid = body
        .project_id
        .as_deref()
        .map(|s| ProjectId::from_db(s.to_string()));
    if body.scope == "project" && pid.is_none() {
        return Err(ApiError::bad(
            "EMA_CONFIG_PROJECT",
            "project scope needs project_id",
        ));
    }
    ensure_project_exists(&state, pid.as_ref()).await?;
    // Keys that only make sense per workspace: the global value is a fixed
    // default, so writing them globally would be invisible in the UI.
    if PROJECT_ONLY_KEYS.contains(&body.key.as_str()) && body.scope != "project" {
        return Err(ApiError::bad(
            "EMA_CONFIG_SCOPE",
            format!(
                "{} is project-scoped; pass scope=project and project_id",
                body.key
            ),
        ));
    }
    if body.key == "policy.mode" {
        // Writes must use the canonical spelling; the legacy names are only
        // accepted when reading rows written by older builds.
        if !matches!(
            body.value.as_str(),
            Some("deny" | "ai_approval" | "unrestricted")
        ) {
            return Err(ApiError::bad(
                "EMA_CONFIG_INVALID",
                "policy.mode must be deny, ai_approval, or unrestricted",
            ));
        }
    }
    let current = state.store.resolve_config(pid.as_ref()).await?;
    let base = schema::config_to_value(&current.config)
        .map_err(|e| ApiError::bad("EMA_CONFIG_INVALID", e.to_string()))?;
    let validated = schema::validate_pair_with_base(&body.key, &body.value, &base)
        .map_err(|e| ApiError::bad("EMA_CONFIG_INVALID", e.to_string()))?;
    validate_config_refs(&state, &validated).await?;
    let mut entries = vec![(body.key.clone(), body.value.clone())];
    // Replacing the provider map can leave the active provider/model absent
    // (notably when the built-in default model is not in the new map). Persist
    // the reconciled selection in the same transaction so the stored config
    // always validates.
    if body.key == "model.providers" || body.key.starts_with("model.providers.") {
        if validated.model.provider != current.config.model.provider {
            entries.push((
                "model.provider".into(),
                serde_json::json!(validated.model.provider),
            ));
        }
        if validated.model.model != current.config.model.model {
            entries.push((
                "model.model".into(),
                serde_json::json!(validated.model.model),
            ));
        }
    }
    state
        .store
        .set_config_many(&body.scope, pid.as_ref(), entries)
        .await?;
    let resolved = state.store.resolve_config(None).await?;
    *state.cfg.write().await = resolved.config;
    let resolved = state.store.resolve_config(pid.as_ref()).await?;
    Ok(Json(serde_json::to_value(view(&resolved))?))
}

#[derive(Deserialize)]
pub struct DeleteQuery {
    pub scope: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub key: String,
}

/// Drop one stored row so the key falls back to the next scope. This is how a
/// workspace returns to "inherit the global value".
async fn delete_config(
    State(state): State<Arc<AppState>>,
    Query(q): Query<DeleteQuery>,
) -> Result<Json<Value>, ApiError> {
    if q.scope != "global" && q.scope != "project" {
        return Err(ApiError::bad(
            "EMA_CONFIG_SCOPE",
            "scope must be global or project",
        ));
    }
    if !schema::is_known_key(&q.key)
        .map_err(|e| ApiError::bad("EMA_CONFIG_INVALID", e.to_string()))?
    {
        return Err(ApiError::UnknownKey {
            key: q.key.clone(),
            candidates: suggestions(&q.key),
        });
    }
    let pid = q
        .project_id
        .as_deref()
        .map(|s| ProjectId::from_db(s.to_string()));
    if q.scope == "project" && pid.is_none() {
        return Err(ApiError::bad(
            "EMA_CONFIG_PROJECT",
            "project scope needs project_id",
        ));
    }
    ensure_project_exists(&state, pid.as_ref()).await?;
    if PROJECT_ONLY_KEYS.contains(&q.key.as_str()) && q.scope != "project" {
        return Err(ApiError::bad(
            "EMA_CONFIG_SCOPE",
            format!(
                "{} is project-scoped; pass scope=project and project_id",
                q.key
            ),
        ));
    }
    state
        .store
        .delete_config_scoped(&q.scope, pid.as_ref(), &q.key)
        .await?;
    let resolved = state.store.resolve_config(None).await?;
    *state.cfg.write().await = resolved.config;
    let resolved = state.store.resolve_config(pid.as_ref()).await?;
    Ok(Json(serde_json::to_value(view(&resolved))?))
}

fn suggestions(key: &str) -> Vec<String> {
    let Ok(paths) = schema::known_paths() else {
        return Vec::new();
    };
    let mut scored: Vec<(usize, String)> = paths
        .into_iter()
        .map(|p| (schema::levenshtein(key, &p), p))
        .filter(|(d, _)| *d <= 3)
        .collect();
    scored.sort();
    scored.into_iter().take(3).map(|(_, p)| p).collect()
}
