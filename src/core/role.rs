//! Sub-agent dispatch: one child session per run, depth capped at 1.
//! Sub-agents inherit the parent's workspace tool, MCP and skill scope (minus
//! dispatch), always use AI approval for tool calls, and may override model
//! parameters chosen by the main agent.

use crate::core::run::{bind_events, run_agent, DenyAll, EventFn, EventForFn, RunDeps, RunOptions};
use crate::model::config::{Config, PolicyMode};
use crate::model::event::{EmaEvent, RoleStatus};
use crate::model::ids::{ProjectId, RunId, SessionId};
use crate::store::role_repo::RoleRun;
use crate::store::Store;
use crate::tools::{Registry, RoleFacade, SubagentSpec};
use futures::future::BoxFuture;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Cancellation reasons written to aborted `role_runs` rows.
pub const ABORT_REASON_MAIN_AGENT: &str = "aborted by main agent";
pub const ABORT_REASON_PARENT: &str = "canceled by parent run";
pub const ABORT_REASON_BEFORE_START: &str = "canceled before start";

/// Live child run controls: steering queue, cancellation token, and the first
/// cancellation reason recorded (so an aborted row can explain why it ended).
#[derive(Clone)]
pub struct ActiveRole {
    pub steers: Arc<Mutex<Vec<String>>>,
    pub cancel: CancellationToken,
    pub reason: Arc<std::sync::Mutex<Option<String>>>,
}

