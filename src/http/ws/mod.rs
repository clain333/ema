//! One WebSocket per browser tab, many session subscriptions.

use crate::http::auth::Auth;
use crate::http::hub::{WsOut, CHANNEL};
use crate::http::{start_run, AppState};
use crate::model::event::{LoopState, RunStatus};
use crate::model::ids::SessionId;
use crate::model::ws::{ClientOp, ServerMsg, WS_PROTOCOL};
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const MAX_SUBS: usize = 8;
const MAX_TEXT: usize = 1024 * 1024;
const MAX_BINARY: usize = 8 * 1024 * 1024;
const MAX_OPS_PER_SEC: usize = 20;

/// A prompt/steer was accepted, so any saved composer draft is stale. Clear it
/// and tell every subscribed tab; otherwise a page refresh during the run puts
/// the just-sent message back into the input box.
async fn clear_draft_after_send(state: &Arc<AppState>, session: &SessionId) {
    if state.store.set_session_draft(session, "").await.is_ok() {
        let frame = json!({
            "type": "draft",
            "session_id": session.as_str(),
            "text": "",
        });
        state.hub.broadcast(session, frame).await;
    }
}

pub async fn handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let cfg = state.cfg.read().await.clone();
    if let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        if site == "cross-site" {
            return crate::http::error::ApiError::new(
                "EMA_CROSS_ORIGIN",
                "cross-site websocket",
                StatusCode::FORBIDDEN,
            )
            .into_response();
        }
    }
    if let (Some(origin), Some(host)) = (
        headers
            .get(axum::http::header::ORIGIN)
            .and_then(|v| v.to_str().ok()),
        headers
            .get(axum::http::header::HOST)
            .and_then(|v| v.to_str().ok()),
    ) {
        let origin_host = origin
            .split("://")
            .nth(1)
            .unwrap_or(origin)
            .trim_end_matches('/');
        if origin_host != host {
            return crate::http::error::ApiError::new(
                "EMA_CROSS_ORIGIN",
                "origin mismatch",
                StatusCode::FORBIDDEN,
            )
            .into_response();
        }
    }
    // Same-origin is checked before auth so a cross-site handshake gets a
    // plain 403 rather than a protocol-level close.
    if Auth::required(&cfg.web) {
        let ok = Auth::token_from_headers(&headers)
            .map(|t| state.auth.valid(&cfg.web, &t))
            .unwrap_or(false);
        if !ok {
            return ws.on_upgrade(|mut socket| async move {
                let _ = socket
                    .send(Message::Close(Some(CloseFrame {
                        code: 4401,
                        reason: "unauthenticated".into(),
                    })))
                    .await;
            });
        }
    }
    ws.max_message_size(MAX_BINARY)
        .on_upgrade(move |socket| session_loop(state, socket))
}

struct Conn {
    out: mpsc::Sender<WsOut>,
    subs: HashMap<String, tokio::task::JoinHandle<()>>,
    ops: Vec<Instant>,
    last_seq: HashMap<String, u64>,
}

