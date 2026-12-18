//! skill: manage reusable skills (prompt, role, workflow, steps and scripts)
//! and import market-style SKILL.md packages.

use super::args::SkillArgs;
use super::skill_import::{
    extract_from_markdown, extract_from_package, extract_from_path, extract_from_zip, ExtractedSkill,
};
use super::{schema, Tool, ToolContext};
use crate::model::skill::{PatchSkillInput, Skill, SkillInput};
use crate::model::tool::{Effect, ExecutionMode, ToolResult};
use futures::future::BoxFuture;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_REMOTE_MARKDOWN_BYTES: usize = 2 * 1024 * 1024;
const MAX_REMOTE_ARCHIVE_BYTES: usize = 8 * 1024 * 1024;

pub struct SkillTool;

/// A skill is enabled for this run when the workspace sets an explicit list
/// containing its name, or (when inheriting) when the skill itself is enabled.
fn skill_enabled(ctx: &ToolContext, skill: &Skill) -> bool {
    match &ctx.skills_enabled {
        Some(names) => names.iter().any(|name| name == &skill.name),
        None => skill.enabled,
    }
}

impl Tool for SkillTool {
    fn name(&self) -> &'static str {
        "skill"
    }

    fn description(&self) -> &'static str {
        "管理可复用的 skill（提示词 + 角色定义/流程/步骤 + 可选脚本）。op=list 列出所有 skill；op=get 按名称返回完整内容；op=use 按名称加载 skill 到当前上下文；op=add 手动新增；op=import 从外部市场 skill（本地 SKILL.md 目录/文件或 http(s) URL）提取角色、流程、步骤、提示词和脚本并保存，可用 name/description/enabled/overwrite 覆盖。主agent可直接 use，派发子agent时可在 agent spawn 的 skills 参数中传入名称；子agent可用的 skill 范围继承当前工作区设置。"
    }

    fn prompt_snippet(&self) -> &'static str {
        "skill：管理可复用 skill。list 列出、get 查看、use 加载到当前上下文、add 手动新增、import 从本地/远程 SKILL.md 提取角色/流程/步骤/提示词/脚本（source、name?、description?、overwrite?）。"
    }

    fn parameters(&self) -> serde_json::Value {
        schema::<SkillArgs>()
    }

    fn execution_mode(&self) -> ExecutionMode {
        ExecutionMode::Parallel
    }

    fn effect(&self, args: &serde_json::Value) -> Effect {
        match serde_json::from_value::<SkillArgs>(args.clone()) {
            Ok(a) if a.is_read_only() => Effect::Read,
            _ => Effect::Write,
        }
    }

    fn run<'a>(
        &'a self,
        args: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let start = Instant::now();
            if ctx.cancelled() {
                return ToolResult::err("canceled", 0);
            }
            let args: SkillArgs = match serde_json::from_value(args) {
                Ok(a) => a,
                Err(e) => return ToolResult::err(format!("invalid tool arguments: {e}"), 0),
            };
            let ms = |start: Instant| start.elapsed().as_millis() as u64;
            match args {
                SkillArgs::List {} => match ctx.store.list_skills().await {
                    Ok(skills) => {
                        let items: Vec<serde_json::Value> = skills
                            .iter()
                            .map(|s| {
                                json!({
                                    "name": s.name,
                                    "description": s.description,
                                    "enabled": skill_enabled(ctx, s),
                                    "has_script": s.script.as_deref().is_some_and(|x| !x.trim().is_empty())
                                        || !s.scripts.is_empty(),
                                    "steps": s.steps.len(),
                                    "scripts": s.scripts.len(),
                                    "has_role": !s.role.trim().is_empty(),
                                    "has_workflow": !s.workflow.trim().is_empty(),
                                    "source": s.source,
                                })
                            })
                            .collect();
                        ToolResult::ok(json!({ "skills": items }).to_string(), ms(start))
                    }
                    Err(e) => ToolResult::err(e.to_string(), ms(start)),
                },
                SkillArgs::Get { name } => match ctx.store.get_skill_by_name(&name).await {
                    Ok(Some(skill)) => ToolResult::ok(
                        json!({
                            "id": skill.id,
                            "name": skill.name,
                            "description": skill.description,
                            "role": skill.role,
                            "workflow": skill.workflow,
                            "steps": skill.steps,
                            "prompt": skill.prompt,
                            "script": skill.script,
                            "scripts": skill.scripts,
                            "source": skill.source,
                            "enabled": skill_enabled(ctx, &skill),
                        })
                        .to_string(),
                        ms(start),
                    ),
                    Ok(None) => ToolResult::err(format!("unknown skill: {name}"), ms(start)),
                    Err(e) => ToolResult::err(e.to_string(), ms(start)),
                },
                SkillArgs::Use { name } => match ctx.store.get_skill_by_name(&name).await {
                    Ok(Some(skill)) if skill_enabled(ctx, &skill) => {
                        ToolResult::ok(skill.render_for_prompt(), ms(start))
                    }
                    Ok(Some(_)) => {
                        ToolResult::err(format!("skill is disabled: {name}"), ms(start))
                    }
                    Ok(None) => ToolResult::err(format!("unknown skill: {name}"), ms(start)),
                    Err(e) => ToolResult::err(e.to_string(), ms(start)),
                },
                SkillArgs::Add {
                    name,
                    description,
                    role,
                    workflow,
                    steps,
                    prompt,
                    script,
                    scripts,
                    source,
                    enabled,
                } => {
                    let input = SkillInput {
                        name,
                        description,
                        role,
                        workflow,
                        steps,
                        prompt,
                        script,
                        scripts,
                        source,
                        enabled,
                    };
                    match ctx.store.create_skill(input).await {
                        Ok(skill) => ToolResult::ok(
                            json!({
                                "id": skill.id,
                                "name": skill.name,
                                "enabled": skill.enabled,
                            })
                            .to_string(),
                            ms(start),
                        ),
                        Err(e) => ToolResult::err(e.to_string(), ms(start)),
                    }
                }
                SkillArgs::Import {
                    source,
                    name,
                    description,
                    enabled,
                    overwrite,
                } => {
                    let extracted_list = match load_extracted_many(&source, ctx).await {
                        Ok(x) => x,
                        Err(e) => return ToolResult::err(e, ms(start)),
                    };
                    let multi = extracted_list.len() > 1;
                    if multi && (name.is_some() || description.is_some()) {
                        return ToolResult::err(
                            "multiple skills found in source; pass name/description only when importing a single skill".to_string(),
                            ms(start),
                        );
                    }
                    let enabled = enabled.unwrap_or(true);
                    let overwrite = overwrite.unwrap_or(false);
                    let mut imported: Vec<serde_json::Value> = Vec::new();
                    let mut failed: Vec<serde_json::Value> = Vec::new();
                    for extracted in extracted_list {
                        let skill_name = name
                            .clone()
                            .unwrap_or_else(|| extracted.name.clone());
                        let skill_description = description
                            .clone()
                            .unwrap_or_else(|| extracted.description.clone());
                        let existing = match ctx.store.get_skill_by_name(&skill_name).await {
                            Ok(v) => v,
                            Err(e) => {
                                if multi {
                                    failed.push(json!({"name": skill_name, "error": e.to_string()}));
                                    continue;
                                }
                                return ToolResult::err(e.to_string(), ms(start));
                            }
                        };
                        if existing.is_some() && !overwrite {
                            let msg = format!(
                                "skill already exists: {skill_name} (pass overwrite=true to replace)"
                            );
                            if multi {
                                failed.push(json!({"name": skill_name, "error": msg}));
                                continue;
                            }
                            return ToolResult::err(msg, ms(start));
                        }
                        let saved = if let Some(existing) = existing {
                            let patch = PatchSkillInput {
                                name: Some(skill_name.clone()),
                                description: Some(skill_description),
                                role: Some(extracted.role),
                                workflow: Some(extracted.workflow),
                                steps: Some(extracted.steps),
                                prompt: Some(extracted.prompt),
                                script: Some(None),
                                scripts: Some(extracted.scripts),
                                source: Some(extracted.source),
                                enabled: Some(enabled),
                            };
                            ctx.store.patch_skill(&existing.id, patch).await
                        } else {
                            let input = SkillInput {
                                name: skill_name.clone(),
                                description: Some(skill_description),
                                role: Some(extracted.role),
                                workflow: Some(extracted.workflow),
                                steps: Some(extracted.steps),
                                prompt: extracted.prompt,
                                script: None,
                                scripts: Some(extracted.scripts),
                                source: extracted.source,
                                enabled: Some(enabled),
                            };
                            ctx.store.create_skill(input).await
                        };
                        match saved {
                            Ok(skill) => {
                                let summary = json!({
                                    "id": skill.id,
                                    "name": skill.name,
                                    "description": skill.description,
                                    "role": skill.role,
                                    "workflow": skill.workflow,
                                    "steps": skill.steps,
                                    "scripts": skill.scripts.iter().map(|s| json!({
                                        "name": s.name,
                                        "path": s.path,
                                        "bytes": s.content.len(),
                                    })).collect::<Vec<_>>(),
                                    "source": skill.source,
                                    "enabled": skill.enabled,
                                    "overwritten": overwrite,
                                });
                                imported.push(summary);
                            }
                            Err(e) => {
                                if multi {
                                    failed.push(json!({"name": skill_name, "error": e.to_string()}));
                                } else {
                                    return ToolResult::err(e.to_string(), ms(start));
                                }
                            }
                        }
                    }
                    if imported.is_empty() {
                        return ToolResult::err(
                            json!({"error": "no skills imported", "failed": failed}).to_string(),
                            ms(start),
                        );
                    }
                    if multi {
                        ToolResult::ok(
                            json!({
                                "count": imported.len(),
                                "imported": imported,
                                "failed": failed,
                            })
                            .to_string(),
                            ms(start),
                        )
                    } else {
                        ToolResult::ok(
                            imported.into_iter().next().unwrap_or_default().to_string(),
                            ms(start),
                        )
                    }
                }
            }
        })
    }
}

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .user_agent("ema-skill-import")
        .build()
        .map_err(|e| format!("cannot build http client: {e}"))
}