impl ActiveRole {
    pub fn new(steers: Arc<Mutex<Vec<String>>>, cancel: CancellationToken) -> Self {
        Self {
            steers,
            cancel,
            reason: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    pub fn record_reason(&self, reason: &str) {
        let mut slot = self.reason.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(reason.to_string());
        }
    }

    pub fn cancel_with_reason(&self, reason: &str) {
        self.record_reason(reason);
        self.cancel.cancel();
    }

    pub fn recorded_reason(&self) -> Option<String> {
        self.reason.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Record `reason` on each listed live run and cancel its token.
pub async fn cancel_active_roles(active: &ActiveMap, ids: &[String], reason: &str) {
    let roles: Vec<ActiveRole> = {
        let guard = active.lock().await;
        ids.iter()
            .filter_map(|id| guard.get(id).cloned())
            .collect()
    };
    for role in roles {
        role.cancel_with_reason(reason);
    }
}

/// Live child runs: steering queue, cancellation token and abort reason.
pub type ActiveMap = Arc<Mutex<HashMap<String, ActiveRole>>>;

pub struct RoleManager {
    pub store: Store,
    pub registry: Arc<Registry>,
    pub http: reqwest::Client,
    pub cfg: Config,
    pub proxy_env: BTreeMap<String, String>,
    /// Emitter bound to `parent_session` for sub-agent lifecycle events.
    pub events: EventFn,
    /// Session-aware emitter used to give each child its own event stream.
    pub events_for: EventForFn,
    pub parent_session: SessionId,
    pub project_id: ProjectId,
    pub cwd: PathBuf,
    pub depth: u32,
    pub mcp: Option<Arc<crate::mcp::McpManager>>,
    /// Live child runs, keyed by sub-agent run id.
    pub active: ActiveMap,
}

impl RoleManager {
    fn child_deps(
        &self,
        cfg: Config,
        http: reqwest::Client,
        proxy_env: BTreeMap<String, String>,
        parent_session: &SessionId,
        run_id: &RunId,
    ) -> RunDeps {
        let child_stream = bind_events(self.events_for.clone(), parent_session);
        let inner = child_stream.clone();
        let lifecycle = self.events.clone();
        let rid = run_id.clone();
        let turns = Arc::new(AtomicU32::new(0));
        let tokens = Arc::new(AtomicU32::new(0));
        let last_emit = Arc::new(AtomicU64::new(0));
        let child_events: EventFn = Arc::new(move |ev| {
            let emit_update = match &ev {
                EmaEvent::TurnEnd { turn, usage } => {
                    turns.store(*turn, Ordering::SeqCst);
                    tokens.fetch_add(usage.total_tokens, Ordering::SeqCst);
                    true
                }
                EmaEvent::ToolEnd { .. } => {
                    let now = crate::store::now_ms().max(0) as u64;
                    if now.saturating_sub(last_emit.load(Ordering::SeqCst)) >= 250 {
                        last_emit.store(now, Ordering::SeqCst);
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            };
            if emit_update {
                lifecycle(EmaEvent::RoleUpdate {
                    run_id: rid.clone(),
                    status: RoleStatus::Running,
                    turns: turns.load(Ordering::SeqCst),
                    tokens: tokens.load(Ordering::SeqCst),
                });
            }
            inner(ev);
        });
        RunDeps {
            store: self.store.clone(),
            registry: self.registry.clone(),
            http,
            cfg,
            proxy_env,
            events: child_events,
            approver: Arc::new(DenyAll),
            roles: None,
            mcp: self.mcp.clone(),
            steers: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            approval_gate: tokio::sync::Mutex::new(()),
        }
    }

    async fn spawn_inner(
        &self,
        task: &str,
        wait: bool,
        parent_cancel: CancellationToken,
        spec: SubagentSpec,
    ) -> Result<RoleSpawnResult, String> {
        // Depth is capped at 1: only the main agent (depth 0) may dispatch.
        if self.depth >= 1 {
            return Err("sub-agents cannot spawn further sub-agents".into());
        }
        // Start from the parent's effective config (including any per-prompt
        // model selection) and apply the main agent's explicit overrides.
        // This keeps the workspace's enabled built-in tools, MCP scope and
        // skills scope inherited from the main agent.
        let mut child_cfg = self.cfg.clone();
        apply_spawn_spec(&mut child_cfg, &spec)?;
        let model = child_cfg.model.effective_model().to_string();
        if !child_cfg.subagents.allows(&child_cfg.model.provider, &model) {
            return Err(format!(
                "model is not allowed for sub-agents: {}/{}",
                child_cfg.model.provider, model
            ));
        }

        let (child_http, child_env) = (self.http.clone(), self.proxy_env.clone());
        let proxy: Option<crate::model::ids::ProxyId> = None;

        let cwd_str = self.cwd.to_string_lossy().to_string();
        let title: String = task.chars().take(60).collect();
        let (child, run) = self
            .store
            .create_role_run_with_session(
                &self.parent_session,
                Some(&self.project_id),
                &cwd_str,
                Some(title.as_str()),
                &model,
                task,
                proxy.as_ref(),
                self.cfg.subagents.max_per_session,
            )
            .await
            .map_err(|e| match e {
                crate::store::StoreError::Limit(msg) => msg,
                other => other.to_string(),
            })?;
        let deps = Arc::new(self.child_deps(
            child_cfg, child_http, child_env, &child.id, &run.id,
        ));
        // Child token: aborting a single sub-agent cancels only it, while
        // stopping the parent (opts.cancel) immediately cancels every child
        // token, including detached runs that are still executing.
        let cancel = parent_cancel.child_token();
        let role = ActiveRole::new(deps.steers.clone(), cancel.clone());
        let reason_slot = role.reason.clone();
        self.active
            .lock()
            .await
            .insert(run.id.as_str().to_string(), role.clone());
        let active = self.active.clone();
        let store = self.store.clone();
        let events = self.events.clone();
        let run_id = run.id.clone();
        let child_id = child.id.clone();
        let project_id = self.project_id.clone();
        let prompt = format!("<subagent model=\"{model}\">\n{task}\n</subagent>");
        let task_owned = task.to_string();
        let mut opts = RunOptions::new();
        opts.user_text = Some(task_owned.clone());
        opts.role_prompt = Some(prompt);
        opts.depth = self.depth + 1;
        opts.cancel = cancel.clone();
        // Emit the start before queueing so a run aborted while queued still
        // has a matching start/end pair.
        events(EmaEvent::RoleStart {
            run_id: run_id.clone(),
            child_session_id: child_id.clone(),
            role: model.clone(),
            task: task_owned.clone(),
        });

        let child_cancel = cancel.clone();
        let task_fut = async move {
            if child_cancel.is_cancelled() {
                let error = Some(
                    reason_slot
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                        .unwrap_or_else(|| ABORT_REASON_BEFORE_START.to_string()),
                );
                let _ = store
                    .update_role_run(&run_id, RoleStatus::Aborted, 0, 0, error.as_deref(), None)
                    .await;
                events(EmaEvent::RoleEnd {
                    run_id: run_id.clone(),
                    status: crate::model::event::RoleOutcome::Aborted,
                    report: String::new(),
                });
                active.lock().await.remove(run_id.as_str());
                return (
                    crate::model::event::RunEndReason::Canceled,
                    String::new(),
                    error,
                    RoleStatus::Aborted,
                );
            }
            let _ = store
                .update_role_run(&run_id, RoleStatus::Running, 0, 0, None, None)
                .await;
            let out = run_agent(deps, &child_id, Some(&project_id), opts).await;
            let status = match out.reason {
                crate::model::event::RunEndReason::Done => RoleStatus::Settled,
                crate::model::event::RunEndReason::Canceled => RoleStatus::Aborted,
                crate::model::event::RunEndReason::BudgetExceeded => RoleStatus::BudgetExceeded,
                crate::model::event::RunEndReason::Error
                | crate::model::event::RunEndReason::Overflow
                | crate::model::event::RunEndReason::Stalled
                | crate::model::event::RunEndReason::TurnLimit
                | crate::model::event::RunEndReason::TimeLimit => RoleStatus::Failed,
            };
            let error = out.error.clone().or_else(|| match out.reason {
                crate::model::event::RunEndReason::Canceled => Some(
                    reason_slot
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                        .unwrap_or_else(|| ABORT_REASON_PARENT.to_string()),
                ),
                crate::model::event::RunEndReason::TurnLimit => {
                    Some("sub-agent turn limit reached".to_string())
                }
                crate::model::event::RunEndReason::TimeLimit => {
                    Some("sub-agent wall-clock budget exceeded".to_string())
                }
                crate::model::event::RunEndReason::Overflow => {
                    Some("sub-agent context window exceeded".to_string())
                }
                crate::model::event::RunEndReason::Stalled => {
                    Some("sub-agent stalled: repeated the same tool calls".to_string())
                }
                crate::model::event::RunEndReason::Error => Some("sub-agent run failed".to_string()),
                _ => None,
            });
            let _ = store
                .update_role_run(
                    &run_id,
                    status,
                    out.usage.total_tokens as i64,
                    out.turns as i64,
                    error.as_deref(),
                    Some(&out.text),
                )
                .await;
            events(EmaEvent::RoleEnd {
                run_id: run_id.clone(),
                status: status
                    .outcome()
                    .unwrap_or(crate::model::event::RoleOutcome::Failed),
                report: out.text.clone(),
            });
            active.lock().await.remove(run_id.as_str());
            (out.reason, out.text, error, status)
        };

        if parent_cancel.is_cancelled() {
            // The parent already gave up before the child got a slot.
            // Still run the task once so it writes a terminal row.
            role.cancel_with_reason(ABORT_REASON_PARENT);
            tokio::spawn(task_fut);
            return Err("canceled".into());
        }
        let handle = tokio::spawn(task_fut);
        if wait {
            tokio::select! {
                joined = handle => {
                    let (reason, text, error, status) = joined
                        .map_err(|e| format!("sub-agent task failed: {e}"))?;
                    let message = match reason {
                        crate::model::event::RunEndReason::Done => {
                            if text.is_empty() {
                                "sub-agent finished with no report".into()
                            } else {
                                text
                            }
                        }
                        // A budget-limited child still hands its partial
                        // report back to the parent instead of losing it.
                        crate::model::event::RunEndReason::BudgetExceeded => {
                            if text.is_empty() {
                                error.unwrap_or_else(|| "sub-agent hit its budget".into())
                            } else {
                                text
                            }
                        }
                        _ => return Err(error.unwrap_or_else(|| format!("sub-agent ended: {reason:?}"))),
                    };
                    Ok(RoleSpawnResult {
                        message,
                        run_id: run.id.clone(),
                        child_session_id: child.id.clone(),
                        status,
                    })
                }
                _ = parent_cancel.cancelled() => {
                    // Dropping the JoinHandle detaches the child task; it
                    // observes the canceled token and writes its terminal
                    // row. Cancel its own descendants too.
                    self.cancel_all().await;
                    Err("canceled".into())
                }
            }
        } else {
            Ok(RoleSpawnResult {
                message: format!(
                    "dispatched sub-agent run {} (model {model}); use the agent tool with op=result / op=steer / op=abort",
                    run.id
                ),
                run_id: run.id.clone(),
                child_session_id: child.id.clone(),
                status: RoleStatus::Queued,
            })
        }
    }

}

pub struct RoleSpawnResult {
    pub message: String,
    pub run_id: RunId,
    pub child_session_id: SessionId,
    pub status: RoleStatus,
}

/// Apply the main agent's per-spawn model and parameter overrides to the
/// child's inherited config.
fn apply_spawn_spec(cfg: &mut Config, spec: &SubagentSpec) -> Result<(), String> {
    if let Some(provider) = spec.provider.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        cfg.model.provider = provider.to_string();
    }
    if let Some(model) = spec.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        // Without an explicit provider, switch to a provider that offers the
        // requested model when the inherited one does not.
        if spec
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .is_none()
        {
            let current_has = cfg
                .model
                .providers
                .get(&cfg.model.provider)
                .is_some_and(|p| p.models.iter().any(|m| m == model));
            if !current_has {
                let allowed_provider = cfg
                    .subagents
                    .allowed_models
                    .iter()
                    .find_map(|entry| {
                        let (provider, allowed_model) = entry.split_once('/')?;
                        (allowed_model == model).then(|| provider.to_string())
                    });
                if let Some(id) = allowed_provider {
                    if cfg.model.providers.contains_key(&id) {
                        cfg.model.provider = id;
                    }
                } else if let Some((id, _)) = cfg
                    .model
                    .providers
                    .iter()
                    .find(|(_, p)| p.models.iter().any(|m| m == model))
                {
                    cfg.model.provider = id.clone();
                }
            }
        }
        cfg.model.model = model.to_string();
    }
    // A model discovered from the provider endpoint may not be listed in the
    // stored provider.models yet; add it for this child run so validation and
    // request building succeed.
    let active_provider = cfg.model.provider.clone();
    let active_model = cfg.model.model.clone();
    if let Some(provider) = cfg.model.providers.get_mut(&active_provider) {
        if !provider.models.iter().any(|m| m == &active_model) {
            provider.models.push(active_model);
        }
    }
    // Child sub-agents inherit the main agent's workspace tool, MCP and skill
    // scope; only dispatch itself is removed so they cannot spawn further
    // sub-agents.
    cfg.tools
        .enabled
        .retain(|tool| tool != "agent" && tool != "subagent" && tool != "role");
    // Sub-agent tool calls are reviewed by AI approval only. They never use
    // the workspace's deny/unrestricted mode and never fall back to a human.
    cfg.policy.mode = PolicyMode::AiApproval;

    let provider = cfg.model.provider.clone();
    let model = cfg.model.model.clone();
    if let Some(effort) = &spec.reasoning_effort {
        // An empty string is an explicit "no effort" override. Write it into
        // the active model's params as well, otherwise a per-model effort
        // would still win over the global fallback.
        if let Some(params) = cfg
            .model
            .providers
            .get_mut(&provider)
            .and_then(|p| p.model_params.get_mut(&model))
        {
            params.reasoning_effort = Some(effort.clone());
        }
        cfg.model.reasoning_effort = if effort.trim().is_empty() {
            None
        } else {
            Some(effort.clone())
        };
    }
    if let Some(max) = spec.max_output_tokens {
        if max == 0 {
            return Err("max_output_tokens must be greater than 0".into());
        }
        cfg.model.max_output_tokens = max;
        if let Some(params) = cfg
            .model
            .providers
            .get_mut(&provider)
            .and_then(|p| p.model_params.get_mut(&model))
        {
            params.max_output_tokens = Some(max);
        }
    }
    if let Some(temp) = spec.temperature {
        if !temp.is_finite() || !(0.0..=2.0).contains(&temp) {
            return Err("temperature must be between 0 and 2".into());
        }
        cfg.model.temperature = temp;
        if let Some(params) = cfg
            .model
            .providers
            .get_mut(&provider)
            .and_then(|p| p.model_params.get_mut(&model))
        {
            params.temperature = Some(temp);
        }
    }
    cfg.validate()
}

impl RoleFacade for RoleManager {
    fn spawn<'a>(
        &'a self,
        task: &'a str,
        wait: bool,
        parent_cancel: CancellationToken,
        spec: SubagentSpec,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            self.spawn_inner(task, wait, parent_cancel, spec)
                .await
                .map(|result| result.message)
        })
    }

