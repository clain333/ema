//! The agent loop: model turn -> policy -> tools.

use crate::core::compact::{compact_turn, over_threshold, over_window};
use crate::core::convert::{to_openai, with_turn_context};
use crate::core::llm_log::CallLog;
use crate::core::prompt::build_snapshot;
use crate::core::run_util::{compaction_event, finish, load_path, repair_trailing_tool_calls};
use crate::core::tool_exec::{execute_call, execute_call_result, record_result, CallEnv};
use crate::llm::openai::{self, ChatParams, Delta};
use crate::model::config::Config;
use crate::model::event::{EmaEvent, RunEndReason};
use crate::model::ids::{CallId, MessageId, ProjectId, RunId, SessionId};
use crate::model::message::{ContentBlock, MessagePayload, Role, Usage};
use crate::model::tool::{ExecutionMode, ToolInfo};
use crate::policy::Ruling;
use crate::store::projection::project_slice;
use crate::store::Store;
use crate::tools::{openai_tools, Registry, RoleFacade, RunFiles};
pub use futures::future::BoxFuture;
use futures::stream::{FuturesOrdered, StreamExt};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
pub type EventFn = Arc<dyn Fn(EmaEvent) + Send + Sync>;
/// Fan an event out to the session it belongs to. Child runs use this to keep
/// their stream separate from the parent that spawned them.
pub type EventForFn = Arc<dyn Fn(&SessionId, EmaEvent) + Send + Sync>;

/// Maximum automatic continuations when a model hits its output token limit
/// before producing a final answer or a complete tool call.
const MAX_LENGTH_CONTINUATIONS: u32 = 3;
const LENGTH_NUDGE: &str = "Your previous response was cut off by the max output token limit. Do not repeat earlier reasoning; continue directly with the next concrete tool call or final answer.";
const LENGTH_NUDGE_TOOL: &str = "Your previous response was cut off by the max output token limit and the incomplete tool call was not executed. Reissue a complete, concise next step.";
/// Maximum automatic retries when the model finishes with neither a final
/// answer nor a complete tool call (empty response / malformed tool turn).
const MAX_EMPTY_CONTINUATIONS: u32 = 2;
const EMPTY_NUDGE: &str = "Your previous response contained no final answer or complete tool call. Continue the task: either call a tool with complete arguments or give a concise final answer.";

/// Persist a synthetic failed result for a tool call that will not run (or did
/// not finish) and advance the session leaf so the next request sees it.
async fn append_tool_failure(
    deps: &RunDeps,
    session_id: &SessionId,
    leaf: &mut Option<MessageId>,
    call_id: CallId,
    output: &str,
) {
    match deps
        .store
        .append_message(
            session_id,
            leaf.as_ref(),
            MessagePayload::ToolResult {
                call_id,
                output: output.to_string(),
                prompt_output: None,
                ok: false,
                duration_ms: 0,
                timeout_ms: 0,
            },
        )
        .await
    {
        Ok(message) => *leaf = Some(message.id),
        Err(e) => tracing::warn!(error = %e, "failed to record a synthetic tool result"),
    }
}

/// Bind a session-aware emitter to one session.
pub fn bind_events(events_for: EventForFn, session: &SessionId) -> EventFn {
    let sid = session.clone();
    Arc::new(move |event| events_for(&sid, event))
}

pub trait Approver: Send + Sync {
    /// Whether a human can actually answer an approval prompt in this run.
    /// Roles and headless runs use `DenyAll`, so they must never emit a
    /// human approval card that nobody can resolve.
    fn can_ask(&self) -> bool {
        true
    }

    fn approve<'a>(
        &'a self,
        call_id: &'a CallId,
        tool: &'a str,
        args: &'a Value,
        ruling: &'a Ruling,
    ) -> BoxFuture<'a, bool>;
}

/// Deny everything; used by roles and headless runs.
pub struct DenyAll;

impl Approver for DenyAll {
    fn can_ask(&self) -> bool {
        false
    }

