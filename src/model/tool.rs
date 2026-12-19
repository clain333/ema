//! Tool metadata shared between `tools`, `policy` and the HTTP layer.

use crate::model::message::estimate_tokens;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Read,
    Write,
    Exec,
}

impl Effect {
    pub fn as_str(self) -> &'static str {
        match self {
            Effect::Read => "read",
            Effect::Write => "write",
            Effect::Exec => "exec",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "read" => Some(Effect::Read),
            "write" => Some(Effect::Write),
            "exec" => Some(Effect::Exec),
            _ => None,
        }
    }

    /// When two effects are combined (e.g. an unknown tool), take the most
    /// conservative one.
    pub fn most_restrictive(self, other: Effect) -> Effect {
        fn rank(e: Effect) -> u8 {
            match e {
                Effect::Read => 0,
                Effect::Write => 1,
                Effect::Exec => 2,
            }
        }
        if rank(self) >= rank(other) {
            self
        } else {
            other
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    Parallel,
    Sequential,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub output: String,
    pub ok: bool,
    pub duration_ms: u64,
    /// Effective timeout for this call (0 when the tool was never executed).
    #[serde(default)]
    pub timeout_ms: u64,
}

impl ToolResult {
    pub fn ok(output: impl Into<String>, duration_ms: u64) -> Self {
        Self {
            output: output.into(),
            ok: true,
            duration_ms,
            timeout_ms: 0,
        }
    }

    pub fn err(output: impl Into<String>, duration_ms: u64) -> Self {
        Self {
            output: output.into(),
            ok: false,
            duration_ms,
            timeout_ms: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    pub prompt_snippet: String,
    pub parameters: serde_json::Value,
    pub execution_mode: ExecutionMode,
    pub effect: Effect,
    pub enabled: bool,
    pub source: ToolSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSource {
    Builtin,
    Mcp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolLimits {
    pub max_output_bytes: usize,
    pub read_max_lines: usize,
    pub read_max_bytes: usize,
    pub bash_timeout_ms: u64,
}

impl Default for ToolLimits {
    fn default() -> Self {
        Self {
            max_output_bytes: 0,
            read_max_lines: 2000,
            read_max_bytes: 262_144,
            bash_timeout_ms: 600_000,
        }
    }
}

/// Truncate tool output to `max` bytes, appending a marker. `max == 0` means
/// unlimited and leaves the output untouched.
pub fn truncate_output(s: &mut String, max: usize) {
    if max == 0 || s.len() <= max {
        return;
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    let removed = s.len() - cut;
    s.truncate(cut);
    s.push_str(&format!("\n[truncated {removed} bytes]"));
}

/// Build the stable model-facing preview for a tool output. Returns `None`
/// when the output is already within the token budget. Long outputs keep a
/// UTF-8-safe head and tail around an explicit truncation marker.
pub fn prompt_output_preview(output: &str, max_tokens: usize) -> Option<String> {
    if estimate_tokens(output) <= max_tokens {
        return None;
    }
    let build = |kept_bytes: usize| -> String {
        let head_budget = kept_bytes.saturating_mul(55) / 100;
        let tail_budget = kept_bytes.saturating_sub(head_budget);
        let head_end = floor_boundary(output, head_budget.min(output.len()));
        let mut tail_start = output.len().saturating_sub(tail_budget);
        while tail_start < output.len() && !output.is_char_boundary(tail_start) {
            tail_start += 1;
        }
        if tail_start < head_end {
            tail_start = head_end;
        }
        let omitted = &output[head_end..tail_start];
        let omitted_tokens = estimate_tokens(omitted);
        let omitted_bytes = omitted.len();
        format!(
            "{}\n...[output truncated: omitted {omitted_tokens} tokens / {omitted_bytes} bytes; rerun with a narrower command or use read offset/limit]...\n{}",
            &output[..head_end],
            &output[tail_start..]
        )
    };
    // Binary-search the largest kept byte budget whose preview stays within
    // the requested token budget. The marker itself may exceed tiny budgets;
    // in that case keep only the marker.
    let mut lo = 0usize;
    let mut hi = output.len();
    let mut best = build(0);
    if estimate_tokens(&best) <= max_tokens {
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            let candidate = build(mid);
            if estimate_tokens(&candidate) <= max_tokens {
                lo = mid;
                best = candidate;
            } else {
                hi = mid - 1;
            }
        }
    }
    Some(best)
}

fn floor_boundary(s: &str, mut idx: usize) -> usize {
    if idx > s.len() {
        idx = s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Canonical MCP tool name: `mcp__<server>__<tool>`, sanitized to ASCII
/// identifier characters and capped at 64 bytes. This is the only
/// implementation; `mcp::tool_name` delegates here.
pub fn mcp_tool_name(server: &str, tool: &str, server_id: &str) -> String {
    let clean = |s: &str| {
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect::<String>()
    };
    let server = clean(server);
    let tool = clean(tool);
    let full = format!("mcp__{server}__{tool}");
    if full.len() <= 64 {
        return full;
    }
    // Keep the tool name intact and truncate the server part.
    let suffix = format!("__{tool}");
    let keep = 64usize.saturating_sub(5 + suffix.len()); // "mcp__" + suffix
    if keep >= 6 {
        let cut = floor_boundary(&server, keep);
        let candidate = format!("mcp__{}{suffix}", &server[..cut]);
        if candidate.len() <= 64 {
            return candidate;
        }
    }
    // The tool name alone is too long. Keep a short server prefix (falling
    // back to the stored server id) and truncate the tool to fit.
    let clean_id = clean(server_id);
    let prefix: String = clean_id.chars().take(6).collect();
    let head = format!("mcp__{prefix}__");
    let room = 64usize.saturating_sub(head.len());
    let cut = floor_boundary(&tool, room);
    format!("{head}{}", &tool[..cut])
}

pub fn parse_mcp_tool_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("mcp__")?;
    let (server, tool) = rest.split_once("__")?;
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    Some((server, tool))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_keeps_utf8_boundaries() {
        let mut s = "aé".repeat(10);
        truncate_output(&mut s, 7);
        assert!(s.contains("[truncated"));
        assert!(s.is_char_boundary(0));
    }

    #[test]
    fn zero_limit_means_unlimited() {
        let original = "x".repeat(10_000);
        let mut s = original.clone();
        truncate_output(&mut s, 0);
        assert_eq!(s, original);
    }

    #[test]
    fn mcp_names_are_short() {
        let long = "s".repeat(80);
        let n = mcp_tool_name(&long, "do_thing", "abcdef123456");
        assert!(n.len() <= 64, "{n}");
        assert!(n.ends_with("__do_thing"));
        assert_eq!(parse_mcp_tool_name(&n).map(|(_, t)| t), Some("do_thing"));
    }

    #[test]
    fn prompt_preview_keeps_short_output_unchanged() {
        let short = "hello world";
        assert_eq!(prompt_output_preview(short, 8192), None);
    }

    #[test]
    fn prompt_preview_keeps_head_and_tail_with_marker() {
        let mut text = String::from("HEAD_MARK\n");
        text.push_str(&"middle ".repeat(5000));
        text.push_str("\nTAIL_MARK");
        let preview = prompt_output_preview(&text, 128).expect("should truncate");
        assert!(preview.starts_with("HEAD_MARK"));
        assert!(preview.ends_with("TAIL_MARK"));
        assert!(preview.contains("[output truncated: omitted"));
        assert!(preview.len() < text.len());
        assert!(estimate_tokens(&preview) <= 128);
    }

    #[test]
    fn prompt_preview_is_utf8_safe_and_deterministic() {
        let text = "界".repeat(10_000);
        let first = prompt_output_preview(&text, 64).expect("should truncate");
        let second = prompt_output_preview(&text, 64).expect("should truncate");
        assert_eq!(first, second);
        assert!(first.contains("[output truncated: omitted"));
        // The marker alone may exceed a tiny budget; it is still valid UTF-8.
        let tiny = prompt_output_preview(&text, 1).expect("should truncate");
        assert!(tiny.contains("[output truncated: omitted"));
    }

    #[test]
    fn effect_restrictive() {
        assert_eq!(Effect::Read.most_restrictive(Effect::Exec), Effect::Exec);
    }
}
