//! Extract a market-style skill package (Agent Skills `SKILL.md` layout) into
//! EMA's structured skill fields: role, workflow, steps, prompt and scripts.

use crate::model::skill::SkillScript;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_MARKDOWN_BYTES: usize = 2 * 1024 * 1024;
const MAX_SCRIPT_FILES: usize = 64;
const MAX_SCRIPT_BYTES: usize = 256 * 1024;
const MAX_TOTAL_SCRIPT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedSkill {
    pub name: String,
    pub description: String,
    pub role: String,
    pub workflow: String,
    pub steps: Vec<String>,
    pub prompt: String,
    pub scripts: Vec<SkillScript>,
    pub source: Option<String>,
}

/// Extract from a local path: a directory containing `SKILL.md` or a single
/// markdown file.
pub fn extract_from_path(path: &Path, display_source: &str) -> Result<ExtractedSkill, String> {
    if !path.exists() {
        return Err(format!("skill source not found: {}", path.display()));
    }
    let (markdown, base_dir, name_hint) = if path.is_dir() {
        let candidates = ["SKILL.md", "skill.md", "Skill.md"];
        let md_path = candidates
            .iter()
            .map(|name| path.join(name))
            .find(|candidate| candidate.is_file())
            .ok_or_else(|| format!("no SKILL.md found in {}", path.display()))?;
        let text = read_text(&md_path)?;
        let hint = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("imported-skill")
            .to_string();
        (text, Some(path.to_path_buf()), hint)
    } else {
        let text = read_text(path)?;
        let hint = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("imported-skill")
            .to_string();
        (text, None, hint)
    };
    let mut extracted = extract_from_markdown(&markdown, &name_hint, display_source)?;
    if let Some(dir) = base_dir {
        collect_bundled_scripts(&dir, &mut extracted.scripts)?;
    }
    Ok(extracted)
}