async fn fetch_bytes(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("cannot fetch {url}: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "cannot fetch {url}: HTTP {}",
            response.status()
        ));
    }
    if let Some(len) = response.content_length() {
        if len as usize > max_bytes {
            return Err(format!(
                "remote file {url} is too large ({len} bytes, limit {max_bytes})"
            ));
        }
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("cannot read {url}: {e}"))?;
    if bytes.len() > max_bytes {
        return Err(format!(
            "remote file {url} is too large ({} bytes, limit {max_bytes})",
            bytes.len()
        ));
    }
    Ok(bytes.to_vec())
}

async fn load_extracted_many(
    source: &str,
    ctx: &ToolContext,
) -> Result<Vec<ExtractedSkill>, String> {
    if source.starts_with("http://") || source.starts_with("https://") {
        let url = reqwest::Url::parse(source)
            .map_err(|e| format!("invalid skill URL {source}: {e}"))?;
        let host = url.host_str().unwrap_or("").to_lowercase();
        let client = http_client()?;
        if host == "github.com" || host == "raw.githubusercontent.com" {
            return load_github(&client, source, &url).await;
        }
        if host == "skillhub.cn" || host.ends_with(".skillhub.cn") {
            return load_skillhub(&client, source, &url).await;
        }
        let bytes = fetch_bytes(&client, source, MAX_REMOTE_ARCHIVE_BYTES).await?;
        if bytes.starts_with(b"PK\x03\x04") {
            return extract_from_zip(&bytes, source);
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| format!("remote skill from {source} is not valid UTF-8"))?;
        let hint = url_path_stem(source).unwrap_or_else(|| "imported-skill".into());
        Ok(vec![extract_from_markdown(&text, &hint, source)?])
    } else {
        let path = Path::new(source);
        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            ctx.cwd.join(path)
        };
        Ok(vec![extract_from_path(&resolved, source)?])
    }
}

