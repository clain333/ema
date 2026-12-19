//! HTTP + WebSocket surface. This is the only module that imports `axum`.

pub mod auth;
pub mod error;
pub mod extract;
pub mod hub;
pub mod routes;
pub mod scheduler;
pub mod static_assets;
pub mod ws;

#[cfg(test)]
mod tests;

use crate::core::role::RoleManager;
use crate::core::run::{bind_events, Approver, EventFn, EventForFn, RunDeps, RunOptions, RunOutcome};
use crate::mcp::McpManager;
use crate::model::config::Config;
use crate::model::ids::{CallId, MessageId, ProjectId, RunId, SessionId};
use crate::model::session::Session;
use crate::policy::Ruling;
use crate::store::Store;
use crate::tools::{Registry, RoleFacade};
use auth::Auth;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures::future::BoxFuture;
use hub::Hub;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, Mutex};
use tokio_util::sync::CancellationToken;

pub const BODY_LIMIT: usize = 32 * 1024 * 1024;

/// Build a Content-Disposition value that is safe for non-ASCII filenames:
/// an ASCII-only fallback plus RFC 5987 `filename*=UTF-8''...`.
pub fn content_disposition(filename: &str) -> String {
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    let base = if base.is_empty() || base == "." || base == ".." {
        "download"
    } else {
        base
    };
    let fallback: String = base
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let fallback = if fallback.is_empty() {
        "download".to_string()
    } else {
        fallback
    };
    let mut encoded = String::new();
    for byte in base.as_bytes() {
        let b = *byte;
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~');
        if keep {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

pub struct ActiveRun {
    pub run_id: RunId,
    pub cancel: CancellationToken,
    pub started_at: i64,
}

pub struct AppState {
    pub store: Store,
    pub cfg: tokio::sync::RwLock<Config>,
    pub registry: Arc<Registry>,
    pub http: reqwest::Client,
    pub mcp: Arc<McpManager>,
    pub hub: Arc<Hub>,
    pub auth: Auth,
    pub started: Instant,
    pub db_path: String,
    pub port: u16,
    pub runs: Mutex<HashMap<String, ActiveRun>>,
    pub approvals: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
    /// Decisions that arrived before the agent started waiting for them.
    pub early_approvals: Arc<Mutex<HashMap<String, bool>>>,
    /// Per-run steering queues, drained at turn boundaries.
    pub steers: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Vec<String>>>>>,
    /// Live sub-agent runs across every parent session, keyed by run id.
    /// Shared by the agent tool, cancellation and deletion so control works no
    /// matter which manager spawned the run.
    pub role_active: crate::core::role::ActiveMap,
    /// Currently running scheduled-task executions, keyed by schedule id.
    pub schedule_active: Mutex<HashMap<String, CancellationToken>>,
}

impl AppState {
    pub async fn config_for(
        &self,
        project: Option<&ProjectId>,
    ) -> Result<Config, crate::store::StoreError> {
        Ok(self.store.resolve_config(project).await?.config)
    }

    pub async fn web_config(&self) -> Config {
        self.cfg.read().await.clone()
    }

    pub async fn run_running(&self, session: &SessionId) -> Option<String> {
        self.runs
            .lock()
            .await
            .get(session.as_str())
            .map(|r| r.run_id.as_str().to_string())
    }

    /// Snapshot of the steering messages still waiting for the next turn
    /// boundary, in the order they will be applied.
    pub async fn steer_queue(&self, session: &SessionId) -> Vec<String> {
        let queue = self.steers.lock().await.get(session.as_str()).cloned();
        match queue {
            Some(q) => q.lock().await.clone(),
            None => Vec::new(),
        }
    }

    pub async fn steer(&self, session: &SessionId, text: String) -> bool {
        if self.runs.lock().await.get(session.as_str()).is_none() {
            return false;
        }
        let queue = self.steers.lock().await.get(session.as_str()).cloned();
        match queue {
            Some(q) => {
                q.lock().await.push(text);
                true
            }
            None => false,
        }
    }

    /// Replace one queued steering message before the next turn boundary.
    pub async fn edit_steer(
        &self,
        session: &SessionId,
        index: usize,
        text: String,
    ) -> Result<(), &'static str> {
        if self.runs.lock().await.get(session.as_str()).is_none() {
            return Err("EMA_NO_RUN");
        }
        let queue = self
            .steers
            .lock()
            .await
            .get(session.as_str())
            .cloned()
            .ok_or("EMA_NO_RUN")?;
        let mut q = queue.lock().await;
        let slot = q.get_mut(index).ok_or("EMA_NO_STEER")?;
        *slot = text;
        Ok(())
    }

    /// Remove one queued steering message before the next turn boundary.
    pub async fn remove_steer(
        &self,
        session: &SessionId,
        index: usize,
    ) -> Result<String, &'static str> {
        if self.runs.lock().await.get(session.as_str()).is_none() {
            return Err("EMA_NO_RUN");
        }
        let queue = self
            .steers
            .lock()
            .await
            .get(session.as_str())
            .cloned()
            .ok_or("EMA_NO_RUN")?;
        let mut q = queue.lock().await;
        if index >= q.len() {
            return Err("EMA_NO_STEER");
        }
        Ok(q.remove(index))
    }

    pub async fn approve(&self, call_id: &str, allow: bool) -> bool {
        let tx = self.approvals.lock().await.remove(call_id);
        match tx {
            Some(tx) => tx.send(allow).is_ok(),
            None => {
                let mut early = self.early_approvals.lock().await;
                if early.len() > 256 {
                    early.clear();
                }
                early.insert(call_id.to_string(), allow);
                true
            }
        }
    }

    pub async fn cancel_run(&self, session: &SessionId) -> Option<String> {
        // Record the cancellation reason on sub-agent rows before the main
        // token is cancelled: child tokens derive from the main token, so
        // cancelling the parent first would let a child settle before its
        // reason is written.
        self.cancel_roles(session).await;
        let run_id = {
            let guard = self.runs.lock().await;
            guard.get(session.as_str()).map(|r| {
                r.cancel.cancel();
                r.run_id.as_str().to_string()
            })
        };
        run_id
    }

    /// Cancel every live sub-agent run owned by `session` or its descendants.
    pub async fn cancel_roles(&self, session: &SessionId) {
        let ids = match self.store.active_role_runs_involving(session).await {
            Ok(ids) => ids,
            Err(e) => {
                tracing::warn!(session = %session, error = %e, "cannot list active sub-agent runs to cancel");
                return;
            }
        };
        if ids.is_empty() {
            return;
        }
        crate::core::role::cancel_active_roles(
            &self.role_active,
            &ids,
            crate::core::role::ABORT_REASON_PARENT,
        )
        .await;
    }

    /// Cancel sub-agent runs under `session` and wait briefly for their terminal
    /// rows so deleting a session never leaves a child bash process running.
    pub async fn cancel_roles_and_wait(&self, session: &SessionId) {
        self.cancel_roles(session).await;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match self.store.active_role_runs_involving(session).await {
                Ok(ids) if ids.is_empty() => break,
                Ok(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                Err(e) => {
                    tracing::warn!(session = %session, error = %e, "cannot poll active sub-agent runs");
                    break;
                }
            }
        }
    }

    /// Cancel the main run and every sub-agent under `session`, wait for the
    /// children to stop, then delete the session tree.
    pub async fn delete_session(
        &self,
        session: &SessionId,
    ) -> Result<(), crate::store::StoreError> {
        let _ = self.cancel_run(session).await;
        self.cancel_roles_and_wait(session).await;
        self.store.delete_session(session).await
    }
}

struct RunApprover {
    approvals: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
    early: Arc<Mutex<HashMap<String, bool>>>,
}

/// Removes a pending approval entry when the waiting future is dropped, for
/// example because the run was canceled. Without this guard the oneshot sender
/// stays in `AppState::approvals` until the process exits.
struct PendingApproval {
    approvals: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
    key: String,
    armed: bool,
}

impl PendingApproval {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingApproval {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut map) = self.approvals.try_lock() {
            map.remove(&self.key);
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let approvals = self.approvals.clone();
            let key = self.key.clone();
            handle.spawn(async move {
                approvals.lock().await.remove(&key);
            });
        }
    }
}

