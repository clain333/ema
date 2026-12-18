//! MCP server configuration and tool catalog.

use crate::http::error::ApiError;
use crate::http::AppState;
use crate::model::ids::ServerId;
use crate::model::mcp::{McpServer, McpServerInput, McpTool, PatchMcpServerInput};
use crate::model::tool::Effect;
use axum::extract::{Path, Query, State};
use axum::routing::{get, patch, post};
use crate::http::extract::Json;
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/mcp/servers", get(list).post(create))
        .route("/mcp/servers/{id}", patch(update).delete(remove))
        .route("/mcp/servers/{id}/refresh", post(refresh))
        .route("/mcp/tools", get(tools))
        .route("/mcp/tools/{server_id}/{name}", patch(set_effect))
}

#[derive(Deserialize)]
struct PageQuery {
    limit: Option<u32>,
    offset: Option<u32>,
    /// Omit schemas/descriptions when a picker only needs names and effects.
    #[serde(
        default,
        deserialize_with = "crate::http::routes::deserialize_opt_boolish"
    )]
    brief: Option<bool>,
}

fn page<T>(rows: Vec<T>, q: &PageQuery) -> Vec<T> {
    let skip = q.offset.unwrap_or(0) as usize;
    let take = q.limit.unwrap_or(100).clamp(1, 1000) as usize;
    rows.into_iter().skip(skip).take(take).collect()
}

/// MCP servers are global: the list is the same for every workspace, so no
/// `project_id` is involved. Projects pick tools out of this shared catalog.
async fn list(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PageQuery>,
) -> Result<Json<Vec<McpServer>>, ApiError> {
    let rows = state.store.list_mcp_servers().await?;
    Ok(Json(page(rows, &q)))
}

async fn check_proxy(
    state: &Arc<AppState>,
    proxy_id: Option<&crate::model::ids::ProxyId>,
) -> Result<(), ApiError> {
    if let Some(id) = proxy_id {
        state
            .store
            .get_proxy(id)
            .await
            .map_err(|_| ApiError::bad("EMA_BAD_PROXY", format!("unknown proxy: {}", id.as_str())))?;
    }
    Ok(())
}

async fn create(
    State(state): State<Arc<AppState>>,
    Json(body): Json<McpServerInput>,
) -> Result<Json<McpServer>, ApiError> {
    check_proxy(&state, body.proxy_id.as_ref()).await?;
    let server = state.store.create_mcp_server(body).await?;
    // Connections are lazy: the first run or explicit refresh starts the
    // server, so creating a disabled/unused server never spawns a process.
    Ok(Json(server))
}

async fn update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<PatchMcpServerInput>,
) -> Result<Json<McpServer>, ApiError> {
    let sid = ServerId::from_db(id);
    if let Some(Some(pid)) = body.proxy_id.as_ref() {
        check_proxy(&state, Some(pid)).await?;
    }
    let server = state.store.patch_mcp_server(&sid, body).await?;
    state.mcp.invalidate(&sid).await;
    Ok(Json(server))
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let sid = ServerId::from_db(id);
    state.mcp.invalidate(&sid).await;
    state.store.delete_mcp_server(&sid).await?;
    Ok(Json(json!({"ok": true})))
}

async fn refresh(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Vec<McpTool>>, ApiError> {
    let sid = ServerId::from_db(id);
    state.mcp.invalidate(&sid).await;
    let tools =
        state.mcp.refresh(&sid).await.map_err(|e| {
            ApiError::new(e.code(), e.to_string(), axum::http::StatusCode::BAD_GATEWAY)
        })?;
    Ok(Json(tools))
}

async fn tools(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PageQuery>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let rows = state.store.list_mcp_tools().await?;
    let brief = q.brief.unwrap_or(false);
    let mut out = Vec::new();
    for tool in page(rows, &q) {
        if brief {
            out.push(json!({
                "server_id": tool.server_id,
                "server_name": tool.server_name,
                "name": tool.name,
                "effect": tool.effect,
            }));
        } else {
            out.push(serde_json::to_value(tool)?);
        }
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
struct EffectBody {
    effect: Effect,
}

async fn set_effect(
    State(state): State<Arc<AppState>>,
    Path((server_id, name)): Path<(String, String)>,
    Json(body): Json<EffectBody>,
) -> Result<Json<Value>, ApiError> {
    state
        .store
        .set_mcp_tool_effect(&ServerId::from_db(server_id), &name, body.effect)
        .await?;
    Ok(Json(json!({"ok": true})))
}
