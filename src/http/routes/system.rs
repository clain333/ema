//! Health, auth, diagnostics and backup.

use crate::http::auth::Auth;
use crate::http::error::ApiError;
use crate::http::AppState;
use crate::model::auth::LoginBlacklistEntry;
use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use crate::http::extract::Json;
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/auth/blacklist",
            get(login_blacklist).delete(clear_blacklist),
        )
        .route("/auth/blacklist/{ip}", delete(unblock))
        .route("/diagnostics", get(diagnostics))
        .route(
            "/auth/password",
            post(set_password).delete(clear_password),
        )
        .route("/db/backup", post(backup))
        .route(
            "/db/backup/{name}",
            get(download_backup).delete(delete_backup),
        )
}

pub async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": crate::VERSION,
    }))
}

pub async fn auth_session(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Json<Value> {
    let cfg = state.cfg.read().await.clone();
    let required = Auth::required(&cfg.web);
    let token = Auth::token_from_headers(&headers);
    let authenticated = match &token {
        Some(t) => state.auth.valid(&cfg.web, t),
        None => !required,
    };
    Json(json!({
        "required": required,
        "authenticated": authenticated,
        "expires_at": token.as_deref().and_then(|t| t.split('.').nth(1)).and_then(|e| e.parse::<u64>().ok()),
    }))
}

#[derive(Deserialize)]
pub struct PasswordBody {
    pub password: String,
}

/// Set or replace the access password. The plaintext arrives over the
/// authenticated API session and is stored only as a salted PBKDF2 hash.
async fn set_password(
    State(state): State<Arc<AppState>>,
    Json(body): Json<PasswordBody>,
) -> Result<Json<Value>, ApiError> {
    if body.password.is_empty() {
        return Err(ApiError::bad(
            "EMA_BAD_PASSWORD",
            "password must not be empty",
        ));
    }
    let hash = Auth::hash_password(&body.password);
    state
        .store
        .set_config_many(
            "global",
            None,
            vec![("web.password_hash".to_string(), json!(hash))],
        )
        .await?;
    let resolved = state.store.resolve_config(None).await?;
    let view = serde_json::to_value(crate::config::view(&resolved))?;
    *state.cfg.write().await = resolved.config;
    Ok(Json(view))
}

/// Remove the access password so the web UI is open again on the LAN.
async fn clear_password(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    state
        .store
        .delete_config_scoped("global", None, "web.password_hash")
        .await?;
    let resolved = state.store.resolve_config(None).await?;
    let view = serde_json::to_value(crate::config::view(&resolved))?;
    *state.cfg.write().await = resolved.config;
    Ok(Json(view))
}

/// Direct peer address, when the server was started with connect info.
/// Client supplied `X-Forwarded-For` is deliberately ignored.
pub struct Peer(pub Option<SocketAddr>);

impl<S: Send + Sync> FromRequestParts<S> for Peer {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Peer(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|c| c.0),
        ))
    }
}

fn ip_in_cidr(ip: IpAddr, entry: &str) -> bool {
    let entry = entry.trim();
    match entry.split_once('/') {
        None => entry
            .parse::<IpAddr>()
            .is_ok_and(|candidate| candidate == ip),
        Some((addr, prefix)) => {
            let (Ok(addr), Ok(prefix)) = (addr.parse::<IpAddr>(), prefix.parse::<u32>()) else {
                return false;
            };
            match (ip, addr) {
                (IpAddr::V4(ip), IpAddr::V4(net)) if prefix <= 32 => {
                    let mask = if prefix == 0 {
                        0
                    } else {
                        u32::MAX << (32 - prefix)
                    };
                    (u32::from(ip) & mask) == (u32::from(net) & mask)
                }
                (IpAddr::V6(ip), IpAddr::V6(net)) if prefix <= 128 => {
                    let mask = if prefix == 0 {
                        0
                    } else {
                        u128::MAX << (128 - prefix)
                    };
                    (u128::from(ip) & mask) == (u128::from(net) & mask)
                }
                _ => false,
            }
        }
    }
}

fn is_trusted_proxy(ip: IpAddr, trusted: &[String]) -> bool {
    trusted.iter().any(|entry| ip_in_cidr(ip, entry))
}

/// Whether the browser-facing request used HTTPS. The server itself speaks
/// plain HTTP, so this only trusts `X-Forwarded-Proto` from a configured
/// trusted reverse proxy; otherwise a client could only weaken its own cookie.
fn request_is_https(peer: Option<IpAddr>, headers: &HeaderMap, trusted: &[String]) -> bool {
    let Some(peer) = peer else {
        return false;
    };
    if trusted.is_empty() || !is_trusted_proxy(peer, trusted) {
        return false;
    }
    headers
        .get_all("x-forwarded-proto")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .find(|value| !value.is_empty())
        .is_some_and(|proto| proto.eq_ignore_ascii_case("https"))
}