/// Extract one skill from an in-memory package (e.g. a downloaded zip or a
/// GitHub tree): `files` maps package-relative paths to UTF-8 contents.
pub fn extract_from_package(
    files: &BTreeMap<String, String>,
    markdown_path: &str,
    display_source: &str,
) -> Result<ExtractedSkill, String> {
    let markdown = files
        .get(markdown_path)
        .ok_or_else(|| format!("package is missing {markdown_path}"))?;
    let root = markdown_path
        .rsplit_once('/')
        .map(|(dir, _)| format!("{dir}/"))
        .unwrap_or_default();
    let name_hint = if root.is_empty() {
        Path::new(markdown_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("imported-skill")
            .to_string()
    } else {
        root.trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("imported-skill")
            .to_string()
    };
    let mut extracted = extract_from_markdown(markdown, &name_hint, display_source)?;
    let mut total: usize = extracted.scripts.iter().map(|s| s.content.len()).sum();
    for (path, content) in files {
        let Some(rel) = path.strip_prefix(&root) else {
            continue;
        };
        if !rel.starts_with("scripts/") {
            continue;
        }
        if extracted.scripts.len() >= MAX_SCRIPT_FILES {
            break;
        }
        if content.len() > MAX_SCRIPT_BYTES {
            return Err(format!(
                "script {rel} is too large ({} bytes, limit {MAX_SCRIPT_BYTES})",
                content.len()
            ));
        }
        if content.trim().is_empty() {
            continue;
        }
        if total + content.len() > MAX_TOTAL_SCRIPT_BYTES {
            return Err(format!(
                "bundled scripts exceed {MAX_TOTAL_SCRIPT_BYTES} bytes"
            ));
        }
        total += content.len();
        extracted.scripts.push(SkillScript {
            name: rel.to_string(),
            path: rel.to_string(),
            content: content.clone(),
        });
    }
    Ok(extracted)
}

/// Extract every `SKILL.md` package found inside a zip archive.
pub fn extract_from_zip(bytes: &[u8], display_source: &str) -> Result<Vec<ExtractedSkill>, String> {
    let files = read_zip_text_files(bytes)?;
    let mut markdown_paths: Vec<String> = files
        .keys()
        .filter(|path| {
            path.rsplit('/')
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md"))
        })
        .cloned()
        .collect();
    if markdown_paths.is_empty() {
        return Err("zip package contains no SKILL.md".into());
    }
    markdown_paths.sort();
    let multiple = markdown_paths.len() > 1;
    let mut out = Vec::new();
    for path in markdown_paths {
        let source = if multiple {
            format!("{display_source}#{path}")
        } else {
            display_source.to_string()
        };
        out.push(extract_from_package(&files, &path, &source)?);
    }
    Ok(out)
}

const MAX_ZIP_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_ZIP_TOTAL_BYTES: usize = 8 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 512;

fn read_zip_text_files(bytes: &[u8]) -> Result<BTreeMap<String, String>, String> {
    if bytes.len() < 22 {
        return Err("invalid zip archive".into());
    }
    let eocd = (0..=bytes.len().saturating_sub(22))
        .rev()
        .take(65536)
        .find(|&i| bytes.get(i..i + 4) == Some(b"PK\x05\x06"))
        .ok_or_else(|| "invalid zip archive: missing end of central directory".to_string())?;
    let entry_count = u16_at(bytes, eocd + 10)? as usize;
    let cd_size = u32_at(bytes, eocd + 12)? as usize;
    let cd_offset = u32_at(bytes, eocd + 16)? as usize;
    if entry_count > MAX_ZIP_ENTRIES {
        return Err(format!(
            "zip archive has too many entries ({entry_count}, limit {MAX_ZIP_ENTRIES})"
        ));
    }
    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| "invalid zip central directory".to_string())?;
    if cd_end > bytes.len() {
        return Err("invalid zip central directory bounds".into());
    }
    let mut pos = cd_offset;
    let mut out = BTreeMap::new();
    let mut total = 0usize;
    for _ in 0..entry_count {
        if pos + 46 > bytes.len() || &bytes[pos..pos + 4] != b"PK\x01\x02" {
            return Err("invalid zip central directory entry".into());
        }
        let method = u16_at(bytes, pos + 10)?;
        let comp_size = u32_at(bytes, pos + 20)? as usize;
        let uncomp_size = u32_at(bytes, pos + 24)? as usize;
        let name_len = u16_at(bytes, pos + 28)? as usize;
        let extra_len = u16_at(bytes, pos + 30)? as usize;
        let comment_len = u16_at(bytes, pos + 32)? as usize;
        let local_offset = u32_at(bytes, pos + 42)? as usize;
        let name_start = pos + 46;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or_else(|| "invalid zip entry name".to_string())?;
        if name_end > bytes.len() {
            return Err("invalid zip entry name bounds".into());
        }
        let name = String::from_utf8_lossy(&bytes[name_start..name_end]).to_string();
        pos = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| "invalid zip entry bounds".to_string())?;
        if name.ends_with('/') {
            continue;
        }
        if uncomp_size > MAX_ZIP_FILE_BYTES {
            continue;
        }
        if total + uncomp_size > MAX_ZIP_TOTAL_BYTES {
            break;
        }
        if local_offset + 30 > bytes.len() || &bytes[local_offset..local_offset + 4] != b"PK\x03\x04" {
            return Err(format!("invalid local header for zip entry {name}"));
        }
        let local_name_len = u16_at(bytes, local_offset + 26)? as usize;
        let local_extra_len = u16_at(bytes, local_offset + 28)? as usize;
        let data_start = local_offset
            .checked_add(30)
            .and_then(|v| v.checked_add(local_name_len))
            .and_then(|v| v.checked_add(local_extra_len))
            .ok_or_else(|| format!("invalid data offset for zip entry {name}"))?;
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or_else(|| format!("invalid data size for zip entry {name}"))?;
        if data_end > bytes.len() {
            return Err(format!("truncated data for zip entry {name}"));
        }
        let data = &bytes[data_start..data_end];
        let decoded = match method {
            0 => data.to_vec(),
            8 => {
                let mut decoder = flate2::read::DeflateDecoder::new(data);
                let mut buf = Vec::with_capacity(uncomp_size.min(64 * 1024));
                decoder
                    .by_ref()
                    .take((MAX_ZIP_FILE_BYTES + 1) as u64)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("cannot inflate zip entry {name}: {e}"))?;
                if buf.len() > MAX_ZIP_FILE_BYTES {
                    return Err(format!("zip entry {name} exceeds size limit"));
                }
                buf
            }
            other => return Err(format!("unsupported zip compression method {other} for {name}")),
        };
        if decoded.len() > MAX_ZIP_FILE_BYTES {
            continue;
        }
        let Ok(text) = String::from_utf8(decoded) else {
            continue;
        };
        total += text.len();
        out.insert(name, text);
    }
    Ok(out)
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, String> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| "invalid zip offset".to_string())?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| "invalid zip offset".to_string())?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Extract from raw markdown text (used for local files and HTTP URLs).
pub fn extract_from_markdown(
    markdown: &str,
    name_hint: &str,
    display_source: &str,
) -> Result<ExtractedSkill, String> {
    if markdown.len() > MAX_MARKDOWN_BYTES {
        return Err(format!(
            "skill markdown is too large ({} bytes, limit {MAX_MARKDOWN_BYTES})",
            markdown.len()
        ));
    }
    let (front, body) = split_frontmatter(markdown);
    let body = body.trim();
    if body.is_empty() && front.description.is_none() {
        return Err("skill markdown is empty".into());
    }

    let lines: Vec<&str> = body.lines().collect();
    let headings = scan_headings(&lines);
    let mut role_parts: Vec<String> = Vec::new();
    let mut workflow_parts: Vec<String> = Vec::new();
    let mut workflow_split_parts: Vec<String> = Vec::new();
    let mut workflow_steps: Vec<String> = Vec::new();
    let mut explicit_steps: Vec<String> = Vec::new();
    let mut removed: Vec<(usize, usize)> = Vec::new();

    let mut index = 0;
    while index < headings.len() {
        let heading = &headings[index];
        if removed
            .iter()
            .any(|(start, end)| heading.line >= *start && heading.line < *end)
        {
            index += 1;
            continue;
        }
        let end = next_section_end(&headings, index, lines.len());
        let kind = classify_heading(&heading.title);
        if let Some(kind) = kind {
            let text = lines[heading.line + 1..end].join("\n");
            let text = text.trim().to_string();
            match kind {
                SectionKind::Role => {
                    if !text.is_empty() {
                        role_parts.push(text);
                    }
                    removed.push((heading.line, end));
                }
                SectionKind::Workflow => {
                    if !text.is_empty() {
                        workflow_parts.push(text.clone());
                        let (rest, extracted) = split_workflow_steps(&text);
                        if extracted.is_empty() {
                            workflow_split_parts.push(text);
                        } else {
                            workflow_steps.extend(extracted);
                            if !rest.is_empty() {
                                workflow_split_parts.push(rest);
                            }
                        }
                    }
                    removed.push((heading.line, end));
                }
                SectionKind::Steps => {
                    if !text.is_empty() {
                        explicit_steps.extend(parse_steps(&text));
                    }
                    removed.push((heading.line, end));
                }
            }
        }
        index += 1;
    }

    let role = role_parts.join("\n\n").trim().to_string();
    let (mut steps, workflow) = if explicit_steps.is_empty() {
        (
            workflow_steps,
            workflow_split_parts.join("\n\n").trim().to_string(),
        )
    } else {
        (
            explicit_steps,
            workflow_parts.join("\n\n").trim().to_string(),
        )
    };
    steps.retain(|step| !step.trim().is_empty());

    // Keep the parts of the markdown that were not extracted into structured
    // sections (guidelines, references, examples, etc.).
    let mut prompt_lines: Vec<&str> = Vec::new();
    for (line_no, line) in lines.iter().enumerate() {
        if removed
            .iter()
            .any(|(start, end)| line_no >= *start && line_no < *end)
        {
            continue;
        }
        prompt_lines.push(*line);
    }
    let prompt = collapse_blank_lines(&prompt_lines.join("\n"));

    let name = sanitize_name(front.name.as_deref().unwrap_or(name_hint));
    let description = front
        .description
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fallback_description(&prompt, body));

    let scripts = extract_inline_scripts(&lines);

    Ok(ExtractedSkill {
        name,
        description,
        role,
        workflow,
        steps,
        prompt,
        scripts,
        source: Some(display_source.to_string()),
    })
}

