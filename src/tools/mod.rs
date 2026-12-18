//! The four built-in tools: `bash`, `agent`, `toolbox` and `skill`. File
//! operations go through `bash`; there are no dedicated file tools.

pub mod agent;
pub mod args;
pub mod bash;
pub mod skill;
pub mod skill_import;
pub mod toolbox;

pub use args::schema;

use crate::model::ids::{ProjectId, SessionId};
use crate::model::tool::{Effect, ExecutionMode, ToolInfo, ToolLimits, ToolResult, ToolSource};
use crate::store::Store;
use futures::future::BoxFuture;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use tokio_util::sync::CancellationToken;

/// Snapshot of a file taken by `read`, used for the read-before-write guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    pub modified_ms: i64,
}

impl FileStamp {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Some(Self {
            len: meta.len(),
            modified_ms,
        })
    }
}

/// Per-run bookkeeping shared by the tools.
#[derive(Debug, Default)]
pub struct RunFiles {
    read: Mutex<HashMap<String, FileStamp>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl RunFiles {
    pub fn note_read(&self, rel: &str, stamp: FileStamp) {
        lock(&self.read).insert(rel.to_string(), stamp);
    }

    pub fn was_read(&self, rel: &str) -> Option<FileStamp> {
        lock(&self.read).get(rel).copied()
    }

    /// True when the file was read this run and has not changed since.
    pub fn unchanged_since_read(&self, rel: &str, current: FileStamp) -> bool {
        self.was_read(rel) == Some(current)
    }
}

/// Optional per-spawn budget overrides. `None` uses the configured default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RoleBudget {
    pub max_tokens: Option<u32>,
    pub max_wall_clock_ms: Option<u64>,
}

/// Per-spawn model overrides chosen by the main agent.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubagentSpec {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub max_output_tokens: Option<u32>,
    pub temperature: Option<f32>,
}

/// Sub-agent operations exposed to the dispatch tool.
pub trait RoleFacade: Send + Sync {
    fn spawn<'a>(
        &'a self,
        task: &'a str,
        wait: bool,
        cancel: tokio_util::sync::CancellationToken,
        budget: RoleBudget,
        spec: SubagentSpec,
    ) -> BoxFuture<'a, Result<String, String>>;
    fn list<'a>(&'a self) -> BoxFuture<'a, Vec<crate::store::role_repo::RoleRun>>;
    /// Provider/model entries the main agent may assign to child runs.
    fn models(&self) -> Vec<String>;
    fn result<'a>(
        &'a self,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<crate::store::role_repo::RoleRun, String>>;
    fn steer<'a>(&'a self, run_id: &'a str, message: &'a str) -> BoxFuture<'a, Result<(), String>>;
    fn abort<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), String>>;
    /// Cancel every live child in this manager's tree.
    fn cancel_all<'a>(&'a self) -> BoxFuture<'a, ()>;
}

/// Everything a tool may touch. Built by `core::run` for each turn.
pub struct ToolContext {
    pub cwd: PathBuf,
    pub limits: ToolLimits,
    pub cancel: CancellationToken,
    pub proxy_env: BTreeMap<String, String>,
    pub extra_env: BTreeMap<String, String>,
    pub store: Store,
    pub project_id: ProjectId,
    pub session_id: SessionId,
    pub run_id: String,
    pub run_files: Arc<RunFiles>,
    pub roles: Option<Arc<dyn RoleFacade>>,
    /// MCP catalog; `None` when this run may not use MCP at all.
    pub mcp: Option<Arc<crate::mcp::McpManager>>,
    /// The workspace's server subset (`tools.mcp_servers`).
    pub mcp_servers: Option<Vec<String>>,
    /// The workspace's skill subset (`skills.enabled`). `None` inherits each
    /// skill's own `enabled` flag.
    pub skills_enabled: Option<Vec<String>>,
    /// Tools whose schemas `toolbox` loaded during this run. `core::run`
    /// drains this after each tool batch and adds them to the request's
    /// `tools` array; project enablement itself is controlled by the user.
    pub activated: Arc<Mutex<Vec<ToolInfo>>>,
}

impl ToolContext {
    pub fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn prompt_snippet(&self) -> &'static str;
    fn parameters(&self) -> serde_json::Value;
    fn execution_mode(&self) -> ExecutionMode;
    fn effect(&self, args: &serde_json::Value) -> Effect;
    /// Effect under an explicit runtime config. Tools whose classification
    /// depends on configuration override this instead of maintaining their
    /// own copy of default settings.
    fn effect_with(&self, args: &serde_json::Value, _cfg: &crate::model::config::Config) -> Effect {
        self.effect(args)
    }
    fn run<'a>(
        &'a self,
        args: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, ToolResult>;
}

pub struct Registry {
    tools: Vec<Arc<dyn Tool>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl Registry {
    pub fn builtin() -> Self {
        let tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(bash::BashTool),
            Arc::new(agent::AgentTool),
            Arc::new(toolbox::ToolboxTool),
            Arc::new(skill::SkillTool),
        ];
        Self { tools }
    }

    pub fn with_extra(mut self, tool: Arc<dyn Tool>) -> Self {
        self.tools.push(tool);
        self
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.iter().find(|t| t.name() == name).cloned()
    }

    pub fn names(&self) -> Vec<String> {
        self.tools.iter().map(|t| t.name().to_string()).collect()
    }

    pub fn infos(&self, enabled: &[String]) -> Vec<ToolInfo> {
        self.infos_with(enabled, None)
    }

    pub fn infos_with(
        &self,
        enabled: &[String],
        cfg: Option<&crate::model::config::Config>,
    ) -> Vec<ToolInfo> {
        self.tools
            .iter()
            .map(|t| {
                let empty = serde_json::json!({});
                let effect = match cfg {
                    Some(cfg) => t.effect_with(&empty, cfg),
                    None => t.effect(&empty),
                };
                ToolInfo {
                    name: t.name().to_string(),
                    description: t.description().to_string(),
                    prompt_snippet: t.prompt_snippet().to_string(),
                    parameters: t.parameters(),
                    execution_mode: t.execution_mode(),
                    effect,
                    enabled: enabled.iter().any(|n| n == t.name()),
                    source: ToolSource::Builtin,
                }
            })
            .collect()
    }
}

/// The `tools` array of an OpenAI Chat Completions request.
pub fn openai_tools(tools: &[ToolInfo]) -> serde_json::Value {
    serde_json::Value::Array(
        tools
            .iter()
            .filter(|t| t.enabled)
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": if t.description.is_empty() { t.prompt_snippet.clone() } else { t.description.clone() },
                        "parameters": t.parameters,
                    }
                })
            })
            .collect(),
    )
}

