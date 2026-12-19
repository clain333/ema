//! Build the frozen per-run prompt snapshot.

use crate::model::config::Config;
use crate::model::mcp::McpServiceBrief;
use crate::model::prompt::PromptSegment;
use crate::prompt::{assemble_sections, build_tools_list, PromptVars};
use crate::store::Store;
use std::path::{Path, PathBuf};

const AGENTS_MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct PromptSnapshot {
    /// One entry per system message. Segments stay separate on the wire.
    pub system: Vec<String>,
    pub vars: PromptVars,
}

impl PromptSnapshot {
    /// Flattened text for previews and token estimates.
    pub fn system_text(&self) -> String {
        self.system.join("\n\n")
    }
}

/// Models a sub-agent may use, fetched on demand through `agent op=models`.
/// When `subagents.allowed_models` is set, only those entries are returned;
/// otherwise every configured provider/model is available.
pub fn subagent_models(cfg: &Config) -> Vec<String> {
    if !cfg.subagents.allowed_models.is_empty() {
        return cfg.subagents.allowed_models.clone();
    }
    if cfg.model.providers.is_empty() {
        let model = cfg.model.model.trim();
        if model.is_empty() {
            return Vec::new();
        }
        return vec![format!("{}/{}", cfg.model.provider, model)];
    }
    let mut models = Vec::new();
    for (id, provider) in &cfg.model.providers {
        for model in &provider.models {
            models.push(format!("{id}/{model}"));
        }
    }
    models
}

/// Read the project's `AGENTS.md` (the project state and conventions file).
/// `AGENTS.override.md` wins when present. A missing `AGENTS.md` is created as
/// an empty file so the user has somewhere to write; an empty file renders as
/// nothing, so the prompt stays clean until there is real content.
pub fn load_agents_md(project_root: &Path) -> String {
    for name in ["AGENTS.override.md", "AGENTS.md"] {
        let path = project_root.join(name);
        if let Ok(bytes) = std::fs::read(&path) {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let mut cut = text.len().min(AGENTS_MAX_BYTES);
            while cut > 0 && !text.is_char_boundary(cut) {
                cut -= 1;
            }
            let body = &text[..cut];
            if body.trim().is_empty() {
                return String::new();
            }
            return format!(
                "<project_instructions path=\"{}\">\n{}\n</project_instructions>",
                name,
                body.trim_end()
            );
        }
    }
    let path = project_root.join("AGENTS.md");
    if let Err(e) = std::fs::write(&path, "") {
        tracing::warn!(error = %e, path = %path.display(), "cannot create AGENTS.md");
    }
    String::new()
}

/// Assemble the system prompt from segments and frozen variables.
pub async fn build_snapshot(
    store: &Store,
    cfg: &Config,
    project_id: &crate::model::ids::ProjectId,
    cwd: &Path,
    mcp_services: &[McpServiceBrief],
    extras: &[String],
) -> Result<PromptSnapshot, String> {
    let segments: Vec<PromptSegment> = store
        .assembly_segments(Some(project_id.as_str()))
        .await
        .map_err(|e| e.to_string())?;

    // Project state lives in the project root's `AGENTS.md`, not in the DB.
    let project_root: PathBuf = store
        .get_project(project_id)
        .await
        .map(|p| PathBuf::from(p.root))
        .unwrap_or_else(|_| cwd.to_path_buf());
    let agents_md = load_agents_md(&project_root);
    let vars = PromptVars {
        cwd: cwd.to_string_lossy().replace('\\', "/"),
        model: cfg.model.effective_model().to_string(),
        // Only MCP servers are listed here; built-in tools already ship in the
        // request's `tools` array.
        tools_list: build_tools_list(mcp_services),
        agents_md,
    };
    let mut system = assemble_sections(&segments, &vars).map_err(|e| e.to_string())?;
    for extra in extras {
        if !extra.trim().is_empty() {
            system.push(extra.trim().to_string());
        }
    }
    if system.is_empty() {
        system.push("你是运行在 EMA 中的编码助手。".into());
    }
    Ok(PromptSnapshot { system, vars })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::config::{ModelProvider, ModelParams};
    use crate::model::ids::ProjectId;
    use crate::model::skill::SkillInput;
    use std::collections::BTreeMap;

    fn provider(models: &[&str]) -> ModelProvider {
        ModelProvider {
            name: "Test".into(),
            base_url: "https://example.test/v1".into(),
            api_key: "secret".into(),
            has_key: false,
            models: models.iter().map(|m| m.to_string()).collect(),
            model_params: BTreeMap::<String, ModelParams>::new(),
        }
    }

    #[test]
    fn subagent_models_prefers_allowlist_and_falls_back_to_configured() {
        let mut cfg = Config::default();
        cfg.model.provider = "openai".into();
        cfg.model.model = "parent".into();
        cfg.model.providers.clear();
        cfg.model
            .providers
            .insert("openai".into(), provider(&["parent", "fast"]));
        assert_eq!(
            subagent_models(&cfg),
            vec!["openai/parent".to_string(), "openai/fast".to_string()]
        );
        cfg.subagents.allowed_models = vec!["openai/fast".into(), "other/remote".into()];
        assert_eq!(
            subagent_models(&cfg),
            vec!["openai/fast".to_string(), "other/remote".to_string()]
        );
    }

    #[tokio::test]
    async fn system_prompt_does_not_embed_skill_list() {
        let store = Store::open_in_memory().await.unwrap();
        store
            .create_skill(SkillInput {
                name: "secret-skill".into(),
                description: Some("must not be injected".into()),
                role: None,
                workflow: None,
                steps: None,
                prompt: "do it".into(),
                script: None,
                scripts: None,
                source: None,
                enabled: Some(true),
            })
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::default();
        let project = ProjectId::from_db(String::new());
        let snapshot = build_snapshot(&store, &cfg, &project, dir.path(), &[], &[])
            .await
            .unwrap();
        let text = snapshot.system_text();
        assert!(!text.contains("可用 skill（"));
        assert!(!text.contains("secret-skill"));
        assert!(text.contains("`skill`：加载可复用专业流程"));
    }
}