fn read_text(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if meta.len() as usize > MAX_MARKDOWN_BYTES {
        return Err(format!(
            "skill markdown is too large ({} bytes, limit {MAX_MARKDOWN_BYTES})",
            meta.len()
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8", path.display()))
}

struct Frontmatter {
    name: Option<String>,
    description: Option<String>,
}

fn split_frontmatter(text: &str) -> (Frontmatter, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut front = Frontmatter {
        name: None,
        description: None,
    };
    let normalized = text.replace("\r\n", "\n");
    if !normalized.starts_with("---\n") {
        return (front, text);
    }
    let rest = &normalized[4..];
    let Some(end) = rest.find("\n---") else {
        return (front, text);
    };
    let yaml = &rest[..end];
    let after = &rest[end + 4..];
    // Skip the rest of the closing delimiter line.
    let body = after.split_once('\n').map(|(_, b)| b).unwrap_or("");
    let mut current_key: Option<String> = None;
    for line in yaml.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(key) = current_key.as_deref() {
                if key == "name" || key == "description" {
                    let piece = line.trim();
                    if !piece.is_empty() {
                        let target = if key == "name" {
                            &mut front.name
                        } else {
                            &mut front.description
                        };
                        match target {
                            Some(existing) => {
                                if !existing.is_empty() {
                                    existing.push(' ');
                                }
                                existing.push_str(piece);
                            }
                            None => *target = Some(piece.to_string()),
                        }
                    }
                }
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            current_key = None;
            continue;
        };
        let key = key.trim().to_string();
        let value = value.trim();
        current_key = Some(key.clone());
        let value = if value == ">" || value == "|" {
            String::new()
        } else {
            unquote(value)
        };
        if key == "name" {
            front.name = Some(value);
        } else if key == "description" {
            front.description = Some(value);
        }
    }
    // `normalized` is owned, so return a leaked-free owned slice impossible
    // here; parse body separately from the original text below.
    let _ = body;
    // Recompute body from the original input to keep lifetimes simple.
    let body_start = find_body_start(text);
    (front, &text[body_start..])
}

fn find_body_start(text: &str) -> usize {
    let mut offset = 0usize;
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return 0;
    };
    if first.trim() != "---" {
        return 0;
    }
    offset += first.len();
    for line in lines {
        offset += line.len();
        if line.trim() == "---" {
            return offset;
        }
    }
    0
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        if (bytes[0] == b'"' && bytes[value.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[value.len() - 1] == b'\'')
        {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

#[derive(Debug, Clone)]
struct Heading {
    line: usize,
    level: usize,
    title: String,
}

fn scan_headings(lines: &[&str]) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut fence: Option<char> = None;
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if let Some(ch) = fence_marker(trimmed) {
            match fence {
                Some(open) if ch == open => fence = None,
                None => fence = Some(ch),
                _ => {}
            }
            continue;
        }
        if fence.is_some() {
            continue;
        }
        let hashes = trimmed.chars().take_while(|c| *c == '#').count();
        if hashes == 0 || hashes > 6 {
            continue;
        }
        let rest = &trimmed[hashes..];
        if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
            continue;
        }
        let title = rest.trim().trim_end_matches('#').trim().to_string();
        if title.is_empty() {
            continue;
        }
        out.push(Heading {
            line: idx,
            level: hashes,
            title,
        });
    }
    out
}

fn fence_marker(trimmed: &str) -> Option<char> {
    if trimmed.starts_with("```") {
        Some('`')
    } else if trimmed.starts_with("~~~") {
        Some('~')
    } else {
        None
    }
}

fn next_section_end(headings: &[Heading], index: usize, line_count: usize) -> usize {
    let level = headings[index].level;
    for next in headings.iter().skip(index + 1) {
        if next.level <= level {
            return next.line;
        }
    }
    line_count
}

enum SectionKind {
    Role,
    Workflow,
    Steps,
}

fn classify_heading(title: &str) -> Option<SectionKind> {
    let lower = title.to_lowercase();
    let clean = lower.trim_matches(|c: char| !c.is_alphanumeric() && !c.is_whitespace());
    let is_role = clean.contains("角色")
        || clean.contains("persona")
        || clean.contains("identity")
        || clean.contains("身份")
        || clean == "role"
        || clean.starts_with("role ")
        || clean.starts_with("role:")
        || clean.ends_with(" role");
    let is_steps = clean.contains("步骤")
        || clean.contains("step")
        || clean.contains("procedure")
        || clean.contains("checklist")
        || clean.contains("implementation order")
        || clean.contains("red-green-refactor")
        || clean.starts_with("phase ");
    let is_workflow = clean.contains("流程")
        || clean.contains("工作流")
        || clean.contains("过程")
        || clean.contains("workflow")
        || clean.contains("process")
        || clean.contains("pipeline")
        || clean.contains("pattern")
        || clean.contains("task loop")
        || clean.contains("conversation")
        || clean.contains("how it works")
        || clean.contains("phase");
    if is_role {
        Some(SectionKind::Role)
    } else if is_steps {
        Some(SectionKind::Steps)
    } else if is_workflow {
        Some(SectionKind::Workflow)
    } else {
        None
    }
}

fn parse_steps(text: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut fence: Option<char> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(ch) = fence_marker(trimmed) {
            match fence {
                Some(open) if ch == open => fence = None,
                None => fence = Some(ch),
                _ => {}
            }
            continue;
        }
        if fence.is_some() {
            continue;
        }
        if let Some(item) = strip_list_marker(trimmed) {
            let item = item.trim();
            if !item.is_empty() {
                items.push(item.to_string());
            }
        }
    }
    if items.is_empty() {
        for paragraph in text.split("\n\n") {
            let paragraph = paragraph.trim();
            if !paragraph.is_empty() {
                items.push(paragraph.to_string());
            }
        }
    }
    items
}