impl Approver for RunApprover {
    fn approve<'a>(
        &'a self,
        call_id: &'a CallId,
        _tool: &'a str,
        _args: &'a Value,
        _ruling: &'a Ruling,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let key = call_id.as_str().to_string();
            if let Some(v) = self.early.lock().await.remove(&key) {
                return v;
            }
            let (tx, rx) = oneshot::channel();
            self.approvals.lock().await.insert(key.clone(), tx);
            let mut pending = PendingApproval {
                approvals: self.approvals.clone(),
                key: key.clone(),
                armed: true,
            };
            let ok = rx.await.unwrap_or(false);
            pending.disarm();
            self.approvals.lock().await.remove(&key);
            ok
        })
    }
}

/// Build the deps and spawn the agent loop. Returns the run id.
/// Per-prompt overrides that do not change the stored global config.
#[derive(Debug, Clone, Default)]
pub struct RunSelection {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

fn apply_run_selection(cfg: &mut Config, selection: RunSelection) -> Result<(), String> {
    if let Some(provider) = selection.provider.filter(|p| !p.trim().is_empty()) {
        cfg.model.provider = provider;
    }
    if let Some(model) = selection.model.filter(|m| !m.trim().is_empty()) {
        cfg.model.model = model;
    }
    if let Some(effort) = selection.reasoning_effort {
        // Write the override into the active model's params too. A per-model
        // default would otherwise win over the per-prompt selection.
        let provider = cfg.model.provider.clone();
        let model = cfg.model.model.clone();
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
            Some(effort)
        };
    }
    cfg.validate()
}

