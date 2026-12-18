//! Policy-gated execution of one tool call, native or MCP.

use crate::core::ai_approval::AiVerdict;
use crate::core::run::{RunDeps, RunOptions};
use crate::core::run_util::{subject_for, tool_effect, truncate_tool_output};
use crate::model::config::{Config, PolicyMode};
use crate::model::event::EmaEvent;
use crate::model::file::safe_join;
use crate::model::ids::{CallId, MessageId, ProjectId};
use crate::model::message::{Decision, MessagePayload};
use crate::model::session::Session;
use crate::model::tool::{prompt_output_preview, truncate_output, Effect, ToolInfo, ToolResult};
use crate::policy::{decide, Ruling};
use crate::tools::{RunFiles, ToolContext};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// After a tool's wait budget elapses, tools that own child processes (bash)
/// get this long to kill them before the future is dropped.
const TOOL_KILL_GRACE: Duration = Duration::from_secs(3);

pub struct CallEnv<'a> {
    pub deps: &'a RunDeps,
    pub session: &'a Session,
    pub cwd: &'a Path,
    pub pid: &'a ProjectId,
    pub mode: PolicyMode,
    pub opts: &'a RunOptions,
    pub run_files: &'a Arc<RunFiles>,
    pub tools: &'a [ToolInfo],
    pub activated: &'a Arc<std::sync::Mutex<Vec<ToolInfo>>>,
    pub assistant_id: &'a MessageId,
    pub turn: u32,
}

async fn authorize(
    env: &CallEnv<'_>,
    call_id: &CallId,
    name: &str,
    args: &Value,
    effect: Effect,
) -> Ruling {
    let subject = subject_for(name, args);
    let ruling = decide(
        env.mode,
        effect,
        &subject,
        &env.deps.cfg.policy,
        &env.deps.cfg.tools.readonly_commands,
    );
    let _ = env
        .deps
        .store
        .add_provenance(
            &env.session.id,
            &env.opts.run_id,
            Some(env.assistant_id),
            Some(call_id),
            Some(name),
            ruling.decision,
            &ruling.rule,
            Some(&ruling.reason),
        )
        .await;
    // In `ai_approval` mode the ask is not shown to the user until the
    // reviewer asks to hand it back (or fails); a direct deny never asks the
    // human. This avoids a human/AI race on the same call.
    if !(env.mode == PolicyMode::AiApproval && ruling.decision == Decision::Ask) {
        (env.deps.events)(EmaEvent::PolicyDecision {
            call_id: call_id.clone(),
            decision: ruling.decision,
            rule: ruling.rule.clone(),
            name: name.to_string(),
            input: args.clone(),
            effect: Some(effect),
            reason: ruling.reason.clone(),
        });
    }
    ruling
}

#[allow(clippy::too_many_arguments)]
async fn note_ai(
    env: &CallEnv<'_>,
    call_id: &CallId,
    name: &str,
    args: &Value,
    effect: Effect,
    decision: Decision,
    rule: &str,
    reason: &str,
) {
    let _ = env
        .deps
        .store
        .add_provenance(
            &env.session.id,
            &env.opts.run_id,
            Some(env.assistant_id),
            Some(call_id),
            Some(name),
            decision,
            rule,
            Some(reason),
        )
        .await;
    (env.deps.events)(EmaEvent::PolicyDecision {
        call_id: call_id.clone(),
        decision,
        rule: rule.to_string(),
        name: name.to_string(),
        input: args.clone(),
        effect: Some(effect),
        reason: reason.to_string(),
    });
}

async fn ask(
    env: &CallEnv<'_>,
    call_id: &CallId,
    name: &str,
    args: &Value,
    ruling: &Ruling,
) -> Result<(), String> {
    // Hold the per-run gate across reviewer and human approval. A parallel
    // batch (or a future tool that asks) must not stack several approval cards
    // on the user's screen; each call waits for the previous verdict.
    let _gate = env.deps.approval_gate.lock().await;
    if env.opts.depth > 0 || env.mode == PolicyMode::AiApproval {
        if let Some(decided) = ask_ai(env, call_id, name, args, ruling).await {
            return decided;
        }
    }
    ask_human(env, call_id, name, args, ruling).await
}

