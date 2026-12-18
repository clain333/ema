//! Proxy-aware HTTP clients and proxy environment variables.

use crate::model::proxy::Proxy;
use std::collections::BTreeMap;

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("invalid proxy url: {0}")]
    Proxy(String),
    #[error("failed to build http client: {0}")]
    Client(String),
}

fn proxy_url(p: &Proxy) -> String {
    if p.username.as_deref().unwrap_or("").is_empty() {
        return p.url.clone();
    }
    let user = p.username.clone().unwrap_or_default();
    let pass = p.password.clone().unwrap_or_default();
    let scheme_end = p.url.find("://").map(|i| i + 3).unwrap_or(0);
    format!(
        "{}{}:{}@{}",
        &p.url[..scheme_end],
        percent_encoding::utf8_percent_encode(&user, percent_encoding::NON_ALPHANUMERIC),
        percent_encoding::utf8_percent_encode(&pass, percent_encoding::NON_ALPHANUMERIC),
        &p.url[scheme_end..]
    )
}

/// Build a client. No global timeout: streams may run for minutes.
pub fn client(proxy: Option<&Proxy>) -> Result<reqwest::Client, NetError> {
    build(proxy, true)
}

/// Same client, but a 3xx answer is returned to the caller instead of being
/// followed. Used where the destination host was validated up front and a
/// redirect could smuggle the request somewhere else.
pub fn client_no_redirect(proxy: Option<&Proxy>) -> Result<reqwest::Client, NetError> {
    build(proxy, false)
}

fn build(proxy: Option<&Proxy>, follow_redirects: bool) -> Result<reqwest::Client, NetError> {
    let mut b = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        .user_agent(concat!("ema/", env!("CARGO_PKG_VERSION")));
    if !follow_redirects {
        b = b.redirect(reqwest::redirect::Policy::none());
    }
    if let Some(p) = proxy {
        let url = proxy_url(p);
        let mut rp = reqwest::Proxy::all(&url).map_err(|e| NetError::Proxy(e.to_string()))?;
        if !p.no_proxy.trim().is_empty() {
            rp = rp.no_proxy(reqwest::NoProxy::from_string(&p.no_proxy));
        }
        b = b.proxy(rp);
    }
    b.build().map_err(|e| NetError::Client(e.to_string()))
}

/// Environment variables injected into child processes for a proxy.
pub fn proxy_env(proxy: Option<&Proxy>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(p) = proxy else {
        return out;
    };
    let url = proxy_url(p);
    let all = url.clone();
    for key in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
    ] {
        out.insert(key.to_string(), all.clone());
    }
    if !p.no_proxy.trim().is_empty() {
        out.insert("NO_PROXY".into(), p.no_proxy.clone());
        out.insert("no_proxy".into(), p.no_proxy.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::ProxyId;

    fn proxy() -> Proxy {
        Proxy {
            id: ProxyId::new(),
            name: "p".into(),
            url: "http://127.0.0.1:3128".into(),
            no_proxy: "localhost".into(),
            username: Some("u".into()),
            password: Some("p@ss".into()),
            created_at: 0,
        }
    }

    #[test]
    fn injects_credentials() {
        let env = proxy_env(Some(&proxy()));
        assert_eq!(env["HTTPS_PROXY"], "http://u:p%40ss@127.0.0.1:3128");
        assert_eq!(env["NO_PROXY"], "localhost");
        assert!(client(Some(&proxy())).is_ok());
        assert!(proxy_env(None).is_empty());
    }
}
