//! Tool argument schemas. Every struct denies unknown fields.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BashArgs {
    pub command: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub description: Option<String>,
}

/// Dispatch and control sub-agents. `op` picks the action: `spawn` starts a
/// child agent, `list` reports this session's runs, `result` fetches a final
/// report, `steer` queues a message for a running child, `abort` cancels one.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentArgs {
    /// Dispatch a child run with a self-contained task.
    Spawn {
        /// Self-contained task description for the child run.
        task: String,
        /// Names of skills whose prompt and script should be attached to this child.
        #[serde(default)]
        skills: Option<Vec<String>>,
        /// Wait for the child to finish before returning. Defaults to `false`.
        #[serde(default)]
        wait: Option<bool>,
        /// Provider id to use for this child. Defaults to the parent provider.
        #[serde(default)]
        provider: Option<String>,
        /// Model id to use for this child. Defaults to the parent model.
        #[serde(default)]
        model: Option<String>,
        /// Reasoning effort for this child. An empty string disables it;
        /// omitted inherits the parent setting.
        #[serde(default)]
        reasoning_effort: Option<String>,
        /// Max output tokens for this child's model calls.
        #[serde(default)]
        max_output_tokens: Option<u32>,
        /// Sampling temperature for this child's model calls.
        #[serde(default)]
        temperature: Option<f32>,
        /// Optional token budget for this child run. `0` disables the limit.
        #[serde(default)]
        max_tokens: Option<u32>,
        /// Optional wall-clock budget for this child run in milliseconds. `0` disables it.
        #[serde(default)]
        max_wall_clock_ms: Option<u64>,
    },
    /// List the sub-agent runs dispatched from this session.
    List {},
    /// List the models available for sub-agent spawn (provider/model).
    Models {},
    /// Fetch a sub-agent run's status and final report (use after async spawn).
    Result { run_id: String },
    /// Queue a steering message for a running sub-agent; delivered at the next turn boundary.
    Steer { run_id: String, message: String },
    /// Abort a running sub-agent immediately.
    Abort { run_id: String },
}

impl AgentArgs {
    /// Effect of this call: only `list` and `result` are read-only.
    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            AgentArgs::List {} | AgentArgs::Models {} | AgentArgs::Result { .. }
        )
    }
}

/// Manage MCP servers from the agent: inspect services/tools, add a server,
/// and enable or disable a server for the current workspace.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolboxArgs {
    /// List MCP servers available to this workspace.
    Servers {},
    /// List the tools of one MCP server.
    Tools { server: String },
    /// Return a tool's full description and parameter schema.
    Describe { tool: String },
    /// Add a new MCP server.
    Add {
        name: String,
        #[serde(default)]
        description: Option<String>,
        /// `stdio` or `http`.
        transport: String,
        #[serde(default)]
        command: Option<String>,
        #[serde(default)]
        args: Option<Vec<String>>,
        #[serde(default)]
        env: Option<BTreeMap<String, String>>,
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        headers: Option<BTreeMap<String, String>>,
        #[serde(default)]
        enabled: Option<bool>,
    },
    /// Enable an MCP server for the current workspace.
    Enable { server: String },
    /// Disable an MCP server for the current workspace.
    Disable { server: String },
}

impl ToolboxArgs {
    /// Only listing/inspection ops are read-only; add/enable/disable mutate.
    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            ToolboxArgs::Servers {}
                | ToolboxArgs::Tools { .. }
                | ToolboxArgs::Describe { .. }
        )
    }
}

/// Manage reusable skills (prompt, role, workflow, steps and scripts).
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum SkillArgs {
    /// List available skills with brief metadata.
    List {},
    /// Fetch one skill's full structured content by name.
    Get { name: String },
    /// Render one skill for immediate use by the calling agent.
    Use { name: String },
    /// Add a new skill manually.
    Add {
        name: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        role: Option<String>,
        #[serde(default)]
        workflow: Option<String>,
        #[serde(default)]
        steps: Option<Vec<String>>,
        prompt: String,
        #[serde(default)]
        script: Option<String>,
        #[serde(default)]
        scripts: Option<Vec<crate::model::skill::SkillScript>>,
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        enabled: Option<bool>,
    },
    /// Import an external market-style skill (local SKILL.md path or URL),
    /// extracting role, workflow, steps, prompt and scripts.
    Import {
        /// Local directory containing SKILL.md, a markdown file path, or an
        /// http(s) URL to a SKILL.md file.
        source: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        enabled: Option<bool>,
        /// Replace an existing skill with the same name.
        #[serde(default)]
        overwrite: Option<bool>,
    },
}