/// Tell subscribers that the pending human approval is no longer waiting, so
/// the card is removed on every connected device (and not resurrected when
/// historical events are replayed on reconnect).
fn emit_human_decision(
    env: &CallEnv<'_>,
    call_id: &CallId,
    name: &str,
    args: &Value,
    ruling: &Ruling,
    decision: Decision,
    reason: &str,
) {
    let rule = match decision {
        Decision::Allow => "human:allow",
        _ => "human:deny",
    };
    (env.deps.events)(EmaEvent::PolicyDecision {
        call_id: call_id.clone(),
        decision,
        rule: rule.to_string(),
        name: name.to_string(),
        input: args.clone(),
        effect: Some(ruling.effect),
        reason: reason.to_string(),
    });
}

/// Returns `None` when the reviewer hands the call back to the human (or
/// defers because it failed); a direct denial returns `Some(Err(..))`.
async fn ask_ai(
    env: &CallEnv<'_>,
    call_id: &CallId,
    name: &str,
    args: &Value,
    ruling: &Ruling,
) -> Option<Result<(), String>> {
    let allow_human = env.opts.depth == 0 && env.deps.approver.can_ask();
    let verdict = crate::core::ai_approval::review(
        &env.deps.store,
        &env.deps.cfg,
        &env.deps.http,
        &env.session.id,
        env.opts.run_id.as_str(),
        env.turn,
        env.cwd,
        env.mode.as_str(),
        &env.opts.cancel,
        name,
        args,
        ruling,
        allow_human,
    )
    .await;
    match verdict {
        AiVerdict::Allow => {
            note_ai(
                env,
                call_id,
                name,
                args,
                ruling.effect,
                Decision::Allow,
                "ai_approval:allow",
                "the approval reviewer allowed this call",
            )
            .await;
            Some(Ok(()))
        }
        AiVerdict::Deny(reason) => {
            note_ai(
                env,
                call_id,
                name,
                args,
                ruling.effect,
                Decision::Deny,
                "ai_approval:deny",
                &reason,
            )
            .await;
            tracing::info!(tool = name, reason = %reason, "AI approval denied the call");
            Some(Err(format!(
                "policy denied this call: {reason} (rule: ai_approval:deny)"
            )))
        }
        AiVerdict::Ask(reason) => {
            if !allow_human {
                let why = format!(
                    "the approval reviewer did not allow this call and cannot hand it to a human: {reason}"
                );
                note_ai(
                    env,
                    call_id,
                    name,
                    args,
                    ruling.effect,
                    Decision::Deny,
                    "ai_approval:deny",
                    &why,
                )
                .await;
                tracing::info!(tool = name, reason = %why, "AI approval ask denied in a non-interactive run");
                return Some(Err(format!(
                    "policy denied this call: {why} (rule: ai_approval:deny)"
                )));
            }
            tracing::info!(tool = name, reason = %reason, "AI approval handed the call back to the user");
            (env.deps.events)(EmaEvent::PolicyDecision {
                call_id: call_id.clone(),
                decision: Decision::Ask,
                rule: ruling.rule.clone(),
                name: name.to_string(),
                input: args.clone(),
                effect: Some(ruling.effect),
                reason: reason.clone(),
            });
            None
        }
    }
}

