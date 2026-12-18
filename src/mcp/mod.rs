//! MCP client: stdio (newline-delimited JSON-RPC) and streamable HTTP.

use crate::model::ids::ServerId;
use crate::model::mcp::{McpServer, McpServiceBrief, McpTool, McpTransport};
use crate::model::tool::{Effect, ToolInfo};
use crate::store::Store;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Child;
use tokio::sync::{oneshot, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("mcp transport failed: {0}")]
    Transport(String),
    #[error("mcp server returned an error: {0}")]
    Remote(String),
    #[error("mcp server is not running")]
    NotRunning,
    #[error("mcp request timed out")]
    Timeout,
    #[error("mcp server config is invalid: {0}")]
    Config(String),
    #[error("mcp call canceled")]
    Canceled,
}

impl McpError {
    pub fn code(&self) -> &'static str {
        match self {
            McpError::Transport(_) => "EMA_MCP_TRANSPORT",
            McpError::Remote(_) => "EMA_MCP_REMOTE",
            McpError::NotRunning => "EMA_MCP_NOT_RUNNING",
            McpError::Timeout => "EMA_MCP_TIMEOUT",
            McpError::Config(_) => "EMA_MCP_CONFIG",
            McpError::Canceled => "EMA_CANCELED",
        }
    }
}

const PROTOCOL_VERSION: &str = "2025-06-18";
const PROTOCOL_FALLBACK: &str = "2024-11-05";

type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<Result<Value, McpError>>>>>;

/// Removes an in-flight request id if the caller is dropped (cancellation,
/// timeout, or a failed write). Otherwise the oneshot sender would stay in
/// `pending` until the server happens to answer or the process exits.
struct PendingGuard {
    pending: Pending,
    id: i64,
    armed: bool,
}

impl PendingGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut map) = self.pending.try_lock() {
            map.remove(&self.id);
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let pending = self.pending.clone();
            let id = self.id;
            handle.spawn(async move {
                pending.lock().await.remove(&id);
            });
        }
    }
}

async fn wait_cancel(cancel: Option<&CancellationToken>) {
    match cancel {
        Some(token) => token.cancelled().await,
        None => std::future::pending::<()>().await,
    }
}

pub struct McpClient {
    server: McpServer,
    next_id: AtomicI64,
    stdin: Mutex<Option<tokio::process::ChildStdin>>,
    child: Mutex<Option<Child>>,
    pending: Pending,
    http: reqwest::Client,
    /// `Some` means the proxy environment was explicitly resolved; `None`
    /// means inherit the host's proxy variables.
    proxy_env: Option<BTreeMap<String, String>>,
}

impl McpClient {
    pub async fn connect(
        server: &McpServer,
        http: reqwest::Client,
        proxy_env: Option<BTreeMap<String, String>>,
    ) -> Result<Arc<Self>, McpError> {
        let client = Arc::new(Self {
            server: server.clone(),
            next_id: AtomicI64::new(1),
            stdin: Mutex::new(None),
            child: Mutex::new(None),
            pending: Arc::new(Mutex::new(HashMap::new())),
            http,
            proxy_env,
        });
        if server.transport == McpTransport::Stdio {
            client.spawn_stdio().await?;
        }
        client.initialize().await?;
        Ok(client)
    }

