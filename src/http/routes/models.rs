//! Provider catalog writes and model discovery. Reads go through
//! `GET /api/config`, which masks secrets and records per-key provenance.

use crate::config::view;
use crate::http::error::ApiError;
use crate::http::AppState;
use crate::model::config::{is_http_url, valid_provider_id, ModelParams, ModelProvider};
use crate::model::ids::ProxyId;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{post, put};
use crate::http::extract::Json;
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

/// Discovery is a UI convenience: a slow or hanging endpoint must not pin a
/// request (and a worker) for half a minute.
const LIST_TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound on the catalog body we are willing to buffer.
const LIST_MAX_BYTES: usize = 2 * 1024 * 1024;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/model/providers", put(save))
        .route("/model/models", post(list_models))
}

#[derive(Debug, Deserialize)]
struct ProviderInput {
    name: String,
    base_url: String,
    /// Omitted means "keep the stored key". An empty string clears it.
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    models: Vec<String>,
    #[serde(default)]
    model_params: BTreeMap<String, ModelParams>,
}

#[derive(Debug, Deserialize)]
struct SaveBody {
    providers: BTreeMap<String, ProviderInput>,
    active_provider: String,
    active_model: String,
}

#[derive(Debug, Deserialize)]
struct ListModelsBody {
    base_url: String,
    #[serde(default)]
    api_key: Option<String>,
    /// Used to reuse the stored key when the UI left the key field blank.
    #[serde(default)]
    provider_id: Option<String>,
}

async fn save(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SaveBody>,
) -> Result<Json<Value>, ApiError> {
    if body.providers.is_empty() {
        return Err(ApiError::bad(
            "EMA_MODEL_PROVIDER",
            "at least one provider is required",
        ));
    }
    let current = state.store.resolve_config(None).await?;
    let existing = current.config.model.providers;
    let mut next = BTreeMap::new();
    for (id, input) in body.providers {
        if !valid_provider_id(&id) {
            return Err(ApiError::bad(
                "EMA_MODEL_PROVIDER",
                format!("invalid provider id: {id}"),
            ));
        }
        let api_key = match input.api_key {
            Some(key) => key,
            None => existing
                .get(&id)
                .map(|provider| provider.api_key.clone())
                .unwrap_or_default(),
        };
        next.insert(
            id,
            ModelProvider {
                name: input.name,
                base_url: input.base_url,
                api_key,
                has_key: false,
                models: input.models,
                model_params: input.model_params,
            },
        );
    }
    if !next.contains_key(&body.active_provider) {
        return Err(ApiError::bad(
            "EMA_MODEL_PROVIDER",
            "active_provider must name one of the providers",
        ));
    }
    let entries = vec![
        (
            "model.providers".to_string(),
            serde_json::to_value(&next).map_err(ApiError::from)?,
        ),
        (
            "model.provider".to_string(),
            json!(body.active_provider.clone()),
        ),
        ("model.model".to_string(), json!(body.active_model.clone())),
    ];
    state.store.set_config_many("global", None, entries).await?;
    let resolved = state.store.resolve_config(None).await?;
    *state.cfg.write().await = resolved.config.clone();
    Ok(Json(serde_json::to_value(view(&resolved))?))
}

fn models_endpoint(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/models") {
        base.to_string()
    } else {
        format!("{base}/models")
    }
}

/// Same scheme + host + port. Used before reusing a stored API key for a
/// catalog request, so changing the URL cannot leak the key to another host.
fn same_origin(a: &str, b: &str) -> bool {
    let (Ok(a), Ok(b)) = (reqwest::Url::parse(a), reqwest::Url::parse(b)) else {
        return false;
    };
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host_str().zip(b.host_str()).is_some_and(|(x, y)| x.eq_ignore_ascii_case(y))
        && a.port_or_known_default() == b.port_or_known_default()
}