    fn approve<'a>(
        &'a self,
        _call_id: &'a CallId,
        _tool: &'a str,
        _args: &'a Value,
        _ruling: &'a Ruling,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }
}

pub struct RunDeps {
    pub store: Store,
    pub registry: Arc<Registry>,
    pub http: reqwest::Client,
    pub cfg: Config,
    pub proxy_env: BTreeMap<String, String>,
    pub events: EventFn,
    pub approver: Arc<dyn Approver>,
    pub roles: Option<Arc<dyn RoleFacade>>,
    pub mcp: Option<Arc<crate::mcp::McpManager>>,
    /// Text injected by the UI at the next turn boundary.
    pub steers: Arc<tokio::sync::Mutex<Vec<String>>>,
    /// Serializes approval requests so the user is only ever shown one pending
    /// tool approval at a time, even if a future tool runs in a parallel batch.
    pub approval_gate: tokio::sync::Mutex<()>,
    /// Number of calls currently waiting for a human approval. The wall-clock
    /// budget is paused while this is non-zero because human approval has no
    /// timeout.
    pub human_waiting: Arc<std::sync::atomic::AtomicUsize>,
}

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub run_id: RunId,
    pub user_text: Option<String>,
    pub cancel: CancellationToken,
    pub role_prompt: Option<String>,
    /// Tool allowlist; `None` keeps every enabled tool.
    pub tools: Option<Vec<String>>,
    pub depth: u32,
    pub images: Vec<crate::model::message::ImagePart>,
    /// Hard token budget for this run. `None` means the parent/root budget.
    pub max_tokens: Option<u32>,
    /// Hard wall-clock budget in milliseconds.
    pub max_wall_clock_ms: Option<u64>,
    /// Reason reported when one of the hard budgets above is exhausted.
    pub limit_reason: RunEndReason,
}

pub use crate::core::run_util::RunOutcome;

