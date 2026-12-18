//! toolbox: the gateway to MCP servers and their tools.
//!
//! The prompt only advertises MCP servers (name + summary). A model that wants
//! one of their tools asks here first: `servers` lists workspace-enabled
//! servers, `tools` lists a server's catalog, and `describe` returns a tool's
//! full usage and schema. `add` registers a new MCP server, while `enable` and
//! `disable` toggle a server for the current workspace (`tools.mcp_servers`).

use super::args::ToolboxArgs;
use super::{lock, schema, Tool, ToolContext};
use crate::mcp::tool_name;
use crate::model::mcp::{McpServerInput, McpTransport};
use crate::model::tool::{Effect, ExecutionMode, ToolInfo, ToolResult, ToolSource};
use futures::future::BoxFuture;
use serde_json::{json, Value};
use std::time::Instant;

#[cfg(test)]
const OPS: [&str; 6] = ["servers", "tools", "describe", "add", "enable", "disable"];

/// Longest one-line tool summary printed by `tools`.
const SUMMARY_CHARS: usize = 160;

pub struct ToolboxTool;

fn elapsed(start: Instant) -> u64 {
    start.elapsed().as_millis() as u64
}

fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut out: String = flat.chars().take(max).collect();
    out.push('…');
    out
}

impl Tool for ToolboxTool {
    fn name(&self) -> &'static str {
        "toolbox"
    }

    fn description(&self) -> &'static str {
        "工具中心：管理 MCP 服务并按需加载工具。op=servers 列出本工作区可用的服务，op=tools 列出某个服务的工具清单，op=describe 返回某个工具的完整用法与参数 schema（describe 后下一轮可调用该工具）；op=add 新增 MCP 服务（name、transport=stdio|http、command/args/env 或 url/headers、description、enabled）；op=enable / op=disable 在当前工作区启用或停用某个 MCP 服务（server 为服务名）。"
    }

    fn prompt_snippet(&self) -> &'static str {
        "工具中心：管理 MCP 服务与工具。servers 看服务，tools 看工具清单，describe 取完整用法；add 新增服务，enable / disable 在当前工作区启停服务。"
    }

    fn parameters(&self) -> Value {
        schema::<ToolboxArgs>()
    }

    fn execution_mode(&self) -> ExecutionMode {
        ExecutionMode::Parallel
    }

    /// Inspecting catalogs is read-only; add/enable/disable change stored
    /// configuration.
    fn effect(&self, args: &Value) -> Effect {
        match serde_json::from_value::<ToolboxArgs>(args.clone()) {
            Ok(a) if a.is_read_only() => Effect::Read,
            _ => Effect::Write,
        }
    }

    fn run<'a>(&'a self, args: Value, ctx: &'a ToolContext) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let start = Instant::now();
            if ctx.cancelled() {
                return ToolResult::err("canceled", 0);
            }
            let args: ToolboxArgs = match serde_json::from_value(args) {
                Ok(a) => a,
                Err(e) => return ToolResult::err(format!("invalid tool arguments: {e}"), 0),
            };
            match args {
                ToolboxArgs::Servers {} => {
                    let Some(mcp) = ctx.mcp.clone() else {
                        return ToolResult::err(
                            "MCP 不可用：本次运行没有加载 MCP 管理器",
                            elapsed(start),
                        );
                    };
                    let briefs = mcp.briefs(ctx.mcp_servers.as_deref()).await;
                    if briefs.is_empty() {
                        return ToolResult::ok(
                            "没有可用的 MCP 服务（本工作区未加载任何服务，或服务都被停用了）",
                            elapsed(start),
                        );
                    }
                    let mut out =
                        String::from("可用 MCP 服务（用 tools 看某个服务的工具清单）：\n");
                    for b in &briefs {
                        let intro = if b.description.trim().is_empty() {
                            "未填写介绍".to_string()
                        } else {
                            one_line(&b.description, 240)
                        };
                        out.push_str(&format!(
                            "- {}：{}（{} 个工具）\n",
                            b.name, intro, b.tool_count
                        ));
                    }
                    ToolResult::ok(out.trim_end().to_string(), elapsed(start))
                }
                ToolboxArgs::Tools { server } => {
                    let Some(mcp) = ctx.mcp.clone() else {
                        return ToolResult::err(
                            "MCP 不可用：本次运行没有加载 MCP 管理器",
                            elapsed(start),
                        );
                    };
                    match mcp.tools_for(&server, ctx.mcp_servers.as_deref()).await {
                        Err(e) => ToolResult::err(e.to_string(), elapsed(start)),
                        Ok(rows) if rows.is_empty() => ToolResult::ok(
                            format!("服务 {server} 没有公布任何工具"),
                            elapsed(start),
                        ),
                        Ok(rows) => {
                            let mut out = format!(
                                "服务 {server} 的工具（{} 个，用 describe 取完整用法）：\n",
                                rows.len()
                            );
                            for t in &rows {
                                let summary = if t.description.trim().is_empty() {
                                    "（无说明）".to_string()
                                } else {
                                    one_line(&t.description, SUMMARY_CHARS)
                                };
                                out.push_str(&format!("- {}：{}\n", t.name, summary));
                            }
                            ToolResult::ok(out.trim_end().to_string(), elapsed(start))
                        }
                    }
                }
                ToolboxArgs::Describe { tool } => {
                    let Some(mcp) = ctx.mcp.clone() else {
                        return ToolResult::err(
                            "MCP 不可用：本次运行没有加载 MCP 管理器",
                            elapsed(start),
                        );
                    };
                    // `tool` may be the full `mcp__server__tool` name or a
                    // bare tool name; prefer an exact full-name match.
                    let rows_all = mcp
                        .briefs(ctx.mcp_servers.as_deref())
                        .await;
                    let mut matched = None;
                    for b in rows_all {
                        let rows = match mcp.tools_for(&b.name, ctx.mcp_servers.as_deref()).await {
                            Ok(r) => r,
                            Err(_) => continue,
                        };
                        if let Some(row) = rows.iter().find(|t| {
                            t.name == tool || tool_name(&t.server_name, &t.name) == tool
                        }) {
                            matched = Some(row.clone());
                            break;
                        }
                    }
                    let Some(row) = matched else {
                        return ToolResult::err(
                            format!("找不到 MCP 工具：{tool}（先用 servers / tools 查看）"),
                            elapsed(start),
                        );
                    };
                    let full = tool_name(&row.server_name, &row.name);
                    let info = ToolInfo {
                        name: full.clone(),
                        description: format!("[MCP: {}]\n{}", row.server_name, row.description),
                        prompt_snippet: format!("来自 {} 的 MCP 工具", row.server_name),
                        parameters: row.input_schema.clone(),
                        execution_mode: ExecutionMode::Sequential,
                        effect: row.effect,
                        enabled: true,
                        source: ToolSource::Mcp,
                    };
                    let already = lock(&ctx.activated).iter().any(|t| t.name == full);
                    if !already {
                        lock(&ctx.activated).push(info);
                    }
                    let head = if already {
                        format!("已返回 {full} 的用法，可以直接调用。")
                    } else {
                        format!("已返回 {full} 的用法，下一轮可以直接调用。")
                    };
                    let schema = serde_json::to_string_pretty(&row.input_schema)
                        .unwrap_or_else(|_| "{}".into());
                    let body = format!(
                        "{head}\n\n说明：{}\n\n参数 schema：\n{schema}",
                        if row.description.trim().is_empty() {
                            "（无说明）"
                        } else {
                            row.description.trim()
                        }
                    );
                    ToolResult::ok(body, elapsed(start))
                }
                ToolboxArgs::Add {
                    name,
                    description,
                    transport,
                    command,
                    args,
                    env,
                    url,
                    headers,
                    enabled,
                } => {
                    let Some(transport) = McpTransport::parse(&transport) else {
                        return ToolResult::err(
                            format!("未知 transport：{transport}（可用：stdio, http）"),
                            elapsed(start),
                        );
                    };
                    let input = McpServerInput {
                        name,
                        description,
                        transport,
                        command,
                        args,
                        env,
                        url,
                        headers,
                        enabled,
                        proxy_id: None,
                    };
                    match ctx.store.create_mcp_server(input).await {
                        Ok(server) => ToolResult::ok(
                            json!({
                                "id": server.id,
                                "name": server.name,
                                "description": server.description,
                                "transport": server.transport,
                                "enabled": server.enabled,
                            })
                            .to_string(),
                            elapsed(start),
                        ),
                        Err(e) => ToolResult::err(e.to_string(), elapsed(start)),
                    }
                }
                ToolboxArgs::Enable { server } => {
                    match set_workspace_server(ctx, &server, true).await {
                        Ok(msg) => ToolResult::ok(msg, elapsed(start)),
                        Err(e) => ToolResult::err(e, elapsed(start)),
                    }
                }
                ToolboxArgs::Disable { server } => {
                    match set_workspace_server(ctx, &server, false).await {
                        Ok(msg) => ToolResult::ok(msg, elapsed(start)),
                        Err(e) => ToolResult::err(e, elapsed(start)),
                    }
                }
            }
        })
    }
}

