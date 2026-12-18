//! bash: the only way to inspect and search the filesystem.

use super::args::BashArgs;
use super::{schema, Tool, ToolContext};
use crate::model::tool::{truncate_output, Effect, ExecutionMode, ToolResult};
use command_group::AsyncCommandGroup;
use futures::future::BoxFuture;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

const PROXY_ENV: [&str; 6] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
];

/// Bound on draining stdout/stderr after the shell exits or is killed. A
/// descendant that left the process group (for example via `setsid`) can hold
/// the pipes open; waiting forever would make cancel/timeout appear stuck.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

async fn drain_task(mut task: tokio::task::JoinHandle<Vec<u8>>) -> Vec<u8> {
    match tokio::time::timeout(DRAIN_GRACE, &mut task).await {
        Ok(Ok(buf)) => buf,
        Ok(Err(_)) => Vec::new(),
        Err(_) => {
            task.abort();
            Vec::new()
        }
    }
}

pub struct BashTool;

fn effect_of(args: &serde_json::Value, readonly_commands: &[String]) -> Effect {
    match args.get("command").and_then(|v| v.as_str()) {
        Some(cmd) => crate::policy::bash_effect(cmd, readonly_commands),
        None => Effect::Exec,
    }
}

impl Tool for BashTool {
    fn name(&self) -> &'static str {
        "bash"
    }
    fn description(&self) -> &'static str {
        crate::platform::shell().kind.description()
    }
    fn prompt_snippet(&self) -> &'static str {
        crate::platform::shell().kind.prompt_snippet()
    }
    fn parameters(&self) -> serde_json::Value {
        schema::<BashArgs>()
    }
    fn execution_mode(&self) -> ExecutionMode {
        ExecutionMode::Sequential
    }
    fn effect(&self, args: &serde_json::Value) -> Effect {
        // Without runtime config we have no whitelist, so stay conservative.
        effect_of(args, &[])
    }
    fn effect_with(
        &self,
        args: &serde_json::Value,
        cfg: &crate::model::config::Config,
    ) -> Effect {
        effect_of(args, &cfg.tools.readonly_commands)
    }
    fn run<'a>(
        &'a self,
        args: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let start = Instant::now();
            if ctx.cancelled() {
                return ToolResult::err("canceled", elapsed_ms(start));
            }
            let args: BashArgs = match serde_json::from_value(args) {
                Ok(a) => a,
                Err(e) => return ToolResult::err(format!("invalid tool arguments: {e}"), 0),
            };
            if args.command.trim().is_empty() {
                return ToolResult::err("command must not be empty", 0);
            }
            let timeout = Duration::from_millis(
                args.timeout_ms
                    .unwrap_or(ctx.limits.bash_timeout_ms)
                    .min(ctx.limits.bash_timeout_ms),
            );

            let shell = crate::platform::shell();
            let mut cmd = shell.command(&args.command);
            cmd.current_dir(&ctx.cwd)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .env_clear();
            crate::platform::apply_base_env(&mut cmd);
            if !ctx.proxy_env.is_empty() {
                for key in PROXY_ENV {
                    if let Some(v) = ctx.proxy_env.get(key) {
                        cmd.env(key, v);
                    }
                }
            }
            for (k, v) in &ctx.extra_env {
                cmd.env(k, v);
            }

            let mut child = match cmd.group_spawn() {
                Ok(c) => c,
                Err(e) => {
                    return ToolResult::err(
                        format!("failed to start {}: {e}", shell.kind.label()),
                        0,
                    )
                }
            };
            let mut stdout = child.inner().stdout.take();
            let mut stderr = child.inner().stderr.take();
            let mut out = Vec::new();
            let mut err = Vec::new();
            // Drain pipes concurrently with `wait`; otherwise a chatty child
            // can fill the pipe buffer and deadlock.
            let out_task = tokio::spawn(async move {
                let mut buf = Vec::new();
                if let Some(s) = stdout.as_mut() {
                    let _ = s.read_to_end(&mut buf).await;
                }
                buf
            });
            let err_task = tokio::spawn(async move {
                let mut buf = Vec::new();
                if let Some(s) = stderr.as_mut() {
                    let _ = s.read_to_end(&mut buf).await;
                }
                buf
            });

            let mut timed_out = false;
            let mut cancelled = false;
            {
                tokio::select! {
                    status = child.wait() => {
                        match status {
                            Ok(s) => {
                                let code = s.code().unwrap_or(-1);
                                if code != 0 {
                                    err.extend_from_slice(format!("\nexit_code: {code}\n").as_bytes());
                                }
                            }
                            Err(e) => {
                                err.extend_from_slice(format!("\nwait failed: {e}\n").as_bytes());
                            }
                        }
                    }
                    _ = tokio::time::sleep(timeout) => {
                        timed_out = true;
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                    }
                    _ = ctx.cancel.cancelled() => {
                        cancelled = true;
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                    }
                }
            }
            let (out_buf, err_buf) = tokio::join!(drain_task(out_task), drain_task(err_task));
            out.extend_from_slice(&out_buf);
            err.extend_from_slice(&err_buf);

            if cancelled {
                return ToolResult::err("canceled", elapsed_ms(start));
            }
            if timed_out {
                return ToolResult::err(
                    format!(
                        "command timed out after {} ms and its process group was killed",
                        timeout.as_millis()
                    ),
                    elapsed_ms(start),
                );
            }

            let mut text = String::from_utf8_lossy(&out).into_owned();
            if !err.is_empty() {
                text.push_str(&String::from_utf8_lossy(&err));
            }
            if text.trim().is_empty() {
                text.push_str("(no output)");
            }
            truncate_output(&mut text, ctx.limits.max_output_bytes);
            ToolResult::ok(text, elapsed_ms(start))
        })
    }
}

fn elapsed_ms(start: Instant) -> u64 {
    start.elapsed().as_millis() as u64
}