fn strip_list_marker(trimmed: &str) -> Option<&str> {
    for prefix in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &trimmed[digits..];
        if let Some(rest) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some(rest);
        }
        if let Some(rest) = rest.strip_prefix('、') {
            return Some(rest);
        }
    }
    None
}

fn split_workflow_steps(workflow: &str) -> (String, Vec<String>) {
    let mut steps = Vec::new();
    let mut rest = Vec::new();
    let mut fence: Option<char> = None;
    for line in workflow.lines() {
        let trimmed = line.trim_start();
        if let Some(ch) = fence_marker(trimmed) {
            match fence {
                Some(open) if ch == open => fence = None,
                None => fence = Some(ch),
                _ => {}
            }
            rest.push(line);
            continue;
        }
        if fence.is_none() {
            if let Some(item) = strip_list_marker(trimmed) {
                if !item.trim().is_empty() {
                    steps.push(item.trim().to_string());
                    continue;
                }
            }
        }
        rest.push(line);
    }
    let non_empty = workflow
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    // Only promote a workflow to steps when it is essentially a plain list.
    // Long workflows with nested headings or code blocks keep their structure.
    let has_structure = workflow
        .lines()
        .any(|line| line.trim_start().starts_with('#') || fence_marker(line.trim_start()).is_some());
    if has_structure || steps.len() < 2 || steps.len() * 2 < non_empty {
        return (workflow.to_string(), Vec::new());
    }
    (rest.join("\n").trim().to_string(), steps)
}

