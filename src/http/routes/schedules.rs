//! Scheduled tasks: cron triggers or external webhook events that start a
//! fresh session in a workspace and send a multi-turn prompt.

use crate::http::error::ApiError;
use crate::http::extract::Json;
use crate::http::scheduler;
use crate::http::AppState;
use crate::model::cron::CronSchedule;
use crate::model::ids::{ProjectId, ScheduleId};
use crate::model::project::Project;
use crate::model::schedule::{
    generate_webhook_secret, valid_event_type, Schedule, ScheduleInput, ScheduleMessage,
    ScheduleRun, TriggerKind, MAX_EVENT_TYPE_CHARS, MAX_MESSAGES, MAX_MESSAGE_CHARS,
};
use crate::store::{now_ms, StoreError};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path as FsPath;
use std::sync::Arc;

const MAX_NAME_CHARS: usize = 120;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/schedules", get(list).post(create))
        .route("/schedules/{id}", get(detail).patch(update).delete(remove))
        .route("/schedules/{id}/run", post(run_now))
        .route("/schedules/{id}/runs", get(runs))
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::bad("EMA_BAD_SCHEDULE", message)
}

#[derive(Deserialize)]
struct RunsQuery {
    #[serde(default)]
    limit: Option<u32>,
}

async fn active_ids(state: &Arc<AppState>) -> HashSet<String> {
    state.schedule_active.lock().await.keys().cloned().collect()
}

fn with_running(mut schedule: Schedule, active: &HashSet<String>) -> Schedule {
    schedule.running = active.contains(schedule.id.as_str());
    schedule
}

async fn list(State(state): State<Arc<AppState>>) -> Result<Json<Vec<Schedule>>, ApiError> {
    let rows = state.store.list_schedules().await?;
    let active = active_ids(&state).await;
    Ok(Json(
        rows.into_iter()
            .map(|s| with_running(s, &active))
            .collect(),
    ))
}

async fn detail(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Schedule>, ApiError> {
    let schedule = state.store.get_schedule(&ScheduleId::from_db(id)).await?;
    let active = active_ids(&state).await;
    Ok(Json(with_running(schedule, &active)))
}

async fn create(
    State(state): State<Arc<AppState>>,
    Json(input): Json<ScheduleInput>,
) -> Result<Json<Schedule>, ApiError> {
    let now = now_ms();
    let name = input
        .name
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let project_id_raw = input
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("必须选择工作区"))?;
    let project = load_project(&state, &ProjectId::from_db(project_id_raw.to_string())).await?;
    let cwd = resolve_cwd(&project, input.cwd.as_deref())?;
    let trigger_kind = match input.trigger_kind.as_deref().map(str::trim) {
        None | Some("") => TriggerKind::Cron,
        Some(raw) => TriggerKind::parse(raw)
            .ok_or_else(|| bad(format!("未知的触发方式：{raw}")))?,
    };
    let event_type = input
        .event_type
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();
    let webhook_secret = if trigger_kind == TriggerKind::Webhook {
        generate_webhook_secret()
    } else {
        String::new()
    };
    let mut schedule = Schedule {
        id: ScheduleId::new(),
        name,
        enabled: input.enabled.unwrap_or(true),
        project_id: project.id.clone(),
        cwd,
        trigger_kind,
        cron_expr: input.cron_expr.as_deref().unwrap_or("").trim().to_string(),
        event_type,
        webhook_secret,
        model_provider: input
            .model_provider
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string(),
        model: input.model.as_deref().unwrap_or("").trim().to_string(),
        reasoning_effort: input
            .reasoning_effort
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string(),
        messages: input.messages.unwrap_or_default(),
        next_run_at: None,
        last_run_at: None,
        last_status: None,
        last_session_id: None,
        last_error: None,
        running: false,
        created_at: now,
        updated_at: now,
    };
    validate_schedule(&state, &schedule).await?;
    schedule.next_run_at = compute_next_run(&schedule, now);
    state.store.insert_schedule(schedule.clone()).await?;
    Ok(Json(schedule))
}