async fn load_skillhub(
    client: &reqwest::Client,
    source: &str,
    url: &reqwest::Url,
) -> Result<Vec<ExtractedSkill>, String> {
    let download_url = if source.contains("api.skillhub.cn/api/v1/download") {
        source.to_string()
    } else {
        let html_bytes = fetch_bytes(client, source, MAX_REMOTE_MARKDOWN_BYTES).await?;
        let html = String::from_utf8_lossy(&html_bytes);
        let re = regex::Regex::new(
            r#"https://api\.skillhub\.cn/api/v1/download\?slug=[^"'\\<>\s]+"#,
        )
        .map_err(|e| format!("cannot compile skillhub link pattern: {e}"))?;
        let link = re
            .find(&html)
            .map(|m| m.as_str().replace("&amp;", "&"))
            .ok_or_else(|| {
                format!(
                    "no skill download link found on {} (page may be unsupported)",
                    url
                )
            })?;
        link
    };
    let bytes = fetch_bytes(client, &download_url, MAX_REMOTE_ARCHIVE_BYTES).await?;
    if bytes.starts_with(b"PK\x03\x04") {
        return extract_from_zip(&bytes, source);
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("skill package from {source} is not valid UTF-8"))?;
    let hint = url_path_stem(source).unwrap_or_else(|| "imported-skill".into());
    Ok(vec![extract_from_markdown(&text, &hint, source)?])
}

