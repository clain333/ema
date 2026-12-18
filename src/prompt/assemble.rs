//! System prompt assembly: ordered segments -> one byte-stable string per
//! `{"role":"system"}` message.
//!
//! Mirrors pi's `buildSystemPromptSections`: the preamble (empty tag) is
//! emitted verbatim, every tagged segment is wrapped in its XML tag. Segments
//! are not concatenated on the wire; each non-empty rendered segment is a
//! separate system message.

use crate::model::mcp::McpServiceBrief;
use crate::model::prompt::{tag_is_valid, PromptSegment};
use std::collections::BTreeSet;
use std::sync::OnceLock;

pub const MAX_PROMPT_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PromptError {
    #[error("unknown prompt variable: {{{name}}}")]
    UnknownVariable { name: String },
    #[error("invalid tag for segment {title}: {tag}")]
    InvalidTag { title: String, tag: String },
    #[error("prompt is {bytes} bytes, over the {limit} byte limit")]
    TooLarge { bytes: usize, limit: usize },
}

/// Values substituted into `{{name}}` placeholders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptVars {
    pub cwd: String,
    pub model: String,
    pub tools_list: String,
    pub agents_md: String,
}

impl PromptVars {
    fn get(&self, name: &str) -> Option<&str> {
        Some(match name {
            "cwd" => &self.cwd,
            "model" => &self.model,
            "tools_list" => &self.tools_list,
            "agents_md" => &self.agents_md,
            _ => return None,
        })
    }
}

pub const VARIABLES: [&str; 4] = ["cwd", "model", "tools_list", "agents_md"];

fn var_re() -> &'static Option<regex::Regex> {
    static RE: OnceLock<Option<regex::Regex>> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\{\{\s*([a-zA-Z0-9_]+)\s*\}\}").ok())
}

/// Names used by a segment, in first-appearance order.
pub fn variables_in(content: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    if let Some(re) = var_re().as_ref() {
        for cap in re.captures_iter(content) {
            if let Some(name) = cap.get(1) {
                let n = name.as_str().to_string();
                if seen.insert(n.clone()) {
                    out.push(n);
                }
            }
        }
    }
    out
}

/// Reject unknown variables before a segment is saved.
pub fn validate_variables(content: &str) -> Result<(), PromptError> {
    for name in variables_in(content) {
        if !VARIABLES.contains(&name.as_str()) {
            return Err(PromptError::UnknownVariable { name });
        }
    }
    Ok(())
}

fn render_vars(content: &str, vars: &PromptVars) -> Result<String, PromptError> {
    let Some(re) = var_re().as_ref() else {
        return Ok(content.to_string());
    };
    let mut err: Option<PromptError> = None;
    let rendered = re.replace_all(content, |caps: &regex::Captures<'_>| {
        let name = caps.get(1).map(|m| m.as_str()).unwrap_or_default();
        match vars.get(name) {
            Some(v) => v.to_string(),
            None => {
                if err.is_none() {
                    err = Some(PromptError::UnknownVariable {
                        name: name.to_string(),
                    });
                }
                String::new()
            }
        }
    });
    match err {
        Some(e) => Err(e),
        None => Ok(rendered.into_owned()),
    }
}

/// Render the ordered prompt segments. Each returned string becomes one
/// independent `{"role":"system"}` message in the request. Disabled segments
/// are skipped, empty rendered segments are omitted entirely.
pub fn assemble_sections(
    segments: &[PromptSegment],
    vars: &PromptVars,
) -> Result<Vec<String>, PromptError> {
    let mut ordered: Vec<&PromptSegment> = segments.iter().filter(|s| s.enabled).collect();
    ordered.sort_by(|a, b| {
        a.position
            .cmp(&b.position)
            .then_with(|| scope_rank(a).cmp(&scope_rank(b)))
            .then_with(|| a.id.as_str().cmp(b.id.as_str()))
    });

    let mut blocks: Vec<String> = Vec::new();
    for seg in ordered {
        if !seg.tag.is_empty() && !tag_is_valid(&seg.tag) {
            return Err(PromptError::InvalidTag {
                title: seg.title.clone(),
                tag: seg.tag.clone(),
            });
        }
        let rendered = render_vars(&seg.content, vars)?;
        let rendered = rendered.trim_matches('\n');
        if rendered.trim().is_empty() {
            continue;
        }
        if seg.tag.is_empty() {
            blocks.push(rendered.to_string());
        } else {
            blocks.push(format!("<{}>\n{rendered}\n</{}>", seg.tag, seg.tag));
        }
    }

    let text = blocks.join("\n\n");
    if text.len() > MAX_PROMPT_BYTES {
        return Err(PromptError::TooLarge {
            bytes: text.len(),
            limit: MAX_PROMPT_BYTES,
        });
    }
    Ok(blocks)
}