async fn update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<ScheduleInput>,
) -> Result<Json<Schedule>, ApiError> {
    let sid = ScheduleId::from_db(id);
    let existing = state.store.get_schedule(&sid).await?;
    let now = now_ms();
    let mut next = existing.clone();

    let project_changed = match input.project_id.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => {
            let pid = ProjectId::from_db(raw.to_string());
            if pid != existing.project_id {
                next.project_id = pid;
                true
            } else {
                false
            }
        }
        _ => false,
    };
    let project = load_project(&state, &next.project_id).await?;
    next.cwd = match input.cwd.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => resolve_cwd(&project, Some(raw))?,
        Some(_) => resolve_cwd(&project, None)?,
        None if project_changed || existing.cwd.trim().is_empty() => {
            resolve_cwd(&project, None)?
        }
        None => existing.cwd.clone(),
    };
    if let Some(v) = input.name {
        next.name = v.trim().to_string();
    }
    if let Some(v) = input.enabled {
        next.enabled = v;
    }
    if let Some(v) = input.trigger_kind {
        let raw = v.trim();
        next.trigger_kind =
            TriggerKind::parse(raw).ok_or_else(|| bad(format!("未知的触发方式：{raw}")))?;
    }
    if let Some(v) = input.cron_expr {
        next.cron_expr = v.trim().to_string();
    }
    if let Some(v) = input.event_type {
        next.event_type = v.trim().to_string();
    }
    if next.trigger_kind == TriggerKind::Cron {
        next.event_type.clear();
        next.webhook_secret.clear();
    } else if next.webhook_secret.is_empty() || input.rotate_secret == Some(true) {
        next.webhook_secret = generate_webhook_secret();
    }
    if let Some(v) = input.model_provider {
        next.model_provider = v.trim().to_string();
    }
    if let Some(v) = input.model {
        next.model = v.trim().to_string();
    }
    if let Some(v) = input.reasoning_effort {
        next.reasoning_effort = v.trim().to_string();
    }
    if let Some(v) = input.messages {
        next.messages = v;
    }
    next.updated_at = now;

    validate_schedule(&state, &next).await?;
    let recompute = next.enabled != existing.enabled
        || next.trigger_kind != existing.trigger_kind
        || next.cron_expr != existing.cron_expr;
    next.next_run_at = if !next.enabled || next.trigger_kind != TriggerKind::Cron {
        None
    } else if recompute || existing.next_run_at.is_none() {
        compute_next_run(&next, now)
    } else {
        existing.next_run_at
    };
    state.store.update_schedule(next.clone()).await?;
    let active = active_ids(&state).await;
    Ok(Json(with_running(next, &active)))
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let sid = ScheduleId::from_db(id);
    state.store.delete_schedule(&sid).await?;
    let token = state.schedule_active.lock().await.remove(sid.as_str());
    if let Some(token) = token {
        token.cancel();
    }
    Ok(Json(json!({ "ok": true })))
}

async fn run_now(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let sid = ScheduleId::from_db(id);
    let schedule = state.store.get_schedule(&sid).await?;
    let started = scheduler::spawn_trigger(
        state.clone(),
        schedule,
        "manual".to_string(),
        Some("手动触发".to_string()),
        None,
    )
    .await;
    if !started {
        return Err(ApiError::new(
            "EMA_SCHEDULE_RUNNING",
            "该定时任务正在运行中",
            StatusCode::CONFLICT,
        ));
    }
    Ok(Json(json!({ "ok": true, "started": true })))
}

async fn runs(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<RunsQuery>,
) -> Result<Json<Vec<ScheduleRun>>, ApiError> {
    let sid = ScheduleId::from_db(id);
    state.store.get_schedule(&sid).await?;
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let rows = state.store.list_schedule_runs(&sid, limit).await?;
    Ok(Json(rows))
}

async fn load_project(state: &Arc<AppState>, id: &ProjectId) -> Result<Project, ApiError> {
    state.store.get_project(id).await.map_err(|e| match e {
        StoreError::NotFound(_) => bad("工作区不存在"),
        other => ApiError::from(other),
    })
}

fn resolve_cwd(project: &Project, cwd: Option<&str>) -> Result<String, ApiError> {
    let root = crate::platform::canonicalize(FsPath::new(&project.root))
        .map_err(|_| ApiError::bad("EMA_BAD_CWD", "无法解析工作区根目录"))?;
    if !root.is_dir() {
        return Err(ApiError::bad("EMA_BAD_CWD", "工作区根目录不存在"));
    }
    let raw = cwd.map(str::trim).unwrap_or("");
    if raw.is_empty() {
        return Ok(root.to_string_lossy().to_string());
    }
    let path = FsPath::new(raw);
    if !path.is_dir() {
        return Err(ApiError::bad("EMA_BAD_CWD", "目录不存在"));
    }
    let canonical = crate::platform::canonicalize(path)
        .map_err(|_| ApiError::bad("EMA_BAD_CWD", "无法解析目录"))?;
    if !canonical.starts_with(&root) {
        return Err(ApiError::bad(
            "EMA_BAD_CWD",
            "目录必须在工作区根目录内",
        ));
    }
    Ok(canonical.to_string_lossy().to_string())
}