struct GithubTarget {
    owner: String,
    repo: String,
    git_ref: Option<String>,
    tree_path: Option<String>,
    blob_path: Option<String>,
}

fn parse_github_target(url: &reqwest::Url) -> Result<GithubTarget, String> {
    let host = url.host_str().unwrap_or("").to_lowercase();
    let segments: Vec<String> = url
        .path_segments()
        .map(|parts| {
            parts
                .filter(|p| !p.is_empty())
                .map(|p| p.to_string())
                .collect()
        })
        .unwrap_or_default();
    if host == "raw.githubusercontent.com" {
        if segments.len() < 4 {
            return Err(format!("invalid GitHub raw URL: {url}"));
        }
        let owner = segments[0].clone();
        let repo = segments[1].clone();
        let git_ref = segments[2].clone();
        let path = segments[3..].join("/");
        return Ok(GithubTarget {
            owner,
            repo,
            git_ref: Some(git_ref),
            tree_path: None,
            blob_path: Some(path),
        });
    }
    if segments.len() < 2 {
        return Err(format!("invalid GitHub repository URL: {url}"));
    }
    let owner = segments[0].clone();
    let repo = segments[1].clone();
    let rest = &segments[2..];
    let (git_ref, tree_path, blob_path) = if rest.is_empty() {
        (None, None, None)
    } else if rest[0] == "tree" && rest.len() >= 2 {
        (
            Some(rest[1].clone()),
            Some(rest[2..].join("/")).filter(|p| !p.is_empty()),
            None,
        )
    } else if rest[0] == "blob" && rest.len() >= 2 {
        (
            Some(rest[1].clone()),
            None,
            Some(rest[2..].join("/")).filter(|p| !p.is_empty()),
        )
    } else {
        (None, Some(rest.join("/")), None)
    };
    Ok(GithubTarget {
        owner,
        repo,
        git_ref,
        tree_path,
        blob_path,
    })
}

