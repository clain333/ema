//! Cookie auth: v1.<exp>.<pwd_ver>.<nonce>.<hmac>, HMAC key per boot.

use crate::model::config::WebConfig;
use axum::http::HeaderMap;
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;

type HmacSha256 = Hmac<Sha256>;

pub const COOKIE: &str = "ema_session";

pub struct Auth {
    key: Vec<u8>,
    failures: Mutex<HashMap<String, (u32, i64)>>,
    /// Nonces of tokens that were explicitly logged out, mapped to their
    /// expiry so the set can be pruned without growing forever.
    revoked: Mutex<HashMap<String, u64>>,
}

#[derive(Debug, Clone)]
pub struct LoginResult {
    pub token: String,
    pub max_age: u64,
}

impl Auth {
    pub fn new() -> Self {
        let mut key = vec![0u8; 32];
        rand::rng().fill_bytes(&mut key);
        Self {
            key,
            failures: Mutex::new(HashMap::new()),
            revoked: Mutex::new(HashMap::new()),
        }
    }

    pub fn pwd_ver(cfg: &WebConfig) -> String {
        let hash = cfg.password_hash.clone().unwrap_or_default();
        hex16(&Sha256::digest(hash.as_bytes()))[..8].to_string()
    }

    pub fn required(cfg: &WebConfig) -> bool {
        cfg.password_hash
            .as_deref()
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    }

    /// Hash a plaintext password for storage in `web.password_hash`.
    /// Format: `pbkdf2-sha256$<iterations>$<salt hex>$<hash hex>`.
    pub fn hash_password(password: &str) -> String {
        let mut salt = [0u8; 16];
        rand::rng().fill_bytes(&mut salt);
        let iterations = PBKDF2_ITERATIONS;
        let hash = pbkdf2_sha256(password.as_bytes(), &salt, iterations);
        format!(
            "pbkdf2-sha256${}${}${}",
            iterations,
            hex16(&salt),
            hex16(&hash)
        )
    }

    pub fn verify_password(cfg: &WebConfig, password: &str) -> bool {
        let Some(hash) = cfg.password_hash.as_deref().filter(|h| !h.is_empty()) else {
            return false;
        };
        use subtle::ConstantTimeEq;
        if hash.starts_with("pbkdf2-sha256$") {
            if let Some((iterations, salt, expected)) = parse_pbkdf2(hash) {
                // Accept both a raw password (new clients) and the legacy
                // SHA-256 hex digest form that older frontends sent.
                let raw = pbkdf2_sha256(password.as_bytes(), &salt, iterations);
                if bool::from(raw.as_slice().ct_eq(expected.as_slice())) {
                    return true;
                }
                let digest = hex16(&Sha256::digest(password.as_bytes()));
                let wrapped = pbkdf2_sha256(digest.as_bytes(), &salt, iterations);
                return bool::from(wrapped.as_slice().ct_eq(expected.as_slice()));
            }
            return false;
        }
        // Legacy rows store the unsalted SHA-256 hex digest directly. They keep
        // working until the password is changed through the API.
        let digest = hex16(&Sha256::digest(password.as_bytes()));
        digest.as_bytes().ct_eq(hash.as_bytes()).into()
    }

    pub fn issue(&self, cfg: &WebConfig) -> LoginResult {
        let days = cfg.session_days.max(1) as u64;
        let exp = now_secs() + days * 86_400;
        let ver = Self::pwd_ver(cfg);
        let mut nonce = [0u8; 8];
        rand::rng().fill_bytes(&mut nonce);
        let nonce = hex16(&nonce);
        let sig = self.sign(&format!("v1.{exp}.{ver}.{nonce}"));
        LoginResult {
            token: format!("v1.{exp}.{ver}.{nonce}.{sig}"),
            max_age: days * 86_400,
        }
    }

    fn sign(&self, body: &str) -> String {
        match HmacSha256::new_from_slice(&self.key) {
            Ok(mut mac) => {
                mac.update(body.as_bytes());
                hex16(&mac.finalize().into_bytes())
            }
            Err(_) => String::new(),
        }
    }