fn blocked_ip(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_link_local() {
                Some("link-local address")
            } else {
                None
            }
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return blocked_ip(IpAddr::V4(v4));
            }
            let head = v6.segments()[0];
            if head & 0xffc0 == 0xfe80 {
                Some("link-local address")
            } else if head & 0xfe00 == 0xfc00 {
                Some("unique-local address")
            } else {
                None
            }
        }
    }
}

/// Parse host:port from a URL, including legacy integer IPv4 spellings such
/// as `http://2852039166/` that some HTTP clients still accept.
fn url_host(url: &str) -> Option<(String, u16)> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let scheme = parsed.scheme();
    let default_port = if scheme == "https" { 443 } else { 80 };
    let port = parsed.port_or_known_default().unwrap_or(default_port);
    let host = parsed
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    Some((host, port))
}

fn blocked_host_name(host: &str) -> Option<&'static str> {
    if host == "metadata.google.internal" || host == "metadata" {
        return Some("cloud metadata host");
    }
    // Integer IPv4 literal (e.g. 2852039166 == 169.254.169.254).
    if !host.contains('.') && !host.contains(':') {
        if let Ok(n) = host.parse::<u32>() {
            return blocked_ip(IpAddr::V4(Ipv4Addr::from(n)));
        }
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return blocked_ip(ip);
    }
    None
}

/// Addresses that can never be a model catalog. Loopback and RFC1918 stay
/// allowed on purpose: pointing EMA at a local ollama or a LAN vLLM box is a
/// first-class use case, so a blanket private-network ban would break the
/// product. Cloud metadata endpoints, however, only exist to be exfiltrated.
pub(crate) async fn blocked_host(url: &str) -> Option<String> {
    let (host, port) = url_host(url)?;
    if let Some(reason) = blocked_host_name(&host) {
        return Some(reason.to_string());
    }
    if host.parse::<IpAddr>().is_ok() {
        return None;
    }
    // Resolve names before issuing the request: a hostname pointing at the
    // metadata service must be refused just like the literal IP.
    let resolved = tokio::net::lookup_host((host.as_str(), port)).await;
    if let Ok(addrs) = resolved {
        for addr in addrs {
            if let Some(reason) = blocked_ip(addr.ip()) {
                return Some(reason.to_string());
            }
        }
    }
    None
}