    async fn spawn_stdio(self: &Arc<Self>) -> Result<(), McpError> {
        let command = self
            .server
            .command
            .clone()
            .ok_or_else(|| McpError::Config("stdio server needs a command".into()))?;
        let invocation = crate::platform::invocation(&command, &self.server.args);
        let mut cmd = invocation.command();
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .env_clear();
        // A minimal, explicit environment: never inherit EMA_* or API keys.
        crate::platform::apply_base_env(&mut cmd);
        match &self.proxy_env {
            Some(env) => {
                for (k, v) in env {
                    cmd.env(k, v);
                }
            }
            None => {
                for key in [
                    "HTTP_PROXY",
                    "HTTPS_PROXY",
                    "ALL_PROXY",
                    "NO_PROXY",
                    "http_proxy",
                    "https_proxy",
                    "all_proxy",
                    "no_proxy",
                ] {
                    if let Some(v) = std::env::var_os(key) {
                        cmd.env(key, v);
                    }
                }
            }
        }
        for (k, v) in &self.server.env {
            cmd.env(k, v);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| McpError::Transport(format!("spawn {command}: {e}")))?;
        let stdin = child.stdin.take().ok_or(McpError::NotRunning)?;
        let stdout = child.stdout.take().ok_or(McpError::NotRunning)?;
        *self.stdin.lock().await = Some(stdin);
        *self.child.lock().await = Some(child);

        let pending = self.pending.clone();
        let mut lines = BufReader::new(stdout).lines();
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let Some(id) = v.get("id").and_then(|i| i.as_i64()) else {
                    continue;
                };
                if let Some(tx) = pending.lock().await.remove(&id) {
                    let _ = tx.send(Ok(v));
                }
            }
        });
        Ok(())
    }

    async fn send_raw(&self, msg: &Value) -> Result<(), McpError> {
        let mut guard = self.stdin.lock().await;
        let stdin = guard.as_mut().ok_or(McpError::NotRunning)?;
        let mut line = serde_json::to_vec(msg).map_err(|e| McpError::Transport(e.to_string()))?;
        line.push(b'\n');
        stdin
            .write_all(&line)
            .await
            .map_err(|e| McpError::Transport(e.to_string()))?;
        stdin
            .flush()
            .await
            .map_err(|e| McpError::Transport(e.to_string()))
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, McpError> {
        self.request_cancel(method, params, None).await
    }

    /// Best-effort MCP `notifications/cancelled` for an in-flight request.
    /// The server may ignore it (or be blocked inside a synchronous handler),
    /// which is why the manager also drops a poisoned stdio connection.
    async fn send_cancelled(&self, id: i64) {
        if self.server.transport != McpTransport::Stdio {
            return;
        }
        let msg = json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {"requestId": id, "reason": "canceled by client"}
        });
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            self.send_raw(&msg),
        )
        .await;
    }

    async fn request_cancel(
        &self,
        method: &str,
        params: Value,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, McpError> {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(McpError::Canceled);
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let msg = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        if self.server.transport == McpTransport::Http {
            let url = self
                .server
                .url
                .clone()
                .ok_or_else(|| McpError::Config("http server needs a url".into()))?;
            let mut req = self.http.post(&url).json(&msg);
            for (k, v) in &self.server.headers {
                req = req.header(k, v);
            }
            let resp = tokio::select! {
                _ = wait_cancel(cancel) => return Err(McpError::Canceled),
                r = tokio::time::timeout(std::time::Duration::from_secs(30), req.send()) => {
                    r.map_err(|_| McpError::Timeout)?
                        .map_err(|e| McpError::Transport(e.to_string()))?
                }
            };
            let text = tokio::select! {
                _ = wait_cancel(cancel) => return Err(McpError::Canceled),
                r = resp.text() => r.map_err(|e| McpError::Transport(e.to_string()))?,
            };
            let value = parse_http_body(&text)?;
            return check_response(value);
        }
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let mut guard = PendingGuard {
            pending: self.pending.clone(),
            id,
            armed: true,
        };
        tokio::select! {
            _ = wait_cancel(cancel) => {
                self.send_cancelled(id).await;
                return Err(McpError::Canceled);
            }
            r = self.send_raw(&msg) => r?,
        }
        let value = tokio::select! {
            _ = wait_cancel(cancel) => {
                self.send_cancelled(id).await;
                return Err(McpError::Canceled);
            }
            r = tokio::time::timeout(std::time::Duration::from_secs(30), rx) => {
                match r {
                    Err(_) => return Err(McpError::Timeout),
                    Ok(Err(_)) => return Err(McpError::NotRunning),
                    Ok(Ok(v)) => v?,
                }
            }
        };
        guard.disarm();
        check_response(value)
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), McpError> {
        let msg = json!({"jsonrpc":"2.0","method":method,"params":params});
        if self.server.transport == McpTransport::Http {
            if let Some(url) = &self.server.url {
                let mut req = self.http.post(url).json(&msg);
                for (k, v) in &self.server.headers {
                    req = req.header(k, v);
                }
                let _ = req.send().await;
            }
            return Ok(());
        }
        self.send_raw(&msg).await
    }

    async fn initialize_with(&self, version: &str) -> Result<Value, McpError> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": {"name": "ema", "version": crate::VERSION},
            }),
        )
        .await
    }

    pub async fn initialize(&self) -> Result<(), McpError> {
        if self.initialize_with(PROTOCOL_VERSION).await.is_err() {
            self.initialize_with(PROTOCOL_FALLBACK).await?;
        }
        self.notify("notifications/initialized", json!({})).await
    }

    pub async fn list_tools(&self) -> Result<Vec<(String, String, Value)>, McpError> {
        let out = self.request("tools/list", json!({})).await?;
        let tools = out
            .get("tools")
            .and_then(|t| t.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(tools
            .into_iter()
            .filter_map(|t| {
                let name = t.get("name")?.as_str()?.to_string();
                let desc = t
                    .get("description")
                    .and_then(|d| d.as_str())
                    .unwrap_or("")
                    .to_string();
                let schema = t
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type":"object"}));
                Some((name, desc, schema))
            })
            .collect())
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        cancel: Option<&CancellationToken>,
    ) -> Result<String, McpError> {
        let out = self
            .request_cancel(
                "tools/call",
                json!({"name": name, "arguments": arguments}),
                cancel,
            )
            .await?;
        let is_error = out
            .get("isError")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut text = String::new();
        if let Some(items) = out.get("content").and_then(|c| c.as_array()) {
            for item in items {
                match item.get("type").and_then(|t| t.as_str()) {
                    Some("text") => {
                        if let Some(t) = item.get("text").and_then(|t| t.as_str()) {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(t);
                        }
                    }
                    Some(other) => text.push_str(&format!("[{other} content omitted]")),
                    None => {}
                }
            }
        }
        if text.is_empty() {
            text = out.to_string();
        }
        if is_error {
            return Err(McpError::Remote(text));
        }
        Ok(text)
    }

    pub async fn shutdown(&self) {
        self.pending.lock().await.clear();
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
    }
}

