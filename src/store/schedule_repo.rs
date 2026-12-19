//! Scheduled task definitions and run history (stored in `ema.db`).

use crate::model::ids::{ProjectId, ScheduleId, ScheduleRunId, SessionId};
use crate::model::schedule::{Schedule, ScheduleMessage, ScheduleRun, TriggerKind};
use crate::store::{bool_int, int_bool, now_ms, Store, StoreError};

const SCHEDULE_COLS: &str = "id, name, enabled, project_id, cwd, trigger_kind, cron_expr, \
     event_type, webhook_secret, model_provider, model, reasoning_effort, messages, \
     next_run_at, last_run_at, last_status, last_session_id, last_error, created_at, updated_at";

fn row_to_schedule(row: &rusqlite::Row<'_>) -> rusqlite::Result<Schedule> {
    let trigger: String = row.get(5)?;
    let messages: String = row.get(12)?;
    Ok(Schedule {
        id: ScheduleId::from_db(row.get(0)?),
        name: row.get(1)?,
        enabled: int_bool(row.get(2)?),
        project_id: ProjectId::from_db(row.get(3)?),
        cwd: row.get(4)?,
        trigger_kind: TriggerKind::parse(&trigger).unwrap_or(TriggerKind::Cron),
        cron_expr: row.get(6)?,
        event_type: row.get(7)?,
        webhook_secret: row.get(8)?,
        model_provider: row.get(9)?,
        model: row.get(10)?,
        reasoning_effort: row.get(11)?,
        messages: serde_json::from_str::<Vec<ScheduleMessage>>(&messages).unwrap_or_default(),
        next_run_at: row.get(13)?,
        last_run_at: row.get(14)?,
        last_status: row.get(15)?,
        last_session_id: row.get::<_, Option<String>>(16)?.map(SessionId::from_db),
        last_error: row.get(17)?,
        running: false,
        created_at: row.get(18)?,
        updated_at: row.get(19)?,
    })
}

const RUN_COLS: &str =
    "id, schedule_id, trigger, status, session_id, detail, error, started_at, ended_at";

fn row_to_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleRun> {
    Ok(ScheduleRun {
        id: ScheduleRunId::from_db(row.get(0)?),
        schedule_id: ScheduleId::from_db(row.get(1)?),
        trigger: row.get(2)?,
        status: row.get(3)?,
        session_id: row.get::<_, Option<String>>(4)?.map(SessionId::from_db),
        detail: row.get(5)?,
        error: row.get(6)?,
        started_at: row.get(7)?,
        ended_at: row.get(8)?,
    })
}