    fn list<'a>(&'a self) -> BoxFuture<'a, Vec<RoleRun>> {
        Box::pin(async move {
            self.store
                .list_role_runs(&self.parent_session)
                .await
                .unwrap_or_default()
        })
    }

    fn models(&self) -> Vec<String> {
        crate::core::prompt::subagent_models(&self.cfg)
    }

    fn result<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<RoleRun, String>> {
        Box::pin(async move {
            let id = crate::model::ids::RunId::from_db(run_id.to_string());
            let run = self
                .store
                .get_role_run(&id)
                .await
                .map_err(|e| e.to_string())?;
            if run.parent_session_id != self.parent_session {
                return Err(format!("sub-agent run {run_id} does not belong to this session"));
            }
            Ok(run)
        })
    }

    fn steer<'a>(&'a self, run_id: &'a str, message: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if message.trim().is_empty() {
                return Err("message must not be empty".into());
            }
            let id = crate::model::ids::RunId::from_db(run_id.to_string());
            let run = self
                .store
                .get_role_run(&id)
                .await
                .map_err(|e| e.to_string())?;
            if run.parent_session_id != self.parent_session {
                return Err(format!("sub-agent run {run_id} does not belong to this session"));
            }
            if run.status.is_terminal() {
                return Err(format!("sub-agent {run_id} already ended"));
            }
            let queue = self.active.lock().await.get(run_id).map(|r| r.steers.clone());
            match queue {
                Some(q) => {
                    q.lock().await.push(message.to_string());
                    Ok(())
                }
                None => Err(format!("sub-agent {run_id} is not running in this process")),
            }
        })
    }

    fn abort<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let id = crate::model::ids::RunId::from_db(run_id.to_string());
            let run = self
                .store
                .get_role_run(&id)
                .await
                .map_err(|e| e.to_string())?;
            if run.parent_session_id != self.parent_session {
                return Err(format!("sub-agent run {run_id} does not belong to this session"));
            }
            if run.status.is_terminal() {
                return Ok(());
            }
            let role = self.active.lock().await.get(run_id).cloned();
            match role {
                Some(role) => {
                    role.cancel_with_reason(ABORT_REASON_MAIN_AGENT);
                    Ok(())
                }
                None => Err(format!("sub-agent {run_id} is not running in this process")),
            }
        })
    }

    fn cancel_all<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // The active map is shared by the whole process (agent-dispatched
            // runs included). A child ending must cancel its descendants, not
            // its siblings or unrelated sessions, so scope strictly by session
            // ancestry from the store. Never fall back to canceling every
            // active run when the query fails.
            let under = match self
                .store
                .active_role_runs_under(&self.parent_session)
                .await
            {
                Ok(ids) => ids,
                Err(e) => {
                    tracing::warn!(session = %self.parent_session, error = %e, "cannot list active sub-agent runs to cancel");
                    return;
                }
            };
            if under.is_empty() {
                return;
            }
            cancel_active_roles(&self.active, &under, ABORT_REASON_PARENT).await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::session::SessionKind;

    #[test]
    fn default_spawn_spec_inherits_parent_config() {
        let mut cfg = Config::default();
        cfg.policy.mode = PolicyMode::AiApproval;
        cfg.tools.enabled = vec!["bash".into(), "toolbox".into()];
        cfg.model.model = "parent-model".into();
        cfg.model.reasoning_effort = Some("high".into());

        let mut child = cfg.clone();
        apply_spawn_spec(&mut child, &SubagentSpec::default()).unwrap();

        assert_eq!(child.policy.mode, PolicyMode::AiApproval);
        assert_eq!(child.tools.enabled, vec!["bash", "toolbox"]);
        assert_eq!(child.model.model, "parent-model");
        assert_eq!(child.model.reasoning_effort.as_deref(), Some("high"));
    }

    #[test]
    fn child_inherits_workspace_tool_mcp_and_skill_scope() {
        let mut cfg = Config::default();
        cfg.policy.mode = PolicyMode::Unrestricted;
        cfg.tools.enabled = vec![
            "bash".into(),
            "agent".into(),
            "toolbox".into(),
            "skill".into(),
        ];
        cfg.tools.mcp_servers = Some(vec!["fs".into()]);
        cfg.skills.enabled = Some(vec!["review".into()]);

        let mut child = cfg.clone();
        apply_spawn_spec(&mut child, &SubagentSpec::default()).unwrap();

        assert_eq!(child.tools.enabled, vec!["bash", "toolbox", "skill"]);
        assert_eq!(child.tools.mcp_servers, Some(vec!["fs".into()]));
        assert_eq!(child.skills.enabled, Some(vec!["review".into()]));
        assert_eq!(child.policy.mode, PolicyMode::AiApproval);
    }

    #[test]
    fn spawn_spec_overrides_model_params_and_forces_ai_approval() {
        use crate::model::config::{ModelProvider};
        let mut cfg = Config::default();
        cfg.policy.mode = PolicyMode::Unrestricted;
        cfg.model.provider = "openai".into();
        cfg.model.model = "parent-model".into();
        cfg.model.providers.insert(
            "openai".into(),
            ModelProvider {
                name: "OpenAI".into(),
                base_url: "https://example.test/v1".into(),
                api_key: "secret".into(),
                has_key: false,
                models: vec!["parent-model".into(), "child-model".into()],
                model_params: Default::default(),
            },
        );

        let mut child = cfg.clone();
        apply_spawn_spec(
            &mut child,
            &SubagentSpec {
                model: Some("child-model".into()),
                reasoning_effort: Some("low".into()),
                max_output_tokens: Some(2048),
                temperature: Some(0.2),
                ..SubagentSpec::default()
            },
        )
        .unwrap();

        assert_eq!(child.model.provider, "openai");
        assert_eq!(child.model.model, "child-model");
        assert_eq!(child.model.effective_reasoning_effort().as_deref(), Some("low"));
        assert_eq!(child.model.max_output_tokens_for("child-model"), 2048);
        assert_eq!(child.model.temperature_for("child-model"), 0.2);
        assert_eq!(child.policy.mode, PolicyMode::AiApproval);
    }

    #[test]
    fn empty_effort_beats_per_model_effort() {
        use crate::model::config::{ModelParams, ModelProvider};
        use std::collections::BTreeMap;

        let mut cfg = Config::default();
        let mut params = BTreeMap::new();
        params.insert(
            "parent-model".into(),
            ModelParams {
                reasoning_effort: Some("high".into()),
                ..ModelParams::default()
            },
        );
        cfg.model.providers.insert(
            "openai".into(),
            ModelProvider {
                name: "OpenAI".into(),
                base_url: "https://example.test/v1".into(),
                api_key: "secret".into(),
                has_key: false,
                models: vec!["parent-model".into()],
                model_params: params,
            },
        );
        cfg.model.provider = "openai".into();
        cfg.model.model = "parent-model".into();
        assert_eq!(
            cfg.model.effective_reasoning_effort().as_deref(),
            Some("high")
        );

        let mut child = cfg;
        apply_spawn_spec(
            &mut child,
            &SubagentSpec {
                reasoning_effort: Some(String::new()),
                ..SubagentSpec::default()
            },
        )
        .unwrap();
        assert_eq!(child.model.effective_reasoning_effort(), None);
    }

    #[test]
    fn child_never_keeps_the_subagent_tool() {
        let mut cfg = Config::default();
        cfg.tools.enabled = vec!["bash".into(), "agent".into(), "toolbox".into()];
        apply_spawn_spec(&mut cfg, &SubagentSpec::default()).unwrap();
        assert_eq!(cfg.tools.enabled, vec!["bash", "toolbox"]);
    }

    #[test]
    fn allowed_models_restrict_spawns() {
        let mut cfg = Config::default();
        cfg.model.provider = "openai".into();
        cfg.model.model = "parent-model".into();
        cfg.model.providers.insert(
            "openai".into(),
            crate::model::config::ModelProvider {
                name: "OpenAI".into(),
                base_url: "https://example.test/v1".into(),
                api_key: "secret".into(),
                has_key: false,
                models: vec!["parent-model".into(), "child-model".into()],
                model_params: Default::default(),
            },
        );
        cfg.subagents.allowed_models = vec!["openai/child-model".into()];
        assert!(!cfg.subagents.allows("openai", "parent-model"));
        assert!(cfg.subagents.allows("openai", "child-model"));
        cfg.subagents.allowed_models.clear();
        assert!(cfg.subagents.allows("openai", "parent-model"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn parent_cancel_stops_child_bash_and_clears_active_map() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("child.sh");
        std::fs::write(&script, "#!/bin/bash\necho $$ > child.pid\nsleep 30\n").unwrap();
        let command = format!("bash {}", script.display());
        let args = serde_json::json!({"command": command}).to_string();
        let body = format!(
            "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({"id":"c","object":"chat.completion.chunk","created":1,"model":"mock",
                "choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]}),
            serde_json::json!({"id":"c","object":"chat.completion.chunk","created":1,"model":"mock",
                "choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_child","type":"function",
                    "function":{"name":"bash","arguments":args}}]},"finish_reason":null}]}),
            serde_json::json!({"id":"c","object":"chat.completion.chunk","created":1,"model":"mock",
                "choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
            serde_json::json!({"id":"c","object":"chat.completion.chunk","created":1,"model":"mock",
                "choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}),
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
            .mount(&server)
            .await;

        let store = Store::open_in_memory().await.unwrap();
        let project = store.ensure_project(dir.path()).await.unwrap();
        let parent = store
            .create_session(
                SessionKind::Root,
                Some(&project.id),
                None,
                dir.path().to_str().unwrap(),
                Some("parent"),
            )
            .await
            .unwrap();
        let mut cfg = Config::default();
        cfg.model.base_url = format!("{}/v1", server.uri());
        cfg.model.api_key = "sk-test".into();
        cfg.model.model = "mock".into();
        cfg.policy.mode = PolicyMode::AiApproval;
        cfg.tools.readonly_commands = vec![command];
        let manager = Arc::new(RoleManager {
            store: store.clone(),
            registry: Arc::new(Registry::builtin()),
            http: reqwest::Client::new(),
            cfg,
            proxy_env: BTreeMap::new(),
            events: Arc::new(|_| {}),
            events_for: Arc::new(|_, _| {}),
            parent_session: parent.id.clone(),
            project_id: project.id.clone(),
            cwd: dir.path().to_path_buf(),
            depth: 0,
            mcp: None,
            active: Arc::new(Mutex::new(HashMap::new())),
        });
        let parent_cancel = CancellationToken::new();
        let spawn_cancel = parent_cancel.clone();
        let spawner = manager.clone();
        let handle = tokio::spawn(async move {
            spawner
                .spawn(
                    "run a long bash command",
                    true,
                    spawn_cancel,
                    SubagentSpec::default(),
                )
                .await
        });

        let pid_file = dir.path().join("child.pid");
        let mut pid = None;
        for _ in 0..250 {
            if let Ok(text) = std::fs::read_to_string(&pid_file) {
                if let Ok(n) = text.trim().parse::<u32>() {
                    pid = Some(n);
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let pid = pid.expect("child bash did not start");
        assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());

        parent_cancel.cancel();
        let res = tokio::time::timeout(std::time::Duration::from_secs(5), handle)
            .await
            .expect("canceled parent spawn must return promptly")
            .unwrap();
        assert!(res.is_err(), "canceled child must not report success");

        let mut settled = false;
        for _ in 0..200 {
            let active_empty = manager.active.lock().await.is_empty();
            let child_gone = !std::path::Path::new(&format!("/proc/{pid}")).exists();
            if active_empty && child_gone {
                settled = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(settled, "child process or active map entry survived cancel");

        let runs = store.list_role_runs(&parent.id).await.unwrap();
        assert_eq!(runs.len(), 1);
        assert!(runs[0].status.is_terminal(), "child row must be terminal");
        assert_eq!(runs[0].status, RoleStatus::Aborted);
        assert_eq!(runs[0].error.as_deref(), Some(ABORT_REASON_PARENT));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn parent_cancel_stops_detached_running_child() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("detached.sh");
        std::fs::write(&script, "#!/bin/bash\necho $$ > detached.pid\nsleep 30\n").unwrap();
        let command = format!("bash {}", script.display());
        let args = serde_json::json!({"command": command}).to_string();
        let body = format!(
            "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({"id":"c","object":"chat.completion.chunk","created":1,"model":"mock",
                "choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]}),
            serde_json::json!({"id":"c","object":"chat.completion.chunk","created":1,"model":"mock",
                "choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_child","type":"function",
                    "function":{"name":"bash","arguments":args}}]},"finish_reason":null}]}),
            serde_json::json!({"id":"c","object":"chat.completion.chunk","created":1,"model":"mock",
                "choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
            serde_json::json!({"id":"c","object":"chat.completion.chunk","created":1,"model":"mock",
                "choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}),
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
            .mount(&server)
            .await;

        let store = Store::open_in_memory().await.unwrap();
        let project = store.ensure_project(dir.path()).await.unwrap();
        let parent = store
            .create_session(
                SessionKind::Root,
                Some(&project.id),
                None,
                dir.path().to_str().unwrap(),
                Some("parent"),
            )
            .await
            .unwrap();
        let mut cfg = Config::default();
        cfg.model.base_url = format!("{}/v1", server.uri());
        cfg.model.api_key = "sk-test".into();
        cfg.model.model = "mock".into();
        cfg.policy.mode = PolicyMode::AiApproval;
        cfg.tools.readonly_commands = vec![command];
        let manager = Arc::new(RoleManager {
            store: store.clone(),
            registry: Arc::new(Registry::builtin()),
            http: reqwest::Client::new(),
            cfg,
            proxy_env: BTreeMap::new(),
            events: Arc::new(|_| {}),
            events_for: Arc::new(|_, _| {}),
            parent_session: parent.id.clone(),
            project_id: project.id.clone(),
            cwd: dir.path().to_path_buf(),
            depth: 0,
            mcp: None,
            active: Arc::new(Mutex::new(HashMap::new())),
        });
        let parent_cancel = CancellationToken::new();
        manager
            .spawn(
                "run a detached long bash command",
                false,
                parent_cancel.clone(),
                SubagentSpec::default(),
            )
            .await
            .unwrap();

        let pid_file = dir.path().join("detached.pid");
        let mut pid = None;
        for _ in 0..250 {
            if let Ok(text) = std::fs::read_to_string(&pid_file) {
                if let Ok(n) = text.trim().parse::<u32>() {
                    pid = Some(n);
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let pid = pid.expect("detached child bash did not start");
        assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());

        parent_cancel.cancel();
        let mut settled = false;
        for _ in 0..200 {
            let active_empty = manager.active.lock().await.is_empty();
            let child_gone = !std::path::Path::new(&format!("/proc/{pid}")).exists();
            if active_empty && child_gone {
                settled = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(settled, "detached child process or active map entry survived parent cancel");

        let runs = store.list_role_runs(&parent.id).await.unwrap();
        assert_eq!(runs.len(), 1);
        assert!(runs[0].status.is_terminal(), "child row must be terminal");
        assert_eq!(runs[0].status, RoleStatus::Aborted);
        assert_eq!(runs[0].error.as_deref(), Some(ABORT_REASON_PARENT));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn parent_done_leaves_detached_child_running_until_aborted() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct ParentDoneMock {
            parent_calls: AtomicUsize,
            child_command: String,
        }

        impl Respond for ParentDoneMock {
            fn respond(&self, request: &Request) -> ResponseTemplate {
                let body = String::from_utf8_lossy(&request.body);
                let chunk = |delta: serde_json::Value, finish: Option<&str>| {
                    serde_json::json!({
                        "id": "c", "object": "chat.completion.chunk", "created": 1,
                        "model": "mock",
                        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]
                    })
                };
                let usage = serde_json::json!({
                    "id": "c", "object": "chat.completion.chunk", "created": 1,
                    "model": "mock", "choices": [],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
                });
                let mut events = vec![];
                if body.contains("<subagent model=") {
                    let args = serde_json::json!({"command": self.child_command}).to_string();
                    events.push(chunk(
                        serde_json::json!({"role": "assistant", "content": ""}),
                        None,
                    ));
                    events.push(chunk(
                        serde_json::json!({"tool_calls": [{
                            "index": 0, "id": "call_child", "type": "function",
                            "function": {"name": "bash", "arguments": args}
                        }]}),
                        None,
                    ));
                    events.push(chunk(serde_json::json!({}), Some("tool_calls")));
                } else if self.parent_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    let args = serde_json::json!({
                        "op": "spawn",
                        "task": "run a detached long bash command",
                        "wait": false
                    })
                    .to_string();
                    events.push(chunk(
                        serde_json::json!({"role": "assistant", "content": ""}),
                        None,
                    ));
                    events.push(chunk(
                        serde_json::json!({"tool_calls": [{
                            "index": 0, "id": "call_agent", "type": "function",
                            "function": {"name": "agent", "arguments": args}
                        }]}),
                        None,
                    ));
                    events.push(chunk(serde_json::json!({}), Some("tool_calls")));
                } else {
                    events.push(chunk(
                        serde_json::json!({"role": "assistant", "content": "parent done"}),
                        None,
                    ));
                    events.push(chunk(serde_json::json!({}), Some("stop")));
                }
                events.push(usage);
                let mut body = String::new();
                for ev in events {
                    body.push_str(&format!("data: {ev}\n\n"));
                }
                body.push_str("data: [DONE]\n\n");
                ResponseTemplate::new(200).set_body_raw(body, "text/event-stream")
            }
        }

        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("detached.sh");
        std::fs::write(&script, "#!/bin/bash\necho $$ > detached.pid\nsleep 30\n").unwrap();
        let command = format!("bash {}", script.display());
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ParentDoneMock {
                parent_calls: AtomicUsize::new(0),
                child_command: command.clone(),
            })
            .mount(&server)
            .await;

        let store = Store::open_in_memory().await.unwrap();
        let project = store.ensure_project(dir.path()).await.unwrap();
        let parent = store
            .create_session(
                SessionKind::Root,
                Some(&project.id),
                None,
                dir.path().to_str().unwrap(),
                Some("parent"),
            )
            .await
            .unwrap();
        let mut cfg = Config::default();
        cfg.model.base_url = format!("{}/v1", server.uri());
        cfg.model.api_key = "sk-test".into();
        cfg.model.model = "mock".into();
        cfg.policy.mode = PolicyMode::Unrestricted;
        cfg.tools.enabled = vec!["agent".into(), "bash".into()];
        cfg.tools.readonly_commands = vec![command];
        let manager = Arc::new(RoleManager {
            store: store.clone(),
            registry: Arc::new(Registry::builtin()),
            http: reqwest::Client::new(),
            cfg: cfg.clone(),
            proxy_env: BTreeMap::new(),
            events: Arc::new(|_| {}),
            events_for: Arc::new(|_, _| {}),
            parent_session: parent.id.clone(),
            project_id: project.id.clone(),
            cwd: dir.path().to_path_buf(),
            depth: 0,
            mcp: None,
            active: Arc::new(Mutex::new(HashMap::new())),
        });
        let deps = Arc::new(RunDeps {
            store: store.clone(),
            registry: Arc::new(Registry::builtin()),
            http: reqwest::Client::new(),
            cfg,
            proxy_env: BTreeMap::new(),
            events: Arc::new(|_| {}),
            approver: Arc::new(DenyAll),
            roles: Some(manager.clone() as Arc<dyn RoleFacade>),
            mcp: None,
            steers: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            approval_gate: tokio::sync::Mutex::new(()),
        });
        let mut opts = RunOptions::new();
        opts.run_id = RunId::new();
        opts.user_text = Some("parent task".into());
        opts.cancel = CancellationToken::new();
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_agent(deps, &parent.id, Some(&project.id), opts),
        )
        .await
        .expect("parent run must finish");
        assert_eq!(
            out.reason,
            crate::model::event::RunEndReason::Done,
            "parent run failed: {:?}",
            out.error
        );

        // The detached child must survive the parent's normal completion.
        let run_id = {
            let active = manager.active.lock().await;
            active.keys().next().cloned().expect("detached child must stay active")
        };
        let pid_file = dir.path().join("detached.pid");
        let mut pid = None;
        for _ in 0..250 {
            if let Ok(text) = std::fs::read_to_string(&pid_file) {
                if let Ok(n) = text.trim().parse::<u32>() {
                    pid = Some(n);
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let pid = pid.expect("detached child bash must start after parent Done");
        assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "detached child was killed after parent Done"
        );

        // Explicit abort still terminates it and clears the active map.
        manager.abort(&run_id).await.unwrap();
        let mut settled = false;
        for _ in 0..250 {
            let active_empty = manager.active.lock().await.is_empty();
            let child_gone = !std::path::Path::new(&format!("/proc/{pid}")).exists();
            if active_empty && child_gone {
                settled = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(settled, "aborted detached child did not settle");
        let runs = store.list_role_runs(&parent.id).await.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, RoleStatus::Aborted);
        assert_eq!(runs[0].error.as_deref(), Some(ABORT_REASON_MAIN_AGENT));
    }

    #[tokio::test]
    async fn cancel_active_roles_records_reason_and_cancels_token() {
        let active: ActiveMap = Arc::new(Mutex::new(HashMap::new()));
        let token = CancellationToken::new();
        let steers = Arc::new(Mutex::new(Vec::new()));
        active.lock().await.insert(
            "run_a".into(),
            ActiveRole::new(steers.clone(), token.clone()),
        );
        cancel_active_roles(&active, &["run_a".to_string(), "missing".to_string()], ABORT_REASON_PARENT)
            .await;
        assert!(token.is_cancelled());
        let role = active.lock().await.get("run_a").cloned().unwrap();
        assert_eq!(role.recorded_reason().as_deref(), Some(ABORT_REASON_PARENT));

        // First reason wins: a later cancel does not overwrite the cause.
        let token2 = CancellationToken::new();
        let role2 = ActiveRole::new(Arc::new(Mutex::new(Vec::new())), token2.clone());
        active.lock().await.insert("run_b".into(), role2.clone());
        cancel_active_roles(&active, &["run_b".to_string()], ABORT_REASON_PARENT).await;
        cancel_active_roles(&active, &["run_b".to_string()], ABORT_REASON_MAIN_AGENT).await;
        assert_eq!(role2.recorded_reason().as_deref(), Some(ABORT_REASON_PARENT));
    }

    #[tokio::test]
    async fn pre_start_cancel_records_parent_reason() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_raw("", "text/event-stream"))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().await.unwrap();
        let project = store.ensure_project(dir.path()).await.unwrap();
        let parent = store
            .create_session(
                SessionKind::Root,
                Some(&project.id),
                None,
                dir.path().to_str().unwrap(),
                Some("parent"),
            )
            .await
            .unwrap();
        let mut cfg = Config::default();
        cfg.model.base_url = format!("{}/v1", server.uri());
        cfg.model.api_key = "sk-test".into();
        cfg.model.model = "mock".into();
        let manager = Arc::new(RoleManager {
            store: store.clone(),
            registry: Arc::new(Registry::builtin()),
            http: reqwest::Client::new(),
            cfg,
            proxy_env: BTreeMap::new(),
            events: Arc::new(|_| {}),
            events_for: Arc::new(|_, _| {}),
            parent_session: parent.id.clone(),
            project_id: project.id.clone(),
            cwd: dir.path().to_path_buf(),
            depth: 0,
            mcp: None,
            active: Arc::new(Mutex::new(HashMap::new())),
        });
        let parent_cancel = CancellationToken::new();
        parent_cancel.cancel();
        let res = manager
            .spawn(
                "never starts",
                true,
                parent_cancel,
                SubagentSpec::default(),
            )
            .await;
        assert!(res.is_err());
        let mut settled = false;
        for _ in 0..200 {
            let runs = store.list_role_runs(&parent.id).await.unwrap();
            if runs.first().is_some_and(|r| r.status.is_terminal()) {
                settled = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(settled, "canceled-before-start child must write a terminal row");
        let runs = store.list_role_runs(&parent.id).await.unwrap();
        assert_eq!(runs[0].status, RoleStatus::Aborted);
        assert_eq!(runs[0].error.as_deref(), Some(ABORT_REASON_PARENT));
    }

}