/// Build a sub-agent manager bound to `session`. The manager owns the child
/// event stream and the active-run map for one run tree.
fn build_role_manager(
    state: &Arc<AppState>,
    session: &Session,
    cfg: &Config,
    http: reqwest::Client,
    proxy_env: BTreeMap<String, String>,
    depth: u32,
) -> Arc<RoleManager> {
    let hub = state.hub.clone();
    let events_for: EventForFn = Arc::new(move |sid, ev| {
        hub.publish(sid, ev);
    });
    let events: EventFn = bind_events(events_for.clone(), &session.id);
    Arc::new(RoleManager {
        store: state.store.clone(),
        registry: state.registry.clone(),
        http,
        cfg: cfg.clone(),
        proxy_env,
        events,
        events_for,
        parent_session: session.id.clone(),
        project_id: session
            .project_id
            .clone()
            .unwrap_or_else(|| ProjectId::from_db(String::new())),
        cwd: std::path::PathBuf::from(&session.cwd),
        depth,
        mcp: Some(state.mcp.clone()),
        active: state.role_active.clone(),
    })
}

/// Per-run overrides.
#[derive(Debug, Clone, Default)]
pub struct RunExtras {
    /// Rewind the session to just before this message as part of starting the
    /// run. Applied only after the run has been reserved, so a failed start
    /// never destroys the original conversation.
    pub rewind_to: Option<MessageId>,
}

#[allow(clippy::too_many_arguments)] // call sites are protocol-shaped and easier to audit flat.
pub async fn start_run(
    state: &Arc<AppState>,
    session: &Session,
    text: Option<String>,
    extras: RunExtras,
    images: Vec<crate::model::ws::ImageInput>,
    depth: u32,
    selection: Option<RunSelection>,
) -> Result<RunId, error::ApiError> {
    start_run_inner(
        state, session, text, extras, images, depth, selection, false, None,
    )
    .await
}

/// Start a run on behalf of a scheduled task: tool approvals never reach a
/// human (`DenyAll`), and the caller receives the final `RunOutcome`.
pub async fn start_run_headless(
    state: &Arc<AppState>,
    session: &Session,
    text: Option<String>,
    selection: Option<RunSelection>,
) -> Result<(RunId, oneshot::Receiver<RunOutcome>), error::ApiError> {
    let (tx, rx) = oneshot::channel();
    let run_id = start_run_inner(
        state,
        session,
        text,
        RunExtras::default(),
        Vec::new(),
        0,
        selection,
        true,
        Some(tx),
    )
    .await?;
    Ok((run_id, rx))
}