    pub fn valid(&self, cfg: &WebConfig, token: &str) -> bool {
        if !Self::required(cfg) {
            return true;
        }
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 5 || parts[0] != "v1" {
            return false;
        }
        let Ok(exp) = parts[1].parse::<u64>() else {
            return false;
        };
        if exp < now_secs() || parts[2] != Self::pwd_ver(cfg) {
            return false;
        }
        let body = format!("v1.{}.{}.{}", parts[1], parts[2], parts[3]);
        let expected = self.sign(&body);
        use subtle::ConstantTimeEq;
        if !bool::from(expected.as_bytes().ct_eq(parts[4].as_bytes())) {
            return false;
        }
        !self
            .revoked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(parts[3])
    }

    /// Forget a token so a copied cookie stops working after logout. The
    /// revocation list is in memory: a restart invalidates every token anyway,
    /// because the signing key is regenerated.
    pub fn revoke(&self, token: &str) {
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 5 || parts[0] != "v1" {
            return;
        }
        let Ok(exp) = parts[1].parse::<u64>() else {
            return;
        };
        let now = now_secs();
        let mut guard = self.revoked.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, until| *until > now);
        guard.insert(parts[3].to_string(), exp.max(now + 1));
    }

    pub fn token_from_headers(headers: &HeaderMap) -> Option<String> {
        let raw = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
        for part in raw.split(';') {
            let part = part.trim();
            if let Some(v) = part.strip_prefix(&format!("{COOKIE}=")) {
                return Some(v.to_string());
            }
        }
        None
    }

    /// Build the session cookie. `secure` is enabled when the request arrived
    /// over HTTPS (directly or via a configured trusted reverse proxy), so
    /// plain-HTTP local/LAN usage keeps working while HTTPS deployments get
    /// the `Secure` attribute.
    pub fn cookie_value(cfg: &WebConfig, token: &str, secure: bool) -> String {
        let max_age = cfg.session_days.max(1) as u64 * 86_400;
        let secure = if secure { "; Secure" } else { "" };
        format!(
            "{COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age}{secure}"
        )
    }

    pub fn clear_cookie(secure: bool) -> String {
        let secure = if secure { "; Secure" } else { "" };
        format!("{COOKIE}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{secure}")
    }

    /// Returns the remaining backoff in ms, or 0 when the source may try again.
    pub fn check_backoff(&self, ip: &str, cfg: &WebConfig) -> u64 {
        let guard = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        let Some((count, until)) = guard.get(ip) else {
            return 0;
        };
        if *count < cfg.login_max_attempts.max(1) {
            return 0;
        }
        let now = crate::store::now_ms();
        if *until > now {
            return (*until - now) as u64;
        }
        0
    }

    pub fn record_failure(&self, ip: &str, cfg: &WebConfig) -> u64 {
        let mut guard = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(ip.to_string()).or_insert((0, 0));
        entry.0 += 1;
        if entry.0 >= cfg.login_max_attempts.max(1) {
            let over = entry.0 - cfg.login_max_attempts.max(1);
            let base = cfg.login_backoff_ms.max(100);
            let ms = base.saturating_mul(1u64 << over.min(6)).min(60_000);
            entry.1 = crate::store::now_ms() + ms as i64;
            ms
        } else {
            0
        }
    }

    /// Forget the in-memory backoff for an address. Called when an admin lifts a
    /// ban, otherwise the "unblocked" source keeps getting `throttled` until the
    /// window expires.
    pub fn clear_backoff(&self, ip: &str) {
        self.failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(ip);
    }

    pub fn record_success(&self, ip: &str) {
        self.failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(ip);
    }
}

impl Default for Auth {
    fn default() -> Self {
        Self::new()
    }
}

const PBKDF2_ITERATIONS: u32 = 60_000;
const PBKDF2_MAX_ITERATIONS: u32 = 1_000_000;