async fn validate_schedule(state: &Arc<AppState>, s: &Schedule) -> Result<(), ApiError> {
    if s.name.trim().is_empty() {
        return Err(bad("任务名称不能为空"));
    }
    if s.name.chars().count() > MAX_NAME_CHARS {
        return Err(bad(format!("任务名称不能超过 {MAX_NAME_CHARS} 个字符")));
    }
    validate_messages(&s.messages)?;
    match s.trigger_kind {
        TriggerKind::Cron => {
            let expr = s.cron_expr.trim();
            if expr.is_empty() {
                return Err(bad("cron 表达式不能为空"));
            }
            let cron = CronSchedule::parse(expr)
                .map_err(|e| bad(format!("cron 表达式无效：{e}")))?;
            if cron.next_after(now_ms()).is_none() {
                return Err(bad("cron 表达式永远不会触发"));
            }
        }
        TriggerKind::Webhook => {
            let event_type = s.event_type.trim();
            if !valid_event_type(event_type) {
                return Err(bad(format!(
                    "外部事件 type 不能为空，且只能包含字母、数字、-、_、.，最长 {MAX_EVENT_TYPE_CHARS} 个字符"
                )));
            }
            let schedules = state.store.list_schedules().await?;
            if schedules.iter().any(|other| {
                other.id != s.id
                    && other.trigger_kind == TriggerKind::Webhook
                    && other.event_type == event_type
            }) {
                return Err(bad(format!("外部事件 type 已被其他任务使用：{event_type}")));
            }
        }
    }
    let cfg = state.config_for(Some(&s.project_id)).await?;
    validate_model(&cfg, &s.model_provider, &s.model)?;
    validate_effort(&s.reasoning_effort)?;
    Ok(())
}

fn validate_messages(messages: &[ScheduleMessage]) -> Result<(), ApiError> {
    if messages.is_empty() {
        return Err(bad("至少需要一条消息"));
    }
    if messages.len() > MAX_MESSAGES {
        return Err(bad(format!("消息数量不能超过 {MAX_MESSAGES} 条")));
    }
    for (index, m) in messages.iter().enumerate() {
        if m.content.trim().is_empty() {
            return Err(bad(format!("第 {} 条消息内容不能为空", index + 1)));
        }
        if m.content.chars().count() > MAX_MESSAGE_CHARS {
            return Err(bad(format!(
                "第 {} 条消息超过 {MAX_MESSAGE_CHARS} 个字符",
                index + 1
            )));
        }
    }
    Ok(())
}

fn validate_model(
    cfg: &crate::model::config::Config,
    provider: &str,
    model: &str,
) -> Result<(), ApiError> {
    if provider.trim().is_empty() && model.trim().is_empty() {
        return Ok(());
    }
    if provider.trim().is_empty() || model.trim().is_empty() {
        return Err(bad("模型提供方和模型必须同时选择，或同时留空使用工作区默认"));
    }
    if cfg.model.providers.is_empty() {
        return Ok(());
    }
    let provider_cfg = cfg
        .model
        .providers
        .get(provider)
        .ok_or_else(|| bad(format!("未知的模型提供方：{provider}")))?;
    if !provider_cfg.models.iter().any(|name| name == model) {
        return Err(bad(format!("提供方 {provider} 中没有模型 {model}")));
    }
    Ok(())
}

fn validate_effort(effort: &str) -> Result<(), ApiError> {
    match effort {
        "" | "low" | "medium" | "high" => Ok(()),
        other => Err(bad(format!("无效的推理强度：{other}"))),
    }
}

fn compute_next_run(s: &Schedule, from: i64) -> Option<i64> {
    if !s.enabled || s.trigger_kind != TriggerKind::Cron {
        return None;
    }
    CronSchedule::parse(s.cron_expr.trim())
        .ok()
        .and_then(|c| c.next_after(from))
}