pub async fn run_agent(
    deps: Arc<RunDeps>,
    session_id: &SessionId,
    project_id: Option<&ProjectId>,
    mut opts: RunOptions,
) -> RunOutcome {
    let mut outcome = RunOutcome {
        run_id: opts.run_id.clone(),
        reason: RunEndReason::Error,
        error: None,
        turns: 0,
        usage: Usage::default(),
        text: String::new(),
    };
    let emit = |ev: EmaEvent| (deps.events)(ev);
    emit(EmaEvent::RunStart {
        run_id: opts.run_id.clone(),
        session_id: session_id.clone(),
        at_ms: crate::store::now_ms(),
    });

    let session = match deps.store.get_session(session_id).await {
        Ok(s) => s,
        Err(e) => {
            outcome.error = Some(e.to_string());
            finish(&emit, &outcome);
            return outcome;
        }
    };
    let pid = project_id
        .cloned()
        .or_else(|| session.project_id.clone())
        .unwrap_or_else(|| ProjectId::from_db(String::new()));
    let cwd = PathBuf::from(&session.cwd);
    let enabled: Vec<String> = deps.cfg.tools.enabled.clone();
    let mut tools: Vec<ToolInfo> = deps
        .registry
        .infos_with(&enabled, Some(&deps.cfg))
        .into_iter()
        .filter(|t| t.enabled)
        .collect();
    // Sub-agents never get a RoleFacade, so do not advertise the agent
    // tool they cannot use even when they inherited the parent tool set.
    if deps.roles.is_none() {
        tools.retain(|t| t.name != "agent" && t.name != "subagent" && t.name != "role");
    }
    if let Some(allowed) = &opts.tools {
        tools.retain(|t| allowed.iter().any(|name| name == &t.name));
    }
    tools.sort_by(|a, b| a.name.cmp(&b.name));

    // MCP tools are not advertised up front: the prompt gets one line per
    // server and `toolbox` fetches the schema on demand. Without `toolbox`
    // there is no way to reach them, so the summaries are omitted too.
    let has_toolbox = tools.iter().any(|t| t.name == "toolbox");
    let mcp_services = match (&deps.mcp, has_toolbox) {
        (Some(mcp), true) => mcp.briefs(deps.cfg.tools.mcp_servers.as_deref()).await,
        _ => Vec::new(),
    };
    // Tools whose schemas `toolbox describe` loaded on demand during this run.
    // Drained after every tool batch so the next request carries them.
    let activated: Arc<Mutex<Vec<ToolInfo>>> = Arc::new(Mutex::new(Vec::new()));

    let mut extras: Vec<String> = Vec::new();
    if let Some(prompt) = opts.role_prompt.as_deref() {
        extras.push(prompt.to_string());
    }
    let snapshot = match build_snapshot(
        &deps.store,
        &deps.cfg,
        &pid,
        &cwd,
        &mcp_services,
        &extras,
    )
    .await
    {
        Ok(s) => s,
        Err(e) => {
            outcome.error = Some(format!("prompt assembly failed: {e}"));
            finish(&emit, &outcome);
            return outcome;
        }
    };

    // Project state rides along with the user's turn, not inside the
    // cacheable system prefix.
    let turn_context = crate::core::inject::turn_context(&snapshot.vars.agents_md);

    let mode = deps.cfg.policy.mode;

    let mut leaf: Option<MessageId> = session.leaf_message_id.clone();
    // A previous process may have stopped after persisting an assistant tool
    // call but before its result. Close those trailing calls so the next
    // request has a complete tool-call/tool-result pair and the loop can move.
    match repair_trailing_tool_calls(&deps.store, &session, leaf.as_ref()).await {
        Ok(Some(next)) => {
            tracing::warn!(session_id = %session.id, "repaired dangling tool calls before run");
            leaf = Some(next);
        }
        Ok(None) => {}
        Err(e) => {
            outcome.error = Some(e.to_string());
            finish(&emit, &outcome);
            return outcome;
        }
    }
    let has_text = opts
        .user_text
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty());
    if has_text || !opts.images.is_empty() {
        let text = opts.user_text.clone().unwrap_or_default();
        let mut content = Vec::new();
        if !text.is_empty() {
            content.push(ContentBlock::Text { text: text.clone() });
        }
        for img in &opts.images {
            content.push(ContentBlock::Image {
                mime: img.mime.clone(),
                data: img.data.clone(),
            });
        }
        let msg = match deps
            .store
            .append_message(
                &session.id,
                leaf.as_ref(),
                MessagePayload::Message {
                    role: Role::User,
                    content,
                    usage: None,
                },
            )
            .await
        {
            Ok(m) => m,
            Err(e) => {
                outcome.error = Some(e.to_string());
                finish(&emit, &outcome);
                return outcome;
            }
        };
        if session.title.as_deref().unwrap_or("").is_empty() {
            let title: String = if text.trim().is_empty() {
                "Image".into()
            } else {
                text.chars().take(60).collect()
            };
            let _ = deps.store.touch_session(&session.id, Some(&title)).await;
        }
        leaf = Some(msg.id);
    }

    let run_files = Arc::new(RunFiles::default());
    let mut total_usage = Usage::default();
    let mut last_signature = String::new();
    let mut repeated = 0u32;
    let mut final_text = String::new();
    let mut compact_boundary = false;
    let mut steer_failed = false;
    let mut length_retries = 0u32;
    let mut max_tokens_boost = 0u32;
    let mut empty_retries = 0u32;
    let mut continuation_nudge: Option<&'static str> = None;
    let mut last_prompt_tokens = 0u32;
    let system_tokens = crate::model::message::estimate_tokens(&snapshot.system_text())
        + turn_context
            .iter()
            .map(|b| crate::model::message::estimate_tokens(b))
            .sum::<usize>();

    // A wall-clock budget cancels a child token rather than the parent's
    // token. This keeps UI cancellation (which may be promoted to Done when
    // the user accepts) distinct from a hard budget exhaustion.
    let parent_cancel = opts.cancel.clone();
    let run_cancel = parent_cancel.child_token();
    opts.cancel = run_cancel.clone();
    let limit_hit = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // No wall-clock budget unless the caller explicitly asks for one (for
    // example a sub-agent spawned with max_wall_clock_ms). Main runs and ordinary
    // roles run until they finish or are cancelled.
    let watcher = opts.max_wall_clock_ms.map(|ms| {
        let budget = std::time::Duration::from_millis(ms.max(1));
        let parent = parent_cancel.clone();
        let child = run_cancel.clone();
        let flag = limit_hit.clone();
        let waiting = deps.human_waiting.clone();
        tokio::spawn(async move {
            let mut active = std::time::Duration::ZERO;
            let mut since = std::time::Instant::now();
            loop {
                if parent.is_cancelled() {
                    return;
                }
                if waiting.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                    // Freeze the budget while waiting for a human decision.
                    since = std::time::Instant::now();
                    tokio::select! {
                        _ = parent.cancelled() => return,
                        _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
                    }
                    continue;
                }
                active += since.elapsed();
                since = std::time::Instant::now();
                if active >= budget {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    child.cancel();
                    return;
                }
                let left = budget - active;
                tokio::select! {
                    _ = parent.cancelled() => return,
                    _ = tokio::time::sleep(left.min(std::time::Duration::from_millis(100))) => {}
                }
            }
        })
    });

    let mut turn = 0u32;
    loop {
        turn = turn.saturating_add(1);
        if opts.cancel.is_cancelled() {
            outcome.reason = RunEndReason::Canceled;
            break;
        }
        outcome.turns = turn;
        emit(EmaEvent::TurnStart {
            turn,
            max_turns: 0,
        });
        // Steering is applied only at a turn boundary, never mid-stream.
        let pending: Vec<String> = deps.steers.lock().await.drain(..).collect();
        for text in pending {
            let content = text.clone();
            match deps
                .store
                .append_message(
                    &session.id,
                    leaf.as_ref(),
                    MessagePayload::Message {
                        role: Role::User,
                        content: vec![ContentBlock::Text { text: content }],
                        usage: None,
                    },
                )
                .await
            {
                Ok(m) => {
                    leaf = Some(m.id);
                    emit(EmaEvent::SteerApplied { text });
                }
                Err(e) => {
                    outcome.error = Some(e.to_string());
                    outcome.reason = RunEndReason::Error;
                    steer_failed = true;
                    break;
                }
            }
        }
        if steer_failed {
            break;
        }

        // Turn boundary: compaction runs before the request, never mid-stream.
        // Each step sends the whole visible context and replaces it with one
        // summary. There is no cooldown; at most four steps run in one turn.
        let mut compact_rounds = 0u32;
        let mut overflow = false;
        // The provider-reported prompt size from the previous turn is a lower
        // bound on the next request; it catches local tokenizer mismatches.
        let mut observed_prompt_tokens = last_prompt_tokens as usize;
        loop {
            let current = match load_path(&deps.store, &session, leaf.as_ref()).await {
                Ok(p) => p,
                Err(e) => {
                    outcome.error = Some(e.to_string());
                    outcome.reason = RunEndReason::Error;
                    break;
                }
            };
            let needs_summary =
                over_threshold(&deps.cfg, system_tokens, &current, observed_prompt_tokens);
            if !needs_summary {
                break;
            }
            if compact_rounds >= 4 {
                if over_window(&deps.cfg, system_tokens, &current, observed_prompt_tokens) {
                    overflow = true;
                }
                break;
            }
            compact_rounds += 1;
            match compact_turn(
                &deps.store,
                &deps.cfg,
                &deps.http,
                &session,
                &current,
                system_tokens,
                observed_prompt_tokens,
                opts.run_id.as_str(),
                turn,
                &opts.cancel,
            )
            .await
            {
                Some(outcome) => {
                    if let Some(ev) = compaction_event(&outcome.message) {
                        emit(ev);
                    }
                    leaf = Some(outcome.leaf_message_id);
                    compact_boundary = true;
                    // The context was replaced; stale pre-compaction usage
                    // must not keep triggering compaction or limit max_tokens.
                    observed_prompt_tokens = 0;
                    last_prompt_tokens = 0;
                }
                None => {
                    // Nothing left to summarize; only stop if the full context
                    // window itself is exceeded.
                    if over_window(&deps.cfg, system_tokens, &current, observed_prompt_tokens) {
                        overflow = true;
                    } else if needs_summary {
                        tracing::warn!(
                            messages = current.len(),
                            "compaction made no further progress; continuing above compact_at"
                        );
                    }
                    break;
                }
            }
        }
        if overflow {
            outcome.reason = RunEndReason::Overflow;
            break;
        }

        let path = match load_path(&deps.store, &session, leaf.as_ref()).await {
            Ok(p) => p,
            Err(e) => {
                outcome.error = Some(e.to_string());
                break;
            }
        };
        if over_threshold(&deps.cfg, system_tokens, &path, observed_prompt_tokens) {
            tracing::warn!(
                "context is still above the compaction threshold after bounded compaction; continuing the request"
            );
        }
        let projection = match project_slice(&path) {
            Ok(p) => p,
            Err(e) => {
                outcome.error = Some(e.to_string());
                break;
            }
        };
        let mut messages = to_openai(&snapshot.system, &projection.messages);
        if !turn_context.is_empty() {
            with_turn_context(&mut messages, &turn_context);
        }
        if let Some(nudge) = continuation_nudge.take() {
            messages.push(serde_json::json!({"role": "user", "content": nudge}));
        }
        let base_max_tokens = deps.cfg.model.effective_max_output_tokens();
        let max_tokens = if max_tokens_boost == 0 {
            base_max_tokens
        } else {
            // A reasoning model can spend the whole output budget on hidden
            // reasoning. Retry with a larger budget (capped by the context
            // window) instead of ending the run with an empty answer. Keep
            // the boost for the rest of the run so later turns do not thrash.
            let boosted = base_max_tokens.saturating_mul(1u32 << max_tokens_boost.min(2));
            let context_window = deps
                .cfg
                .model
                .context_window_for(deps.cfg.model.effective_model())
                .unwrap_or(deps.cfg.context.window as u32);
            let remaining = context_window.saturating_sub(last_prompt_tokens);
            boosted.min(remaining.max(base_max_tokens))
        };
        let params = ChatParams {
            base_url: deps.cfg.model.effective_base_url().to_string(),
            api_key: deps.cfg.model.effective_api_key().to_string(),
            model: deps.cfg.model.effective_model().to_string(),
            messages: messages.clone(),
            tools: openai_tools(&tools),
            max_tokens,
            temperature: deps.cfg.model.effective_temperature(),
            reasoning_effort: deps.cfg.model.effective_reasoning_effort(),
            prompt_cache_key: Some(session.id.as_str().to_string()),
            stream: true,
        };

        let started = std::time::Instant::now();
        let log = CallLog {
            store: &deps.store,
            session_id: &session.id,
            run_id: opts.run_id.as_str(),
            turn,
            kind: crate::store::llm_call_repo::LlmCallKind::Chat,
            compact_boundary,
            prompt_cache_key: Some(session.id.as_str().to_string()),
            model: deps.cfg.model.effective_model(),
            base_url: deps.cfg.model.effective_base_url(),
            params: &params,
            messages: &messages,
            started,
            keep_raw: deps.cfg.storage.keep_llm_raw,
            max_raw_bytes: deps.cfg.storage.llm_raw_max_bytes,
        };
        let events = deps.events.clone();
        let mut on_delta = move |d: Delta| match d {
            Delta::Text(t) => events(EmaEvent::TextDelta { text: t }),
            Delta::Thinking(t) => events(EmaEvent::ThinkingDelta { text: t }),
            Delta::ToolCall { .. } => {}
        };
        let out = openai::chat(&deps.http, &params, &opts.cancel, &mut on_delta).await;
        let out = match out {
            Ok(o) => o,
            Err(e) => {
                log.err(&e).await;
                if matches!(e, openai::LlmError::Canceled) {
                    outcome.reason = RunEndReason::Canceled;
                } else {
                    outcome.reason = RunEndReason::Error;
                    outcome.error = Some(format!("{}: {}", e.code(), e));
                }
                break;
            }
        };

        log.ok(&out).await;
        compact_boundary = false;
        last_prompt_tokens = out.usage.prompt_tokens;

        total_usage.prompt_tokens += out.usage.prompt_tokens;
        total_usage.completion_tokens += out.usage.completion_tokens;
        total_usage.total_tokens += out.usage.total_tokens;
        if let Some(c) = out.usage.cached_tokens {
            total_usage.cached_tokens = Some(total_usage.cached_tokens.unwrap_or(0) + c);
        }
        emit(EmaEvent::TurnEnd {
            turn,
            usage: out.usage,
        });
        let used_tokens = total_usage.total_tokens.max(
            total_usage
                .prompt_tokens
                .saturating_add(total_usage.completion_tokens),
        );
        let over_tokens = opts.max_tokens.is_some_and(|max| used_tokens >= max);
        if !out.text.is_empty() {
            final_text = out.text.clone();
        }

        let mut blocks: Vec<ContentBlock> = Vec::new();
        // Keep the canonical reading order: reasoning, answer, tool calls.
        if !out.thinking.is_empty() {
            blocks.push(ContentBlock::Thinking {
                text: out.thinking.clone(),
            });
        }
        if !out.text.is_empty() {
            blocks.push(ContentBlock::Text {
                text: out.text.clone(),
            });
        }
        let mut calls: Vec<(CallId, String, Value)> = Vec::new();
        for tc in &out.tool_calls {
            let id = if tc.id.trim().is_empty() {
                CallId::new()
            } else {
                CallId::from_db(tc.id.clone())
            };
            let args = serde_json::from_str::<Value>(&tc.arguments)
                .unwrap_or_else(|_| Value::String(tc.arguments.clone()));
            blocks.push(ContentBlock::ToolCall {
                id: id.clone(),
                name: tc.name.clone(),
                arguments: args.clone(),
            });
            calls.push((id, tc.name.clone(), args));
        }
        if blocks.is_empty() {
            blocks.push(ContentBlock::Text {
                text: String::new(),
            });
        }
        let assistant = match deps
            .store
            .append_message(
                &session.id,
                leaf.as_ref(),
                MessagePayload::Message {
                    role: Role::Assistant,
                    content: blocks,
                    usage: Some(out.usage),
                },
            )
            .await
        {
            Ok(m) => m,
            Err(e) => {
                outcome.error = Some(e.to_string());
                break;
            }
        };
        let assistant_id = assistant.id.clone();
        leaf = Some(assistant_id.clone());

        if over_tokens {
            // Keep the transcript well-formed: every requested tool call gets
            // an explicit result even though no tool is executed.
            for (call_id, _, _) in &calls {
                append_tool_failure(
                    &deps,
                    &session.id,
                    &mut leaf,
                    call_id.clone(),
                    "sub-agent token budget exceeded",
                )
                .await;
            }
            outcome.reason = opts.limit_reason;
            outcome.error = Some(format!(
                "run token budget exceeded ({} tokens)",
                opts.max_tokens.unwrap_or_default()
            ));
            break;
        }

        if out.finish_reason.as_deref() == Some("length") {
            if length_retries >= MAX_LENGTH_CONTINUATIONS {
                for (call_id, _, _) in &calls {
                    append_tool_failure(
                        &deps,
                        &session.id,
                        &mut leaf,
                        call_id.clone(),
                        "model output hit the max output token limit; tool call was not executed",
                    )
                    .await;
                }
                outcome.reason = RunEndReason::Error;
                outcome.error = Some(format!(
                    "model output hit the max token limit {MAX_LENGTH_CONTINUATIONS} times in a row"
                ));
                break;
            }
            length_retries += 1;
            max_tokens_boost = max_tokens_boost.max(length_retries);
            // The response was cut off: never execute a possibly incomplete
            // tool call, but keep the transcript well-formed.
            for (call_id, _, _) in &calls {
                append_tool_failure(
                    &deps,
                    &session.id,
                    &mut leaf,
                    call_id.clone(),
                    "model output was truncated by the max output token limit; tool call was not executed",
                )
                .await;
            }
            continuation_nudge = Some(if calls.is_empty() {
                LENGTH_NUDGE
            } else {
                LENGTH_NUDGE_TOOL
            });
            tracing::warn!(
                turn,
                retry = length_retries,
                completion_tokens = out.usage.completion_tokens,
                "model hit max output tokens; continuing"
            );
            continue;
        }

        length_retries = 0;

        let finish = out.finish_reason.as_deref();
        if matches!(
            finish,
            Some("content_filter") | Some("error") | Some("cancelled") | Some("canceled")
        ) {
            let output = format!(
                "model response stopped with finish_reason {}; tool call was not executed",
                finish.unwrap_or("unknown")
            );
            for (call_id, _, _) in &calls {
                append_tool_failure(&deps, &session.id, &mut leaf, call_id.clone(), &output).await;
            }
            outcome.reason = RunEndReason::Error;
            outcome.error = Some(format!(
                "model response stopped with finish_reason {}",
                finish.unwrap_or("unknown")
            ));
            break;
        }

        // Some providers end a turn with an empty body, or claim tool_calls
        // without returning any call. Treat that as a recoverable malformed
        // turn instead of silently ending the run as Done.
        let malformed_tool_turn = finish == Some("tool_calls") && calls.is_empty();
        let empty_turn = calls.is_empty() && out.text.trim().is_empty();
        if malformed_tool_turn || empty_turn {
            if empty_retries >= MAX_EMPTY_CONTINUATIONS {
                outcome.reason = RunEndReason::Error;
                outcome.error = Some(format!(
                    "model returned no final answer or complete tool call after {MAX_EMPTY_CONTINUATIONS} retries (finish_reason: {})",
                    finish.unwrap_or("none")
                ));
                break;
            }
            empty_retries += 1;
            continuation_nudge = Some(EMPTY_NUDGE);
            tracing::warn!(
                turn,
                retry = empty_retries,
                finish_reason = finish.unwrap_or("none"),
                "model returned an empty or malformed response; continuing"
            );
            continue;
        }
        empty_retries = 0;

        if calls.is_empty() {
            if opts.cancel.is_cancelled() {
                outcome.reason = RunEndReason::Canceled;
                break;
            }
            // A steer that arrived during this final turn still deserves a
            // turn boundary. Do not silently drop it by finishing the run.
            if !deps.steers.lock().await.is_empty() {
                continue;
            }
            outcome.reason = RunEndReason::Done;
            break;
        }

        let signature = calls
            .iter()
            .map(|(_, n, a)| format!("{n}:{}", a))
            .collect::<Vec<_>>()
            .join("|");
        if signature == last_signature {
            repeated += 1;
        } else {
            repeated = 1;
            last_signature = signature;
        }
        if repeated >= 3 {
            outcome.reason = RunEndReason::Stalled;
            outcome.error =
                Some("the model repeated the same tool calls three turns in a row".into());
            break;
        }

        let env = CallEnv {
            deps: &deps,
            session: &session,
            cwd: &cwd,
            pid: &pid,
            mode,
            opts: &opts,
            run_files: &run_files,
            tools: &tools,
            activated: &activated,
            assistant_id: &assistant_id,
            turn,
        };
        let mut canceled = false;
        let mut queue: VecDeque<(CallId, String, Value)> = calls.into();
        while let Some((call_id, name, args)) = queue.pop_front() {
            if canceled || opts.cancel.is_cancelled() {
                // Abort leaves no dangling call ids: every remaining call gets
                // an explicit failed result, even though we stop executing.
                canceled = true;
                append_tool_failure(&deps, &session.id, &mut leaf, call_id, "canceled").await;
                continue;
            }
            let parallel = deps
                .registry
                .get(&name)
                .is_some_and(|t| t.execution_mode() == ExecutionMode::Parallel);
            if parallel {
                // Run a contiguous parallel batch concurrently, but persist
                // results in assistant source order via FuturesOrdered.
                let mut batch = vec![(call_id, name, args)];
                while let Some(front) = queue.front() {
                    let more = deps
                        .registry
                        .get(&front.1)
                        .is_some_and(|t| t.execution_mode() == ExecutionMode::Parallel);
                    if !more {
                        break;
                    }
                    if let Some(item) = queue.pop_front() {
                        batch.push(item);
                    }
                }
                let mut futures = FuturesOrdered::new();
                for (id, n, a) in batch {
                    futures.push_back(execute_call_result(&env, id, n, a));
                }
                while let Some((id, result)) = futures.next().await {
                    if let Some(next) = record_result(&env, leaf.as_ref(), id, result).await {
                        leaf = Some(next);
                    }
                }
                if opts.cancel.is_cancelled() {
                    canceled = true;
                }
                continue;
            }
            if let Some(next) = execute_call(&env, leaf.as_ref(), call_id, name, args).await {
                leaf = Some(next);
            }
        }
        // Schemas loaded by `toolbox describe` land here: the next request
        // carries them. The prefix grows once, then stays stable for the run.
        let fresh: Vec<ToolInfo> = {
            let mut guard = activated.lock().unwrap_or_else(|e| e.into_inner());
            let mut fresh = std::mem::take(&mut *guard);
            if let Some(allowed) = &opts.tools {
                fresh.retain(|t| allowed.iter().any(|name| name == &t.name));
            }
            fresh
        };
        if !fresh.is_empty() {
            for info in fresh {
                if !tools.iter().any(|t| t.name == info.name) {
                    tools.push(info);
                }
            }
            tools.sort_by(|a, b| a.name.cmp(&b.name));
        }

        if canceled {
            outcome.reason = RunEndReason::Canceled;
            break;
        }
    }
    // A normal completion (`Done`) leaves detached (`wait:false`) sub-agents
    // running in the background: the user asked for them to outlive the turn
    // that dispatched them. Only cancellation, errors, or budget exhaustion
    // stop the whole tree. Child tokens are derived from opts.cancel, so an
    // explicit parent cancellation propagates immediately; cancel_all is the
    // explicit backstop and we wait for terminal rows so `run_end` never
    // precedes a `role_end` in those failure paths.
    if !matches!(outcome.reason, RunEndReason::Done) {
        opts.cancel.cancel();
        if let Some(roles) = &deps.roles {
            roles.cancel_all().await;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            match deps.store.active_role_runs_under(&session.id).await {
                Ok(ids) if ids.is_empty() => break,
                Ok(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
                Err(_) => break,
            }
        }
    }
    if let Some(ms) = opts.max_wall_clock_ms {
        if limit_hit.load(std::sync::atomic::Ordering::SeqCst)
            && !matches!(outcome.reason, RunEndReason::Done)
        {
            outcome.reason = opts.limit_reason;
            if outcome.error.is_none() {
                outcome.error = Some(format!("run wall-clock budget exceeded ({ms} ms)"));
            }
        }
    }
    if let Some(w) = watcher {
        w.abort();
    }
    outcome.usage = total_usage;
    outcome.text = final_text;
    finish(&emit, &outcome);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_events_routes_to_the_bound_session() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        let events_for: EventForFn = Arc::new(move |sid, event| {
            sink.lock().unwrap().push((sid.as_str().to_string(), event));
        });
        let a = SessionId::new();
        let b = SessionId::new();
        let emit_a = bind_events(events_for.clone(), &a);
        let emit_b = bind_events(events_for, &b);
        emit_a(EmaEvent::RunEnd {
            run_id: RunId::new(),
            reason: RunEndReason::Done,
            error: None,
        });
        emit_b(EmaEvent::RunEnd {
            run_id: RunId::new(),
            reason: RunEndReason::Canceled,
            error: None,
        });
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].0, a.as_str());
        assert_eq!(seen[1].0, b.as_str());
        assert!(matches!(
            seen[0].1,
            EmaEvent::RunEnd {
                reason: RunEndReason::Done,
                ..
            }
        ));
        assert!(matches!(
            seen[1].1,
            EmaEvent::RunEnd {
                reason: RunEndReason::Canceled,
                ..
            }
        ));
    }
}