impl SkillArgs {
    /// Only `list`, `get` and `use` are read-only.
    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            SkillArgs::List {} | SkillArgs::Get { .. } | SkillArgs::Use { .. }
        )
    }
}

pub fn schema<T: JsonSchema>() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or_else(|_| serde_json::json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_deny_unknown_fields() {
        let s = schema::<BashArgs>();
        assert_eq!(s["additionalProperties"], serde_json::json!(false));
        assert_eq!(s["required"], serde_json::json!(["command"]));
        let s = schema::<AgentArgs>();
        assert!(s["oneOf"].is_array());
        let s = schema::<ToolboxArgs>();
        assert!(s["oneOf"].is_array());
        let s = schema::<SkillArgs>();
        assert!(s["oneOf"].is_array());
    }

    #[test]
    fn agent_ops_parse_and_only_read_ops_are_read_only() {
        let spawn: AgentArgs = serde_json::from_value(
            serde_json::json!({"op": "spawn", "task": "do it", "model": "m1", "reasoning_effort": "low", "skills": ["s1"]}),
        )
        .unwrap();
        assert!(!spawn.is_read_only());
        assert!(matches!(spawn, AgentArgs::Spawn { wait: None, .. }));

        let list: AgentArgs =
            serde_json::from_value(serde_json::json!({"op": "list"})).unwrap();
        assert!(list.is_read_only());

        let steer: AgentArgs = serde_json::from_value(
            serde_json::json!({"op": "steer", "run_id": "r", "message": "go"}),
        )
        .unwrap();
        assert!(!steer.is_read_only());

        let abort: AgentArgs =
            serde_json::from_value(serde_json::json!({"op": "abort", "run_id": "r"})).unwrap();
        assert!(!abort.is_read_only());

        // The old flat shape and unknown ops are rejected.
        assert!(serde_json::from_value::<AgentArgs>(
            serde_json::json!({"role": "general", "task": "do it"})
        )
        .is_err());
        assert!(serde_json::from_value::<AgentArgs>(serde_json::json!({"op": "kill"})).is_err());
        assert!(serde_json::from_value::<AgentArgs>(
            serde_json::json!({"op": "list", "x": 1})
        )
        .is_err());
    }

    #[test]
    fn toolbox_ops_parse() {
        let add: ToolboxArgs = serde_json::from_value(serde_json::json!({
            "op": "add", "name": "srv", "transport": "stdio", "command": "npx"
        }))
        .unwrap();
        assert!(!add.is_read_only());
        let servers: ToolboxArgs =
            serde_json::from_value(serde_json::json!({"op": "servers"})).unwrap();
        assert!(servers.is_read_only());
        assert!(serde_json::from_value::<ToolboxArgs>(
            serde_json::json!({"op": "enable", "server": "srv", "extra": 1})
        )
        .is_err());
    }

    #[test]
    fn skill_ops_parse() {
        let list: SkillArgs =
            serde_json::from_value(serde_json::json!({"op": "list"})).unwrap();
        assert!(list.is_read_only());
        let get: SkillArgs =
            serde_json::from_value(serde_json::json!({"op": "get", "name": "deploy"})).unwrap();
        assert!(get.is_read_only());
        let add: SkillArgs = serde_json::from_value(
            serde_json::json!({"op": "add", "name": "deploy", "prompt": "do it"}),
        )
        .unwrap();
        assert!(!add.is_read_only());
        assert!(serde_json::from_value::<SkillArgs>(
            serde_json::json!({"op": "add", "name": "x"})
        )
        .is_err());
    }
}