struct HumanWaitGuard(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl HumanWaitGuard {
    fn new(counter: std::sync::Arc<std::sync::atomic::AtomicUsize>) -> Self {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for HumanWaitGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

async fn ask_human(
    env: &CallEnv<'_>,
    call_id: &CallId,
    name: &str,
    args: &Value,
    ruling: &Ruling,
) -> Result<(), String> {
    if !env.deps.approver.can_ask() {
        let detail = "this run cannot ask the user for approval";
        let _ = env
            .deps
            .store
            .add_provenance(
                &env.session.id,
                &env.opts.run_id,
                Some(env.assistant_id),
                Some(call_id),
                Some(name),
                Decision::Deny,
                "human:deny",
                Some(detail),
            )
            .await;
        return Err(format!(
            "approval is not available for {name} (rule: {})",
            ruling.rule
        ));
    }
    if env.opts.cancel.is_cancelled() {
        emit_human_decision(
            env,
            call_id,
            name,
            args,
            ruling,
            Decision::Deny,
            "approval canceled",
        );
        return Err("approval canceled".into());
    }
    // Human approval has no timeout: wait until the user answers or the run
    // is explicitly canceled. Pause the run wall-clock budget while waiting so
    // a long deliberation does not turn into a failed run.
    let _waiting = HumanWaitGuard::new(env.deps.human_waiting.clone());
    let allowed = tokio::select! {
        _ = env.opts.cancel.cancelled() => {
            emit_human_decision(
                env,
                call_id,
                name,
                args,
                ruling,
                Decision::Deny,
                "approval canceled",
            );
            return Err("approval canceled".into());
        }
        verdict = env.deps.approver.approve(call_id, name, args, ruling) => verdict,
    };
    // The person's verdict must reach provenance: without it the audit trail
    // stops at "ask" and cannot tell an AI approval from a human click.
    let (decision, rule, detail) = if allowed {
        (
            Decision::Allow,
            "human:allow",
            "the user approved this call",
        )
    } else {
        (
            Decision::Deny,
            "human:deny",
            "no approval was granted (denied or not allowed to ask)",
        )
    };
    let _ = env
        .deps
        .store
        .add_provenance(
            &env.session.id,
            &env.opts.run_id,
            Some(env.assistant_id),
            Some(call_id),
            Some(name),
            decision,
            rule,
            Some(detail),
        )
        .await;
    emit_human_decision(env, call_id, name, args, ruling, decision, detail);
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "approval was not granted for {name} (rule: {})",
            ruling.rule
        ))
    }
}

const MAX_IMAGE_DATA_URL_BYTES: usize = 8 * 1024 * 1024;

async fn record(
    env: &CallEnv<'_>,
    parent: Option<&MessageId>,
    call_id: CallId,
    mut result: ToolResult,
) -> Option<MessageId> {
    // Every tool result is bounded before it enters the message tree. Native
    // tools already truncate their own output, but MCP and role reports
    // can be arbitrarily large. Image data URLs are the exception: slicing
    // base64 in the middle breaks the image for both the UI and the model, and
    // the read tool already caps image files at 4 MiB.
    let keep_image = crate::core::convert::is_image_data_url(&result.output)
        && result.output.len() <= MAX_IMAGE_DATA_URL_BYTES;
    if !keep_image {
        truncate_output(&mut result.output, env.deps.cfg.tools.max_output_bytes);
    }
    // Freeze the model-facing preview at write time so later requests keep a
    // stable prefix for prompt caching. The full output stays in `output`.
    let prompt_output = prompt_output_preview(&result.output, env.deps.cfg.tools.max_output_tokens);
    let m = env
        .deps
        .store
        .append_message(
            &env.session.id,
            parent,
            MessagePayload::ToolResult {
                call_id,
                output: result.output,
                prompt_output,
                ok: result.ok,
                duration_ms: result.duration_ms,
                timeout_ms: result.timeout_ms,
            },
        )
        .await;
    m.ok().map(|m| m.id)
}

async fn native(
    env: &CallEnv<'_>,
    name: &str,
    args: Value,
    cancel: CancellationToken,
) -> ToolResult {
    let Some(tool) = env.deps.registry.get(name) else {
        return ToolResult::err(format!("unknown tool: {name}"), 0);
    };
    // All tools inherit the run's resolved proxy (profile/session/global).
    let proxy_env = env.deps.proxy_env.clone();
    let ctx = ToolContext {
        cwd: env.cwd.to_path_buf(),
        limits: crate::model::tool::ToolLimits {
            max_output_bytes: env.deps.cfg.tools.max_output_bytes,
            read_max_lines: 2000,
            read_max_bytes: 256 * 1024,
            // bash kills its own process group at this deadline, which is the
            // only way to terminate a hung shell cleanly.
            bash_timeout_ms: env.deps.cfg.tools.max_wait_ms,
        },
        cancel,
        proxy_env,
        extra_env: BTreeMap::new(),
        store: env.deps.store.clone(),
        project_id: env.pid.clone(),
        session_id: env.session.id.clone(),
        run_id: env.opts.run_id.as_str().to_string(),
        run_files: env.run_files.clone(),
        roles: env.deps.roles.clone(),
        mcp: env.deps.mcp.clone(),
        mcp_servers: env.deps.cfg.tools.mcp_servers.clone(),
        skills_enabled: env.deps.cfg.skills.enabled.clone(),
        activated: env.activated.clone(),
    };
    tool.run(args, &ctx).await
}