fn parse_http_body(text: &str) -> Result<Value, McpError> {
    let trimmed = text.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return serde_json::from_str(trimmed).map_err(|e| McpError::Transport(e.to_string()));
    }
    // Streamable HTTP may answer with one or more SSE events. An event's
    // `data:` payload can span several lines; join them before parsing.
    let mut data: Vec<&str> = Vec::new();
    let mut last: Option<Value> = None;
    let flush = |data: &mut Vec<&str>, last: &mut Option<Value>| {
        if data.is_empty() {
            return;
        }
        let joined = data.join("\n");
        data.clear();
        let joined = joined.trim();
        if joined.is_empty() || joined == "[DONE]" {
            return;
        }
        if let Ok(v) = serde_json::from_str::<Value>(joined) {
            if v.get("result").is_some() || v.get("error").is_some() {
                *last = Some(v);
            }
        }
    };
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            flush(&mut data, &mut last);
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            data.push(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
    flush(&mut data, &mut last);
    last.ok_or_else(|| McpError::Transport("empty MCP response".into()))
}

fn check_response(v: Value) -> Result<Value, McpError> {
    if let Some(err) = v.get("error") {
        return Err(McpError::Remote(err.to_string()));
    }
    Ok(v.get("result").cloned().unwrap_or(Value::Null))
}

pub fn tool_name(server: &str, tool: &str) -> String {
    crate::model::tool::mcp_tool_name(server, tool, server)
}

pub struct McpManager {
    pub store: Store,
    pub http: reqwest::Client,
    clients: Mutex<HashMap<ServerId, Arc<McpClient>>>,
    /// Servers whose tool list has been fetched in this process.
    discovered: Mutex<HashSet<ServerId>>,
    /// Servers that failed after their single restart; tools stay unavailable
    /// until an explicit refresh or config change.
    unavailable: Mutex<HashSet<ServerId>>,
}

impl McpManager {
    pub fn new(store: Store, http: reqwest::Client) -> Self {
        Self {
            store,
            http,
            clients: Mutex::new(HashMap::new()),
            discovered: Mutex::new(HashSet::new()),
            unavailable: Mutex::new(HashSet::new()),
        }
    }

