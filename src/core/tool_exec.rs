//! Policy-gated execution of one tool call, native or MCP.

use crate::core::ai_approval::ReviewOutcome;
use crate::core::convert::is_keepable_image_data_url;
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

/// Maximum time a human approval card waits for an answer before the call is
/// denied automatically.
pub(crate) const HUMAN_APPROVAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Fixed user-facing reason recorded when a human approval times out.
const HUMAN_APPROVAL_TIMEOUT_REASON: &str = "等待用户审批超时，本次调用已拒绝";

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
/// defers because it failed and a human is available); a direct denial returns
/// `Some(Err(..))`.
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
        ReviewOutcome::Allow => {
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
        ReviewOutcome::Deny(reason) => {
            if allow_human {
                let why = format!("AI 审批拒绝：{reason}；已转人工审批，请自行判断是否允许。");
                (env.deps.events)(EmaEvent::PolicyDecision {
                    call_id: call_id.clone(),
                    decision: Decision::Ask,
                    rule: "ai_approval:deny".to_string(),
                    name: name.to_string(),
                    input: args.clone(),
                    effect: Some(ruling.effect),
                    reason: why,
                });
                return None;
            }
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
        ReviewOutcome::Timeout(reason) => {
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
            tracing::info!(tool = name, reason = %reason, "AI approval timed out; denying the call");
            Some(Err(format!(
                "policy denied this call: {reason} (rule: ai_approval:deny)"
            )))
        }
        ReviewOutcome::Fallback(reason) => {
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
            tracing::info!(tool = name, reason = %reason, "AI approval fell back to the user");
            (env.deps.events)(EmaEvent::PolicyDecision {
                call_id: call_id.clone(),
                decision: Decision::Ask,
                rule: "ai_approval:fallback".to_string(),
                name: name.to_string(),
                input: args.clone(),
                effect: Some(ruling.effect),
                reason: reason.clone(),
            });
            None
        }
    }
}

async fn ask_human(
    env: &CallEnv<'_>,
    call_id: &CallId,
    name: &str,
    args: &Value,
    ruling: &Ruling,
) -> Result<(), String> {
    ask_human_with_timeout(
        env,
        call_id,
        name,
        args,
        ruling,
        HUMAN_APPROVAL_TIMEOUT,
    )
    .await
}