async fn mcp(env: &CallEnv<'_>, name: &str, args: Value, cancel: &CancellationToken) -> ToolResult {
    let started = std::time::Instant::now();
    let Some(mcp) = &env.deps.mcp else {
        return ToolResult::err("mcp is not available", 0);
    };
    match mcp.call(name, args, Some(cancel)).await {
        Ok(text) => ToolResult::ok(text, started.elapsed().as_millis() as u64),
        Err(crate::mcp::McpError::Canceled) => {
            ToolResult::err("canceled", started.elapsed().as_millis() as u64)
        }
        Err(e) => ToolResult::err(e.to_string(), started.elapsed().as_millis() as u64),
    }
}

/// The filesystem guard runs before policy/approval, so an absolute path, a
/// `..` escape, a symlink leaving the workspace or `.ema/` can never be
/// approved by the AI reviewer or a human click. Recording it here also keeps
/// the audit trail truthful: a rejected path is always `deny` + `path_guard`.
fn path_guard_reason(cwd: &Path, name: &str, args: &Value) -> Option<String> {
    if !matches!(name, "bash" | "agent" | "toolbox" | "skill") {
        return None;
    }
    let path = args.get("path").and_then(|v| v.as_str())?;
    safe_join(cwd, path).err().map(|err| {
        format!(
            "path guard denied this call: {err}; approval cannot bypass the working directory boundary"
        )
    })
}

/// Run one call without persisting its result. Parallel batches use this so
/// the results can still be written in assistant source order.
pub async fn execute_call_result(
    env: &CallEnv<'_>,
    call_id: CallId,
    name: String,
    args: Value,
) -> (CallId, ToolResult) {
    let native_tool = env.deps.registry.get(&name);
    let mcp_tool = if native_tool.is_none() {
        env.tools.iter().find(|t| t.name == name).cloned()
    } else {
        None
    };
    let effect = match &native_tool {
        Some(t) => tool_effect(&name, &args, &env.deps.cfg, t.effect_with(&args, &env.deps.cfg)),
        None => mcp_tool.as_ref().map(|t| t.effect).unwrap_or(Effect::Exec),
    };
    // The advertised tool list is not the only gate: a model can still emit a
    // call for a tool that was filtered out by the tool allowlist.
    // Enforce the same allowlist before policy or approval so an unadvertised
    // native tool can never execute, and record the denial in the audit trail.
    let allowlist_reason = if native_tool.is_some() && !env.tools.iter().any(|t| t.name == name) {
        Some(format!(
            "tool {name} is not enabled for this run (tool allowlist)"
        ))
    } else if env
        .opts
        .tools
        .as_ref()
        .is_some_and(|allowed| !allowed.iter().any(|n| n == &name))
    {
        Some(format!("tool {name} is not in this run's tool allowlist"))
    } else {
        None
    };
    if let Some(reason) = allowlist_reason {
        let rule = "tool_allowlist";
        let _ = env
            .deps
            .store
            .add_provenance(
                &env.session.id,
                &env.opts.run_id,
                Some(env.assistant_id),
                Some(&call_id),
                Some(&name),
                Decision::Deny,
                rule,
                Some(&reason),
            )
            .await;
        (env.deps.events)(EmaEvent::PolicyDecision {
            call_id: call_id.clone(),
            decision: Decision::Deny,
            rule: rule.to_string(),
            name: name.clone(),
            input: args.clone(),
            effect: Some(effect),
            reason: reason.clone(),
        });
        return (
            call_id,
            ToolResult::err(
                format!("policy denied this call: {reason} (rule: {rule})"),
                0,
            ),
        );
    }
    if let Some(reason) = path_guard_reason(env.cwd, &name, &args) {
        let rule = "path_guard";
        let _ = env
            .deps
            .store
            .add_provenance(
                &env.session.id,
                &env.opts.run_id,
                Some(env.assistant_id),
                Some(&call_id),
                Some(&name),
                Decision::Deny,
                rule,
                Some(&reason),
            )
            .await;
        (env.deps.events)(EmaEvent::PolicyDecision {
            call_id: call_id.clone(),
            decision: Decision::Deny,
            rule: rule.to_string(),
            name: name.clone(),
            input: args.clone(),
            effect: Some(effect),
            reason: reason.clone(),
        });
        return (
            call_id,
            ToolResult::err(
                format!("policy denied this call: {reason} (rule: {rule})"),
                0,
            ),
        );
    }
    let ruling = authorize(env, &call_id, &name, &args, effect).await;
    let allowed = match ruling.decision {
        Decision::Allow => true,
        Decision::Deny => false,
        Decision::Ask => match ask(env, &call_id, &name, &args, &ruling).await {
            Ok(()) => true,
            Err(why) => return (call_id, ToolResult::err(why, 0)),
        },
    };
    if !allowed {
        let why = format!(
            "policy denied this call: {} (rule: {})",
            ruling.reason, ruling.rule
        );
        return (call_id, ToolResult::err(why, 0));
    }
    let timeout_ms = effective_timeout_ms(&name, &args, &env.deps.cfg);
    (env.deps.events)(EmaEvent::ToolStart {
        call_id: call_id.clone(),
        name: name.clone(),
        input: args.clone(),
        timeout_ms,
    });
    let started = std::time::Instant::now();
    let budget = Duration::from_millis(env.deps.cfg.tools.max_wait_ms);
    // A per-call child token lets the runner ask the tool to clean up its own
    // process group instead of just dropping the future.
    let call_cancel = env.opts.cancel.child_token();
    let mut running = Box::pin(run_tool(
        env,
        &name,
        args,
        native_tool.is_some(),
        mcp_tool.is_some(),
        call_cancel.clone(),
    ));
    let deadline = tokio::time::sleep(budget);
    tokio::pin!(deadline);
    let mut result = tokio::select! {
        r = &mut running => r,
        _ = &mut deadline => {
            call_cancel.cancel();
            let _ = tokio::time::timeout(TOOL_KILL_GRACE, &mut running).await;
            ToolResult::err(
                format!(
                    "tool {name} exceeded the {} ms wait limit and was terminated",
                    budget.as_millis()
                ),
                started.elapsed().as_millis() as u64,
            )
        }
        // An aborted run must not wait for tools that cannot observe the token
        // themselves: a file read blocked on a FIFO, an MCP round trip, or a
        // large write. Tools that do watch the token (bash) finish on their own
        // inside the grace window and kill their process group first.
        _ = call_cancel.cancelled() => {
            let _ = tokio::time::timeout(TOOL_KILL_GRACE, &mut running).await;
            ToolResult::err("canceled", started.elapsed().as_millis() as u64)
        }
    };
    result.timeout_ms = timeout_ms;
    (env.deps.events)(EmaEvent::ToolEnd {
        call_id: call_id.clone(),
        ok: result.ok,
        output: truncate_tool_output(&result.output),
        duration_ms: result.duration_ms,
    });
    (call_id, result)
}

