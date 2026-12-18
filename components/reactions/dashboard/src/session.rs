// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Browser snapshots and tails share a local revision, not producer cursors.

use std::{collections::BTreeSet, sync::Arc, time::Duration};

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;

use crate::{
    component::{Activation, SessionSlot},
    http::Credential,
    snapshots::{self, ReadFailure, Subscription},
};

const SEND_TIMEOUT: Duration = Duration::from_secs(30);
const RESYNC_DELAY: Duration = Duration::from_millis(250);

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ClientMessage {
    Subscribe { queries: Vec<String> },
    Unsubscribe { queries: Vec<String> },
}

fn query_error(query: &str, failure: &ReadFailure) -> Value {
    json!({"type": "query_error", "query": query, "code": failure.code(),
        "message": failure.message(), "retryable": failure.retryable()})
}

async fn send(socket: &mut WebSocket, activation: &Activation, value: &str) -> bool {
    tokio::select! {
        biased;
        _ = activation.cancel.cancelled() => false,
        result = tokio::time::timeout(SEND_TIMEOUT, socket.send(Message::Text(value.to_owned().into()))) => matches!(result, Ok(Ok(()))),
    }
}

async fn receive(
    subscription: &mut Option<Subscription>,
) -> Result<Arc<snapshots::Batch>, RecvError> {
    match subscription {
        Some(subscription) => subscription.changes.recv().await,
        None => std::future::pending().await,
    }
}

/// Owned by the activation task tracker, including WebSocket upgrades.
pub(crate) async fn run(
    mut socket: WebSocket,
    activation: Arc<Activation>,
    slot: SessionSlot,
    credential: Credential,
) {
    let _slot = slot;
    let mut paused = activation.paused();
    let mut definitions = activation.definitions();
    definitions.borrow_and_update();
    let mut queries = BTreeSet::<String>::new();
    let mut subscription: Option<Subscription> = None;
    let mut revision = 0;
    let mut resync = false;
    let mut definitions_pending = false;
    let mut retry = tokio::time::interval(RESYNC_DELAY);
    retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut heartbeat = tokio::time::interval(activation.settings.load().heartbeat);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let mut outbox = Vec::<String>::new();
        tokio::select! {
            biased;
            _ = activation.cancel.cancelled() => {
                let _ = tokio::time::timeout(Duration::from_secs(1), socket.send(Message::Close(Some(CloseFrame {
                    code: 1001, reason: "dashboard stopping".into(),
                })))).await;
                break;
            }
            changed = paused.changed() => {
                if changed.is_err() { break; }
                if !*paused.borrow_and_update() {
                    if !credential.still_valid(&activation.settings.load()) {
                        let _ = tokio::time::timeout(Duration::from_secs(1), socket.send(Message::Close(Some(CloseFrame {
                            code: 1008, reason: "credentials are no longer accepted".into(),
                        })))).await;
                        break;
                    }
                    heartbeat = tokio::time::interval(activation.settings.load().heartbeat);
                    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    resync = !queries.is_empty();
                }
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    let Some(_guard) = activation.gate.enter().await else {
                        let _ = send(&mut socket, &activation, &json!({"type":"error","message":"The dashboard is paused"}).to_string()).await;
                        continue;
                    };
                    if !credential.still_valid(&activation.settings.load()) { break; }
                    match serde_json::from_str::<ClientMessage>(&text) {
                        Ok(ClientMessage::Subscribe { queries: requested }) => {
                            if requested.len() > activation.outputs.iter().count() {
                                outbox.push(json!({"type":"error","message":"Too many query subscriptions"}).to_string());
                            } else {
                                for query in requested {
                                    if activation.outputs.get(&query).is_some() { queries.insert(query); }
                                    else { outbox.push(query_error(&query, &ReadFailure::UnknownOutput).to_string()); }
                                }
                                resync = !queries.is_empty();
                            }
                        }
                        Ok(ClientMessage::Unsubscribe { queries: removed }) => {
                            for query in removed { queries.remove(&query); }
                            if queries.is_empty() { subscription = None; }
                        }
                        Err(error) => outbox.push(json!({"type":"error","message":format!("Invalid message: {error}")}).to_string()),
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
            change = receive(&mut subscription) => match change {
                Ok(batch) if !activation.is_paused() => {
                    if !resync && batch.revision > revision && queries.contains(&batch.query) {
                        outbox.push(batch.message.to_string());
                    }
                    revision = revision.max(batch.revision);
                }
                Ok(_) => { resync = !queries.is_empty(); }
                Err(RecvError::Lagged(_)) => {
                    outbox.push(json!({"type":"error","code":"LAGGED","message":"Resynchronizing from the current dashboard view"}).to_string());
                    resync = !queries.is_empty();
                }
                Err(RecvError::Closed) => break,
            },
            changed = definitions.changed() => {
                if changed.is_err() { break; }
                definitions_pending = true;
            }
            _ = retry.tick(), if resync => {}
            _ = heartbeat.tick() => {
                if !activation.is_paused() {
                    outbox.push(json!({"type":"heartbeat","ts":chrono::Utc::now().timestamp_millis()}).to_string());
                }
            }
        }
        let Some(_guard) = activation.gate.enter().await else {
            if !outbox.is_empty() {
                resync = !queries.is_empty();
            }
            continue;
        };
        if resync {
            match activation.subscribe(&queries).await {
                Ok(fresh) => {
                    // This receiver was attached while these exact images
                    // and revision were cloned. Replacing the receiver
                    // intentionally discards only changes the images cover.
                    for (query, snapshot) in &fresh.snapshots {
                        revision = snapshot.revision;
                        outbox.push(format!(
                            "{{\"type\":\"query_snapshot\",\"query\":{},\"revision\":{},\"rows\":{}}}",
                            Value::from(query.as_str()), snapshot.revision, snapshots::rows_json(&snapshot.rows)
                        ));
                    }
                    subscription = Some(fresh);
                    resync = false;
                }
                Err(failure) => {
                    for query in &queries {
                        outbox.push(query_error(query, &failure).to_string());
                    }
                    if !failure.retryable() {
                        resync = false;
                        subscription = None;
                    }
                }
            }
        }
        if definitions_pending {
            outbox.push(json!({"type":"dashboards_changed"}).to_string());
            definitions_pending = false;
        }
        let mut failed = false;
        for text in outbox {
            if !send(&mut socket, &activation, &text).await {
                failed = true;
                break;
            }
        }
        if failed {
            break;
        }
    }
}