fn extract_inline_scripts(lines: &[&str]) -> Vec<SkillScript> {
    const KNOWN: &[&str] = &[
        "sh", "bash", "zsh", "shell", "fish", "python", "py", "node", "js", "javascript", "ts",
        "typescript", "ruby", "rb", "go", "golang", "rust", "rs", "powershell", "ps1", "sql",
        "lua", "perl", "php", "r", "swift", "kotlin", "java", "scala", "elixir", "erl",
        "dockerfile", "makefile",
    ];
    let mut out = Vec::new();
    let mut index = 0usize;
    let mut counter = 0usize;
    while index < lines.len() {
        let trimmed = lines[index].trim_start();
        let fence_char = if trimmed.starts_with("```") {
            Some('`')
        } else if trimmed.starts_with("~~~") {
            Some('~')
        } else {
            None
        };
        let Some(ch) = fence_char else {
            index += 1;
            continue;
        };
        let fence_len = trimmed.chars().take_while(|c| *c == ch).count();
        let info = trimmed[fence_len..].trim();
        let lang = info.split_whitespace().next().unwrap_or("").to_lowercase();
        index += 1;
        let start = index;
        let mut closed = false;
        while index < lines.len() {
            let candidate = lines[index].trim_start();
            let candidate_len = candidate.chars().take_while(|c| *c == ch).count();
            if candidate_len >= fence_len && candidate[candidate_len..].trim().is_empty() {
                closed = true;
                break;
            }
            index += 1;
        }
        let end = index;
        if closed {
            index += 1;
        }
        let known = KNOWN.contains(&lang.as_str());
        if !known {
            continue;
        }
        let content = lines[start..end].join("\n");
        if content.trim().is_empty() {
            continue;
        }
        counter += 1;
        let ext = match lang.as_str() {
            "bash" | "zsh" | "shell" | "fish" => "sh",
            "javascript" | "node" => "js",
            "typescript" => "ts",
            "python" => "py",
            "ruby" => "rb",
            "golang" => "go",
            "rust" => "rs",
            "powershell" => "ps1",
            "perl" => "pl",
            other => other,
        };
        out.push(SkillScript {
            name: format!("inline-{counter}.{ext}"),
            path: "SKILL.md".into(),
            content,
        });
    }
    out
}

