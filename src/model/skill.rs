//! Skill DTOs: reusable prompts plus optional extracted workflow, role,
//! steps and scripts managed by the built-in `skill` tool and the
//! settings/workspace UI.

use crate::model::ids::SkillId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One bundled or inline script extracted from a skill package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillScript {
    /// Display name, usually the relative path (`scripts/run.sh`) or
    /// `inline-1.sh` for a fenced code block in SKILL.md.
    pub name: String,
    /// Source path inside the package, or `SKILL.md` for inline snippets.
    #[serde(default)]
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skill {
    pub id: SkillId,
    pub name: String,
    pub description: String,
    /// Extracted role definition (角色定义).
    #[serde(default)]
    pub role: String,
    /// Extracted workflow description (流程).
    #[serde(default)]
    pub workflow: String,
    /// Extracted ordered steps (步骤).
    #[serde(default)]
    pub steps: Vec<String>,
    /// Main instructions / prompt body.
    pub prompt: String,
    /// Legacy single script kept for compatibility with older skills.
    #[serde(default)]
    pub script: Option<String>,
    /// Extracted bundled and inline scripts.
    #[serde(default)]
    pub scripts: Vec<SkillScript>,
    /// Import source path or URL, when imported from an external skill.
    #[serde(default)]
    pub source: Option<String>,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillInput {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub workflow: Option<String>,
    #[serde(default)]
    pub steps: Option<Vec<String>>,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub script: Option<String>,
    #[serde(default)]
    pub scripts: Option<Vec<SkillScript>>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchSkillInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub workflow: Option<String>,
    #[serde(default)]
    pub steps: Option<Vec<String>>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default, deserialize_with = "crate::model::deserialize_present")]
    pub script: Option<Option<String>>,
    #[serde(default)]
    pub scripts: Option<Vec<SkillScript>>,
    #[serde(default, deserialize_with = "crate::model::deserialize_present")]
    pub source: Option<Option<String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

impl Skill {
    /// Render the skill for a main or sub agent prompt. Structured sections
    /// are emitted in order and scripts are appended as fenced blocks.
    pub fn render_for_prompt(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("# Skill: {}\n", self.name));
        if !self.description.trim().is_empty() {
            out.push_str(&format!("说明：{}\n", self.description.trim()));
        }
        if !self.role.trim().is_empty() {
            out.push_str("\n## 角色\n");
            out.push_str(self.role.trim());
            out.push('\n');
        }
        if !self.workflow.trim().is_empty() {
            out.push_str("\n## 流程\n");
            out.push_str(self.workflow.trim());
            out.push('\n');
        }
        if !self.steps.is_empty() {
            out.push_str("\n## 步骤\n");
            for (index, step) in self.steps.iter().enumerate() {
                let step = step.trim();
                if step.is_empty() {
                    continue;
                }
                out.push_str(&format!("{}. {}\n", index + 1, step));
            }
        }
        if !self.prompt.trim().is_empty() {
            out.push_str("\n## 提示词\n");
            out.push_str(self.prompt.trim());
            out.push('\n');
        }
        let mut rendered: Vec<(String, &str)> = Vec::new();
        let mut seen: Vec<&str> = Vec::new();
        for script in &self.scripts {
            let content = script.content.trim();
            if content.is_empty() || seen.contains(&content) {
                continue;
            }
            seen.push(content);
            let label = if !script.name.trim().is_empty() {
                script.name.trim()
            } else if !script.path.trim().is_empty() {
                script.path.trim()
            } else {
                "script"
            };
            rendered.push((label.to_string(), content));
        }
        if let Some(legacy) = self.script.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if !seen.contains(&legacy) {
                rendered.push(("script".into(), legacy));
            }
        }
        if !rendered.is_empty() {
            out.push_str("\n## 脚本\n");
            for (label, content) in rendered {
                out.push_str(&format!("### {label}\n```\n{content}\n```\n"));
            }
        }
        out
    }
}