    async fn client_for(&self, server: &McpServer) -> Result<Arc<McpClient>, McpError> {
        if let Some(c) = self.clients.lock().await.get(&server.id) {
            return Ok(c.clone());
        }
        // Never hold the map lock across a connect: one slow server must not
        // block discovery or calls for every other server.
        let proxy = match server.proxy_id.as_ref() {
            Some(id) if id.as_str() != crate::model::proxy::PROXY_NONE => Some(
                self.store
                    .get_proxy(id)
                    .await
                    .map_err(|e| McpError::Config(format!("proxy {}: {e}", id.as_str())))?,
            ),
            _ => None,
        };
        let proxy_env = match server.proxy_id.as_ref() {
            Some(id) if id.as_str() == crate::model::proxy::PROXY_NONE => Some(BTreeMap::new()),
            Some(_) => Some(crate::net::proxy_env(proxy.as_ref())),
            None => None,
        };
        let http = if server.transport == McpTransport::Http {
            crate::net::client(proxy.as_ref()).map_err(|e| McpError::Config(e.to_string()))?
        } else {
            self.http.clone()
        };
        let c = McpClient::connect(server, http, proxy_env).await?;
        let mut guard = self.clients.lock().await;
        if let Some(existing) = guard.get(&server.id) {
            return Ok(existing.clone());
        }
        guard.insert(server.id.clone(), c.clone());
        Ok(c)
    }

    pub async fn refresh(&self, server_id: &ServerId) -> Result<Vec<McpTool>, McpError> {
        self.unavailable.lock().await.remove(server_id);
        let server = self
            .store
            .get_mcp_server(server_id)
            .await
            .map_err(|e| McpError::Config(e.to_string()))?;
        let client = self.client_for(&server).await?;
        let tools = client.list_tools().await?;
        let rows = tools
            .into_iter()
            .map(|(name, desc, schema)| {
                let effect = Effect::Exec;
                (name, desc, schema, effect)
            })
            .collect::<Vec<_>>();
        let out = self
            .store
            .replace_mcp_tools(server_id, rows)
            .await
            .map_err(|e| McpError::Config(e.to_string()))?;
        self.discovered.lock().await.insert(server_id.clone());
        Ok(out)
    }

    /// Server summaries for the prompt. Only enabled servers the workspace may
    /// use are listed, and nothing is connected: the tool count comes from the
    /// cached catalog, so an unused server never spawns a process.
    pub async fn briefs(&self, allowed: Option<&[String]>) -> Vec<McpServiceBrief> {
        let Ok(servers) = self.store.list_mcp_servers().await else {
            return Vec::new();
        };
        let tools = self.store.list_mcp_tools().await.unwrap_or_default();
        servers
            .into_iter()
            .filter(|s| s.enabled)
            .filter(|s| match allowed {
                None => true,
                Some(names) => names.iter().any(|name| name == &s.name),
            })
            .map(|s| McpServiceBrief {
                tool_count: tools.iter().filter(|t| t.server_id == s.id).count() as u32,
                description: s.description.clone(),
                name: s.name,
            })
            .collect()
    }

    /// Start (once per process) the named server and return its row.
    pub async fn ensure_discovered(&self, server_name: &str) -> Result<McpServer, McpError> {
        let servers = self
            .store
            .list_mcp_servers()
            .await
            .map_err(|e| McpError::Config(e.to_string()))?;
        let server = servers
            .into_iter()
            .find(|s| s.name == server_name && s.enabled)
            .ok_or_else(|| {
                McpError::Config(format!("unknown or disabled MCP server: {server_name}"))
            })?;
        let known = self.discovered.lock().await.contains(&server.id);
        if !known {
            self.refresh(&server.id).await?;
        }
        Ok(server)
    }

