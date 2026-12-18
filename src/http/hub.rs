//! Per-session event fanout: a 2000-entry ring plus bounded subscribers.

use crate::model::event::EmaEvent;
use crate::model::ids::SessionId;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};

pub const RING: usize = 2000;
pub const CHANNEL: usize = 256;

#[derive(Debug)]
pub enum WsOut {
    Json(Value),
    Close(u16, &'static str),
}

#[derive(Default, Clone)]
pub struct SessionStatus {
    pub running: bool,
    pub run_id: Option<String>,
    pub run_start_seq: Option<u64>,
    pub turn: u32,
    pub max_turns: u32,
}

struct SessionState {
    seq: u64,
    ring: VecDeque<(u64, Value)>,
    subs: Vec<mpsc::Sender<WsOut>>,
    status: SessionStatus,
}

pub struct Hub {
    inner: Mutex<HashMap<String, SessionState>>,
    tx: mpsc::UnboundedSender<(SessionId, EmaEvent)>,
    global_subs: Mutex<Vec<mpsc::Sender<WsOut>>>,
}

impl Hub {
    /// Start the single ordered publisher task. Every event goes through one
    /// queue so subscribers never observe tool_end before tool_start.
    pub fn new() -> Arc<Self> {
        let (tx, mut rx) = mpsc::unbounded_channel::<(SessionId, EmaEvent)>();
        let hub = Arc::new(Self {
            inner: Mutex::new(HashMap::new()),
            tx,
            global_subs: Mutex::new(Vec::new()),
        });
        let weak = Arc::downgrade(&hub);
        tokio::spawn(async move {
            while let Some((session, event)) = rx.recv().await {
                let Some(hub) = weak.upgrade() else { break };
                hub.publish_inner(&session, event).await;
            }
        });
        hub
    }

    /// Enqueue an event without waiting; order is preserved by the queue.
    pub fn publish(&self, session: &SessionId, event: EmaEvent) {
        let _ = self.tx.send((session.clone(), event));
    }

