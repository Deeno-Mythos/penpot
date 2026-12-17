//! `/ws/notifications` — replaces the Redis pub/sub fan-out.
//!
//! Protocol transcribed from `app/http/websocket.clj`: clients send Transit
//! maps with `:type` (`:open`, `:subscribe-file`, `:unsubscribe-file`,
//! `:subscribe-team`, `:keepalive`, `:pointer-update`, `:broadcast`); the
//! server forwards `:join-file`, `:leave-file`, `:presence`, `:disconnect`,
//! `:file-change` and `:library-change` events as Transit maps.

use super::shapes::ZERO_UUID;
use super::transit::{decode_str, encode_str, Tv};
use super::{AppState, WsEvent};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::sync::Arc;

pub async fn ws_handler(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let session_id = query
        .get("session-id")
        .cloned()
        .or_else(|| {
            headers
                .get("x-session-id")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string())
        })
        .filter(|s| !s.is_empty() && s != "undefined")
        .unwrap_or_else(|| ZERO_UUID.to_string());
    ws.on_upgrade(move |socket| handle_socket(socket, state, session_id))
}

fn id_tv(id: &str) -> Tv {
    Tv::Uuid(id.to_string())
}

async fn send_tv(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    tv: &Tv,
) -> bool {
    sink.send(Message::Text(encode_str(tv).into())).await.is_ok()
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>, session_id: String) {
    let (mut sink, mut stream) = socket.split();
    let mut rx = state.events.subscribe();
    let profile_id = state
        .store
        .profile()
        .map(|p| p.id)
        .unwrap_or_else(|_| ZERO_UUID.to_string());
    let mut subscribed_file: Option<String> = None;
    let mut subscribed_team: Option<String> = None;

    loop {
        tokio::select! {
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(msg) = decode_str(text.as_str()) else {
                            eprintln!("[ws] undecodable client message: {}", text);
                            continue;
                        };
                        let ty = msg.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string();
                        match ty.as_str() {
                            "open" | "keepalive" => {}
                            "subscribe-file" => {
                                if let Some(fid) = msg.get("file-id").and_then(|v| v.as_uuid()) {
                                    subscribed_file = Some(fid.to_string());
                                    let join = Tv::obj(vec![
                                        ("type", Tv::kw("join-file")),
                                        ("file-id", id_tv(fid)),
                                        ("session-id", id_tv(&session_id)),
                                        ("profile-id", id_tv(&profile_id)),
                                    ]);
                                    state.publish(fid, join);
                                }
                            }
                            "unsubscribe-file" => {
                                if let Some(fid) = msg.get("file-id").and_then(|v| v.as_uuid()) {
                                    if subscribed_file.as_deref() == Some(fid) {
                                        let leave = Tv::obj(vec![
                                            ("type", Tv::kw("leave-file")),
                                            ("file-id", id_tv(fid)),
                                            ("session-id", id_tv(&session_id)),
                                            ("profile-id", id_tv(&profile_id)),
                                        ]);
                                        state.publish(fid, leave);
                                        subscribed_file = None;
                                    }
                                }
                            }
                            "subscribe-team" => {
                                if let Some(tid) = msg.get("team-id").and_then(|v| v.as_uuid()) {
                                    subscribed_team = Some(tid.to_string());
                                }
                            }
                            "broadcast" => {
                                let mut out = msg.clone();
                                out.set("subs-id", id_tv(&profile_id));
                                out.set("profile-id", id_tv(&profile_id));
                                out.set("session-id", id_tv(&session_id));
                                state.publish(&profile_id, out);
                            }
                            "pointer-update" => {
                                if let Some(fid) = msg.get("file-id").and_then(|v| v.as_uuid()) {
                                    if subscribed_file.as_deref() == Some(fid) {
                                        let mut out = msg.clone();
                                        out.set("subs-id", id_tv(fid));
                                        out.set("profile-id", id_tv(&profile_id));
                                        out.set("session-id", id_tv(&session_id));
                                        state.publish(fid, out);
                                    }
                                }
                            }
                            other => {
                                eprintln!("[ws] unexpected message type `{}`", other);
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = sink.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            event = rx.recv() => {
                match event {
                    Ok(ev) => {
                        if !should_forward(&ev, &subscribed_file, &subscribed_team, &profile_id, &session_id) {
                            continue;
                        }
                        if !send_tv(&mut sink, &ev.message).await {
                            break;
                        }
                        // Mirror the JVM's presence relay: when a peer joins,
                        // leaves or disconnects, announce presence on the file topic.
                        if let Some(fid) = subscribed_file.as_deref() {
                            if ev.topic == fid {
                                let ty = ev.message.get("type").and_then(|t| t.as_str()).unwrap_or("");
                                if matches!(ty, "join-file" | "leave-file" | "disconnect") {
                                    let presence = Tv::obj(vec![
                                        ("type", Tv::kw("presence")),
                                        ("file-id", id_tv(fid)),
                                        ("session-id", id_tv(&session_id)),
                                        ("profile-id", id_tv(&profile_id)),
                                    ]);
                                    state.publish(fid, presence);
                                }
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    // On disconnect, tell the other participants of the file.
    if let Some(fid) = subscribed_file {
        let msg = Tv::obj(vec![
            ("type", Tv::kw("disconnect")),
            ("profile-id", id_tv(&profile_id)),
            ("session-id", id_tv(&session_id)),
        ]);
        state.publish(&fid, msg);
    }
}

fn should_forward(
    ev: &WsEvent,
    subscribed_file: &Option<String>,
    subscribed_team: &Option<String>,
    profile_id: &str,
    session_id: &str,
) -> bool {
    let matches_topic = subscribed_file.as_deref() == Some(ev.topic.as_str())
        || subscribed_team.as_deref() == Some(ev.topic.as_str())
        || ev.topic == profile_id;
    if !matches_topic {
        return false;
    }
    // Never echo events produced by this same session.
    if let Some(sid) = ev.message.get("session-id").and_then(|v| v.as_uuid()) {
        if sid == session_id {
            return false;
        }
    }
    true
}
