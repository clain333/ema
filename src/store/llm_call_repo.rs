//! Full-fidelity log of every model call.

use crate::model::ids::{LlmCallId, SessionId};
use crate::store::{Store, StoreError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmCallKind {
    Chat,
    Compact,
    Review,
}

impl LlmCallKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Compact => "compact",
            Self::Review => "review",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "chat" => Some(Self::Chat),
            "compact" => Some(Self::Compact),
            "review" => Some(Self::Review),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmCallStatus {
    Ok,
    Error,
    Canceled,
}

impl LlmCallStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Canceled => "canceled",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ok" => Some(Self::Ok),
            "error" => Some(Self::Error),
            "canceled" => Some(Self::Canceled),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmCall {
    pub id: LlmCallId,
    pub session_id: SessionId,
    pub run_id: String,
    pub turn: u32,
    pub kind: LlmCallKind,
    pub provider: String,
    pub model: String,
    pub endpoint: String,
    pub request: serde_json::Value,
    pub request_bytes: i64,
    pub response_raw: Option<String>,
    pub response_parsed: Option<serde_json::Value>,
    pub status: LlmCallStatus,
    pub http_status: Option<i64>,
    pub error: Option<String>,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub cached_tokens: Option<i64>,
    pub cache_hit_ratio: Option<f64>,
    pub prompt_cache_key: Option<String>,
    pub compact_boundary: bool,
    pub latency_ms: Option<i64>,
    pub created_at: i64,
}

/// List-view projection of a model call. The full request/response bodies stay
/// out of list responses and are fetched only when a call is opened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmCallSummary {
    pub id: LlmCallId,
    pub run_id: String,
    pub turn: u32,
    pub kind: LlmCallKind,
    pub model: String,
    pub status: LlmCallStatus,
    pub http_status: Option<i64>,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub cached_tokens: Option<i64>,
    pub cache_hit_ratio: Option<f64>,
    pub compact_boundary: bool,
    pub latency_ms: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmCallInput {
    pub session_id: SessionId,
    pub run_id: String,
    pub turn: u32,
    pub kind: LlmCallKind,
    pub provider: String,
    pub model: String,
    pub endpoint: String,
    pub request: serde_json::Value,
    pub request_bytes: i64,
    #[serde(default)]
    pub response_raw: Option<String>,
    #[serde(default)]
    pub response_parsed: Option<serde_json::Value>,
    pub status: LlmCallStatus,
    #[serde(default)]
    pub http_status: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub prompt_tokens: Option<i64>,
    #[serde(default)]
    pub completion_tokens: Option<i64>,
    #[serde(default)]
    pub cached_tokens: Option<i64>,
    #[serde(default)]
    pub cache_hit_ratio: Option<f64>,
    #[serde(default)]
    pub prompt_cache_key: Option<String>,
    #[serde(default)]
    pub compact_boundary: bool,
    #[serde(default)]
    pub latency_ms: Option<i64>,
}

// `llm_calls.turn` is the per-run loop turn (it resets to 1 on every user
// message). The Requests page lists calls across runs, so expose a session-wide
// turn number: one number per `(run_id, turn)` in chronological order. Chat,
// compact and review calls that belong to the same turn share that number.
const LIST: &str = "WITH turn_starts AS ( \
       SELECT session_id, run_id, turn, MIN(created_at) AS turn_at, MIN(rowid) AS turn_row \
       FROM llm_calls WHERE session_id = ?1 GROUP BY session_id, run_id, turn \
     ), ranked AS ( \
       SELECT run_id, turn, ROW_NUMBER() OVER (ORDER BY turn_at, turn_row) AS session_turn \
       FROM turn_starts \
     ) \
     SELECT c.id, c.session_id, c.run_id, r.session_turn, c.kind, c.provider, c.model, \
     c.endpoint, c.request, c.request_bytes, c.response_raw, c.response_parsed, c.status, \
     c.http_status, c.error, c.prompt_tokens, c.completion_tokens, c.cached_tokens, \
     c.cache_hit_ratio, c.prompt_cache_key, c.compact_boundary, c.latency_ms, c.created_at \
     FROM llm_calls c \
     JOIN ranked r ON r.run_id = c.run_id AND r.turn = c.turn \
     WHERE c.session_id = ?1 AND (?2 IS NULL OR c.run_id = ?2) \
     ORDER BY c.created_at DESC, c.rowid DESC LIMIT ?3 OFFSET ?4";
const LIST_SUMMARY: &str = "WITH turn_starts AS ( \
       SELECT session_id, run_id, turn, MIN(created_at) AS turn_at, MIN(rowid) AS turn_row \
       FROM llm_calls WHERE session_id = ?1 GROUP BY session_id, run_id, turn \
     ), ranked AS ( \
       SELECT run_id, turn, ROW_NUMBER() OVER (ORDER BY turn_at, turn_row) AS session_turn \
       FROM turn_starts \
     ) \
     SELECT c.id, c.run_id, r.session_turn, c.kind, c.model, c.status, c.http_status, \
     c.prompt_tokens, c.completion_tokens, c.cached_tokens, c.cache_hit_ratio, \
     c.compact_boundary, c.latency_ms, c.created_at \
     FROM llm_calls c \
     JOIN ranked r ON r.run_id = c.run_id AND r.turn = c.turn \
     WHERE c.session_id = ?1 AND (?2 IS NULL OR c.run_id = ?2) \
     ORDER BY c.created_at DESC, c.rowid DESC LIMIT ?3 OFFSET ?4";

const GET: &str = "WITH turn_starts AS ( \
       SELECT session_id, run_id, turn, MIN(created_at) AS turn_at, MIN(rowid) AS turn_row \
       FROM llm_calls \
       WHERE session_id = (SELECT session_id FROM llm_calls WHERE id = ?1) \
       GROUP BY session_id, run_id, turn \
     ), ranked AS ( \
       SELECT session_id, run_id, turn, ROW_NUMBER() OVER (ORDER BY turn_at, turn_row) AS session_turn \
       FROM turn_starts \
     ) \
     SELECT c.id, c.session_id, c.run_id, r.session_turn, c.kind, c.provider, c.model, \
     c.endpoint, c.request, c.request_bytes, c.response_raw, c.response_parsed, c.status, \
     c.http_status, c.error, c.prompt_tokens, c.completion_tokens, c.cached_tokens, \
     c.cache_hit_ratio, c.prompt_cache_key, c.compact_boundary, c.latency_ms, c.created_at \
     FROM llm_calls c \
     JOIN ranked r ON r.session_id = c.session_id AND r.run_id = c.run_id AND r.turn = c.turn \
     WHERE c.id = ?1";

fn row_to_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<LlmCallSummary> {
    let kind: String = row.get(3)?;
    let status: String = row.get(5)?;
    Ok(LlmCallSummary {
        id: LlmCallId::from_db(row.get(0)?),
        run_id: row.get(1)?,
        turn: row.get::<_, i64>(2)? as u32,
        kind: LlmCallKind::parse(&kind).unwrap_or(LlmCallKind::Chat),
        model: row.get(4)?,
        status: LlmCallStatus::parse(&status).unwrap_or(LlmCallStatus::Error),
        http_status: row.get(6)?,
        prompt_tokens: row.get(7)?,
        completion_tokens: row.get(8)?,
        cached_tokens: row.get(9)?,
        cache_hit_ratio: row.get(10)?,
        compact_boundary: crate::store::int_bool(row.get(11)?),
        latency_ms: row.get(12)?,
        created_at: row.get(13)?,
    })
}

fn row_to_call(row: &rusqlite::Row<'_>) -> rusqlite::Result<LlmCall> {
    let kind: String = row.get(4)?;
    let status: String = row.get(12)?;
    Ok(LlmCall {
        id: LlmCallId::from_db(row.get(0)?),
        session_id: SessionId::from_db(row.get(1)?),
        run_id: row.get(2)?,
        turn: row.get::<_, i64>(3)? as u32,
        kind: LlmCallKind::parse(&kind).unwrap_or(LlmCallKind::Chat),
        provider: row.get(5)?,
        model: row.get(6)?,
        endpoint: row.get(7)?,
        request: serde_json::from_str(&row.get::<_, String>(8)?).unwrap_or(serde_json::Value::Null),
        request_bytes: row.get(9)?,
        response_raw: row.get(10)?,
        response_parsed: row
            .get::<_, Option<String>>(11)?
            .and_then(|s| serde_json::from_str(&s).ok()),
        status: LlmCallStatus::parse(&status).unwrap_or(LlmCallStatus::Error),
        http_status: row.get(13)?,
        error: row.get(14)?,
        prompt_tokens: row.get(15)?,
        completion_tokens: row.get(16)?,
        cached_tokens: row.get(17)?,
        cache_hit_ratio: row.get(18)?,
        prompt_cache_key: row.get(19)?,
        compact_boundary: crate::store::int_bool(row.get(20)?),
        latency_ms: row.get(21)?,
        created_at: row.get(22)?,
    })
}

impl Store {
    pub async fn insert_llm_call(&self, input: LlmCallInput) -> Result<LlmCallId, StoreError> {
        let id = LlmCallId::new();
        let id2 = id.clone();
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO llm_calls (id, session_id, run_id, turn, kind, provider, model, \
                 endpoint, request, request_bytes, response_raw, response_parsed, status, \
                 http_status, error, prompt_tokens, completion_tokens, cached_tokens, \
                 cache_hit_ratio, prompt_cache_key, compact_boundary, latency_ms, created_at) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)",
                rusqlite::params![
                    id2.as_str(),
                    input.session_id.as_str(),
                    input.run_id,
                    input.turn,
                    input.kind.as_str(),
                    input.provider,
                    input.model,
                    input.endpoint,
                    serde_json::to_string(&input.request)?,
                    input.request_bytes,
                    input.response_raw,
                    input.response_parsed.map(|v| v.to_string()),
                    input.status.as_str(),
                    input.http_status,
                    input.error,
                    input.prompt_tokens,
                    input.completion_tokens,
                    input.cached_tokens,
                    input.cache_hit_ratio,
                    input.prompt_cache_key,
                    crate::store::bool_int(input.compact_boundary),
                    input.latency_ms,
                    crate::store::now_ms()
                ],
            )?;
            Ok(())
        })
        .await?;
        Ok(id)
    }

    pub async fn list_llm_calls(
        &self,
        session_id: &SessionId,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<LlmCall>, StoreError> {
        self.list_llm_calls_filtered(session_id, None, limit, offset)
            .await
    }

    /// Paginate after applying the run filter so a busy run does not hide
    /// matching rows behind unrelated calls.
    pub async fn list_llm_calls_filtered(
        &self,
        session_id: &SessionId,
        run_id: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<LlmCall>, StoreError> {
        let session = session_id.clone();
        let run_id = run_id.map(str::to_string);
        let limit = limit.clamp(1, 500);
        self.call(move |conn| {
            let mut stmt = conn.prepare(LIST)?;
            let rows = stmt.query_map(
                rusqlite::params![session.as_str(), run_id, limit, offset],
                row_to_call,
            )?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    /// List projection without request/response bodies. This is what the
    /// Requests page loads; opening one call uses `get_llm_call`.
    pub async fn list_llm_call_summaries_filtered(
        &self,
        session_id: &SessionId,
        run_id: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<LlmCallSummary>, StoreError> {
        let session = session_id.clone();
        let run_id = run_id.map(str::to_string);
        let limit = limit.clamp(1, 500);
        self.call(move |conn| {
            let mut stmt = conn.prepare(LIST_SUMMARY)?;
            let rows = stmt.query_map(
                rusqlite::params![session.as_str(), run_id, limit, offset],
                row_to_summary,
            )?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn get_llm_call(&self, id: &LlmCallId) -> Result<LlmCall, StoreError> {
        let id = id.clone();
        self.call(move |conn| {
            let mut stmt = conn.prepare(GET)?;
            let mut rows = stmt.query(rusqlite::params![id.as_str()])?;
            match rows.next()? {
                Some(row) => Ok(row_to_call(row)?),
                None => Err(StoreError::NotFound(format!("llm call {id}"))),
            }
        })
        .await
    }

    pub async fn delete_llm_call(&self, id: &LlmCallId) -> Result<(), StoreError> {
        let id = id.clone();
        self.call(move |conn| {
            conn.execute(
                "DELETE FROM llm_calls WHERE id = ?1",
                rusqlite::params![id.as_str()],
            )?;
            Ok(())
        })
        .await
    }

    /// Global cache counters for diagnostics.
    pub async fn cache_stats(&self) -> Result<(i64, i64, i64, i64), StoreError> {
        self.call(|conn| {
            let row = conn.query_row(
                "SELECT COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(cached_tokens),0), \
                 COALESCE(SUM(CASE WHEN compact_boundary = 1 THEN 1 ELSE 0 END),0), \
                 COALESCE(SUM(CASE WHEN compact_boundary = 1 THEN prompt_tokens ELSE 0 END),0) \
                 FROM llm_calls",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            Ok(row)
        })
        .await
    }

    /// Prompt size of the most recent successful call, i.e. the closest
    /// approximation of the live context size.
    pub async fn latest_prompt_tokens(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<i64>, StoreError> {
        let session = session_id.clone();
        self.call(move |conn| {
            let value = conn
                .query_row(
                    "SELECT prompt_tokens FROM llm_calls WHERE session_id = ?1 \
                     AND kind = 'chat' AND status = 'ok' AND prompt_tokens IS NOT NULL \
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    rusqlite::params![session.as_str()],
                    |row| row.get::<_, i64>(0),
                )
                .ok();
            Ok(value)
        })
        .await
    }

    /// Token totals for a session, used by the UI header.
    pub async fn session_token_totals(
        &self,
        session_id: &SessionId,
    ) -> Result<(i64, i64, i64), StoreError> {
        let session = session_id.clone();
        self.call(move |conn| {
            let row = conn.query_row(
                "SELECT COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(completion_tokens),0), \
                 COALESCE(SUM(cached_tokens),0) FROM llm_calls WHERE session_id = ?1",
                rusqlite::params![session.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            Ok(row)
        })
        .await
    }
}

impl Store {
    /// Clear every recorded request for one session (explicit user action).
    pub async fn clear_llm_calls(&self, session_id: &SessionId) -> Result<(), StoreError> {
        let session = session_id.clone();
        self.call(move |conn| {
            conn.execute(
                "DELETE FROM llm_calls WHERE session_id = ?1",
                rusqlite::params![session.as_str()],
            )?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn insert_and_list() {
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
        let id = store
            .insert_llm_call(LlmCallInput {
                session_id: s.id.clone(),
                run_id: "r1".into(),
                turn: 1,
                kind: LlmCallKind::Chat,
                provider: "openai".into(),
                model: "m".into(),
                endpoint: "http://x".into(),
                request: serde_json::json!({"messages":[]}),
                request_bytes: 12,
                response_raw: Some("{}".into()),
                response_parsed: Some(serde_json::json!({})),
                status: LlmCallStatus::Ok,
                http_status: Some(200),
                error: None,
                prompt_tokens: Some(10),
                completion_tokens: Some(5),
                cached_tokens: Some(2),
                cache_hit_ratio: Some(0.2),
                prompt_cache_key: Some("k".into()),
                compact_boundary: false,
                latency_ms: Some(42),
            })
            .await
            .unwrap();
        let call = store.get_llm_call(&id).await.unwrap();
        assert_eq!(call.prompt_tokens, Some(10));
        assert_eq!(store.list_llm_calls(&s.id, 10, 0).await.unwrap().len(), 1);
        let summaries = store
            .list_llm_call_summaries_filtered(&s.id, None, 10, 0)
            .await
            .unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].prompt_tokens, Some(10));
        assert_eq!(summaries[0].kind, LlmCallKind::Chat);
        assert_eq!(store.session_token_totals(&s.id).await.unwrap(), (10, 5, 2));
        store.delete_llm_call(&id).await.unwrap();
        assert!(store.get_llm_call(&id).await.is_err());
    }

    #[tokio::test]
    async fn review_calls_do_not_change_context_size() {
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
        let mut input = LlmCallInput {
            session_id: s.id.clone(),
            run_id: "r1".into(),
            turn: 1,
            kind: LlmCallKind::Chat,
            provider: "openai".into(),
            model: "m".into(),
            endpoint: "http://x".into(),
            request: serde_json::json!({"messages":[]}),
            request_bytes: 12,
            response_raw: Some("{}".into()),
            response_parsed: Some(serde_json::json!({})),
            status: LlmCallStatus::Ok,
            http_status: Some(200),
            error: None,
            prompt_tokens: Some(1000),
            completion_tokens: Some(10),
            cached_tokens: Some(0),
            cache_hit_ratio: Some(0.0),
            prompt_cache_key: None,
            compact_boundary: false,
            latency_ms: Some(10),
        };
        store.insert_llm_call(input.clone()).await.unwrap();
        input.kind = LlmCallKind::Review;
        input.prompt_tokens = Some(80);
        store.insert_llm_call(input).await.unwrap();
        assert_eq!(store.latest_prompt_tokens(&s.id).await.unwrap(), Some(1000));
    }

    #[tokio::test]
    async fn turns_continue_across_runs_and_share_within_a_turn() {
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
        let mut input = LlmCallInput {
            session_id: s.id.clone(),
            run_id: "r1".into(),
            turn: 1,
            kind: LlmCallKind::Chat,
            provider: "openai".into(),
            model: "m".into(),
            endpoint: "http://x".into(),
            request: serde_json::json!({"messages":[]}),
            request_bytes: 12,
            response_raw: Some("{}".into()),
            response_parsed: Some(serde_json::json!({})),
            status: LlmCallStatus::Ok,
            http_status: Some(200),
            error: None,
            prompt_tokens: Some(10),
            completion_tokens: Some(5),
            cached_tokens: None,
            cache_hit_ratio: None,
            prompt_cache_key: None,
            compact_boundary: false,
            latency_ms: Some(1),
        };
        store.insert_llm_call(input.clone()).await.unwrap();
        input.kind = LlmCallKind::Review;
        store.insert_llm_call(input.clone()).await.unwrap();
        input.kind = LlmCallKind::Chat;
        input.turn = 2;
        store.insert_llm_call(input.clone()).await.unwrap();
        input.run_id = "r2".into();
        input.turn = 1;
        store.insert_llm_call(input.clone()).await.unwrap();

        let rows = store.list_llm_calls(&s.id, 10, 0).await.unwrap();
        assert_eq!(
            rows.iter().map(|c| c.turn).collect::<Vec<_>>(),
            vec![3, 2, 1, 1]
        );
        let detail = store.get_llm_call(&rows[0].id).await.unwrap();
        assert_eq!(detail.turn, 3);
        let same_turn = store.get_llm_call(&rows[3].id).await.unwrap();
        assert_eq!(same_turn.turn, 1);
    }
}