fn collect_bundled_scripts(dir: &Path, scripts: &mut Vec<SkillScript>) -> Result<(), String> {
    let scripts_dir = dir.join("scripts");
    if !scripts_dir.is_dir() {
        return Ok(());
    }
    let mut files: Vec<PathBuf> = Vec::new();
    collect_files(&scripts_dir, &mut files, 0)?;
    files.sort();
    let mut total = scripts
        .iter()
        .map(|s| s.content.len())
        .sum::<usize>();
    for path in files {
        if scripts.len() >= MAX_SCRIPT_FILES {
            break;
        }
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.len() as usize > MAX_SCRIPT_BYTES {
            return Err(format!(
                "script {} is too large ({} bytes, limit {MAX_SCRIPT_BYTES})",
                path.display(),
                meta.len()
            ));
        }
        let bytes = std::fs::read(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let Ok(content) = String::from_utf8(bytes) else {
            continue;
        };
        if content.trim().is_empty() {
            continue;
        }
        if total + content.len() > MAX_TOTAL_SCRIPT_BYTES {
            return Err(format!(
                "bundled scripts exceed {MAX_TOTAL_SCRIPT_BYTES} bytes"
            ));
        }
        total += content.len();
        let rel = path
            .strip_prefix(dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        scripts.push(SkillScript {
            name: rel.clone(),
            path: rel,
            content,
        });
    }
    Ok(())
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) -> Result<(), String> {
    if depth > 4 || out.len() >= MAX_SCRIPT_FILES {
        return Ok(());
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            collect_files(&path, out, depth + 1)?;
        } else if meta.is_file() {
            out.push(path);
        }
        if out.len() >= MAX_SCRIPT_FILES {
            break;
        }
    }
    Ok(())
}

fn sanitize_name(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            last_dash = false;
        } else if ch == '-' || ch.is_whitespace() || ch == '/' || ch == '.' {
            if !out.is_empty() && !last_dash {
                out.push('-');
                last_dash = true;
            }
        }
    }
    let trimmed = out.trim_matches('-');
    let limited: String = trimmed.chars().take(64).collect();
    if limited.is_empty() {
        "imported-skill".into()
    } else {
        limited
    }
}

