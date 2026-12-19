//! Background scheduler for scheduled tasks.
//!
//! Every 1s the scheduler checks enabled cron schedules whose `next_run_at`
//! has passed. Webhook schedules are triggered externally through
//! `POST /api/hooks/event` and never polled here. A trigger creates a fresh
//! session in the schedule's workspace, then sends the schedule's messages one
//! by one as guided prompts: each message starts a headless run (`DenyAll`
//! approvals) on the same session and the next message is sent only after that
//! run finishes, leaving the assistant reply in the conversation context.
//! Messages may contain `{{msg}}` placeholders replaced with the event message
//! (empty for cron/manual triggers). Runs never overlap for the same schedule.

use crate::core::RunOutcome;
use crate::http::{start_run_headless, AppState, RunSelection};
use crate::model::cron::CronSchedule;
use crate::model::event::RunEndReason;
use crate::model::ids::{RunId, ScheduleId, ScheduleRunId, SessionId};
use crate::model::message::Usage;
use crate::model::schedule::{
    render_message_template, Schedule, ScheduleRun, TriggerKind,
};
use crate::model::session::SessionKind;
use crate::store::now_ms;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const TICK: Duration = Duration::from_millis(1000);

pub fn spawn(state: Arc<AppState>, cancel: CancellationToken) {
    tokio::spawn(async move {
        match state.store.recover_interrupted_schedule_runs().await {
            Ok(0) => {}
            Ok(n) => tracing::warn!(count = n, "marked interrupted scheduled runs as error"),
            Err(e) => tracing::warn!(error = %e, "failed to recover interrupted scheduled runs"),
        }
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if let Err(e) = tick_once(&state).await {
                        tracing::warn!(error = %e, "scheduler tick failed");
                    }
                }
                _ = cancel.cancelled() => break,
            }
        }
    });
}

async fn tick_once(state: &Arc<AppState>) -> Result<(), crate::store::StoreError> {
    let now = now_ms();
    let schedules = state.store.list_schedules().await?;
    for schedule in schedules {
        if !schedule.enabled {
            continue;
        }
        match schedule.trigger_kind {
            TriggerKind::Cron => {
                let Some(next) = schedule.next_run_at else {
                    // Newly enabled schedule without a computed next time.
                    let computed = CronSchedule::parse(&schedule.cron_expr)
                        .ok()
                        .and_then(|c| c.next_after(now));
                    let _ = state
                        .store
                        .set_schedule_next_run(&schedule.id, computed)
                        .await;
                    continue;
                };
                if next > now {
                    continue;
                }
                // Advance next_run_at first so a slow trigger never re-fires.
                let computed = CronSchedule::parse(&schedule.cron_expr)
                    .ok()
                    .and_then(|c| c.next_after(now));
                let _ = state
                    .store
                    .set_schedule_next_run(&schedule.id, computed)
                    .await;
                let state2 = state.clone();
                tokio::spawn(async move {
                    trigger_schedule(&state2, &schedule.id, "cron", None, None).await;
                });
            }
            TriggerKind::Webhook => continue,
        }
    }
    Ok(())
}

/// Execute a schedule once: create a new session in its workspace, send its
/// messages one by one as guided headless runs and record the result.
pub async fn trigger_schedule(
    state: &Arc<AppState>,
    schedule_id: &ScheduleId,
    trigger: &str,
    detail: Option<String>,
    event_msg: Option<String>,
) -> Option<ScheduleRun> {
    let schedule = match state.store.get_schedule(schedule_id).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(schedule = %schedule_id, error = %e, "schedule not found");
            return None;
        }
    };
    if trigger != "manual" && !schedule.enabled {
        return None;
    }
    let token = reserve_schedule(state, schedule.id.as_str()).await?;
    Some(run_schedule(state, schedule, trigger.to_string(), detail, event_msg, token).await)
}

/// Reserve the schedule's active slot and start the run in the background.
/// Returns `false` when the schedule is already running.
pub async fn spawn_trigger(
    state: Arc<AppState>,
    schedule: Schedule,
    trigger: String,
    detail: Option<String>,
    event_msg: Option<String>,
) -> bool {
    let Some(token) = reserve_schedule(&state, schedule.id.as_str()).await else {
        return false;
    };
    tokio::spawn(async move {
        run_schedule(&state, schedule, trigger, detail, event_msg, token).await;
    });
    true
}

