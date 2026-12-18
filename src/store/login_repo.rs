//! Persistent failed-login counters and the permanent IP blacklist.

use crate::model::auth::LoginBlacklistEntry;
use crate::store::{now_ms, Store, StoreError};

fn row_to_blacklist(row: &rusqlite::Row<'_>) -> rusqlite::Result<LoginBlacklistEntry> {
    let failures: i64 = row.get(1)?;
    Ok(LoginBlacklistEntry {
        ip: row.get(0)?,
        failures: u32::try_from(failures).unwrap_or(u32::MAX),
        created_at: row.get(2)?,
        last_attempt_at: row.get(3)?,
    })
}

impl Store {
    pub async fn login_blacklist_entry(
        &self,
        ip: &str,
    ) -> Result<Option<LoginBlacklistEntry>, StoreError> {
        let ip = ip.to_string();
        self.call_config(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT ip, failures, created_at, last_attempt_at \
                 FROM login_blacklist WHERE ip = ?1",
            )?;
            let mut rows = stmt.query(rusqlite::params![ip.as_str()])?;
            match rows.next()? {
                Some(row) => Ok(Some(row_to_blacklist(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    /// Increment the persistent failure counter for `ip`. When the counter
    /// reaches `threshold`, the IP is inserted into the blacklist and the new
    /// entry is returned. Existing blacklist entries are never removed here.
    pub async fn record_login_failure(
        &self,
        ip: &str,
        threshold: u32,
    ) -> Result<Option<LoginBlacklistEntry>, StoreError> {
        let ip = ip.to_string();
        let threshold = i64::from(threshold.max(1));
        self.call_config(move |conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let now = now_ms();
            tx.execute(
                "INSERT INTO login_failures (ip, failures, updated_at) VALUES (?1, 1, ?2) \
                 ON CONFLICT(ip) DO UPDATE SET \
                 failures = login_failures.failures + 1, updated_at = excluded.updated_at",
                rusqlite::params![ip.as_str(), now],
            )?;
            let failures: i64 = tx.query_row(
                "SELECT failures FROM login_failures WHERE ip = ?1",
                rusqlite::params![ip.as_str()],
                |row| row.get(0),
            )?;
            let mut blocked = None;
            if failures >= threshold {
                tx.execute(
                    "INSERT INTO login_blacklist \
                     (ip, failures, created_at, last_attempt_at) VALUES (?1, ?2, ?3, ?3) \
                     ON CONFLICT(ip) DO UPDATE SET \
                     failures = excluded.failures, \
                     last_attempt_at = excluded.last_attempt_at",
                    rusqlite::params![ip.as_str(), failures, now],
                )?;
                blocked = Some(tx.query_row(
                    "SELECT ip, failures, created_at, last_attempt_at \
                     FROM login_blacklist WHERE ip = ?1",
                    rusqlite::params![ip.as_str()],
                    row_to_blacklist,
                )?);
            }
            tx.commit()?;
            Ok(blocked)
        })
        .await
    }

    /// Clear only the consecutive-failure counter. A blacklisted IP stays
    /// blacklisted; this is used after a successful login by an IP that has
    /// not yet reached the threshold.
    pub async fn clear_login_failures(&self, ip: &str) -> Result<(), StoreError> {
        let ip = ip.to_string();
        self.call_config(move |conn| {
            conn.execute(
                "DELETE FROM login_failures WHERE ip = ?1",
                rusqlite::params![ip.as_str()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_login_blacklist(&self) -> Result<Vec<LoginBlacklistEntry>, StoreError> {
        self.call_config(|conn| {
            let mut stmt = conn.prepare(
                "SELECT ip, failures, created_at, last_attempt_at \
                 FROM login_blacklist ORDER BY created_at DESC, ip ASC LIMIT 1000",
            )?;
            let rows = stmt.query_map([], row_to_blacklist)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    /// Lift a ban for one address. Returns false when the address was not
    /// blacklisted, so the API can answer truthfully instead of always "ok".
    pub async fn unblock_ip(&self, ip: &str) -> Result<bool, StoreError> {
        let ip = ip.to_string();
        self.call_config(move |conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let removed = tx.execute(
                "DELETE FROM login_blacklist WHERE ip = ?1",
                rusqlite::params![ip.as_str()],
            )?;
            // Drop the counter too, otherwise the next single failure would
            // immediately re-ban the address.
            tx.execute(
                "DELETE FROM login_failures WHERE ip = ?1",
                rusqlite::params![ip.as_str()],
            )?;
            tx.commit()?;
            Ok(removed > 0)
        })
        .await
    }

    pub async fn clear_blacklist(&self) -> Result<usize, StoreError> {
        self.call_config(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let removed = tx.execute("DELETE FROM login_blacklist", [])?;
            tx.execute("DELETE FROM login_failures", [])?;
            tx.commit()?;
            Ok(removed)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn blacklist_triggers_at_threshold_and_never_clears() {
        let store = Store::open_in_memory().await.unwrap();
        let ip = "203.0.113.7";
        assert!(store.login_blacklist_entry(ip).await.unwrap().is_none());
        assert!(store.record_login_failure(ip, 3).await.unwrap().is_none());
        assert!(store.record_login_failure(ip, 3).await.unwrap().is_none());

        let blocked = store.record_login_failure(ip, 3).await.unwrap().unwrap();
        assert_eq!(blocked.ip, ip);
        assert_eq!(blocked.failures, 3);

        store.clear_login_failures(ip).await.unwrap();
        assert!(store.login_blacklist_entry(ip).await.unwrap().is_some());

        let list = store.list_login_blacklist().await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].ip, ip);
    }

    #[tokio::test]
    async fn success_clears_failures_but_keeps_blacklist() {
        let store = Store::open_in_memory().await.unwrap();
        let ip = "198.51.100.9";
        store.record_login_failure(ip, 5).await.unwrap();
        store.record_login_failure(ip, 5).await.unwrap();
        store.clear_login_failures(ip).await.unwrap();
        assert!(store.record_login_failure(ip, 5).await.unwrap().is_none());

        for _ in 0..5 {
            store.record_login_failure(ip, 5).await.unwrap();
        }
        assert!(store.login_blacklist_entry(ip).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn unblock_releases_one_address_and_its_counter() {
        let store = Store::open_in_memory().await.unwrap();
        for ip in ["203.0.113.7", "203.0.113.8"] {
            for _ in 0..3 {
                store.record_login_failure(ip, 3).await.unwrap();
            }
        }
        assert_eq!(store.list_login_blacklist().await.unwrap().len(), 2);

        assert!(store.unblock_ip("203.0.113.7").await.unwrap());
        assert!(!store.unblock_ip("203.0.113.7").await.unwrap());
        let left = store.list_login_blacklist().await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].ip, "203.0.113.8");

        // The released address starts from zero again.
        assert!(store
            .record_login_failure("203.0.113.7", 3)
            .await
            .unwrap()
            .is_none());

        assert_eq!(store.clear_blacklist().await.unwrap(), 1);
        assert!(store.list_login_blacklist().await.unwrap().is_empty());
    }
}
