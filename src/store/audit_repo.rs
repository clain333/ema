//! Provenance records for policy decisions.

use crate::model::audit::{ProvenanceEntry, SessionAuditView};
use crate::model::ids::{CallId, MessageId, RunId, SessionId};
use crate::model::message::Decision;
use crate::store::{now_ms, Store, StoreError};

const LIST_PROVENANCE: &str = "SELECT id, session_id, message_id, run_id, call_id, tool, \
     decision, rule, detail, created_at FROM provenance \
     WHERE session_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2";

fn row_to_provenance(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProvenanceEntry> {
    let decision: String = row.get(6)?;
    Ok(ProvenanceEntry {
        id: row.get(0)?,
        session_id: SessionId::from_db(row.get(1)?),
        message_id: row.get::<_, Option<String>>(2)?.map(MessageId::from_db),
        run_id: RunId::from_db(row.get(3)?),
        call_id: row.get::<_, Option<String>>(4)?.map(CallId::from_db),
        tool: row.get(5)?,
        decision: Decision::parse(&decision).unwrap_or(Decision::Deny),
        rule: row.get(7)?,
        detail: row.get(8)?,
        created_at: row.get(9)?,
    })
}

#[allow(clippy::too_many_arguments)]
impl Store {
    /// Provenance for one run: every allow/ask/deny plus manual overrides.
    pub async fn add_provenance(
        &self,
        session_id: &SessionId,
        run_id: &RunId,
        message_id: Option<&MessageId>,
        call_id: Option<&CallId>,
        tool: Option<&str>,
        decision: Decision,
        rule: &str,
        detail: Option<&str>,
    ) -> Result<ProvenanceEntry, StoreError> {
        let session = session_id.clone();
        let run = run_id.clone();
        let message = message_id.cloned();
        let call = call_id.cloned();
        let tool = tool.map(|s| s.to_string());
        let rule = rule.to_string();
        let detail = detail.map(|s| s.to_string());
        let rowid = self
            .call(move |conn| {
                conn.execute(
                "INSERT INTO provenance (session_id, message_id, run_id, call_id, tool, decision, \
                 rule, detail, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                rusqlite::params![
                    session.as_str(),
                    message.as_ref().map(|m| m.as_str()),
                    run.as_str(),
                    call.as_ref().map(|c| c.as_str()),
                    tool,
                    decision.as_str(),
                    rule,
                    detail,
                    now_ms()
                ],
            )?;
                Ok(conn.last_insert_rowid())
            })
            .await?;
        self.get_provenance_by_rowid(rowid).await
    }

    async fn get_provenance_by_rowid(&self, id: i64) -> Result<ProvenanceEntry, StoreError> {
        self.call(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, message_id, run_id, call_id, tool, decision, rule, \
                 detail, created_at FROM provenance WHERE id = ?1",
            )?;
            let mut rows = stmt.query(rusqlite::params![id])?;
            match rows.next()? {
                Some(row) => Ok(row_to_provenance(row)?),
                None => Err(StoreError::NotFound(format!("provenance {id}"))),
            }
        })
        .await
    }

    pub async fn list_provenance(
        &self,
        session_id: &SessionId,
        limit: u32,
    ) -> Result<Vec<ProvenanceEntry>, StoreError> {
        let session = session_id.clone();
        let limit = limit.clamp(1, 2000);
        self.call(move |conn| {
            let mut stmt = conn.prepare(LIST_PROVENANCE)?;
            let rows = stmt.query_map(
                rusqlite::params![session.as_str(), limit],
                row_to_provenance,
            )?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn session_audit_view(
        &self,
        session_id: &SessionId,
        limit: u32,
    ) -> Result<SessionAuditView, StoreError> {
        let provenance = self.list_provenance(session_id, limit).await?;
        Ok(SessionAuditView { provenance })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn provenance_roundtrip() {
        let store = Store::open_in_memory().await.unwrap();
        let s = store
            .create_session(
                crate::model::session::SessionKind::Root,
                None,
                None,
                "/tmp",
                None,
            )
            .await
            .unwrap();
        let run = RunId::new();
        let p = store
            .add_provenance(
                &s.id,
                &run,
                None,
                None,
                Some("write_file"),
                Decision::Allow,
                "policy.auto",
                None,
            )
            .await
            .unwrap();
        assert_eq!(p.decision, Decision::Allow);
        assert_eq!(store.list_provenance(&s.id, 10).await.unwrap().len(), 1);
    }
}
