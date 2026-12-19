//! External event webhook entry point: `POST /api/hooks/event`.
//!
//! Webhook schedules are matched by `type` and authenticated with a
//! per-schedule secret (header `X-EMA-Secret` preferred, JSON `secret` as a
//! fallback). This route is mounted outside the authenticated API router so
//! external systems can push events without a login token; the schedule
//! secret is the credential.

use crate::http::error::ApiError;
use crate::http::extract::Json;
use crate::http::scheduler;
use crate::http::AppState;
use crate::model::schedule::truncate_event_msg;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use subtle::ConstantTimeEq;

const HOOK_BODY_LIMIT: usize = 64 * 1024;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/hooks/event", post(receive_event))
        .layer(DefaultBodyLimit::max(HOOK_BODY_LIMIT))
}

#[derive(Deserialize)]
struct HookPayload {
    #[serde(rename = "type", default)]
    event_type: String,
    #[serde(default)]
    msg: Option<String>,
    #[serde(default)]
    secret: Option<String>,
}

async fn receive_event(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let event_type = payload.event_type.trim().to_string();
    if event_type.is_empty() {
        return Err(ApiError::bad("EMA_BAD_REQUEST", "缺少 type 字段"));
    }
    let header_secret = headers
        .get("x-ema-secret")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let provided = match header_secret {
        Some(s) => s.to_string(),
        None => payload
            .secret
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_string(),
    };
    if provided.is_empty() {
        return Err(ApiError::new(
            "EMA_UNAUTHORIZED",
            "缺少外部事件密钥",
            StatusCode::UNAUTHORIZED,
        ));
    }
    let Some(schedule) = state.store.find_webhook_schedule(&event_type).await? else {
        return Err(ApiError::new(
            "EMA_NOT_FOUND",
            format!("未找到匹配的外部事件任务：{event_type}"),
            StatusCode::NOT_FOUND,
        ));
    };
    let expected = schedule.webhook_secret.as_bytes();
    let ok = !expected.is_empty()
        && bool::from(expected.ct_eq(provided.as_bytes()));
    if !ok {
        return Err(ApiError::new(
            "EMA_UNAUTHORIZED",
            "外部事件密钥无效",
            StatusCode::UNAUTHORIZED,
        ));
    }
    if !schedule.enabled {
        return Err(ApiError::new(
            "EMA_SCHEDULE_DISABLED",
            "该定时任务已停用",
            StatusCode::CONFLICT,
        ));
    }
    let msg = truncate_event_msg(payload.msg.as_deref().unwrap_or(""));
    let preview: String = msg.chars().take(80).collect();
    let detail = format!("外部事件 {event_type}：{preview}");
    if !scheduler::spawn_trigger(
        state.clone(),
        schedule.clone(),
        "webhook".into(),
        Some(detail),
        Some(msg),
    )
    .await
    {
        return Err(ApiError::new(
            "EMA_SCHEDULE_RUNNING",
            "该定时任务正在运行中",
            StatusCode::CONFLICT,
        ));
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"ok": true, "accepted": true, "schedule_id": schedule.id})),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::config::Config;
    use crate::model::ids::ScheduleId;
    use crate::model::schedule::{Schedule, ScheduleMessage, TriggerKind};
    use crate::store::{now_ms, Store};
    use crate::tools::Registry;
    use axum::http::HeaderValue;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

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

    async fn add_schedule(
        state: &Arc<AppState>,
        dir: &std::path::Path,
        enabled: bool,
        event_type: &str,
        secret: &str,
    ) -> Schedule {
        let project = state.store.ensure_project(dir).await.unwrap();
        let now = now_ms();
        let schedule = Schedule {
            id: ScheduleId::new(),
            name: "hook".into(),
            enabled,
            project_id: project.id.clone(),
            cwd: dir.to_string_lossy().to_string(),
            trigger_kind: TriggerKind::Webhook,
            cron_expr: String::new(),
            event_type: event_type.into(),
            webhook_secret: secret.into(),
            model_provider: String::new(),
            model: String::new(),
            reasoning_effort: String::new(),
            messages: vec![ScheduleMessage {
                content: "收到事件：{{msg}}".into(),
            }],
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

    fn payload(event_type: &str, msg: Option<&str>, secret: Option<&str>) -> HookPayload {
        HookPayload {
            event_type: event_type.into(),
            msg: msg.map(String::from),
            secret: secret.map(String::from),
        }
    }

    fn headers_with_secret(secret: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-ema-secret", HeaderValue::from_str(secret).unwrap());
        headers
    }

    fn expect_err<T>(res: Result<T, ApiError>) -> ApiError {
        match res {
            Ok(_) => panic!("expected error, got ok"),
            Err(e) => e,
        }
    }

    async fn cleanup(state: &Arc<AppState>) {
        let active = state.schedule_active.lock().await;
        for token in active.values() {
            token.cancel();
        }
    }

    async fn mount_slow_mock() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(std::time::Duration::from_secs(5))
                    .set_body_raw("", "text/event-stream"),
            )
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn rejects_missing_and_wrong_secret_and_unknown_type() {
        let server = mount_slow_mock().await;
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(Store::open_in_memory().await.unwrap(), &server.uri()).await;
        let schedule = add_schedule(&state, dir.path(), true, "deploy", &"a".repeat(64)).await;

        // Missing type.
        let err = expect_err(receive_event(
            State(state.clone()),
            HeaderMap::new(),
            Json(payload("  ", None, None)),
        ).await);
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        assert_eq!(err.code(), "EMA_BAD_REQUEST");

        // Missing secret.
        let err = expect_err(receive_event(
            State(state.clone()),
            HeaderMap::new(),
            Json(payload("deploy", None, None)),
        ).await);
        assert_eq!(err.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(err.code(), "EMA_UNAUTHORIZED");
        assert!(err.to_string().contains("缺少外部事件密钥"));

        // Unknown type.
        let err = expect_err(receive_event(
            State(state.clone()),
            headers_with_secret(&"a".repeat(64)),
            Json(payload("nope", None, None)),
        ).await);
        assert_eq!(err.status(), StatusCode::NOT_FOUND);
        assert_eq!(err.code(), "EMA_NOT_FOUND");

        // Wrong secret (header and payload).
        let err = expect_err(receive_event(
            State(state.clone()),
            headers_with_secret("wrong"),
            Json(payload("deploy", None, None)),
        ).await);
        assert_eq!(err.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(err.code(), "EMA_UNAUTHORIZED");
        assert!(err.to_string().contains("外部事件密钥无效"));

        let err = expect_err(receive_event(
            State(state.clone()),
            HeaderMap::new(),
            Json(payload("deploy", None, Some("wrong"))),
        ).await);
        assert_eq!(err.status(), StatusCode::UNAUTHORIZED);

        // Header takes precedence over payload secret.
        let err = expect_err(receive_event(
            State(state.clone()),
            headers_with_secret("wrong"),
            Json(payload("deploy", None, Some(&schedule.webhook_secret))),
        ).await);
        assert_eq!(err.status(), StatusCode::UNAUTHORIZED);

        assert!(state.schedule_active.lock().await.is_empty());
        cleanup(&state).await;
    }

    #[tokio::test]
    async fn disabled_schedule_is_rejected() {
        let server = mount_slow_mock().await;
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(Store::open_in_memory().await.unwrap(), &server.uri()).await;
        let secret = "b".repeat(64);
        let _ = add_schedule(&state, dir.path(), false, "deploy", &secret).await;

        let err = expect_err(receive_event(
            State(state.clone()),
            headers_with_secret(&secret),
            Json(payload("deploy", Some("hi"), None)),
        ).await);
        assert_eq!(err.status(), StatusCode::CONFLICT);
        assert_eq!(err.code(), "EMA_SCHEDULE_DISABLED");
        assert!(state.schedule_active.lock().await.is_empty());
        cleanup(&state).await;
    }

    #[tokio::test]
    async fn valid_event_triggers_run_and_rejects_overlap() {
        let server = mount_slow_mock().await;
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(Store::open_in_memory().await.unwrap(), &server.uri()).await;
        let secret = "c".repeat(64);
        let schedule = add_schedule(&state, dir.path(), true, "deploy", &secret).await;

        let (status, Json(body)) = receive_event(
            State(state.clone()),
            headers_with_secret(&secret),
            Json(payload("deploy", Some("hello"), None)),
        )
        .await
        .unwrap();
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(body["ok"], true);
        assert_eq!(body["accepted"], true);
        assert_eq!(body["schedule_id"], schedule.id.as_str());
        assert!(state
            .schedule_active
            .lock()
            .await
            .contains_key(schedule.id.as_str()));

        let err = expect_err(receive_event(
            State(state.clone()),
            headers_with_secret(&secret),
            Json(payload("deploy", Some("again"), None)),
        ).await);
        assert_eq!(err.status(), StatusCode::CONFLICT);
        assert_eq!(err.code(), "EMA_SCHEDULE_RUNNING");

        cleanup(&state).await;
    }

    #[tokio::test]
    async fn payload_secret_fallback_works() {
        let server = mount_slow_mock().await;
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(Store::open_in_memory().await.unwrap(), &server.uri()).await;
        let secret = "d".repeat(64);
        let schedule = add_schedule(&state, dir.path(), true, "push", &secret).await;

        let (status, Json(body)) = receive_event(
            State(state.clone()),
            HeaderMap::new(),
            Json(payload("push", Some("via-body"), Some(&secret))),
        )
        .await
        .unwrap();
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(body["schedule_id"], schedule.id.as_str());
        assert!(state
            .schedule_active
            .lock()
            .await
            .contains_key(schedule.id.as_str()));

        cleanup(&state).await;
    }
}