/// Read at most `limit` bytes of the body so a hostile endpoint cannot make the
/// process allocate without bound.
async fn read_capped(response: reqwest::Response, limit: usize) -> Result<Vec<u8>, String> {
    use futures::StreamExt;
    let mut out = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| error.to_string())?;
        if out.len() + chunk.len() > limit {
            return Err(format!("upstream response exceeds {limit} bytes"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn model_ids(value: &Value) -> Vec<String> {
    let items = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.get("models").and_then(Value::as_array))
        .or_else(|| value.as_array());
    let Some(items) = items else {
        return Vec::new();
    };
    let mut out: Vec<String> = items
        .iter()
        .filter_map(|item| match item {
            Value::String(name) => Some(name.clone()),
            Value::Object(map) => map
                .get("id")
                .or_else(|| map.get("name"))
                .or_else(|| map.get("model"))
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        })
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

async fn list_models(
    State(state): State<Arc<AppState>>,
    Json(body): Json<ListModelsBody>,
) -> Result<Json<Value>, ApiError> {
    let base_url = body.base_url.trim();
    if !is_http_url(base_url) {
        return Err(ApiError::bad(
            "EMA_MODEL_LIST",
            "base_url must be an http(s) URL",
        ));
    }
    if let Some(reason) = blocked_host(base_url).await {
        return Err(ApiError::bad(
            "EMA_MODEL_LIST",
            format!("base_url points at a blocked address: {reason}"),
        ));
    }
    let current = state.store.resolve_config(None).await?;
    let stored_key = body
        .provider_id
        .as_deref()
        .and_then(|id| current.config.model.providers.get(id))
        .filter(|provider| same_origin(&provider.base_url, base_url))
        .map(|provider| provider.api_key.clone())
        .unwrap_or_default();
    let api_key = body
        .api_key
        .filter(|key| !key.trim().is_empty())
        .unwrap_or(stored_key);
    let proxy_id =
        crate::model::proxy::resolve_proxy(None, None, current.config.net.proxy_id.as_deref());
    let proxy = match proxy_id {
        Some(id) => Some(
            state
                .store
                .get_proxy(&ProxyId::from_db(id))
                .await
                .map_err(ApiError::from)?,
        ),
        None => None,
    };
    let http = crate::net::client_no_redirect(proxy.as_ref()).map_err(|error| {
        ApiError::new("EMA_NET_CONFIG", error.to_string(), StatusCode::BAD_REQUEST)
    })?;
    let url = models_endpoint(base_url);
    let mut request = http
        .get(&url)
        .timeout(LIST_TIMEOUT)
        .header("accept", "application/json");
    if !api_key.trim().is_empty() {
        request = request.bearer_auth(api_key.trim());
    }
    let response = request.send().await.map_err(|error| {
        ApiError::new(
            "EMA_MODEL_LIST",
            format!("could not reach {url}: {error}"),
            StatusCode::BAD_GATEWAY,
        )
    })?;
    let status = response.status();
    if !status.is_success() {
        // Never echo the upstream body: it would turn this endpoint into a
        // readable probe for anything the server can reach.
        return Err(ApiError::new(
            "EMA_MODEL_LIST",
            format!("upstream returned {status}"),
            StatusCode::BAD_GATEWAY,
        ));
    }
    let bytes = read_capped(response, LIST_MAX_BYTES)
        .await
        .map_err(|error| ApiError::new("EMA_MODEL_LIST", error, StatusCode::BAD_GATEWAY))?;
    let text = String::from_utf8_lossy(&bytes);
    let value: Value = serde_json::from_str(&text).map_err(|error| {
        ApiError::new(
            "EMA_MODEL_LIST",
            format!("upstream did not return JSON: {error}"),
            StatusCode::BAD_GATEWAY,
        )
    })?;
    let models = model_ids(&value);
    if models.is_empty() {
        return Err(ApiError::new(
            "EMA_MODEL_LIST",
            "upstream returned no models",
            StatusCode::BAD_GATEWAY,
        ));
    }
    Ok(Json(json!({ "models": models })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_ids_from_common_catalogs() {
        let openai = json!({"object": "list", "data": [{"id": "b"}, {"id": "a"}, {"id": "a"}]});
        assert_eq!(model_ids(&openai), vec!["a", "b"]);
        let array = json!(["z", "y"]);
        assert_eq!(model_ids(&array), vec!["y", "z"]);
        let ollama = json!({"models": [{"name": "llama3"}, {"model": "qwen"}]});
        assert_eq!(model_ids(&ollama), vec!["llama3", "qwen"]);
        assert!(model_ids(&json!({"data": []})).is_empty());
    }

    #[test]
    fn model_endpoint_is_joined_once() {
        assert_eq!(
            models_endpoint("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            models_endpoint("http://localhost:11434/v1/models"),
            "http://localhost:11434/v1/models"
        );
    }

    #[tokio::test]
    async fn metadata_and_link_local_hosts_are_refused() {
        for url in [
            "http://169.254.169.254/latest/meta-data/",
            "http://[::ffff:169.254.169.254]/v1",
            "http://2852039166/v1",
            "http://[fe80::1]/v1",
            "http://[fd00::1]/v1",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://user:pw@169.254.169.254:80/v1",
        ] {
            assert!(blocked_host(url).await.is_some(), "{url} should be refused");
        }
        // Local and LAN inference servers stay usable.
        for url in [
            "http://127.0.0.1:11434/v1",
            "http://localhost:8080/v1",
            "http://192.168.1.16:3002/v1",
            "http://10.0.0.5:8000/v1",
            "https://api.openai.com/v1",
            "https://example.com/v1",
        ] {
            assert!(blocked_host(url).await.is_none(), "{url} should be allowed");
        }
    }
}