async fn load_github(
    client: &reqwest::Client,
    source: &str,
    url: &reqwest::Url,
) -> Result<Vec<ExtractedSkill>, String> {
    let target = parse_github_target(url)?;
    let host = url.host_str().unwrap_or("").to_lowercase();
    // Raw file URL: fetch markdown directly (scripts are not discoverable
    // without a tree call).
    if host == "raw.githubusercontent.com" {
        let git_ref = target.git_ref.as_deref().unwrap_or("main");
        let path = target
            .blob_path
            .as_deref()
            .ok_or_else(|| format!("invalid GitHub raw URL: {source}"))?;
        let raw_url = raw_github_url(&target.owner, &target.repo, git_ref, path)?;
        let bytes = fetch_bytes(client, &raw_url, MAX_REMOTE_MARKDOWN_BYTES).await?;
        let text = String::from_utf8(bytes)
            .map_err(|_| format!("remote skill from {source} is not valid UTF-8"))?;
        let hint = name_hint_from_path(path);
        return Ok(vec![extract_from_markdown(&text, &hint, source)?]);
    }
    let git_ref = match target.git_ref {
        Some(r) => r,
        None => github_default_branch(client, &target.owner, &target.repo).await?,
    };
    // Blob URL to a markdown file: fetch it directly unless it is SKILL.md,
    // in which case the tree flow below can also collect bundled scripts.
    if let Some(blob_path) = target.blob_path.as_deref() {
        let file_name = blob_path.rsplit('/').next().unwrap_or(blob_path);
        if !file_name.eq_ignore_ascii_case("SKILL.md") {
            let raw_url = raw_github_url(&target.owner, &target.repo, &git_ref, blob_path)?;
            let bytes = fetch_bytes(client, &raw_url, MAX_REMOTE_MARKDOWN_BYTES).await?;
            let text = String::from_utf8(bytes)
                .map_err(|_| format!("remote skill from {source} is not valid UTF-8"))?;
            let hint = name_hint_from_path(blob_path);
            return Ok(vec![extract_from_markdown(&text, &hint, source)?]);
        }
    }
    let prefix = target
        .tree_path
        .clone()
        .or_else(|| {
            target
                .blob_path
                .as_deref()
                .and_then(|p| p.rsplit_once('/').map(|(d, _)| d.to_string()))
        })
        .unwrap_or_default();
    let prefix = prefix.trim_matches('/').to_string();

    let tree_url = format!(
        "https://api.github.com/repos/{}/{}/git/trees/{}?recursive=1",
        target.owner, target.repo, git_ref
    );
    let tree_bytes = fetch_bytes(client, &tree_url, MAX_REMOTE_ARCHIVE_BYTES).await?;
    let tree_json: serde_json::Value = serde_json::from_slice(&tree_bytes)
        .map_err(|e| format!("invalid GitHub tree response for {source}: {e}"))?;
    if let Some(message) = tree_json.get("message").and_then(|m| m.as_str()) {
        return Err(format!("GitHub API error for {source}: {message}"));
    }
    let entries: Vec<String> = tree_json
        .get("tree")
        .and_then(|t| t.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|entry| entry.get("type").and_then(|t| t.as_str()) == Some("blob"))
                .filter_map(|entry| entry.get("path").and_then(|p| p.as_str()))
                .filter(|path| {
                    prefix.is_empty()
                        || *path == prefix
                        || path.starts_with(&format!("{prefix}/"))
                })
                .map(|p| p.to_string())
                .collect()
        })
        .unwrap_or_default();
    let mut markdown_paths: Vec<String> = entries
        .iter()
        .filter(|path| {
            path.rsplit('/')
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md"))
        })
        .cloned()
        .collect();
    markdown_paths.sort();
    if markdown_paths.is_empty() {
        return Err(format!("no SKILL.md found in GitHub source {source}"));
    }
    let multiple = markdown_paths.len() > 1;
    let mut out = Vec::new();
    for md_path in markdown_paths {
        let dir = md_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let scripts_prefix = if dir.is_empty() {
            "scripts/".to_string()
        } else {
            format!("{dir}/scripts/")
        };
        let script_paths: Vec<String> = entries
            .iter()
            .filter(|path| path.starts_with(&scripts_prefix) && *path != &md_path)
            .take(64)
            .cloned()
            .collect();
        let mut requests: Vec<(String, String)> = Vec::new();
        requests.push((
            md_path.clone(),
            raw_github_url(&target.owner, &target.repo, &git_ref, &md_path)?,
        ));
        for path in script_paths {
            requests.push((
                path.clone(),
                raw_github_url(&target.owner, &target.repo, &git_ref, &path)?,
            ));
        }
        let fetched = futures::future::join_all(requests.into_iter().map(|(path, raw_url)| async move {
            let bytes = fetch_bytes(client, &raw_url, MAX_REMOTE_MARKDOWN_BYTES).await?;
            let text = String::from_utf8(bytes)
                .map_err(|_| format!("GitHub file {path} is not valid UTF-8"))?;
            Ok::<(String, String), String>((path, text))
        }))
        .await;
        let mut files = BTreeMap::new();
        for result in fetched {
            let (path, text) = result?;
            files.insert(path, text);
        }
        let skill_source = if multiple {
            format!("{source}#{md_path}")
        } else {
            source.to_string()
        };
        out.push(extract_from_package(&files, &md_path, &skill_source)?);
    }
    Ok(out)
}