async fn reserve_schedule(state: &Arc<AppState>, schedule_id: &str) -> Option<CancellationToken> {
    let token = CancellationToken::new();
    let mut active = state.schedule_active.lock().await;
    if active.contains_key(schedule_id) {
        return None;
    }
    active.insert(schedule_id.to_string(), token.clone());
    Some(token)
}

/// Execute a schedule whose active slot has already been reserved.
async fn run_schedule(
    state: &Arc<AppState>,
    schedule: Schedule,
    trigger: String,
    detail: Option<String>,
    event_msg: Option<String>,
    token: CancellationToken,
) -> ScheduleRun {
    let started = now_ms();
    let run_id = ScheduleRunId::new();
    let mut run = ScheduleRun {
        id: run_id.clone(),
        schedule_id: schedule.id.clone(),
        trigger,
        status: "running".to_string(),
        session_id: None,
        detail,
        error: None,
        started_at: started,
        ended_at: None,
    };
    if let Err(e) = state.store.insert_schedule_run(run.clone()).await {
        tracing::warn!(schedule = %schedule.id, error = %e, "failed to insert schedule run");
        state
            .schedule_active
            .lock()
            .await
            .remove(schedule.id.as_str());
        run.status = "error".to_string();
        run.error = Some(format!("写入运行记录失败：{e}"));
        run.ended_at = Some(now_ms());
        return run;
    }
    let _ = state
        .store
        .mark_schedule_run_started(&schedule.id, started, None)
        .await;

    let result =
        execute_schedule_run(state, &schedule, &run_id, event_msg.as_deref(), &token).await;
    let ended = now_ms();
    let (status, session_id, error, detail) = match result {
        Ok(success) => {
            let outcome = &success.outcome;
            let status = match outcome.reason {
                RunEndReason::Done => "done",
                RunEndReason::Canceled => "canceled",
                _ => "error",
            };
            let error = outcome.error.clone();
            let detail = Some(format!(
                "steps={}/{} turns={} tokens={} reason={}",
                success.completed_steps,
                success.total_steps,
                outcome.turns,
                outcome.usage.total_tokens,
                outcome.reason.as_str()
            ));
            (status, Some(success.session_id), error, detail)
        }
        Err((sid, e)) => ("error", sid, Some(e), None),
    };
    run.status = status.to_string();
    run.session_id = session_id.clone();
    run.error = error.clone();
    run.detail = detail.clone();
    run.ended_at = Some(ended);
    let _ = state
        .store
        .update_schedule_run(
            &run_id,
            status,
            session_id.as_ref(),
            detail.as_deref(),
            error.as_deref(),
            Some(ended),
        )
        .await;
    let _ = state
        .store
        .mark_schedule_run_finished(&schedule.id, status, session_id.as_ref(), error.as_deref())
        .await;
    state
        .schedule_active
        .lock()
        .await
        .remove(schedule.id.as_str());
    run
}

/// Result of a guided schedule execution: the session it ran in, the
/// aggregated outcome over every message step, and the step counters used for
/// the run detail line.
struct ScheduleRunSuccess {
    session_id: SessionId,
    outcome: RunOutcome,
    completed_steps: usize,
    total_steps: usize,
}