/// Effective per-call timeout shown in the UI. `bash` can request a shorter
/// deadline, capped by the global `tools.max_wait_ms` wait limit so the event
/// and the runtime budget always agree.
fn effective_timeout_ms(name: &str, args: &Value, cfg: &Config) -> u64 {
    let max_wait = cfg.tools.max_wait_ms;
    if name == "bash" {
        args.get("timeout_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(max_wait)
            .min(max_wait)
    } else {
        max_wait
    }
}

async fn run_tool(
    env: &CallEnv<'_>,
    name: &str,
    args: Value,
    native_tool: bool,
    mcp_tool: bool,
    cancel: CancellationToken,
) -> ToolResult {
    if native_tool {
        native(env, name, args, cancel).await
    } else if mcp_tool {
        mcp(env, name, args, &cancel).await
    } else {
        ToolResult::err(format!("unknown tool: {name}"), 0)
    }
}

/// Persist a completed call as the next message on the active branch.
pub async fn record_result(
    env: &CallEnv<'_>,
    parent: Option<&MessageId>,
    call_id: CallId,
    result: ToolResult,
) -> Option<MessageId> {
    record(env, parent, call_id, result).await
}

/// Run one call, persist its result, and return the new leaf message id.
pub async fn execute_call(
    env: &CallEnv<'_>,
    parent: Option<&MessageId>,
    call_id: CallId,
    name: String,
    args: Value,
) -> Option<MessageId> {
    let (call_id, result) = execute_call_result(env, call_id, name, args).await;
    record_result(env, parent, call_id, result).await
}