#[allow(clippy::too_many_arguments)]
async fn start_run_inner(
    state: &Arc<AppState>,
    session: &Session,
    text: Option<String>,
    extras: RunExtras,
    images: Vec<crate::model::ws::ImageInput>,
    depth: u32,
    selection: Option<RunSelection>,
    headless: bool,
    outcome_tx: Option<oneshot::Sender<RunOutcome>>,
) -> Result<RunId, error::ApiError> {
    let mut cfg = state
        .config_for(session.project_id.as_ref())
        .await
        .map_err(error::ApiError::from)?;
    if let Some(selection) = selection {
        apply_run_selection(&mut cfg, selection)
            .map_err(|e| error::ApiError::new("EMA_MODEL_SELECTION", e, StatusCode::BAD_REQUEST))?;
    }
    let proxy_id = crate::model::proxy::resolve_proxy(
        None,
        session.proxy_id.as_ref().map(|p| p.as_str()),
        cfg.net.proxy_id.as_deref(),
    );
    let proxy = match proxy_id {
        Some(id) => Some(
            state
                .store
                .get_proxy(&crate::model::ids::ProxyId::from_db(id))
                .await
                .map_err(error::ApiError::from)?,
        ),
        None => None,
    };
    let http = crate::net::client(proxy.as_ref()).map_err(|e| {
        error::ApiError::new("EMA_NET_CONFIG", e.to_string(), StatusCode::BAD_REQUEST)
    })?;
    let proxy_env = crate::net::proxy_env(proxy.as_ref());
    let run_id = RunId::new();
    let cancel = CancellationToken::new();
    // Check and reserve atomically: two concurrent prompts must not both pass
    // the check and start duplicate runs for the same session.
    {
        let mut runs = state.runs.lock().await;
        if let Some(existing) = runs.get(session.id.as_str()) {
            return Err(error::ApiError::new(
                "EMA_RUN_IN_PROGRESS",
                format!("a run is already active: {}", existing.run_id),
                StatusCode::CONFLICT,
            ));
        }
        runs.insert(
            session.id.as_str().to_string(),
            ActiveRun {
                run_id: run_id.clone(),
                cancel: cancel.clone(),
                started_at: crate::store::now_ms(),
            },
        );
    }
    if let Some(message_id) = extras.rewind_to.as_ref() {
        if let Err(e) = state.store.rewind_from_message(&session.id, message_id).await {
            state.runs.lock().await.remove(session.id.as_str());
            return Err(e.into());
        }
    }

    let project_id = session.project_id.clone();
    let manager = build_role_manager(state, session, &cfg, http.clone(), proxy_env.clone(), depth);
    let events = manager.events.clone();
    let mcp = manager.mcp.clone();
    // Depth is capped at 1: only the main agent gets a sub-agent facade.
    let roles = if depth == 0 {
        Some(manager as Arc<dyn RoleFacade>)
    } else {
        None
    };
    let steer_queue = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    state
        .steers
        .lock()
        .await
        .insert(session.id.as_str().to_string(), steer_queue.clone());
    let deps = Arc::new(RunDeps {
        store: state.store.clone(),
        registry: state.registry.clone(),
        http,
        cfg,
        proxy_env,
        events,
        approver: if headless {
            Arc::new(crate::core::DenyAll)
        } else {
            Arc::new(RunApprover {
                approvals: state.approvals.clone(),
                early: state.early_approvals.clone(),
            })
        },
        roles,
        mcp,
        steers: steer_queue,
        approval_gate: tokio::sync::Mutex::new(()),
    });
    let mut opts = RunOptions::new();
    opts.run_id = run_id.clone();
    opts.user_text = text;
    opts.cancel = cancel;
    opts.depth = depth;
    // Runs (main and sub-agents alike) are not cut off by a wall-clock cap:
    // long coding tasks can legitimately take more than 30 minutes, and
    // per-tool wait limits plus the turn/stall guards already bound stuck runs.
    opts.images = images
        .into_iter()
        .map(|i| crate::model::message::ImagePart {
            mime: i.mime,
            data: i.data,
        })
        .collect();
    let state2 = state.clone();
    let session_id = session.id.clone();
    tokio::spawn(async move {
        let outcome = crate::core::run_agent(deps, &session_id, project_id.as_ref(), opts).await;
        // Release the active-run slot before notifying the caller: a headless
        // caller (scheduled tasks) may start the next run immediately after
        // receiving the outcome, and must not hit EMA_RUN_IN_PROGRESS.
        state2.runs.lock().await.remove(session_id.as_str());
        state2.steers.lock().await.remove(session_id.as_str());
        if let Some(tx) = outcome_tx {
            let _ = tx.send(outcome);
        }
    });
    Ok(run_id)
}