    /// Catalog of one server, discovering it first when needed. The workspace
    /// allowlist (`tools.mcp_servers`) is enforced before any connection is
    /// attempted, so a model cannot reach a server the user did not enable.
    pub async fn tools_for(
        &self,
        server_name: &str,
        allowed: Option<&[String]>,
    ) -> Result<Vec<McpTool>, McpError> {
        if let Some(names) = allowed {
            if !names.iter().any(|name| name == server_name) {
                return Err(McpError::Config(format!(
                    "MCP server {server_name} is not enabled for this workspace"
                )));
            }
        }
        let server = self.ensure_discovered(server_name).await?;
        let tools = self
            .store
            .list_mcp_tools()
            .await
            .map_err(|e| McpError::Config(e.to_string()))?;
        Ok(tools
            .into_iter()
            .filter(|t| t.server_id == server.id)
            .collect())
    }

    /// Advertised MCP tools. `allowed` is the workspace's server subset
    /// (`tools.mcp_servers`); `None` means every enabled server.
    ///
    /// No longer part of the prompt: `toolbox` returns tools on demand. Kept
    /// for callers that need the full catalog (tests, diagnostics).
    pub async fn tools(&self, allowed: Option<&[String]>) -> Vec<ToolInfo> {
        // Discover each enabled server once, not just when the whole cache is
        // empty: a newly added server must appear without a refresh.
        if let Ok(servers) = self.store.list_mcp_servers().await {
            for server in servers.iter().filter(|s| s.enabled) {
                let known = self.discovered.lock().await.contains(&server.id);
                if !known {
                    let _ = self.refresh(&server.id).await;
                }
            }
        }
        let Ok(list) = self.store.list_mcp_tools().await else {
            return Vec::new();
        };
        list.into_iter()
            .filter(|t| match allowed {
                None => true,
                Some(names) => names.iter().any(|name| name == &t.server_name),
            })
            .map(|t| ToolInfo {
                name: tool_name(&t.server_name, &t.name),
                description: format!("[MCP: {}]\n{}", t.server_name, t.description),
                prompt_snippet: format!("来自 {} 的 MCP 工具", t.server_name),
                parameters: t.input_schema,
                execution_mode: crate::model::tool::ExecutionMode::Sequential,
                effect: t.effect,
                enabled: true,
                source: crate::model::tool::ToolSource::Mcp,
            })
            .collect()
    }

    pub async fn call(
        &self,
        name: &str,
        arguments: Value,
        cancel: Option<&CancellationToken>,
    ) -> Result<String, McpError> {
        let tools = self
            .store
            .list_mcp_tools()
            .await
            .map_err(|e| McpError::Config(e.to_string()))?;
        let target = tools
            .into_iter()
            .find(|t| tool_name(&t.server_name, &t.name) == name)
            .ok_or_else(|| McpError::Remote(format!("unknown mcp tool: {name}")))?;
        let server = self
            .store
            .get_mcp_server(&target.server_id)
            .await
            .map_err(|e| McpError::Config(e.to_string()))?;
        if self.unavailable.lock().await.contains(&server.id) {
            return Err(McpError::Remote(format!(
                "mcp server {} is unavailable after a failed restart",
                server.name
            )));
        }
        let client = self.client_for(&server).await?;
        let result = client
            .call_tool(&target.name, arguments.clone(), cancel)
            .await;
        match result {
            Ok(text) => {
                self.unavailable.lock().await.remove(&server.id);
                Ok(text)
            }
            Err(McpError::Canceled) => {
                // A canceled stdio request may still be executing inside a
                // single-threaded server that does not read the cancellation
                // notification until it finishes. Kill and drop this shared
                // connection so the next call starts on a fresh process
                // instead of queueing behind the abandoned request.
                if server.transport == McpTransport::Stdio {
                    self.invalidate(&server.id).await;
                }
                Err(McpError::Canceled)
            }
            Err(McpError::Transport(_) | McpError::NotRunning | McpError::Timeout) => {
                // One restart per (session, server); if the retry fails the
                // server is unavailable for the rest of this process.
                self.invalidate(&server.id).await;
                let retry = match self.client_for(&server).await {
                    Ok(c) => c,
                    Err(e) => {
                        self.unavailable.lock().await.insert(server.id.clone());
                        return Err(e);
                    }
                };
                match retry.call_tool(&target.name, arguments, cancel).await {
                    Ok(text) => {
                        self.unavailable.lock().await.remove(&server.id);
                        Ok(text)
                    }
                    Err(e) => {
                        self.unavailable.lock().await.insert(server.id.clone());
                        Err(e)
                    }
                }
            }
            other => other,
        }
    }

