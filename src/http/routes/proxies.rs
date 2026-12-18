//! Proxy CRUD (passwords never leave the database).

use crate::http::error::ApiError;
use crate::http::AppState;
use crate::model::ids::ProxyId;
use crate::model::proxy::{PatchProxyInput, ProxyInput, ProxyTestResult, ProxyView};
use axum::extract::{Path, Query, State};
use axum::routing::{get, patch, post};
use crate::http::extract::Json;
use axum::Router;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/proxies", get(list).post(create))
        .route("/proxies/{id}", patch(update).delete(remove))
        .route("/proxies/{id}/test", post(test))
}

#[derive(serde::Deserialize)]
struct PageQuery {
    limit: Option<u32>,
    offset: Option<u32>,
}

async fn list(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PageQuery>,
) -> Result<Json<Vec<ProxyView>>, ApiError> {
    let rows = state.store.list_proxies().await?;
    let skip = q.offset.unwrap_or(0) as usize;
    let take = q.limit.unwrap_or(100).clamp(1, 1000) as usize;
    Ok(Json(rows.into_iter().skip(skip).take(take).collect()))
}

async fn create(
    State(state): State<Arc<AppState>>,
    Json(body): Json<ProxyInput>,
) -> Result<Json<ProxyView>, ApiError> {
    Ok(Json(state.store.create_proxy(body).await?))
}

async fn update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<PatchProxyInput>,
) -> Result<Json<ProxyView>, ApiError> {
    let p = state.store.patch_proxy(&ProxyId::from_db(id), body).await?;
    Ok(Json(p))
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state.store.delete_proxy(&ProxyId::from_db(id)).await?;
    Ok(Json(json!({"ok": true})))
}

const PROXY_TEST_URL: &str = "https://api.openai.com/v1/models";

#[derive(serde::Deserialize)]
struct TestBody {
    #[serde(default)]
    url: Option<String>,
}

/// Make one request through the stored proxy.
///
/// Any HTTP response proves the proxy tunnel works; a 401/403 only means the
/// target rejected the unauthenticated request. Transport failures are
/// returned as a normal result so the UI can show them inline.
async fn test(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<TestBody>,
) -> Result<Json<ProxyTestResult>, ApiError> {
    let proxy = state.store.get_proxy(&ProxyId::from_db(id)).await?;
    let url = body
        .url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or(PROXY_TEST_URL)
        .to_string();
    if !crate::model::config::is_http_url(&url) {
        return Err(ApiError::bad(
            "EMA_BAD_URL",
            "test url must start with http:// or https://",
        ));
    }
    if let Some(reason) = crate::http::routes::models::blocked_host(&url).await {
        return Err(ApiError::bad(
            "EMA_BAD_URL",
            format!("test url points at a blocked address: {reason}"),
        ));
    }
    let client = crate::net::client(Some(&proxy))
        .map_err(|error| ApiError::bad("EMA_PROXY_TEST", error.to_string()))?;
    let started = Instant::now();
    let result = client
        .get(&url)
        .timeout(Duration::from_secs(15))
        .send()
        .await;
    let latency_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let result = match result {
        Ok(response) => {
            let status = response.status().as_u16();
            let message = if status == 407 {
                "代理认证失败（HTTP 407）".to_string()
            } else {
                format!("代理已连通，目标返回 HTTP {status}")
            };
            ProxyTestResult {
                ok: status != 407,
                url,
                status: Some(status),
                latency_ms,
                message,
            }
        }
        Err(error) => {
            let reason = if error.is_timeout() {
                "连接超时（15 秒）".to_string()
            } else if error.is_connect() {
                "无法连接代理或目标".to_string()
            } else {
                format!("请求失败：{}", error.without_url())
            };
            ProxyTestResult {
                ok: false,
                url,
                status: None,
                latency_ms,
                message: reason,
            }
        }
    };
    Ok(Json(result))
}