async fn session_loop(state: Arc<AppState>, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<WsOut>(CHANNEL);
    let started = Instant::now();
    let last_seen = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let writer_seen = last_seen.clone();
    let mut writer = tokio::spawn(async move {
        let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
        loop {
            tokio::select! {
                maybe = out_rx.recv() => {
                    match maybe {
                        Some(WsOut::Json(v)) => {
                            if sink.send(Message::Text(v.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        Some(WsOut::Close(code, reason)) => {
                            let _ = sink.send(Message::Close(Some(CloseFrame {
                                code,
                                reason: reason.into(),
                            }))).await;
                            break;
                        }
                        None => break,
                    }
                }
                _ = heartbeat.tick() => {
                    let idle = started.elapsed().as_millis() as u64
                        - writer_seen.load(std::sync::atomic::Ordering::Relaxed);
                    if idle > 29_000 {
                        let _ = sink.send(Message::Close(Some(CloseFrame {
                            code: 1001,
                            reason: "heartbeat timeout".into(),
                        }))).await;
                        break;
                    }
                    if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    let hello = ServerMsg::Hello {
        protocol: WS_PROTOCOL,
        server: format!("ema/{}", crate::VERSION),
        heartbeat_ms: 15_000,
    };
    let _ = out_tx
        .send(WsOut::Json(
            serde_json::to_value(hello).unwrap_or(Value::Null),
        ))
        .await;

    let mut global_rx = state.hub.subscribe_global().await;
    let _ = out_tx
        .send(WsOut::Json(serde_json::json!({
            "type": "session_statuses",
            "running_sessions": state.hub.running_sessions().await,
        })))
        .await;
    let global_out = out_tx.clone();
    let global_task = tokio::spawn(async move {
        while let Some(item) = global_rx.recv().await {
            if global_out.send(item).await.is_err() {
                break;
            }
        }
    });

    let mut conn = Conn {
        out: out_tx.clone(),
        subs: HashMap::new(),
        ops: Vec::new(),
        last_seq: HashMap::new(),
    };

    while let Some(frame) = stream.next().await {
        let msg = match frame {
            Ok(m) => m,
            Err(_) => break,
        };
        last_seen.store(
            started.elapsed().as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
        match msg {
            Message::Text(text) => {
                if text.len() > MAX_TEXT {
                    let _ = conn
                        .out
                        .send(WsOut::Close(1009, "text frame too large"))
                        .await;
                    break;
                }
                let Ok(op) = serde_json::from_str::<ClientOp>(&text) else {
                    let req_id = serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|v| {
                            v.get("req_id")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        });
                    let _ = send_error(
                        &conn,
                        req_id.as_deref(),
                        "EMA_BAD_OP",
                        "unparseable frame",
                    )
                    .await;
                    continue;
                };
                if !rate_ok(&mut conn) {
                    let _ = conn.out.send(WsOut::Close(1008, "rate limit")).await;
                    break;
                }
                if handle_op(&state, &mut conn, op).await.is_err() {
                    break;
                }
            }
            Message::Binary(b) => {
                if b.len() > MAX_BINARY {
                    let _ = conn
                        .out
                        .send(WsOut::Close(1009, "binary frame too large"))
                        .await;
                    break;
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    for (_, h) in conn.subs.drain() {
        h.abort();
    }
    global_task.abort();
    drop(conn);
    drop(out_tx);
    // Give the writer a moment to flush a queued Close frame before we
    // abort it; otherwise 1002/1008/1009 can reach the client as a bare
    // transport close.
    if tokio::time::timeout(Duration::from_secs(1), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
}

fn rate_ok(conn: &mut Conn) -> bool {
    let now = Instant::now();
    conn.ops
        .retain(|t| now.duration_since(*t) < Duration::from_secs(1));
    if conn.ops.len() >= MAX_OPS_PER_SEC {
        return false;
    }
    conn.ops.push(now);
    true
}

async fn send_json(conn: &Conn, v: Value) {
    let _ = conn.out.send(WsOut::Json(v)).await;
}

async fn send_error(conn: &Conn, req_id: Option<&str>, code: &str, message: &str) {
    send_json(
        conn,
        json!({"type":"error","req_id":req_id,"code":code,"message":message}),
    )
    .await;
}

async fn send_ack(conn: &Conn, req_id: &str, extra: Value) {
    let mut v = json!({"type":"ack","req_id":req_id});
    if let Some(obj) = v.as_object_mut() {
        if let Some(extra) = extra.as_object() {
            for (k, val) in extra {
                obj.insert(k.clone(), val.clone());
            }
        }
    }
    send_json(conn, v).await;
}

async fn handle_op(state: &Arc<AppState>, conn: &mut Conn, op: ClientOp) -> Result<(), ()> {
    match op {
        ClientOp::Hello { protocol, .. } => {
            if protocol != WS_PROTOCOL {
                let _ = conn.out.send(WsOut::Close(1002, "protocol mismatch")).await;
                return Err(());
            }
        }
        ClientOp::Ping => send_json(conn, json!({"type":"pong"})).await,
        ClientOp::Subscribe {
            session_id,
            after_seq,
            ..
        } => {
            if conn.subs.len() >= MAX_SUBS && !conn.subs.contains_key(session_id.as_str()) {
                send_error(conn, None, "EMA_TOO_MANY_SUBS", "at most 8 sessions").await;
                return Ok(());
            }
            let sid = session_id.clone();
            let session = match state.store.get_session(&sid).await {
                Ok(s) => s,
                Err(_) => {
                    send_error(conn, None, "EMA_NOT_FOUND", "session does not exist").await;
                    return Ok(());
                }
            };
            if let Some(h) = conn.subs.remove(session_id.as_str()) {
                h.abort();
            }
            let (last_seq, backlog, mut rx) = state.hub.subscribe(&sid, after_seq).await;
            let tail = state
                .store
                .list_messages(&sid, None, 50)
                .await
                .unwrap_or_default();
            let hub_status = state.hub.status(&sid).await;
            let draft = session.draft();
            let queued = session.queued_after_run();
            let steers = state.steer_queue(&sid).await;
            let running = hub_status.running || state.run_running(&sid).await.is_some();
            let snapshot = json!({
                "type":"snapshot",
                "session_id": session_id,
                "last_seq": last_seq,
                "draft": draft,
                "steers": steers,
                "queued_after_run": queued,
                "session": session,
                "status": {
                    "status": if running { RunStatus::Running } else { RunStatus::Idle },
                },
                "loop": LoopState {
                    run_id: hub_status.run_id.map(crate::model::ids::RunId::from_db),
                    turn: hub_status.turn,
                    max_turns: 0,
                    started_at_ms: 0,
                    stalled: false,
                },
                "run_start_seq": hub_status.run_start_seq,
                "messages_tail": tail,
                "streaming": null,
            });
            send_json(conn, snapshot).await;
            for frame in backlog {
                send_json(conn, frame).await;
            }
            conn.last_seq
                .insert(session_id.as_str().to_string(), last_seq);
            let out = conn.out.clone();
            let key = session_id.as_str().to_string();
            let handle = tokio::spawn(async move {
                while let Some(item) = rx.recv().await {
                    match item {
                        WsOut::Json(v) => {
                            if out.send(WsOut::Json(v)).await.is_err() {
                                break;
                            }
                        }
                        other => {
                            let _ = out.send(other).await;
                            break;
                        }
                    }
                }
                let _ = key;
            });
            conn.subs.insert(session_id.as_str().to_string(), handle);
        }
        ClientOp::Unsubscribe { session_id } => {
            if let Some(h) = conn.subs.remove(session_id.as_str()) {
                h.abort();
            }
            conn.last_seq.remove(session_id.as_str());
        }
        ClientOp::Prompt {
            req_id,
            session_id,
            text,
            images,
            provider,
            model,
            reasoning_effort,
        } => {
            let sid = session_id.clone();
            let session = match state.store.get_session(&sid).await {
                Ok(s) => s,
                Err(_) => {
                    send_error(
                        conn,
                        Some(&req_id),
                        "EMA_NOT_FOUND",
                        "session does not exist",
                    )
                    .await;
                    return Ok(());
                }
            };
            if text.trim().is_empty() && images.is_empty() {
                send_error(
                    conn,
                    Some(&req_id),
                    "EMA_BAD_OP",
                    "prompt needs text or an image",
                )
                .await;
                return Ok(());
            }
            let body = text;
            // A prompt sent while a run is active becomes steering input at
            // the next turn boundary instead of a second concurrent run.
            // Images cannot be queued as steering text: reject them instead
            // of silently dropping the attachment and storing an empty turn.
            if !images.is_empty() && state.run_running(&sid).await.is_some() {
                send_error(
                    conn,
                    Some(&req_id),
                    "EMA_BAD_OP",
                    "images are not supported while a run is active",
                )
                .await;
                return Ok(());
            }
            if state.steer(&sid, body.clone()).await {
                clear_draft_after_send(state, &sid).await;
                send_ack(conn, &req_id, json!({"steered": true})).await;
                return Ok(());
            }
            let selection = crate::http::RunSelection {
                provider,
                model,
                reasoning_effort,
            };
            match start_run(
                state,
                &session,
                Some(body),
                crate::http::RunExtras::default(),
                images,
                0,
                Some(selection),
            )
            .await
            {
                Ok(run_id) => {
                    clear_draft_after_send(state, &sid).await;
                    send_ack(conn, &req_id, json!({"run_id": run_id})).await;
                }
                Err(e) => send_error(conn, Some(&req_id), e.code(), &e.to_string()).await,
            }
        }
        ClientOp::EditPrompt {
            req_id,
            session_id,
            message_id,
            text,
            provider,
            model,
            reasoning_effort,
        } => {
            let sid = session_id.clone();
            let session = match state.store.get_session(&sid).await {
                Ok(s) => s,
                Err(_) => {
                    send_error(
                        conn,
                        Some(&req_id),
                        "EMA_NOT_FOUND",
                        "session does not exist",
                    )
                    .await;
                    return Ok(());
                }
            };
            if state.run_running(&sid).await.is_some() {
                send_error(
                    conn,
                    Some(&req_id),
                    "EMA_RUN_IN_PROGRESS",
                    "cannot edit while a run is active",
                )
                .await;
                return Ok(());
            }
            let path = match session.leaf_message_id.as_ref() {
                Some(leaf) => state.store.path_to_leaf(&sid, leaf).await,
                None => Ok(Vec::new()),
            };
            let path = match path {
                Ok(p) => p,
                Err(e) => {
                    send_error(conn, Some(&req_id), "EMA_STORE", &e.to_string()).await;
                    return Ok(());
                }
            };
            let Some(target) = path.iter().find(|m| m.id == message_id) else {
                send_error(
                    conn,
                    Some(&req_id),
                    "EMA_NOT_FOUND",
                    "message is not on the active branch",
                )
                .await;
                return Ok(());
            };
            let images = match &target.payload {
                crate::model::message::MessagePayload::Message {
                    role: crate::model::message::Role::User,
                    content,
                    ..
                } => content
                    .iter()
                    .filter_map(|block| match block {
                        crate::model::message::ContentBlock::Image { mime, data } => {
                            Some(crate::model::ws::ImageInput {
                                mime: mime.clone(),
                                data: data.clone(),
                            })
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                _ => {
                    send_error(
                        conn,
                        Some(&req_id),
                        "EMA_BAD_OP",
                        "only user messages can be edited",
                    )
                    .await;
                    return Ok(());
                }
            };
            if text.trim().is_empty() && images.is_empty() {
                send_error(
                    conn,
                    Some(&req_id),
                    "EMA_BAD_OP",
                    "prompt needs text or an image",
                )
                .await;
                return Ok(());
            }
            let selection = crate::http::RunSelection {
                provider,
                model,
                reasoning_effort,
            };
            let mut check_cfg = match state.config_for(session.project_id.as_ref()).await {
                Ok(cfg) => cfg,
                Err(e) => {
                    send_error(conn, Some(&req_id), "EMA_CONFIG", &e.to_string()).await;
                    return Ok(());
                }
            };
            if let Err(e) = crate::http::apply_run_selection(&mut check_cfg, selection.clone()) {
                send_error(conn, Some(&req_id), "EMA_MODEL_SELECTION", &e).await;
                return Ok(());
            }
            let extras = crate::http::RunExtras {
                rewind_to: Some(message_id.clone()),
                ..crate::http::RunExtras::default()
            };
            match start_run(
                state,
                &session,
                Some(text),
                extras,
                images,
                0,
                Some(selection),
            )
            .await
            {
                Ok(run_id) => send_ack(conn, &req_id, json!({"run_id": run_id})).await,
                Err(e) => send_error(conn, Some(&req_id), e.code(), &e.to_string()).await,
            }
        }
        ClientOp::Steer {
            req_id,
            session_id,
            text,
        } => {
            if text.trim().is_empty() {
                send_error(conn, Some(&req_id), "EMA_BAD_OP", "empty steer message").await;
            } else if state.steer(&session_id, text).await {
                clear_draft_after_send(state, &session_id).await;
                send_ack(conn, &req_id, json!({})).await;
            } else {
                send_error(conn, Some(&req_id), "EMA_NO_RUN", "no active run").await;
            }
        }
        ClientOp::EditSteer {
            req_id,
            session_id,
            index,
            text,
        } => {
            if text.trim().is_empty() {
                send_error(conn, Some(&req_id), "EMA_BAD_OP", "empty steer message").await;
            } else {
                match state.edit_steer(&session_id, index as usize, text).await {
                    Ok(()) => send_ack(conn, &req_id, json!({})).await,
                    Err(code) => {
                        send_error(conn, Some(&req_id), code, "steering message was not found")
                            .await
                    }
                }
            }
        }
        ClientOp::RemoveSteer {
            req_id,
            session_id,
            index,
        } => match state.remove_steer(&session_id, index as usize).await {
            Ok(_) => send_ack(conn, &req_id, json!({})).await,
            Err(code) => {
                send_error(conn, Some(&req_id), code, "steering message was not found").await
            }
        },
        ClientOp::Abort { req_id, session_id } => {
            let run = state.cancel_run(&session_id).await;
            send_ack(conn, &req_id, json!({"run_id": run})).await;
        }
        ClientOp::Approve {
            req_id,
            call_id,
            allow,
            ..
        } => {
            let ok = state.approve(call_id.as_str(), allow).await;
            send_ack(conn, &req_id, json!({"applied": ok})).await;
        }
        ClientOp::Compact { req_id, session_id } => {
            let ok = manual_compact(state, session_id.as_str()).await;
            match ok {
                Ok(()) => send_ack(conn, &req_id, json!({})).await,
                Err(e) => send_error(conn, Some(&req_id), "EMA_COMPACT", &e).await,
            }
        }
        ClientOp::Branch {
            req_id,
            session_id,
            message_id,
        } => {
            let src = match state.store.get_session(&session_id).await {
                Ok(s) => s,
                Err(_) => {
                    send_error(
                        conn,
                        Some(&req_id),
                        "EMA_NOT_FOUND",
                        "session does not exist",
                    )
                    .await;
                    return Ok(());
                }
            };
            match state
                .store
                .is_on_active_branch(&src.id, &message_id)
                .await
            {
                Ok(true) => {}
                Ok(false) => {
                    send_error(
                        conn,
                        Some(&req_id),
                        "EMA_BAD_SESSION",
                        "message is not on the active branch",
                    )
                    .await;
                    return Ok(());
                }
                Err(e) => {
                    send_error(conn, Some(&req_id), "EMA_STORE", &e.to_string()).await;
                    return Ok(());
                }
            }
            let new = state
                .store
                .create_session(
                    src.kind,
                    src.project_id.as_ref(),
                    src.parent_session_id.as_ref(),
                    &src.cwd,
                    src.title.as_deref(),
                )
                .await;
            match new {
                Ok(new) => match state
                    .store
                    .fork_branch(&src.id, Some(&message_id), &new.id)
                    .await
                {
                    Ok(leaf) => {
                        if let Some(leaf) = leaf {
                            let _ = state.store.set_leaf(&new.id, &leaf).await;
                        }
                        send_ack(conn, &req_id, json!({"session_id": new.id})).await;
                    }
                    Err(e) => {
                        let _ = state.delete_session(&new.id).await;
                        send_error(conn, Some(&req_id), "EMA_BRANCH", &e.to_string()).await;
                    }
                },
                Err(e) => {
                    send_error(conn, Some(&req_id), "EMA_BRANCH", &e.to_string()).await;
                }
            }
        }
    }
    Ok(())
}

async fn manual_compact(state: &Arc<AppState>, session_id: &str) -> Result<(), String> {
    let sid = SessionId::from_db(session_id.to_string());
    let session = state
        .store
        .get_session(&sid)
        .await
        .map_err(|e| e.to_string())?;
    let cfg = state
        .config_for(session.project_id.as_ref())
        .await
        .map_err(|e| e.to_string())?;
    let path = match session.leaf_message_id.as_ref() {
        Some(leaf) => state
            .store
            .path_to_leaf(&sid, leaf)
            .await
            .map_err(|e| e.to_string())?,
        None => return Err("session has no messages".into()),
    };
    let msg = crate::core::compact::maybe_compact(
        &state.store,
        &cfg,
        &state.http,
        &session,
        &path,
        0,
        0,
        "manual",
        0,
        &tokio_util::sync::CancellationToken::new(),
    )
    .await?;
    match msg {
        Some(outcome) => {
            if let crate::model::message::MessagePayload::Compaction {
                tokens_before,
                tokens_after,
                first_kept_message_id,
                ..
            } = &outcome.message.payload
            {
                state.hub.publish(
                    &sid,
                    crate::model::event::EmaEvent::Compaction {
                        tokens_before: *tokens_before,
                        tokens_after: *tokens_after,
                        kept_from: first_kept_message_id.clone(),
                    },
                );
            }
            Ok(())
        }
        None => Err("nothing to compact at the current threshold".into()),
    }
}