/// Flattened view used by the prompt editor preview and token estimates.
pub fn assemble(segments: &[PromptSegment], vars: &PromptVars) -> Result<String, PromptError> {
    Ok(assemble_sections(segments, vars)?.join("\n\n"))
}

fn scope_rank(s: &PromptSegment) -> u8 {
    if s.scope == "project" {
        0
    } else {
        1
    }
}

/// One line per MCP server: name, summary, tool count.
///
/// Built-in tools are deliberately absent. Their schemas already travel in the
/// request's `tools` array, so repeating them in the prompt only costs tokens
/// and lets the two copies drift apart. MCP tool schemas are absent too: the
/// prompt advertises the server and `toolbox` returns the schema on demand.
/// Longest service description kept in the tool list line.
const SERVICE_BRIEF_CHARS: usize = 200;

pub fn build_tools_list(services: &[McpServiceBrief]) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(services.len());
    for s in services {
        let intro = if s.description.trim().is_empty() {
            format!(
                "未填写介绍，用 toolbox tools server={} 查看它提供哪些工具",
                s.name
            )
        } else {
            let mut flat = s
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            // One line per server: a long description must not crowd out the
            // tool list, and the schema is fetched later anyway.
            if flat.chars().count() > SERVICE_BRIEF_CHARS {
                flat = flat.chars().take(SERVICE_BRIEF_CHARS).collect();
                flat.push('…');
            }
            format!("{flat}。用 toolbox 查看工具清单与用法")
        };
        lines.push(format!(
            "- MCP 服务 {}（{} 个工具）：{}",
            s.name, s.tool_count, intro
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::SegmentId;

    fn seg(pos: i64, title: &str, tag: &str, content: &str) -> PromptSegment {
        PromptSegment {
            id: SegmentId::new(),
            scope: "global".into(),
            project_id: String::new(),
            position: pos,
            title: title.into(),
            tag: tag.into(),
            content: content.into(),
            enabled: true,
            builtin: true,
            locked: false,
            updated_at: 0,
        }
    }

    fn vars() -> PromptVars {
        PromptVars {
            cwd: "/work".into(),
            model: "m1".into(),
            tools_list: "- read: read files".into(),
            agents_md: String::new(),
        }
    }

    #[test]
    fn preamble_is_unwrapped() {
        let segs = vec![
            seg(10, "preamble", "", "hello {{cwd}}"),
            seg(20, "rules", "rules", "- be nice"),
        ];
        let text = assemble(&segs, &vars()).unwrap();
        assert_eq!(text, "hello /work\n\n<rules>\n- be nice\n</rules>");
    }

    #[test]
    fn mcp_services_are_one_line_each_without_schemas() {
        let long = "x".repeat(SERVICE_BRIEF_CHARS + 50);
        let services = vec![
            McpServiceBrief {
                name: "js-reverse".into(),
                description: "浏览器逆向：抓包与调试".into(),
                tool_count: 24,
            },
            McpServiceBrief {
                name: "quiet".into(),
                description: String::new(),
                tool_count: 1,
            },
            McpServiceBrief {
                name: "verbose".into(),
                description: long,
                tool_count: 2,
            },
        ];
        let list = build_tools_list(&services);
        // Built-in tools are not repeated here: they already travel in `tools`.
        assert!(!list.contains("- read"));
        assert!(list.contains("- MCP 服务 js-reverse（24 个工具）：浏览器逆向：抓包与调试。用 toolbox 查看工具清单与用法"));
        // No description: the model is told how to look the catalog up.
        assert!(list
            .contains("- MCP 服务 quiet（1 个工具）：未填写介绍，用 toolbox tools server=quiet"));
        // Long descriptions are truncated so they cannot crowd the list out.
        assert!(list.contains('…'));
        assert!(!list.contains(&"x".repeat(SERVICE_BRIEF_CHARS + 1)));
        // No MCP servers: the variable renders empty, so the segment drops out.
        assert!(build_tools_list(&[]).is_empty());
    }

    #[test]
    fn preamble_is_unwrapped_even_when_not_first() {
        let segs = vec![
            seg(10, "tools", "tools", "{{tools_list}}"),
            seg(20, "preamble", "", "hello {{cwd}}"),
        ];
        let text = assemble(&segs, &vars()).unwrap();
        assert_eq!(text, "<tools>\n- read: read files\n</tools>\n\nhello /work");
    }

    #[test]
    fn every_segment_is_a_separate_system_message() {
        let segs = vec![
            seg(10, "preamble", "", "hello {{cwd}}"),
            seg(20, "rules", "rules", "- be nice"),
            seg(30, "empty", "empty", "{{agents_md}}"),
        ];
        let sections = assemble_sections(&segs, &vars()).unwrap();
        assert_eq!(
            sections,
            vec![
                "hello /work".to_string(),
                "<rules>\n- be nice\n</rules>".to_string()
            ]
        );
    }

    #[test]
    fn empty_segments_are_omitted() {
        let segs = vec![
            seg(10, "preamble", "", "hello"),
            seg(50, "agents", "agents_md", "{{agents_md}}"),
        ];
        assert_eq!(assemble(&segs, &vars()).unwrap(), "hello");
    }

    #[test]
    fn disabled_segments_are_skipped() {
        let mut s = seg(20, "rules", "rules", "- be nice");
        s.enabled = false;
        let segs = vec![seg(10, "preamble", "", "hello"), s];
        assert_eq!(assemble(&segs, &vars()).unwrap(), "hello");
    }

    #[test]
    fn unknown_vars_are_errors() {
        let segs = vec![seg(10, "preamble", "", "hi {{nope}}")];
        assert_eq!(
            assemble(&segs, &vars()),
            Err(PromptError::UnknownVariable {
                name: "nope".into()
            })
        );
        assert!(validate_variables("{{cwd}}").is_ok());
        assert!(validate_variables("{{agents_md}}").is_ok());
        assert!(validate_variables("{{nope}}").is_err());
        assert!(validate_variables("{{nope}}").is_err());
        assert!(validate_variables("{{rules}}").is_err());
        assert!(validate_variables("{{date}}").is_err());
    }

    #[test]
    fn project_segments_win_ties() {
        let mut g = seg(20, "g", "g", "global");
        g.scope = "global".into();
        let mut p = seg(20, "p", "p", "project");
        p.scope = "project".into();
        let text = assemble(&[g, p], &vars()).unwrap();
        assert!(text.find("<p>").unwrap() < text.find("<g>").unwrap());
    }

    #[test]
    fn byte_stable() {
        let segs = vec![
            seg(10, "preamble", "", "hello"),
            seg(20, "ctx", "agents_md", "{{agents_md}}"),
        ];
        let a = assemble(&segs, &vars()).unwrap();
        let b = assemble(&segs, &vars()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn default_segments_cover_definition_and_builtin_tools() {
        use crate::model::prompt::{DEFAULT_BUILTIN_TOOLS, DEFAULT_DEFINITION};
        // Merged definition: main/sub-agent roles, scheduling and boundaries.
        assert!(DEFAULT_DEFINITION.contains("子agent"));
        assert!(DEFAULT_DEFINITION.contains("主agent"));
        assert!(DEFAULT_DEFINITION.contains("回答"));
        assert!(DEFAULT_DEFINITION.contains("agent spawn"));
        assert!(DEFAULT_DEFINITION.contains("agent result"));
        assert!(DEFAULT_DEFINITION.contains("任务单"));
        assert!(DEFAULT_DEFINITION.contains("拆小派发"));
        assert!(DEFAULT_DEFINITION.contains("上下文"));
        // Safety, approval and AGENTS.md conventions are merged in too.
        assert!(DEFAULT_DEFINITION.contains("只做用户要求的事"));
        assert!(DEFAULT_DEFINITION.contains("工作目录"));
        assert!(DEFAULT_DEFINITION.contains("密钥"));
        assert!(DEFAULT_DEFINITION.contains("破坏性操作"));
        assert!(DEFAULT_DEFINITION.contains("护栏"));
        assert!(DEFAULT_DEFINITION.contains("AGENTS.md"));
        assert!(DEFAULT_DEFINITION.contains("先用 bash 查看再更新"));
        assert!(DEFAULT_DEFINITION.contains("本次变更涉及的文件与操作同步记录到 AGENTS.md"));
        assert!(DEFAULT_DEFINITION.contains("复杂任务或项目"));
        assert!(DEFAULT_DEFINITION.contains("主动用 agent spawn 派发子agent"));
        assert!(DEFAULT_DEFINITION.contains("典型场景"));
        // Built-in tool introduction and MCP tool loading.
        assert!(DEFAULT_BUILTIN_TOOLS.contains("内置工具"));
        for tool in ["bash", "agent", "toolbox", "skill"] {
            assert!(DEFAULT_BUILTIN_TOOLS.contains(&format!("  - {tool}：")));
        }
        assert!(DEFAULT_BUILTIN_TOOLS.contains("MCP"));
        assert!(DEFAULT_BUILTIN_TOOLS.contains("servers / tools / describe"));
        assert!(DEFAULT_BUILTIN_TOOLS.contains("只能通过 skill 工具获取"));
        assert!(!DEFAULT_BUILTIN_TOOLS.contains("可用 skill（"));
        for text in [DEFAULT_DEFINITION, DEFAULT_BUILTIN_TOOLS] {
            assert!(!text.contains("memory"));
            assert!(!text.contains("记忆"));
            assert!(!text.contains("{{"));
            assert!(!text.trim().is_empty());
        }
    }
}
