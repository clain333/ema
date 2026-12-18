//! Tool catalog for a workspace: built-ins plus discovered MCP tools.

use crate::http::error::ApiError;
use crate::http::AppState;
use crate::mcp::tool_name;
use crate::model::ids::ProjectId;
use crate::model::tool::{ExecutionMode, ToolInfo, ToolSource};
use axum::extract::{Query, State};
use axum::routing::get;
use crate::http::extract::Json;
use axum::Router;
use serde::Deserialize;
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/tools", get(list))
}

#[derive(Deserialize)]
struct ToolsQuery {
    project_id: Option<String>,
    /// List-only mode for pickers and cards: shorten long MCP descriptions
    /// while keeping the parameter schema intact.
    #[serde(
        default,
        deserialize_with = "crate::http::routes::deserialize_opt_boolish"
    )]
    brief: Option<bool>,
}

async fn list(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ToolsQuery>,
) -> Result<Json<Vec<ToolInfo>>, ApiError> {
    let pid = q
        .project_id
        .filter(|s| !s.is_empty())
        .map(ProjectId::from_db);
    let cfg = state.config_for(pid.as_ref()).await?;
    let mut tools = state.registry.infos_with(&cfg.tools.enabled, Some(&cfg));
    let brief = q.brief.unwrap_or(false);
    // MCP tools are per workspace too: a project may pick which servers it
    // uses, so the catalog must not leak the whole global server list.
    let mcp = state.store.list_mcp_tools().await?;
    tools.extend(
        mcp.into_iter()
            .filter(|t| cfg.tools.mcp_server_allowed(&t.server_name))
            .map(|t| ToolInfo {
                name: tool_name(&t.server_name, &t.name),
                description: if brief {
                    format!("[MCP: {}]\n", t.server_name)
                } else {
                    format!("[MCP: {}]\n{}", t.server_name, t.description)
                },
                prompt_snippet: format!("来自 {} 的 MCP 工具", t.server_name),
                // Keep the schema even in brief mode: the tools page renders
                // parameter counts and schemas from this list. Brief only
                // trims the long description.
                parameters: t.input_schema,
                execution_mode: ExecutionMode::Sequential,
                effect: t.effect,
                enabled: true,
                source: ToolSource::Mcp,
            }),
    );
    Ok(Json(tools))
}