/// Returns the aggregated success summary, or `(Option<session_id>, error)`
/// when the run could not be started or the session failed.
async fn execute_schedule_run(
    state: &Arc<AppState>,
    schedule: &Schedule,
    run_id: &ScheduleRunId,
    event_msg: Option<&str>,
    token: &CancellationToken,
) -> Result<ScheduleRunSuccess, (Option<SessionId>, String)> {
    let cwd = std::path::Path::new(&schedule.cwd);
    if !cwd.is_dir() {
        return Err((None, format!("工作区目录不存在：{}", schedule.cwd)));
    }
    let canonical = crate::platform::canonicalize(cwd)
        .map_err(|e| (None, format!("无法解析工作区目录：{e}")))?;
    let project = state
        .store
        .get_project(&schedule.project_id)
        .await
        .map_err(|e| (None, format!("工作区不存在：{e}")))?;
    let root = crate::platform::canonicalize(std::path::Path::new(&project.root))
        .map_err(|e| (None, format!("无法解析工作区根目录：{e}")))?;
    if !canonical.starts_with(&root) {
        return Err((None, "工作区目录不在项目根目录内".into()));
    }
    let title = schedule.name.chars().take(60).collect::<String>();
    let session = state
        .store
        .create_session(
            SessionKind::Root,
            Some(&project.id),
            None,
            &canonical.to_string_lossy(),
            Some(&title),
        )
        .await
        .map_err(|e| (None, format!("创建会话失败：{e}")))?;
    let sid = session.id.clone();
    let _ = state
        .store
        .mark_schedule_run_started(&schedule.id, now_ms(), Some(&sid))
        .await;
    // Attach the session to the running history row right away so the UI can
    // open it while the run is still in progress.
    let _ = state
        .store
        .update_schedule_run(run_id, "running", Some(&sid), None, None, None)
        .await;

    // Guided messages: every non-empty message is sent in order as its own
    // headless run on the same session; the next message waits until the
    // previous run (including tool calls and multi-turn loops) finishes, so
    // the assistant reply stays in the conversation context.
    let messages: Vec<String> = schedule
        .messages
        .iter()
        .map(|m| render_message_template(&m.content, event_msg))
        .filter(|content| !content.trim().is_empty())
        .collect();
    if messages.is_empty() {
        return Err((Some(sid), "定时任务缺少用户消息".into()));
    }
    let total_steps = messages.len();

    let selection = RunSelection {
        provider: (!schedule.model_provider.trim().is_empty())
            .then(|| schedule.model_provider.clone()),
        model: (!schedule.model.trim().is_empty()).then(|| schedule.model.clone()),
        reasoning_effort: if schedule.model_provider.trim().is_empty()
            && schedule.model.trim().is_empty()
            && schedule.reasoning_effort.trim().is_empty()
        {
            None
        } else {
            Some(schedule.reasoning_effort.clone())
        },
    };

    let mut completed_steps = 0usize;
    let mut total_turns = 0u32;
    let mut total_usage = Usage::default();
    let mut final_outcome: Option<RunOutcome> = None;

    for (index, content) in messages.iter().enumerate() {
        let step = index + 1;
        // The previous run releases `state.runs` right before its outcome is
        // delivered, but wait briefly in case the release is still in flight.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while state.run_running(&sid).await.is_some() {
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (_run_id, rx) = start_run_headless(
            state,
            &session,
            Some(content.clone()),
            Some(selection.clone()),
        )
        .await
        .map_err(|e| (Some(sid.clone()), format!("启动运行失败：{e}")))?;
        let mut outcome = tokio::select! {
            res = rx => match res {
                Ok(outcome) => outcome,
                Err(_) => return Err((Some(sid.clone()), "运行意外结束".into())),
            },
            _ = token.cancelled() => {
                let _ = state.cancel_run(&sid).await;
                RunOutcome {
                    run_id: RunId::new(),
                    reason: RunEndReason::Canceled,
                    error: Some("服务关闭，运行被取消".into()),
                    turns: 0,
                    usage: Default::default(),
                    text: String::new(),
                }
            }
        };
        total_turns = total_turns.saturating_add(outcome.turns);
        total_usage.prompt_tokens = total_usage
            .prompt_tokens
            .saturating_add(outcome.usage.prompt_tokens);
        total_usage.completion_tokens = total_usage
            .completion_tokens
            .saturating_add(outcome.usage.completion_tokens);
        total_usage.total_tokens = total_usage
            .total_tokens
            .saturating_add(outcome.usage.total_tokens);
        if let Some(cached) = outcome.usage.cached_tokens {
            total_usage.cached_tokens = Some(
                total_usage
                    .cached_tokens
                    .unwrap_or(0)
                    .saturating_add(cached),
            );
        }
        if outcome.reason == RunEndReason::Done {
            completed_steps += 1;
            final_outcome = Some(outcome);
            continue;
        }
        // Failed or canceled step: stop sending further messages.
        if token.is_cancelled() {
            // External cancellation keeps the existing message.
        } else {
            let reason_text = outcome
                .error
                .clone()
                .filter(|e| !e.trim().is_empty())
                .unwrap_or_else(|| outcome.reason.as_str().to_string());
            outcome.error = Some(format!("第 {step} 条消息失败：{reason_text}"));
        }
        final_outcome = Some(outcome);
        break;
    }

    let mut outcome = final_outcome.unwrap_or_else(|| RunOutcome {
        run_id: RunId::new(),
        reason: RunEndReason::Error,
        error: Some("运行意外结束".into()),
        turns: 0,
        usage: Default::default(),
        text: String::new(),
    });
    outcome.turns = total_turns;
    outcome.usage = total_usage;
    Ok(ScheduleRunSuccess {
        session_id: sid,
        outcome,
        completed_steps,
        total_steps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::config::Config;
    use crate::model::message::MessagePayload;
    use crate::model::schedule::ScheduleMessage;
    use crate::store::Store;
    use crate::tools::Registry;
    use std::sync::Mutex as StdMutex;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    /// Records every chat request body in order and replies with a scripted
    /// SSE answer (`reply-<n>`). `fail_on` makes the n-th request fail with an
    /// error SSE event.
    struct ScriptedMock {
        bodies: Arc<StdMutex<Vec<serde_json::Value>>>,
        fail_on: Option<usize>,
    }

    impl Respond for ScriptedMock {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let body: serde_json::Value =
                serde_json::from_slice(&request.body).unwrap_or_else(|_| serde_json::Value::Null);
            let n = {
                let mut bodies = self.bodies.lock().unwrap();
                bodies.push(body);
                bodies.len()
            };
            if self.fail_on == Some(n) {
                let err = serde_json::json!({"error": {"message": "mock failure"}});
                return ResponseTemplate::new(200)
                    .set_body_raw(format!("data: {err}\n\n"), "text/event-stream");
            }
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
            let mut raw = String::new();
            let events = [
                chunk(
                    serde_json::json!({"role": "assistant", "content": format!("reply-{n}")}),
                    None,
                ),
                chunk(serde_json::json!({}), Some("stop")),
                usage,
            ];
            for ev in events {
                raw.push_str(&format!("data: {ev}\n\n"));
            }
            raw.push_str("data: [DONE]\n\n");
            ResponseTemplate::new(200).set_body_raw(raw, "text/event-stream")
        }
    }

    async fn test_state(store: Store, mock_uri: &str) -> Arc<AppState> {
        store
            .set_config(
                "global",
                None,
                "model.base_url",
                &format!("\"{mock_uri}/v1\""),
            )
            .await
            .unwrap();
        store
            .set_config("global", None, "model.api_key", "\"sk-test\"")
            .await
            .unwrap();
        store
            .set_config("global", None, "model.model", "\"mock\"")
            .await
            .unwrap();
        let http = reqwest::Client::new();
        let mcp = Arc::new(crate::mcp::McpManager::new(store.clone(), http.clone()));
        Arc::new(AppState {
            store,
            cfg: tokio::sync::RwLock::new(Config::default()),
            registry: Arc::new(Registry::builtin()),
            http,
            mcp,
            hub: crate::http::hub::Hub::new(),
            auth: crate::http::auth::Auth::new(),
            started: std::time::Instant::now(),
            db_path: ":memory:".into(),
            port: 0,
            runs: Default::default(),
            approvals: Default::default(),
            early_approvals: Default::default(),
            steers: Default::default(),
            role_active: Default::default(),
            schedule_active: Default::default(),
        })
    }

    async fn make_schedule(
        state: &Arc<AppState>,
        dir: &std::path::Path,
        contents: &[&str],
    ) -> Schedule {
        let project = state.store.ensure_project(dir).await.unwrap();
        state.set_config_project_unrestricted(&project.id).await;
        let now = now_ms();
        let schedule = Schedule {
            id: ScheduleId::new(),
            name: "guided".into(),
            enabled: true,
            project_id: project.id.clone(),
            cwd: dir.to_string_lossy().to_string(),
            trigger_kind: TriggerKind::Cron,
            cron_expr: "0 9 * * *".into(),
            event_type: String::new(),
            webhook_secret: String::new(),
            model_provider: String::new(),
            model: String::new(),
            reasoning_effort: String::new(),
            messages: contents
                .iter()
                .map(|c| ScheduleMessage {
                    content: (*c).to_string(),
                })
                .collect(),
            next_run_at: None,
            last_run_at: None,
            last_status: None,
            last_session_id: None,
            last_error: None,
            running: false,
            created_at: now,
            updated_at: now,
        };
        state.store.insert_schedule(schedule.clone()).await.unwrap();
        schedule
    }

    impl AppState {
        async fn set_config_project_unrestricted(&self, project_id: &crate::model::ids::ProjectId) {
            self.store
                .set_config(
                    "project",
                    Some(project_id),
                    "policy.mode",
                    "\"unrestricted\"",
                )
                .await
                .unwrap();
        }
    }

    fn last_user_text(body: &serde_json::Value) -> String {
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap_or_default()
            .to_string()
    }

    #[tokio::test]
    async fn guided_messages_run_in_order_and_keep_assistant_context() {
        let server = MockServer::start().await;
        let bodies = Arc::new(StdMutex::new(Vec::new()));
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ScriptedMock {
                bodies: bodies.clone(),
                fail_on: None,
            })
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(Store::open_in_memory().await.unwrap(), &server.uri()).await;
        let schedule = make_schedule(&state, dir.path(), &["第一条", "第二条", "第三条"]).await;

        let run = trigger_schedule(&state, &schedule.id, "manual", None, None)
            .await
            .expect("schedule run");

        let recorded = bodies.lock().unwrap().clone();
        assert_eq!(recorded.len(), 3, "one request per message");
        assert_eq!(last_user_text(&recorded[0]), "第一条");
        let first_all = serde_json::to_string(&recorded[0]["messages"]).unwrap();
        assert!(!first_all.contains("第二条"));
        assert!(!first_all.contains("第三条"));

        assert_eq!(last_user_text(&recorded[1]), "第二条");
        let second_all = serde_json::to_string(&recorded[1]["messages"]).unwrap();
        assert!(second_all.contains("reply-1"));
        assert!(!second_all.contains("第三条"));

        assert_eq!(last_user_text(&recorded[2]), "第三条");
        let third_all = serde_json::to_string(&recorded[2]["messages"]).unwrap();
        assert!(third_all.contains("reply-1"));
        assert!(third_all.contains("reply-2"));

        let sid = run.session_id.clone().expect("session id");
        let messages = state.store.list_messages(&sid, None, 200).await.unwrap();
        let roles: Vec<&str> = messages
            .iter()
            .filter_map(|m| match &m.payload {
                MessagePayload::Message { role, .. } => Some(role.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            roles,
            vec![
                "user",
                "assistant",
                "user",
                "assistant",
                "user",
                "assistant"
            ]
        );

        assert_eq!(run.status, "done");
        let detail = run.detail.as_deref().unwrap_or_default();
        assert!(detail.starts_with("steps=3/3"), "detail={detail}");
        assert!(detail.contains("turns=3"), "detail={detail}");
        assert!(detail.contains("tokens=45"), "detail={detail}");
        assert!(detail.contains("reason=done"), "detail={detail}");
        assert!(run.error.is_none(), "error={:?}", run.error);

        let stored = state.store.get_schedule(&schedule.id).await.unwrap();
        assert_eq!(stored.last_status.as_deref(), Some("done"));
        assert_eq!(stored.last_session_id, Some(sid));
    }

    #[tokio::test]
    async fn webhook_messages_substitute_msg_variable() {
        let server = MockServer::start().await;
        let bodies = Arc::new(StdMutex::new(Vec::new()));
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ScriptedMock {
                bodies: bodies.clone(),
                fail_on: None,
            })
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(Store::open_in_memory().await.unwrap(), &server.uri()).await;
        let schedule = make_schedule(&state, dir.path(), &["事件：{{msg}}", "第二条"]).await;

        let run = trigger_schedule(
            &state,
            &schedule.id,
            "webhook",
            Some("外部推送".into()),
            Some("hello-42".into()),
        )
        .await
        .expect("schedule run");

        let recorded = bodies.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2, "one request per message");
        assert_eq!(last_user_text(&recorded[0]), "事件：hello-42");
        assert_eq!(last_user_text(&recorded[1]), "第二条");
        assert_eq!(run.status, "done");
    }

    #[tokio::test]
    async fn guided_messages_stop_at_first_failure() {
        let server = MockServer::start().await;
        let bodies = Arc::new(StdMutex::new(Vec::new()));
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ScriptedMock {
                bodies: bodies.clone(),
                fail_on: Some(2),
            })
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(Store::open_in_memory().await.unwrap(), &server.uri()).await;
        let schedule = make_schedule(&state, dir.path(), &["第一条", "第二条", "第三条"]).await;

        let run = trigger_schedule(&state, &schedule.id, "manual", None, None)
            .await
            .expect("schedule run");

        assert_eq!(bodies.lock().unwrap().len(), 2, "stop after failure");
        assert_eq!(run.status, "error");
        let error = run.error.as_deref().unwrap_or_default();
        assert!(error.contains("第 2 条"), "error={error}");
        assert!(error.contains("mock failure"), "error={error}");
        let detail = run.detail.as_deref().unwrap_or_default();
        assert!(detail.contains("steps=1/3"), "detail={detail}");

        let sid = run.session_id.clone().expect("session id");
        let messages = state.store.list_messages(&sid, None, 200).await.unwrap();
        let assistant_count = messages
            .iter()
            .filter(|m| {
                matches!(
                    &m.payload,
                    MessagePayload::Message {
                        role: crate::model::message::Role::Assistant,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(assistant_count, 1);
    }
}
