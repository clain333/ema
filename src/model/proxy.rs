//! Proxies and the pure resolution chain.

use crate::model::ids::ProxyId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proxy {
    pub id: ProxyId,
    pub name: String,
    pub url: String,
    pub no_proxy: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub created_at: i64,
}

/// Wire shape: password is never returned, only `has_password`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxyView {
    pub id: ProxyId,
    pub name: String,
    pub url: String,
    pub no_proxy: String,
    pub username: Option<String>,
    pub has_password: bool,
    pub created_at: i64,
}

impl From<&Proxy> for ProxyView {
    fn from(p: &Proxy) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            url: p.url.clone(),
            no_proxy: p.no_proxy.clone(),
            username: p.username.clone(),
            has_password: p.password.as_deref().is_some_and(|s| !s.is_empty()),
            created_at: p.created_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxyInput {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub no_proxy: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PatchProxyInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub no_proxy: Option<String>,
    #[serde(default, deserialize_with = "crate::model::deserialize_present")]
    pub username: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::model::deserialize_present")]
    pub password: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxyTestResult {
    pub ok: bool,
    pub url: String,
    pub status: Option<u16>,
    pub latency_ms: u64,
    pub message: String,
}

/// `"none"` is an explicit "direct connection" override.
pub const PROXY_NONE: &str = "none";

/// Resolution chain: profile override > session > global.
/// The first set value wins; `"none"` means "go direct" and stops the chain.
pub fn resolve_proxy(
    profile: Option<&str>,
    session: Option<&str>,
    global: Option<&str>,
) -> Option<String> {
    for v in [profile, session, global].into_iter().flatten() {
        let v = v.trim();
        if v.is_empty() {
            continue;
        }
        if v == PROXY_NONE {
            return None;
        }
        return Some(v.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_hit_wins() {
        assert_eq!(
            resolve_proxy(Some("p"), Some("s"), Some("g")),
            Some("p".into())
        );
        assert_eq!(resolve_proxy(None, Some("s"), Some("g")), Some("s".into()));
        assert_eq!(resolve_proxy(None, None, Some("g")), Some("g".into()));
        assert_eq!(resolve_proxy(None, None, None), None);
    }

    #[test]
    fn none_stops_chain() {
        assert_eq!(resolve_proxy(Some("none"), Some("s"), Some("g")), None);
        assert_eq!(resolve_proxy(None, Some("none"), Some("g")), None);
    }
}