async fn github_default_branch(
    client: &reqwest::Client,
    owner: &str,
    repo: &str,
) -> Result<String, String> {
    let url = format!("https://api.github.com/repos/{owner}/{repo}");
    let bytes = fetch_bytes(client, &url, 1024 * 1024).await?;
    let json: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid GitHub repository response for {owner}/{repo}: {e}"))?;
    if let Some(message) = json.get("message").and_then(|m| m.as_str()) {
        return Err(format!("GitHub API error for {owner}/{repo}: {message}"));
    }
    Ok(json
        .get("default_branch")
        .and_then(|b| b.as_str())
        .filter(|b| !b.is_empty())
        .unwrap_or("main")
        .to_string())
}

fn raw_github_url(
    owner: &str,
    repo: &str,
    git_ref: &str,
    path: &str,
) -> Result<String, String> {
    let mut url = reqwest::Url::parse("https://raw.githubusercontent.com")
        .map_err(|e| format!("cannot build raw GitHub URL: {e}"))?;
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| "cannot build raw GitHub URL".to_string())?;
        segments.push(owner);
        segments.push(repo);
        segments.push(git_ref);
        for part in path.split('/').filter(|p| !p.is_empty()) {
            segments.push(part);
        }
    }
    Ok(url.to_string())
}

fn name_hint_from_path(path: &str) -> String {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    if file_name.eq_ignore_ascii_case("SKILL.md") {
        if let Some((parent, _)) = path.rsplit_once('/') {
            if let Some(name) = parent.rsplit('/').next() {
                if !name.is_empty() {
                    return name.to_string();
                }
            }
        }
    }
    Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("imported-skill")
        .to_string()
}