async fn ask_human_with_timeout(
    env: &CallEnv<'_>,
    call_id: &CallId,
    name: &str,
    args: &Value,
    ruling: &Ruling,
    timeout: Duration,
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
    // Wait until the user answers, the run is canceled, or the approval
    // timeout elapses.
    let outcome = tokio::select! {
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
        verdict = env.deps.approver.approve(call_id, name, args, ruling) => Some(verdict),
        _ = tokio::time::sleep(timeout) => None,
    };
    let Some(allowed) = outcome else {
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
                Some(HUMAN_APPROVAL_TIMEOUT_REASON),
            )
            .await;
        emit_human_decision(
            env,
            call_id,
            name,
            args,
            ruling,
            Decision::Deny,
            HUMAN_APPROVAL_TIMEOUT_REASON,
        );
        return Err(format!(
            "approval timed out for {name} (rule: {})",
            ruling.rule
        ));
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

async fn record(
    env: &CallEnv<'_>,
    parent: Option<&MessageId>,
    call_id: CallId,
    mut result: ToolResult,
) -> Option<MessageId> {
    // Every tool result is bounded before it enters the message tree. Native
    // tools already truncate their own output, but MCP and role reports
    // can be arbitrarily large. Image data URLs are the exception: slicing
    // base64 in the middle breaks the image for both the UI and the model.
    if !is_keepable_image_data_url(&result.output) {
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
    // Live subscribers need the same complete image data URL that is stored in
    // the message history; generic live-event truncation would cut base64 in
    // half and leave the card showing a truncated text blob instead of a picture.
    let live_output = if is_keepable_image_data_url(&result.output) {
        result.output.clone()
    } else {
        truncate_tool_output(&result.output)
    };
    (env.deps.events)(EmaEvent::ToolEnd {
        call_id: call_id.clone(),
        ok: result.ok,
        output: live_output,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::run::{Approver, BoxFuture, EventFn};
    use crate::model::config::Config;
    use crate::model::session::SessionKind;
    use crate::store::Store;
    use crate::tools::Registry;
    use std::sync::Mutex;

    struct MockApprover {
        can_ask: bool,
        answer: bool,
        delay: Duration,
    }

    impl Approver for MockApprover {
        fn can_ask(&self) -> bool {
            self.can_ask
        }

        fn approve<'a>(
            &'a self,
            _call_id: &'a CallId,
            _tool: &'a str,
            _args: &'a Value,
            _ruling: &'a Ruling,
        ) -> BoxFuture<'a, bool> {
            let answer = self.answer;
            let delay = self.delay;
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                answer
            })
        }
    }

    struct Harness {
        dir: tempfile::TempDir,
        store: Store,
        session: Session,
        deps: RunDeps,
        opts: RunOptions,
        pid: ProjectId,
        run_files: Arc<RunFiles>,
        activated: Arc<std::sync::Mutex<Vec<ToolInfo>>>,
        assistant_id: MessageId,
        events: Arc<Mutex<Vec<EmaEvent>>>,
    }

    async fn harness(base_url: &str, approver: Arc<dyn Approver>) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let session = store
            .create_session(
                SessionKind::Root,
                None,
                None,
                dir.path().to_str().unwrap(),
                Some("test"),
            )
            .await
            .unwrap();
        let mut cfg = Config::default();
        cfg.model.base_url = base_url.to_string();
        cfg.model.api_key = "sk-test".into();
        cfg.model.model = "mock".into();
        let events: Arc<Mutex<Vec<EmaEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let event_fn: EventFn = Arc::new(move |ev| sink.lock().unwrap().push(ev));
        let deps = RunDeps {
            store: store.clone(),
            registry: Arc::new(Registry::builtin()),
            http: reqwest::Client::new(),
            cfg,
            proxy_env: BTreeMap::new(),
            events: event_fn,
            approver,
            roles: None,
            mcp: None,
            steers: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            approval_gate: tokio::sync::Mutex::new(()),
        };
        Harness {
            dir,
            store,
            session,
            deps,
            opts: RunOptions::new(),
            pid: ProjectId::from_db("p1".into()),
            run_files: Arc::new(RunFiles::default()),
            activated: Arc::new(std::sync::Mutex::new(Vec::new())),
            assistant_id: MessageId::new(),
            events,
        }
    }

    fn ruling() -> Ruling {
        Ruling {
            effect: Effect::Write,
            decision: Decision::Ask,
            rule: "mode:ai_approval/write".into(),
            reason: "write needs approval".into(),
        }
    }

    fn env_of(h: &Harness) -> CallEnv<'_> {
        CallEnv {
            deps: &h.deps,
            session: &h.session,
            cwd: h.dir.path(),
            pid: &h.pid,
            mode: PolicyMode::AiApproval,
            opts: &h.opts,
            run_files: &h.run_files,
            tools: &[],
            activated: &h.activated,
            assistant_id: &h.assistant_id,
            turn: 0,
        }
    }

    async fn mock_review_server(content: &str) -> wiremock::MockServer {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"content": content}}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
            })))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn ai_deny_with_human_available_falls_back_to_human_allow() {
        let server = mock_review_server(r#"{"decision":"deny","reason":"危险操作"}"#).await;
        let approver = Arc::new(MockApprover {
            can_ask: true,
            answer: true,
            delay: Duration::ZERO,
        });
        let h = harness(&format!("{}/v1", server.uri()), approver).await;
        let env = env_of(&h);
        let call_id = CallId::new();
        let out = ask(&env, &call_id, "write", &serde_json::json!({"path": "a.txt"}), &ruling())
            .await;
        assert!(out.is_ok(), "human approval should allow the call: {out:?}");
        let provenance = h.store.list_provenance(&h.session.id, 20).await.unwrap();
        let rules: Vec<&str> = provenance.iter().map(|p| p.rule.as_str()).collect();
        assert_eq!(rules, vec!["human:allow"]);
        let events = h.events.lock().unwrap();
        assert!(events.iter().any(|ev| matches!(
            ev,
            EmaEvent::PolicyDecision { decision: Decision::Ask, rule, reason, .. }
            if rule == "ai_approval:deny" && reason.contains("AI 审批拒绝")
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            EmaEvent::PolicyDecision { decision: Decision::Allow, rule, .. }
            if rule == "human:allow"
        )));
    }

    #[tokio::test]
    async fn ai_deny_without_human_denies_directly() {
        let server = mock_review_server(r#"{"decision":"deny","reason":"危险操作"}"#).await;
        let approver = Arc::new(MockApprover {
            can_ask: false,
            answer: false,
            delay: Duration::ZERO,
        });
        let h = harness(&format!("{}/v1", server.uri()), approver).await;
        let env = env_of(&h);
        let call_id = CallId::new();
        let out = ask(&env, &call_id, "write", &serde_json::json!({"path": "a.txt"}), &ruling())
            .await;
        let err = out.expect_err("no human available must deny");
        assert!(err.contains("rule: ai_approval:deny"), "{err}");
        let provenance = h.store.list_provenance(&h.session.id, 20).await.unwrap();
        assert!(provenance
            .iter()
            .any(|p| p.rule == "ai_approval:deny" && p.decision == Decision::Deny));
        assert!(!provenance.iter().any(|p| p.rule.starts_with("human:")));
    }

    #[tokio::test]
    async fn human_approval_timeout_denies_and_records_human_deny() {
        let approver = Arc::new(MockApprover {
            can_ask: true,
            answer: true,
            delay: Duration::from_secs(5),
        });
        let h = harness("http://127.0.0.1:1/v1", approver).await;
        let env = env_of(&h);
        let call_id = CallId::new();
        let started = std::time::Instant::now();
        let out = ask_human_with_timeout(
            &env,
            &call_id,
            "write",
            &serde_json::json!({"path": "a.txt"}),
            &ruling(),
            Duration::from_millis(50),
        )
        .await;
        assert!(started.elapsed() < Duration::from_secs(2));
        let err = out.expect_err("timeout must deny");
        assert!(err.contains("approval timed out"), "{err}");
        let provenance = h.store.list_provenance(&h.session.id, 20).await.unwrap();
        let entry = provenance
            .iter()
            .find(|p| p.rule == "human:deny")
            .expect("timeout must record human:deny provenance");
        assert_eq!(entry.decision, Decision::Deny);
        assert_eq!(
            entry.detail.as_deref(),
            Some(HUMAN_APPROVAL_TIMEOUT_REASON)
        );
        let events = h.events.lock().unwrap();
        assert!(events.iter().any(|ev| matches!(
            ev,
            EmaEvent::PolicyDecision { decision: Decision::Deny, rule, reason, .. }
            if rule == "human:deny" && reason == HUMAN_APPROVAL_TIMEOUT_REASON
        )));
    }
}