impl Store {
    pub async fn list_schedules(&self) -> Result<Vec<Schedule>, StoreError> {
        self.call(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {SCHEDULE_COLS} FROM schedules ORDER BY created_at DESC"
            ))?;
            let rows = stmt.query_map([], row_to_schedule)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn get_schedule(&self, id: &ScheduleId) -> Result<Schedule, StoreError> {
        let id = id.clone();
        self.call(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {SCHEDULE_COLS} FROM schedules WHERE id = ?1"
            ))?;
            let mut rows = stmt.query(rusqlite::params![id.as_str()])?;
            match rows.next()? {
                Some(row) => Ok(row_to_schedule(row)?),
                None => Err(StoreError::NotFound(format!("schedule {id}"))),
            }
        })
        .await
    }

    pub async fn insert_schedule(&self, s: Schedule) -> Result<(), StoreError> {
        let messages = serde_json::to_string(&s.messages)?;
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO schedules (id, name, enabled, project_id, cwd, trigger_kind, \
                 cron_expr, event_type, webhook_secret, model_provider, model, \
                 reasoning_effort, messages, next_run_at, last_run_at, last_status, \
                 last_session_id, last_error, created_at, updated_at) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
                rusqlite::params![
                    s.id.as_str(),
                    s.name,
                    bool_int(s.enabled),
                    s.project_id.as_str(),
                    s.cwd,
                    s.trigger_kind.as_str(),
                    s.cron_expr,
                    s.event_type,
                    s.webhook_secret,
                    s.model_provider,
                    s.model,
                    s.reasoning_effort,
                    messages,
                    s.next_run_at,
                    s.last_run_at,
                    s.last_status,
                    s.last_session_id.as_ref().map(|v| v.as_str().to_string()),
                    s.last_error,
                    s.created_at,
                    s.updated_at,
                ],
            )?;
            Ok(())
        })
        .await
    }

    /// Replace the editable fields of a schedule (keeps runtime/last fields).
    pub async fn update_schedule(&self, s: Schedule) -> Result<(), StoreError> {
        let messages = serde_json::to_string(&s.messages)?;
        self.call(move |conn| {
            let changed = conn.execute(
                "UPDATE schedules SET name = ?2, enabled = ?3, project_id = ?4, cwd = ?5, \
                 trigger_kind = ?6, cron_expr = ?7, event_type = ?8, webhook_secret = ?9, \
                 model_provider = ?10, model = ?11, reasoning_effort = ?12, messages = ?13, \
                 next_run_at = ?14, updated_at = ?15 WHERE id = ?1",
                rusqlite::params![
                    s.id.as_str(),
                    s.name,
                    bool_int(s.enabled),
                    s.project_id.as_str(),
                    s.cwd,
                    s.trigger_kind.as_str(),
                    s.cron_expr,
                    s.event_type,
                    s.webhook_secret,
                    s.model_provider,
                    s.model,
                    s.reasoning_effort,
                    messages,
                    s.next_run_at,
                    s.updated_at,
                ],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(format!("schedule {}", s.id)));
            }
            Ok(())
        })
        .await
    }

    pub async fn delete_schedule(&self, id: &ScheduleId) -> Result<(), StoreError> {
        let id = id.clone();
        self.call(move |conn| {
            let changed = conn.execute(
                "DELETE FROM schedules WHERE id = ?1",
                rusqlite::params![id.as_str()],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(format!("schedule {id}")));
            }
            Ok(())
        })
        .await
    }

    pub async fn set_schedule_next_run(
        &self,
        id: &ScheduleId,
        next_run_at: Option<i64>,
    ) -> Result<(), StoreError> {
        let id = id.clone();
        self.call(move |conn| {
            conn.execute(
                "UPDATE schedules SET next_run_at = ?2 WHERE id = ?1",
                rusqlite::params![id.as_str(), next_run_at],
            )?;
            Ok(())
        })
        .await
    }

    /// Find the oldest webhook schedule matching `event_type`.
    pub async fn find_webhook_schedule(
        &self,
        event_type: &str,
    ) -> Result<Option<Schedule>, StoreError> {
        let event_type = event_type.to_string();
        self.call(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {SCHEDULE_COLS} FROM schedules \
                 WHERE trigger_kind = 'webhook' AND event_type = ?1 \
                 ORDER BY created_at ASC LIMIT 1"
            ))?;
            let mut rows = stmt.query(rusqlite::params![event_type.as_str()])?;
            match rows.next()? {
                Some(row) => Ok(Some(row_to_schedule(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    pub async fn insert_schedule_run(&self, run: ScheduleRun) -> Result<(), StoreError> {
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO schedule_runs (id, schedule_id, trigger, status, session_id, \
                 detail, error, started_at, ended_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                rusqlite::params![
                    run.id.as_str(),
                    run.schedule_id.as_str(),
                    run.trigger,
                    run.status,
                    run.session_id.as_ref().map(|v| v.as_str().to_string()),
                    run.detail,
                    run.error,
                    run.started_at,
                    run.ended_at,
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn update_schedule_run(
        &self,
        id: &ScheduleRunId,
        status: &str,
        session_id: Option<&SessionId>,
        detail: Option<&str>,
        error: Option<&str>,
        ended_at: Option<i64>,
    ) -> Result<(), StoreError> {
        let id = id.clone();
        let status = status.to_string();
        let session_id = session_id.map(|s| s.as_str().to_string());
        let detail = detail.map(|s| s.to_string());
        let error = error.map(|s| s.to_string());
        self.call(move |conn| {
            conn.execute(
                "UPDATE schedule_runs SET status = ?2, \
                 session_id = COALESCE(?3, session_id), \
                 detail = COALESCE(?4, detail), error = ?5, ended_at = ?6 WHERE id = ?1",
                rusqlite::params![
                    id.as_str(),
                    status,
                    session_id,
                    detail,
                    error,
                    ended_at
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_schedule_runs(
        &self,
        schedule_id: &ScheduleId,
        limit: u32,
    ) -> Result<Vec<ScheduleRun>, StoreError> {
        let schedule_id = schedule_id.clone();
        self.call(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {RUN_COLS} FROM schedule_runs WHERE schedule_id = ?1 \
                 ORDER BY started_at DESC, id DESC LIMIT ?2"
            ))?;
            let rows = stmt.query_map(
                rusqlite::params![schedule_id.as_str(), limit as i64],
                row_to_run,
            )?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    /// Record a run as started: updates the schedule's last_* summary fields.
    pub async fn mark_schedule_run_started(
        &self,
        schedule_id: &ScheduleId,
        at: i64,
        session_id: Option<&SessionId>,
    ) -> Result<(), StoreError> {
        let schedule_id = schedule_id.clone();
        let session_id = session_id.map(|s| s.as_str().to_string());
        self.call(move |conn| {
            conn.execute(
                "UPDATE schedules SET last_run_at = ?2, last_status = 'running', \
                 last_error = NULL, last_session_id = COALESCE(?3, last_session_id) \
                 WHERE id = ?1",
                rusqlite::params![schedule_id.as_str(), at, session_id],
            )?;
            Ok(())
        })
        .await
    }

    /// Record a run as finished: updates the schedule's last_* summary fields.
    pub async fn mark_schedule_run_finished(
        &self,
        schedule_id: &ScheduleId,
        status: &str,
        session_id: Option<&SessionId>,
        error: Option<&str>,
    ) -> Result<(), StoreError> {
        let schedule_id = schedule_id.clone();
        let status = status.to_string();
        let session_id = session_id.map(|s| s.as_str().to_string());
        let error = error.map(|s| s.to_string());
        self.call(move |conn| {
            conn.execute(
                "UPDATE schedules SET last_status = ?2, last_error = ?3, \
                 last_session_id = COALESCE(?4, last_session_id) WHERE id = ?1",
                rusqlite::params![schedule_id.as_str(), status, error, session_id],
            )?;
            Ok(())
        })
        .await
    }

    /// On process start, mark runs left in `running` state as interrupted and
    /// bring their schedules' summary status in sync.
    pub async fn recover_interrupted_schedule_runs(&self) -> Result<u32, StoreError> {
        let now = now_ms();
        self.call(move |conn| {
            let tx = conn.transaction()?;
            let count = tx.execute(
                "UPDATE schedule_runs SET status = 'error', \
                 error = '服务重启，运行被中断', ended_at = ?1 WHERE status = 'running'",
                rusqlite::params![now],
            )? as u32;
            tx.execute(
                "UPDATE schedules SET last_status = 'error', \
                 last_error = '服务重启，运行被中断' WHERE last_status = 'running'",
                [],
            )?;
            tx.commit()?;
            Ok(count)
        })
        .await
    }
}