fn url_path_stem(url: &str) -> Option<String> {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let trimmed = without_query.trim_end_matches('/');
    let last = trimmed.rsplit('/').next()?;
    let stem = last.strip_suffix(".md").unwrap_or(last);
    let stem = stem.trim();
    if stem.is_empty() {
        None
    } else {
        Some(stem.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::{ProjectId, SessionId};
    use crate::model::tool::ToolLimits;
    use crate::tools::{RunFiles, ToolContext};
    use std::sync::{Arc, Mutex};
    use tokio_util::sync::CancellationToken;

    async fn ctx() -> ToolContext {
        ToolContext {
            cwd: std::env::temp_dir(),
            limits: ToolLimits::default(),
            cancel: CancellationToken::new(),
            proxy_env: Default::default(),
            extra_env: Default::default(),
            store: crate::store::Store::open_in_memory().await.unwrap(),
            project_id: ProjectId::new(),
            session_id: SessionId::new(),
            run_id: "run".into(),
            run_files: Arc::new(RunFiles::default()),
            roles: None,
            mcp: None,
            mcp_servers: None,
            skills_enabled: None,
            activated: Arc::new(Mutex::new(Vec::new())),
        }
    }

    async fn call(ctx: &ToolContext, args: serde_json::Value) -> ToolResult {
        SkillTool.run(args, ctx).await
    }

    #[tokio::test]
    async fn add_list_and_get_roundtrip() {
        let ctx = ctx().await;
        let r = call(
            &ctx,
            json!({"op": "add", "name": "demo", "description": "d", "prompt": "p", "script": "echo hi"}),
        )
        .await;
        assert!(r.ok, "{}", r.output);
        let r = call(&ctx, json!({"op": "list"})).await;
        assert!(r.output.contains("\"name\":\"demo\""), "{}", r.output);
        assert!(r.output.contains("\"has_script\":true"), "{}", r.output);
        let r = call(&ctx, json!({"op": "get", "name": "demo"})).await;
        assert!(r.output.contains("\"prompt\":\"p\""), "{}", r.output);
        assert!(r.output.contains("\"script\":\"echo hi\""), "{}", r.output);
        let r = call(&ctx, json!({"op": "use", "name": "demo"})).await;
        assert!(r.ok, "{}", r.output);
        assert!(r.output.contains("# Skill: demo"));
        assert!(r.output.contains("echo hi"));
    }

    #[tokio::test]
    async fn import_extracts_package_and_can_overwrite() {
        let ctx = ctx().await;
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("review-skill");
        std::fs::create_dir_all(pkg.join("scripts")).unwrap();
        std::fs::write(
            pkg.join("SKILL.md"),
            "---\nname: code-review\ndescription: Review code carefully\n---\n## Role\nYou are a senior reviewer.\n## Workflow\n1. Read the diff\n2. Check tests\n## Steps\n- Inspect edge cases\n## Guidelines\nBe concise.\n```bash\nrg TODO src\n```\n",
        )
        .unwrap();
        std::fs::write(pkg.join("scripts/check.sh"), "echo check\n").unwrap();
        let source = pkg.to_string_lossy().to_string();
        let r = call(&ctx, json!({"op": "import", "source": source})).await;
        assert!(r.ok, "{}", r.output);
        assert!(r.output.contains("\"name\":\"code-review\""), "{}", r.output);
        assert!(r.output.contains("senior reviewer"), "{}", r.output);
        assert!(r.output.contains("Inspect edge cases"), "{}", r.output);
        let r = call(&ctx, json!({"op": "get", "name": "code-review"})).await;
        assert!(r.output.contains("scripts/check.sh"), "{}", r.output);
        assert!(r.output.contains("inline-1.sh"), "{}", r.output);
        let r = call(&ctx, json!({"op": "import", "source": source})).await;
        assert!(!r.ok);
        assert!(r.output.contains("already exists"), "{}", r.output);
        let r = call(
            &ctx,
            json!({"op": "import", "source": source, "overwrite": true, "description": "new"}),
        )
        .await;
        assert!(r.ok, "{}", r.output);
        assert!(r.output.contains("\"overwritten\":true"), "{}", r.output);
    }

    #[test]
    fn parses_github_targets() {
        let repo = reqwest::Url::parse("https://github.com/obra/superpowers").unwrap();
        let target = parse_github_target(&repo).unwrap();
        assert_eq!(target.owner, "obra");
        assert_eq!(target.repo, "superpowers");
        assert!(target.git_ref.is_none());
        assert!(target.tree_path.is_none());
        assert!(target.blob_path.is_none());

        let tree = reqwest::Url::parse(
            "https://github.com/obra/superpowers/tree/main/skills/brainstorming",
        )
        .unwrap();
        let target = parse_github_target(&tree).unwrap();
        assert_eq!(target.git_ref.as_deref(), Some("main"));
        assert_eq!(target.tree_path.as_deref(), Some("skills/brainstorming"));
        assert!(target.blob_path.is_none());

        let blob = reqwest::Url::parse(
            "https://github.com/obra/superpowers/blob/main/skills/brainstorming/SKILL.md",
        )
        .unwrap();
        let target = parse_github_target(&blob).unwrap();
        assert_eq!(target.git_ref.as_deref(), Some("main"));
        assert_eq!(
            target.blob_path.as_deref(),
            Some("skills/brainstorming/SKILL.md")
        );
        assert!(target.tree_path.is_none());

        let raw = reqwest::Url::parse(
            "https://raw.githubusercontent.com/obra/superpowers/main/skills/brainstorming/SKILL.md",
        )
        .unwrap();
        let target = parse_github_target(&raw).unwrap();
        assert_eq!(target.git_ref.as_deref(), Some("main"));
        assert_eq!(
            target.blob_path.as_deref(),
            Some("skills/brainstorming/SKILL.md")
        );
    }
}