/// Resolve the client address for login throttling and blacklisting.
/// `X-Forwarded-For` is only consulted when the direct TCP peer is a configured
/// trusted proxy; the chain is walked right-to-left so a client cannot spoof
/// an arbitrary leftmost address through a trusted proxy.
fn client_ip(peer: Option<IpAddr>, headers: &HeaderMap, trusted: &[String]) -> String {
    let Some(peer) = peer else {
        return "local".into();
    };
    if trusted.is_empty() || !is_trusted_proxy(peer, trusted) {
        return peer.to_string();
    }
    let mut chain: Vec<IpAddr> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|part| part.trim().parse::<IpAddr>().ok())
        .collect();
    chain.push(peer);
    for ip in chain.iter().rev() {
        if !is_trusted_proxy(*ip, trusted) {
            return ip.to_string();
        }
    }
    chain
        .first()
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| peer.to_string())
}

#[derive(Deserialize)]
pub struct LoginBody {
    password: String,
}

pub async fn login(
    State(state): State<Arc<AppState>>,
    Peer(peer): Peer,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Result<Response, ApiError> {
    let cfg = state.cfg.read().await.clone();
    let ip = client_ip(peer.map(|a| a.ip()), &headers, &cfg.web.trusted_proxies);
    if let Some(entry) = state.store.login_blacklist_entry(&ip).await? {
        return Err(ApiError::new(
            "EMA_IP_BLOCKED",
            format!(
                "this IP is blocked after {} failed login attempts",
                entry.failures
            ),
            StatusCode::FORBIDDEN,
        )
        .with_reason("blocked"));
    }
    let wait = state.auth.check_backoff(&ip, &cfg.web);
    if wait > 0 {
        return Err(
            ApiError::new("EMA_AUTH_FAILED", "login failed", StatusCode::UNAUTHORIZED)
                .with_reason("throttled")
                .with_retry(wait),
        );
    }
    if !Auth::verify_password(&cfg.web, &body.password) {
        let wait = state.auth.record_failure(&ip, &cfg.web);
        let blocked = state
            .store
            .record_login_failure(&ip, cfg.web.login_blacklist_threshold)
            .await?;
        if let Some(entry) = blocked {
            return Err(ApiError::new(
                "EMA_IP_BLOCKED",
                format!(
                    "too many failed login attempts; this IP is blocked after {} attempts",
                    entry.failures
                ),
                StatusCode::FORBIDDEN,
            )
            .with_reason("blocked"));
        }
        // A plain wrong password is not throttling: only attach a retry hint
        // when the backoff window actually started, otherwise the UI would
        // claim "too many attempts" on the very first failure.
        let mut error = ApiError::new("EMA_AUTH_FAILED", "login failed", StatusCode::UNAUTHORIZED)
            .with_reason("bad_password");
        if wait > 0 {
            error = error.with_reason("throttled").with_retry(wait);
        }
        return Err(error);
    }
    state.auth.record_success(&ip);
    state.store.clear_login_failures(&ip).await?;
    let issued = state.auth.issue(&cfg.web);
    let secure = request_is_https(peer.map(|a| a.ip()), &headers, &cfg.web.trusted_proxies);
    let cookie = Auth::cookie_value(&cfg.web, &issued.token, secure);
    let mut resp = Json(json!({"ok": true})).into_response();
    if let Ok(v) = header::HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

pub async fn logout(
    State(state): State<Arc<AppState>>,
    Peer(peer): Peer,
    headers: HeaderMap,
) -> Response {
    let cfg = state.cfg.read().await.clone();
    // Cookies are stateless, so a logout only means something if the server
    // forgets the nonce it just handed out.
    if let Some(token) = Auth::token_from_headers(&headers) {
        state.auth.revoke(&token);
    }
    let secure = request_is_https(peer.map(|a| a.ip()), &headers, &cfg.web.trusted_proxies);
    let mut resp = Json(json!({"ok": true})).into_response();
    if let Ok(v) = header::HeaderValue::from_str(&Auth::clear_cookie(secure)) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    resp
}

async fn login_blacklist(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Vec<LoginBlacklistEntry>>, ApiError> {
    Ok(Json(state.store.list_login_blacklist().await?))
}

/// Release one address. Without this the only way out of a mistaken ban is to
/// edit the database by hand, which is a trap for a single-admin tool.
async fn unblock(
    State(state): State<Arc<AppState>>,
    Path(ip): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let removed = state.store.unblock_ip(&ip).await?;
    state.auth.clear_backoff(&ip);
    Ok(Json(json!({"ok": true, "removed": removed})))
}

async fn clear_blacklist(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let removed = state.store.clear_blacklist().await?;
    Ok(Json(json!({"ok": true, "removed": removed})))
}

async fn diagnostics(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let cfg = state.cfg.read().await.clone();
    // Diagnostics expose internal scale/cache data. Require the access
    // password to be configured and the caller to carry a valid session.
    if !Auth::required(&cfg.web) {
        return Err(ApiError::new(
            "EMA_UNAUTHENTICATED",
            "diagnostics requires an access password",
            StatusCode::UNAUTHORIZED,
        ));
    }
    let token = Auth::token_from_headers(&headers);
    if !token
        .as_deref()
        .is_some_and(|token| state.auth.valid(&cfg.web, token))
    {
        return Err(ApiError::Unauthenticated);
    }
    let diag = state.store.diagnostics().await?;
    let schema_version = state.store.user_version().await?;
    let bad_messages = state.store.count_bad_messages().await?;
    let (prompt_tokens, cached_tokens, compact_misses, compact_prompt) =
        state.store.cache_stats().await?;
    Ok(Json(json!({
        "version": crate::VERSION,
        "schema_version": schema_version,
        "bad_messages": bad_messages,
        "sessions": diag.sessions,
        "orphan_roles": diag.orphan_roles,
        "mcp_servers": diag.mcp_servers,
        "keep_llm_raw": cfg.storage.keep_llm_raw,
        "retention_days": cfg.storage.retention_days,
        "non_loopback": cfg.web.host != "127.0.0.1" && cfg.web.host != "::1",
        "prompt_tokens": prompt_tokens,
        "cached_tokens": cached_tokens,
        "cache_hit_ratio": if prompt_tokens > 0 {
            cached_tokens as f64 / prompt_tokens as f64
        } else {
            0.0
        },
        "compact_boundary_misses": compact_misses,
        "compact_boundary_prompt_tokens": compact_prompt,
        "cache_warn_ratio": cfg.context.cache_warn_ratio,
    })))
}

async fn backup(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let dir = std::path::Path::new(&state.db_path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let stamp = crate::store::now_ms();
    let filename = format!("ema-backup-{stamp}.db");
    let config_filename = format!("ema-backup-{stamp}-config.db");
    let path = dir.join(&filename);
    let config_path = dir.join(&config_filename);
    state.store.backup(&path).await?;
    if let Err(e) = state.store.backup_config(&config_path).await {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(e.into());
    }
    Ok(Json(json!({
        "filename": filename,
        "download_url": format!("/api/db/backup/{filename}"),
        "config_filename": config_filename,
        "config_download_url": format!("/api/db/backup/{config_filename}"),
    })))
}

/// Only files generated by `backup` are downloadable: the timestamp suffix
/// keeps the route from becoming an arbitrary file reader on the DB directory.
fn valid_backup_name(name: &str) -> bool {
    name.strip_prefix("ema-backup-")
        .and_then(|rest| rest.strip_suffix(".db"))
        .is_some_and(|rest| {
            let stamp = rest.strip_suffix("-config").unwrap_or(rest);
            !stamp.is_empty() && stamp.bytes().all(|b| b.is_ascii_digit())
        })
}

async fn delete_backup(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !valid_backup_name(&name) {
        return Err(ApiError::bad("EMA_BAD_BACKUP", "invalid backup file name"));
    }
    let dir = std::path::Path::new(&state.db_path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let path = dir.join(&name);
    match tokio::fs::remove_file(&path).await {
        Ok(()) => {
            if name.ends_with(".db") && !name.ends_with("-config.db") {
                let companion = format!("{}-config.db", &name[..name.len() - 3]);
                let _ = tokio::fs::remove_file(dir.join(companion)).await;
            }
            Ok(Json(json!({"ok": true, "filename": name})))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(ApiError::NotFound(format!("backup {name}"))),
        Err(e) => Err(ApiError::new(
            "EMA_IO",
            format!("cannot delete backup: {e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        )),
    }
}

async fn download_backup(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    if !valid_backup_name(&name) {
        return Err(ApiError::bad("EMA_BAD_BACKUP", "invalid backup file name"));
    }
    let dir = std::path::Path::new(&state.db_path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let path = dir.join(&name);
    let meta = tokio::fs::metadata(&path)
        .await
        .map_err(|_| ApiError::NotFound(format!("backup {name}")))?;
    if !meta.is_file() {
        return Err(ApiError::NotFound(format!("backup {name}")));
    }
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| ApiError::NotFound(format!("backup {name}")))?;
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(file));
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (
                header::CONTENT_DISPOSITION,
                crate::http::content_disposition(&name),
            ),
            (header::CONTENT_LENGTH, meta.len().to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::valid_backup_name;

    #[test]
    fn backup_download_accepts_only_generated_names() {
        assert!(valid_backup_name("ema-backup-1700000000000.db"));
        for bad in [
            "ema.db",
            "ema-backup-.db",
            "ema-backup-123.sql",
            "ema-backup-12x.db",
            "../ema-backup-123.db",
            "ema-backup-123.db/../ema.db",
        ] {
            assert!(!valid_backup_name(bad), "unexpectedly accepted {bad}");
        }
    }
}