fn fallback_description(prompt: &str, body: &str) -> String {
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("```") {
            continue;
        }
        return line.chars().take(200).collect();
    }
    prompt.chars().take(200).collect()
}

fn collapse_blank_lines(text: &str) -> String {
    let mut out = String::new();
    let mut blank_run = 0usize;
    for line in text.lines() {
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_frontmatter_and_structured_sections() {
        let md = r#"---
name: deploy-flow
description: Deploy the app safely.
---

# Deploy Flow

## Role
You are a release engineer.

## Workflow
1. Build the project
2. Run tests
3. Publish

## Steps
- Verify the version
- Tag the release

## Guidelines
Never skip tests.

```bash
echo deploy
```
"#;
        let out = extract_from_markdown(md, "fallback", "memory").unwrap();
        assert_eq!(out.name, "deploy-flow");
        assert_eq!(out.description, "Deploy the app safely.");
        assert!(out.role.contains("release engineer"));
        assert!(out.workflow.contains("Build the project"));
        assert_eq!(
            out.steps,
            vec!["Verify the version".to_string(), "Tag the release".to_string()]
        );
        assert!(out.workflow.contains("Build the project"));
        assert!(out.prompt.contains("Never skip tests"));
        assert_eq!(out.scripts.len(), 1);
        assert_eq!(out.scripts[0].name, "inline-1.sh");
    }

    #[test]
    fn pulls_steps_from_workflow_when_no_steps_section() {
        let md = "# X\n\n## Workflow\n1. First\n2. Second\n\n## Notes\nkeep\n";
        let out = extract_from_markdown(md, "x", "memory").unwrap();
        assert_eq!(out.steps, vec!["First".to_string(), "Second".to_string()]);
        assert!(out.workflow.is_empty());
        assert!(out.prompt.contains("## Notes"));
    }

    #[test]
    fn extracts_bundled_scripts_and_chinese_headings() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(
            dir.path().join("SKILL.md"),
            "---\nname: cn-skill\ndescription: 测试\n---\n## 角色定义\n你是测试员。\n## 流程\n先检查再发布。\n## 步骤\n1. 检查\n2. 发布\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("scripts/run.sh"), "echo hi\n").unwrap();
        let out = extract_from_path(dir.path(), "test").unwrap();
        assert_eq!(out.name, "cn-skill");
        assert!(out.role.contains("测试员"));
        assert!(out.workflow.contains("先检查"));
        assert_eq!(out.steps, vec!["检查".to_string(), "发布".to_string()]);
        assert!(out.scripts.iter().any(|s| s.name == "scripts/run.sh"));
    }
    fn stored_zip(files: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, content) in files {
            let name = name.as_bytes();
            let data = content.as_bytes();
            let offset = out.len() as u32;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name);
            out.extend_from_slice(data);

            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name);
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn extracts_multiple_skills_from_zip() {
        let bytes = stored_zip(&[
            ("pkg/a/SKILL.md", "# A\n\n## Steps\n- one\n- two\n"),
            ("pkg/a/scripts/run.sh", "echo a\n"),
            ("pkg/b/SKILL.md", "# B\n\n## Role\nYou are B.\n"),
        ]);
        let out = extract_from_zip(&bytes, "https://example.test/skill.zip").unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].name, "a");
        assert_eq!(out[0].steps, vec!["one".to_string(), "two".to_string()]);
        assert_eq!(out[0].scripts.len(), 1);
        assert_eq!(out[0].source.as_deref(), Some("https://example.test/skill.zip#pkg/a/SKILL.md"));
        assert_eq!(out[1].name, "b");
        assert!(out[1].role.contains("You are B."));
    }

}
