//! Proxy profiles. Passwords are stored but never returned.

use crate::model::ids::ProxyId;
use crate::model::proxy::{PatchProxyInput, Proxy, ProxyInput, ProxyView};
use crate::store::{now_ms, Store, StoreError};

const LIST: &str = "SELECT id, name, url, no_proxy, username, password, created_at FROM proxies \
     ORDER BY name, created_at";
const GET: &str = "SELECT id, name, url, no_proxy, username, password, created_at FROM proxies \
     WHERE id = ?1";

fn row_to_proxy(row: &rusqlite::Row<'_>) -> rusqlite::Result<Proxy> {
    Ok(Proxy {
        id: ProxyId::from_db(row.get(0)?),
        name: row.get(1)?,
        url: row.get(2)?,
        no_proxy: row.get(3)?,
        username: row.get(4)?,
        password: row.get(5)?,
        created_at: row.get(6)?,
    })
}

pub fn validate_url(url: &str) -> Result<(), StoreError> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("socks5://"))
    {
        return Err(StoreError::Invalid(
            "proxy url must start with http://, https:// or socks5://".into(),
        ));
    }
    if trimmed.len() > 2048 {
        return Err(StoreError::Limit("proxy url is too long".into()));
    }
    Ok(())
}

pub fn validate_name(name: &str) -> Result<(), StoreError> {
    let name = name.trim();
    if name.is_empty() || name.len() > 64 {
        return Err(StoreError::Invalid(
            "proxy name must be 1..=64 characters".into(),
        ));
    }
    Ok(())
}

impl Store {
    pub async fn list_proxies(&self) -> Result<Vec<ProxyView>, StoreError> {
        self.call_config(|conn| {
            let mut stmt = conn.prepare(LIST)?;
            let rows = stmt.query_map([], row_to_proxy)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(ProxyView::from(&r?));
            }
            Ok(out)
        })
        .await
    }

    /// Internal accessor that includes the password (for the HTTP client).
    pub async fn get_proxy(&self, id: &ProxyId) -> Result<Proxy, StoreError> {
        let id = id.clone();
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(GET)?;
            let mut rows = stmt.query(rusqlite::params![id.as_str()])?;
            match rows.next()? {
                Some(row) => Ok(row_to_proxy(row)?),
                None => Err(StoreError::NotFound(format!("proxy {id}"))),
            }
        })
        .await
    }

    pub async fn create_proxy(&self, input: ProxyInput) -> Result<ProxyView, StoreError> {
        validate_name(&input.name)?;
        validate_url(&input.url)?;
        let id = ProxyId::new();
        let id2 = id.clone();
        let now = now_ms();
        self.call_config(move |conn| {
            conn.execute(
                "INSERT INTO proxies (id, name, url, no_proxy, username, password, created_at) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                rusqlite::params![
                    id2.as_str(),
                    input.name.trim(),
                    input.url.trim(),
                    input.no_proxy.unwrap_or_default(),
                    input.username.filter(|s| !s.is_empty()),
                    input.password.filter(|s| !s.is_empty()),
                    now
                ],
            )?;
            Ok(())
        })
        .await?;
        Ok(ProxyView::from(&self.get_proxy(&id).await?))
    }

    pub async fn patch_proxy(
        &self,
        id: &ProxyId,
        patch: PatchProxyInput,
    ) -> Result<ProxyView, StoreError> {
        if let Some(name) = &patch.name {
            validate_name(name)?;
        }
        if let Some(url) = &patch.url {
            validate_url(url)?;
        }
        let id2 = id.clone();
        self.call_config(move |conn| {
            if let Some(name) = patch.name {
                conn.execute(
                    "UPDATE proxies SET name = ?2 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), name.trim()],
                )?;
            }
            if let Some(url) = patch.url {
                conn.execute(
                    "UPDATE proxies SET url = ?2 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), url.trim()],
                )?;
            }
            if let Some(np) = patch.no_proxy {
                conn.execute(
                    "UPDATE proxies SET no_proxy = ?2 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), np],
                )?;
            }
            if let Some(user) = patch.username {
                conn.execute(
                    "UPDATE proxies SET username = ?2 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), user.filter(|s| !s.is_empty())],
                )?;
            }
            if let Some(pass) = patch.password {
                conn.execute(
                    "UPDATE proxies SET password = ?2 WHERE id = ?1",
                    rusqlite::params![id2.as_str(), pass.filter(|s| !s.is_empty())],
                )?;
            }
            Ok(())
        })
        .await?;
        Ok(ProxyView::from(&self.get_proxy(id).await?))
    }

    pub async fn delete_proxy(&self, id: &ProxyId) -> Result<(), StoreError> {
        let id_config = id.clone();
        let id = id.clone();
        self.call_config(move |conn| {
            let id = id_config;
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM proxies WHERE id = ?1",
                rusqlite::params![id.as_str()],
            )?;
            // `net.proxy_id` lives in the same config database but has no FK
            // to proxies; clear it when it points at the deleted proxy so the
            // config does not become permanently invalid.
            let encoded = serde_json::to_string(id.as_str()).unwrap_or_default();
            tx.execute(
                "DELETE FROM config WHERE key = 'net.proxy_id' AND value = ?1",
                rusqlite::params![encoded],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await?;
        // The session database has no cross-database FK to proxies.
        let id = id.clone();
        self.call(move |conn| {
            conn.execute(
                "UPDATE sessions SET proxy_id = NULL WHERE proxy_id = ?1",
                rusqlite::params![id.as_str()],
            )?;
            conn.execute(
                "UPDATE role_runs SET proxy_id = NULL WHERE proxy_id = ?1",
                rusqlite::params![id.as_str()],
            )?;
            Ok(())
        })
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn crud_hides_password() {
        let store = Store::open_in_memory().await.unwrap();
        let view = store
            .create_proxy(ProxyInput {
                name: "work".into(),
                url: "http://127.0.0.1:3128".into(),
                no_proxy: Some("localhost".into()),
                username: Some("u".into()),
                password: Some("secret".into()),
            })
            .await
            .unwrap();
        assert!(view.has_password);
        let listed = store.list_proxies().await.unwrap();
        assert_eq!(listed.len(), 1);
        let raw = store.get_proxy(&view.id).await.unwrap();
        assert_eq!(raw.password.as_deref(), Some("secret"));
        assert!(store
            .create_proxy(ProxyInput {
                name: "bad".into(),
                url: "ftp://x".into(),
                no_proxy: None,
                username: None,
                password: None,
            })
            .await
            .is_err());
        store.delete_proxy(&view.id).await.unwrap();
        assert!(store.get_proxy(&view.id).await.is_err());
    }
}