async fn set_workspace_server(
    ctx: &ToolContext,
    server: &str,
    enable: bool,
) -> Result<String, String> {
    let servers = ctx
        .store
        .list_mcp_servers()
        .await
        .map_err(|e| e.to_string())?;
    let Some(found) = servers.iter().find(|s| s.name == server) else {
        return Err(format!("unknown MCP server: {server}"));
    };
    if enable && !found.enabled {
        return Err(format!(
            "MCP 服务 {server} 在全局已停用，请先在设置中启用"
        ));
    }
    let resolved = ctx
        .store
        .resolve_config(Some(&ctx.project_id))
        .await
        .map_err(|e| e.to_string())?;
    let mut list: Vec<String> = match resolved.config.tools.mcp_servers {
        Some(list) => list,
        None => servers
            .iter()
            .filter(|s| s.enabled)
            .map(|s| s.name.clone())
            .collect(),
    };
    if enable {
        if !list.iter().any(|n| n == server) {
            list.push(server.to_string());
        }
    } else {
        list.retain(|n| n != server);
    }
    let value = serde_json::to_string(&list).map_err(|e| e.to_string())?;
    ctx.store
        .set_config("project", Some(&ctx.project_id), "tools.mcp_servers", &value)
        .await
        .map_err(|e| e.to_string())?;
    Ok(if enable {
        format!("已在当前工作区启用 MCP 服务 {server}")
    } else {
        format!("已在当前工作区停用 MCP 服务 {server}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_flattens_and_truncates() {
        assert_eq!(one_line("a\n  b\tc", 40), "a b c");
        assert_eq!(one_line("abcdef", 3), "abc…");
    }

    #[test]
    fn parameters_carry_all_ops() {
        let p = ToolboxTool.parameters();
        let text = serde_json::to_string(&p).unwrap();
        for op in OPS {
            assert!(text.contains(op), "{op}");
        }
    }

    #[test]
    fn only_catalog_reads_are_read_only() {
        assert_eq!(ToolboxTool.effect(&json!({"op": "describe", "tool": "x"})), Effect::Read);
        assert_eq!(ToolboxTool.effect(&json!({"op": "servers"})), Effect::Read);
        assert_eq!(ToolboxTool.effect(&json!({"op": "enable", "server": "s"})), Effect::Write);
        assert_eq!(ToolboxTool.effect(&json!({"op": "add", "name": "s", "transport": "stdio"})), Effect::Write);
    }
}