async fn same_origin(req: Request, next: Next) -> Response {
    let method = req.method();
    if !matches!(
        *method,
        axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
    ) {
        if let Some(site) = req
            .headers()
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
        {
            if site == "cross-site" {
                return error::ApiError::new(
                    "EMA_CROSS_ORIGIN",
                    "cross-site request",
                    StatusCode::FORBIDDEN,
                )
                .into_response();
            }
        }
        if let (Some(origin), Some(host)) = (
            req.headers()
                .get(header::ORIGIN)
                .and_then(|v| v.to_str().ok()),
            req.headers()
                .get(header::HOST)
                .and_then(|v| v.to_str().ok()),
        ) {
            let origin_host = origin
                .split("://")
                .nth(1)
                .unwrap_or(origin)
                .trim_end_matches('/');
            if origin_host != host {
                return error::ApiError::new(
                    "EMA_CROSS_ORIGIN",
                    "origin mismatch",
                    StatusCode::FORBIDDEN,
                )
                .into_response();
            }
        }
    }
    next.run(req).await
}

async fn security_headers(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data: blob:; connect-src 'self'; font-src 'self'; \
             frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

async fn require_auth(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let cfg = state.cfg.read().await.clone();
    if !Auth::required(&cfg.web) {
        return next.run(req).await;
    }
    let token = Auth::token_from_headers(req.headers());
    match token {
        Some(t) if state.auth.valid(&cfg.web, &t) => next.run(req).await,
        _ => error::ApiError::Unauthenticated.into_response(),
    }
}

async fn api_not_found() -> error::ApiError {
    error::ApiError::NotFound("API endpoint".into())
}

pub fn router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .merge(routes::system::routes())
        .merge(routes::config::routes())
        .merge(routes::prompts::routes())
        .merge(routes::sessions::routes())
        .merge(routes::projects::routes())
        .merge(routes::proxies::routes())
        .merge(routes::mcp::routes())
        .merge(routes::skills::routes())
        .merge(routes::models::routes())
        .merge(routes::files::routes())
        .merge(routes::fs::routes())
        .merge(routes::tools::routes())
        .merge(routes::schedules::routes())
        .route("/auth/logout", axum::routing::post(routes::system::logout))
        .fallback(api_not_found)
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    Router::new()
        .merge(routes::hooks::routes())
        .route("/api/health", get(routes::system::health))
        .route("/api/auth/session", get(routes::system::auth_session))
        .route(
            "/api/auth/login",
            axum::routing::post(routes::system::login),
        )
        .nest("/api", api)
        .route("/ws", get(ws::handler))
        .route("/", get(static_assets::index))
        .route("/assets/{*path}", get(static_assets::asset_handler))
        .fallback(api_not_found)
        .layer(axum::extract::DefaultBodyLimit::max(BODY_LIMIT))
        .layer(middleware::from_fn(same_origin))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

pub async fn shutdown(state: &AppState) {
    {
        let active = state.schedule_active.lock().await;
        for token in active.values() {
            token.cancel();
        }
    }
    state.mcp.shutdown().await;
}