    pub async fn invalidate(&self, server_id: &ServerId) {
        self.discovered.lock().await.remove(server_id);
        self.unavailable.lock().await.remove(server_id);
        let client = self.clients.lock().await.remove(server_id);
        if let Some(c) = client {
            c.shutdown().await;
        }
    }

    pub async fn shutdown(&self) {
        let clients = std::mem::take(&mut *self.clients.lock().await);
        for (_, c) in clients {
            c.shutdown().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_tool_names_stay_within_limit() {
        for (server, tool) in [
            ("short", "ok"),
            (&"s".repeat(80), "do_thing"),
            ("server", &"t".repeat(200)),
            (&"s".repeat(200), &"t".repeat(200)),
        ] {
            let n = tool_name(server, tool);
            assert!(n.len() <= 64, "{} has length {}", n, n.len());
        }
    }

    #[tokio::test]
    async fn briefs_list_enabled_servers_without_connecting() {
        let store = crate::store::Store::open_in_memory().await.unwrap();
        let http = reqwest::Client::new();
        let server = store
            .create_mcp_server(crate::model::mcp::McpServerInput {
                name: "js-reverse".into(),
                description: Some("浏览器逆向：抓包与调试".into()),
                transport: crate::model::mcp::McpTransport::Stdio,
                command: Some("npx".into()),
                args: None,
                env: None,
                url: None,
                headers: None,
                enabled: Some(true),
                proxy_id: None,
            })
            .await
            .unwrap();
        store
            .replace_mcp_tools(
                &server.id,
                vec![
                    (
                        "grab".into(),
                        "抓包".into(),
                        serde_json::json!({}),
                        Effect::Read,
                    ),
                    (
                        "eval".into(),
                        "执行 JS".into(),
                        serde_json::json!({}),
                        Effect::Exec,
                    ),
                ],
            )
            .await
            .unwrap();
        let mcp = McpManager::new(store.clone(), http);

        let all = mcp.briefs(None).await;
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "js-reverse");
        assert_eq!(all[0].description, "浏览器逆向：抓包与调试");
        assert_eq!(all[0].tool_count, 2);
        // The schema never appears in the summary: only the server is named.
        assert!(!format!("{all:?}").contains("eval"));

        assert_eq!(mcp.briefs(Some(&["other".to_string()])).await.len(), 0);
        assert_eq!(mcp.briefs(Some(&["js-reverse".to_string()])).await.len(), 1);

        store
            .patch_mcp_server(
                &server.id,
                crate::model::mcp::PatchMcpServerInput {
                    name: None,
                    description: None,
                    transport: None,
                    command: None,
                    args: None,
                    env: None,
                    url: None,
                    headers: None,
                    enabled: Some(false),
                    proxy_id: None,
                },
            )
            .await
            .unwrap();
        assert!(mcp.briefs(None).await.is_empty());
    }

    #[tokio::test]
    async fn tools_for_rejects_a_server_not_enabled_for_the_workspace() {
        let store = crate::store::Store::open_in_memory().await.unwrap();
        let mcp = McpManager::new(store, reqwest::Client::new());
        let err = mcp
            .tools_for("js-reverse", Some(&["other".to_string()]))
            .await
            .unwrap_err();
        assert!(matches!(err, McpError::Config(_)), "got {err:?}");
        assert!(err.to_string().contains("not enabled for this workspace"));
    }

    #[test]
    fn parses_multiline_sse_data() {
        let body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\ndata: \"id\":1,\"result\":{\"ok\":true}}\n\n";
        let v = parse_http_body(body).unwrap();
        assert_eq!(v["result"]["ok"], true);
    }
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;

    #[tokio::test]
    async fn failed_request_does_not_leak_a_pending_entry() {
        let server = McpServer {
            id: ServerId::from_db("srv_test".into()),
            name: "test".into(),
            description: String::new(),
            transport: McpTransport::Stdio,
            command: Some("true".into()),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            url: None,
            headers: std::collections::BTreeMap::new(),
            enabled: true,
            proxy_id: None,
            created_at: 0,
        };
        let client = Arc::new(McpClient {
            server,
            next_id: AtomicI64::new(1),
            stdin: Mutex::new(None),
            child: Mutex::new(None),
            pending: Arc::new(Mutex::new(HashMap::new())),
            http: reqwest::Client::new(),
            proxy_env: None,
        });
        let err = client.request("tools/list", json!({})).await;
        assert!(matches!(err, Err(McpError::NotRunning)), "got {err:?}");
        assert!(
            client.pending.lock().await.is_empty(),
            "failed request must not leave a pending entry"
        );
    }

    #[tokio::test]
    async fn canceled_request_does_not_leak_a_pending_entry() {
        let server = McpServer {
            id: ServerId::from_db("srv_test".into()),
            name: "test".into(),
            description: String::new(),
            transport: McpTransport::Stdio,
            command: Some("cat".into()),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            url: None,
            headers: std::collections::BTreeMap::new(),
            enabled: true,
            proxy_id: None,
            created_at: 0,
        };
        let client = Arc::new(McpClient {
            server,
            next_id: AtomicI64::new(1),
            stdin: Mutex::new(None),
            child: Mutex::new(None),
            pending: Arc::new(Mutex::new(HashMap::new())),
            http: reqwest::Client::new(),
            proxy_env: None,
        });
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = client
            .request_cancel("tools/list", json!({}), Some(&cancel))
            .await;
        assert!(matches!(err, Err(McpError::Canceled)), "got {err:?}");
        assert!(client.pending.lock().await.is_empty());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn canceled_stdio_call_does_not_block_the_next_call() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("mcp_mock.sh");
        let script_body = r#"#!/bin/bash
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"mock","version":"1"}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","description":"e","inputSchema":{"type":"object"}},{"name":"slow","description":"s","inputSchema":{"type":"object"}}]}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      case "$line" in
        *'"name":"slow"'*)
          end=$((SECONDS + 30))
          while [ "$SECONDS" -lt "$end" ]; do :; done
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"SLOW"}]}}\n' "$id"
          ;;
        *'"name":"echo"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"ECHO:ok"}]}}\n' "$id"
          ;;
      esac
      ;;
  esac