fn parse_pbkdf2(hash: &str) -> Option<(u32, Vec<u8>, Vec<u8>)> {
    let mut parts = hash.split('$');
    if parts.next()? != "pbkdf2-sha256" {
        return None;
    }
    let iterations: u32 = parts.next()?.parse().ok()?;
    if iterations == 0 || iterations > PBKDF2_MAX_ITERATIONS {
        return None;
    }
    let salt = from_hex(parts.next()?)?;
    let digest = from_hex(parts.next()?)?;
    if parts.next().is_some() || salt.is_empty() || digest.len() != 32 {
        return None;
    }
    Some((iterations, salt, digest))
}

fn from_hex(value: &str) -> Option<Vec<u8>> {
    if value.len() % 2 != 0 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)? as u8;
        let lo = (pair[1] as char).to_digit(16)? as u8;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

/// Single-block PBKDF2-HMAC-SHA256 (32-byte output).
fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut out = [0u8; 32];
    let Ok(mut mac) = HmacSha256::new_from_slice(password) else {
        return out;
    };
    mac.update(salt);
    mac.update(&1u32.to_be_bytes());
    let mut u: [u8; 32] = mac.finalize().into_bytes().into();
    out = u;
    for _ in 1..iterations {
        let Ok(mut mac) = HmacSha256::new_from_slice(password) else {
            return out;
        };
        mac.update(&u);
        u = mac.finalize().into_bytes().into();
        for (slot, byte) in out.iter_mut().zip(u.iter()) {
            *slot ^= *byte;
        }
    }
    out
}

fn now_secs() -> u64 {
    (crate::store::now_ms() / 1000).max(0) as u64
}

pub fn hex16(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> WebConfig {
        WebConfig {
            password_hash: Some(hex16(&Sha256::digest(b"secret"))),
            ..WebConfig::default()
        }
    }

    #[test]
    fn roundtrip_and_tamper() {
        let auth = Auth::new();
        let c = cfg();
        assert!(Auth::verify_password(&c, "secret"));
        assert!(!Auth::verify_password(&c, "other"));
        let t = auth.issue(&c);
        assert!(auth.valid(&c, &t.token));
        assert!(!auth.valid(&c, &format!("{}x", t.token)));
        let mut changed = c.clone();
        changed.password_hash = Some(hex16(&Sha256::digest(b"next")));
        assert!(!auth.valid(&changed, &t.token));
    }

    #[test]
    fn logout_revokes_the_token() {
        let auth = Auth::new();
        let c = cfg();
        let t = auth.issue(&c);
        assert!(auth.valid(&c, &t.token));
        auth.revoke(&t.token);
        assert!(!auth.valid(&c, &t.token));
        // A different token is untouched.
        let other = auth.issue(&c);
        assert!(auth.valid(&c, &other.token));
        // Garbage never panics.
        auth.revoke("nope");
        auth.revoke("");
    }

    #[test]
    fn cookie_secure_attribute_is_opt_in() {
        let c = cfg();
        let plain = Auth::cookie_value(&c, "token", false);
        assert!(plain.contains("HttpOnly"));
        assert!(plain.contains("SameSite=Lax"));
        assert!(!plain.contains("Secure"));
        let secure = Auth::cookie_value(&c, "token", true);
        assert!(secure.ends_with("; Secure"));
        assert!(!Auth::clear_cookie(false).contains("Secure"));
        assert!(Auth::clear_cookie(true).ends_with("; Secure"));
    }

    #[test]
    fn backoff_grows() {
        let auth = Auth::new();
        let c = WebConfig {
            login_max_attempts: 2,
            login_backoff_ms: 100,
            ..WebConfig::default()
        };
        assert_eq!(auth.record_failure("1.2.3.4", &c), 0);
        assert!(auth.record_failure("1.2.3.4", &c) > 0);
        assert!(auth.check_backoff("1.2.3.4", &c) > 0);
        auth.record_success("1.2.3.4");
        assert_eq!(auth.check_backoff("1.2.3.4", &c), 0);
    }
}