    async fn publish_inner(&self, session: &SessionId, event: EmaEvent) {
        let key = session.as_str().to_string();
        let mut guard = self.inner.lock().await;
        let was_running = guard.get(&key).map(|s| s.status.running).unwrap_or(false);
        let st = guard.entry(key.clone()).or_insert_with(|| SessionState {
            seq: 0,
            ring: VecDeque::new(),
            subs: Vec::new(),
            status: SessionStatus {
                max_turns: 0,
                ..Default::default()
            },
        });
        st.seq += 1;
        let seq = st.seq;
        match &event {
            EmaEvent::RunStart { run_id, .. } => {
                st.status.running = true;
                st.status.run_id = Some(run_id.as_str().to_string());
                st.status.run_start_seq = Some(seq);
                st.status.turn = 0;
            }
            EmaEvent::TurnStart { turn, .. } => {
                st.status.turn = *turn;
            }
            EmaEvent::RunEnd { .. } => {
                st.status.running = false;
                st.status.run_start_seq = None;
            }
            _ => {}
        }
        let now_running = st.status.running;
        let status_changed = was_running != now_running;
        let payload = match serde_json::to_value(&event) {
            Ok(v) => v,
            Err(_) => return,
        };
        let frame = serde_json::json!({
            "type": "event",
            "session_id": key,
            "seq": seq,
            "event": payload,
        });
        if st.ring.len() >= RING {
            st.ring.pop_front();
        }
        st.ring.push_back((seq, frame.clone()));
        let is_delta = matches!(
            event,
            EmaEvent::TextDelta { .. }
                | EmaEvent::ThinkingDelta { .. }
                | EmaEvent::ToolUpdate { .. }
        );
        let mut drop_sub = None;
        for (i, tx) in st.subs.iter().enumerate() {
            match tx.try_send(WsOut::Json(frame.clone())) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) if is_delta => {}
                Err(mpsc::error::TrySendError::Full(_)) => {
                    let _ = tx.try_send(WsOut::Json(serde_json::json!({
                        "type": "resync",
                        "session_id": key,
                        "reason": "lagged",
                    })));
                }
                Err(mpsc::error::TrySendError::Closed(_)) => drop_sub = Some(i),
            }
        }
        if let Some(i) = drop_sub {
            st.subs.swap_remove(i);
        }
        drop(guard);
        if status_changed {
            self.broadcast_global(serde_json::json!({
                "type": "session_status",
                "session_id": session.as_str(),
                "running": now_running,
            }))
            .await;
        }
    }

    pub async fn subscribe(
        &self,
        session: &SessionId,
        after_seq: u64,
    ) -> (u64, Vec<Value>, mpsc::Receiver<WsOut>) {
        let (tx, rx) = mpsc::channel(CHANNEL);
        let mut guard = self.inner.lock().await;
        let st = guard
            .entry(session.as_str().to_string())
            .or_insert_with(|| SessionState {
                seq: 0,
                ring: VecDeque::new(),
                subs: Vec::new(),
                status: SessionStatus {
                    max_turns: 0,
                    ..Default::default()
                },
            });
        let last_seq = st.seq;
        let mut backlog = st
            .ring
            .iter()
            .filter(|(s, _)| *s > after_seq)
            .map(|(_, f)| f.clone())
            .collect::<Vec<_>>();
        // If the ring no longer reaches back to `after_seq`, the client has
        // to start from the snapshot instead of a partial replay.
        if let Some((first, _)) = st.ring.front() {
            if after_seq > 0 && *first > after_seq + 1 {
                backlog.clear();
            }
        }
        st.subs.push(tx);
        (last_seq, backlog, rx)
    }

    /// Push a one-off frame (e.g. a synced composer draft) to every current
    /// subscriber without adding it to the replay ring.
    pub async fn broadcast(&self, session: &SessionId, frame: Value) {
        let key = session.as_str().to_string();
        let mut guard = self.inner.lock().await;
        let Some(st) = guard.get_mut(&key) else {
            return;
        };
        let mut drop_sub = None;
        for (i, tx) in st.subs.iter().enumerate() {
            match tx.try_send(WsOut::Json(frame.clone())) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {}
                Err(mpsc::error::TrySendError::Closed(_)) => drop_sub = Some(i),
            }
        }
        if let Some(i) = drop_sub {
            st.subs.swap_remove(i);
        }
    }

    /// Register a connection for frames that are not tied to a session (for
    /// example `session_statuses`). The receiver is closed when the socket ends.
    pub async fn subscribe_global(&self) -> mpsc::Receiver<WsOut> {
        let (tx, rx) = mpsc::channel(CHANNEL);
        self.global_subs.lock().await.push(tx);
        rx
    }

    /// Broadcast one frame to every connected client. Slow or dead clients are
    /// skipped/dropped; status updates are cheap and idempotent, so dropping one
    /// just means the next refresh catches up.
    pub async fn broadcast_global(&self, frame: Value) {
        let mut subs = self.global_subs.lock().await;
        let mut closed = Vec::new();
        for (i, tx) in subs.iter().enumerate() {
            match tx.try_send(WsOut::Json(frame.clone())) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {}
                Err(mpsc::error::TrySendError::Closed(_)) => closed.push(i),
            }
        }
        for i in closed.into_iter().rev() {
            subs.swap_remove(i);
        }
    }

    pub async fn status(&self, session: &SessionId) -> SessionStatus {
        let guard = self.inner.lock().await;
        guard
            .get(session.as_str())
            .map(|s| s.status.clone())
            .unwrap_or_default()
    }

    /// IDs of sessions whose run is currently active. Used to prime a newly
    /// connected client so background runs show up before any event arrives.
    pub async fn running_sessions(&self) -> Vec<String> {
        let guard = self.inner.lock().await;
        let mut ids: Vec<String> = guard
            .iter()
            .filter(|(_, state)| state.status.running)
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub async fn unsubscribe(&self, session: &SessionId, tx: &mpsc::Sender<WsOut>) {
        let mut guard = self.inner.lock().await;
        if let Some(st) = guard.get_mut(session.as_str()) {
            st.subs.retain(|s| !s.same_channel(tx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::event::RunEndReason;
    use crate::model::ids::RunId;
    use std::time::Duration;

    async fn next_frame(rx: &mut mpsc::Receiver<WsOut>) -> Value {
        match tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("timed out waiting for global frame")
            .expect("global channel closed")
        {
            WsOut::Json(v) => v,
            WsOut::Close(_, _) => panic!("unexpected close frame"),
        }
    }

    #[tokio::test]
    async fn run_status_transitions_broadcast_globally_and_prime_reconnects() {
        let hub = Hub::new();
        let mut rx = hub.subscribe_global().await;
        let session = SessionId::from_db("sess-running".into());
        let run_id = RunId::new();
        hub.publish(
            &session,
            EmaEvent::RunStart {
                run_id: run_id.clone(),
                session_id: session.clone(),
                at_ms: 1,
            },
        );
        let frame = next_frame(&mut rx).await;
        assert_eq!(frame["type"], "session_status");
        assert_eq!(frame["session_id"], session.as_str());
        assert_eq!(frame["running"], true);
        assert_eq!(
            hub.running_sessions().await,
            vec![session.as_str().to_string()]
        );
        assert!(hub.status(&session).await.running);
        assert_eq!(hub.status(&session).await.run_start_seq, Some(1));

        hub.publish(
            &session,
            EmaEvent::RunEnd {
                run_id,
                reason: RunEndReason::Done,
                error: None,
            },
        );
        let frame = next_frame(&mut rx).await;
        assert_eq!(frame["type"], "session_status");
        assert_eq!(frame["session_id"], session.as_str());
        assert_eq!(frame["running"], false);
        assert!(hub.running_sessions().await.is_empty());
        assert!(!hub.status(&session).await.running);
        assert_eq!(hub.status(&session).await.run_start_seq, None);
    }
}