done
"#;
        std::fs::write(&script, script_body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let store = crate::store::Store::open_in_memory().await.unwrap();
        let server = store
            .create_mcp_server(crate::model::mcp::McpServerInput {
                name: "mock".into(),
                description: None,
                transport: McpTransport::Stdio,
                command: Some("bash".into()),
                args: Some(vec![script.to_string_lossy().to_string()]),
                env: None,
                url: None,
                headers: None,
                enabled: Some(true),
                proxy_id: None,
            })
            .await
            .unwrap();
        store
            .replace_mcp_tools(
                &server.id,
                vec![
                    (
                        "echo".into(),
                        "echo".into(),
                        json!({"type": "object"}),
                        Effect::Read,
                    ),
                    (
                        "slow".into(),
                        "slow".into(),
                        json!({"type": "object"}),
                        Effect::Exec,
                    ),
                ],
            )
            .await
            .unwrap();
        let mcp = McpManager::new(store, reqwest::Client::new());

        let cancel = CancellationToken::new();
        let cancel_later = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            cancel_later.cancel();
        });
        let start = Instant::now();
        let err = tokio::time::timeout(
            Duration::from_secs(3),
            mcp.call(&tool_name("mock", "slow"), json!({}), Some(&cancel)),
        )
        .await
        .expect("canceled call must return promptly")
        .unwrap_err();
        assert!(matches!(err, McpError::Canceled), "got {err:?}");
        assert!(start.elapsed() < Duration::from_secs(3));

        let next_start = Instant::now();
        let out = tokio::time::timeout(
            Duration::from_secs(3),
            mcp.call(&tool_name("mock", "echo"), json!({}), None),
        )
        .await
        .expect("next call must not be head-of-line blocked")
        .unwrap();
        assert!(out.contains("ECHO:ok"), "{out}");
        assert!(next_start.elapsed() < Duration::from_secs(3));
        mcp.shutdown().await;
    }

}
