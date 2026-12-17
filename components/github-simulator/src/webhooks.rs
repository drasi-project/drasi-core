// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The webhook queue: every scenario change queues one delivery per webhook
//! that covers its repository, and nothing is sent until the operator asks.
//! Each attempt is recorded on the delivery and in its webhook's delivery
//! log, as GitHub records it.

use crate::{config::WebhookConfig, Shared};
use serde::Serialize;
use serde_json::{json, Value};
use std::time::Duration;

/// Where a delivery stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    /// Waiting to be sent.
    Pending,
    /// Kept back until released.
    Held,
    /// Being sent.
    Sending,
    /// The receiver answered 2xx.
    Delivered,
    /// The receiver answered otherwise, could not be reached, or the
    /// operator failed it before it reached the receiver.
    Failed,
    /// Lost on purpose: never sent and never logged.
    Dropped,
}

/// One attempt to deliver.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Attempt {
    at: String,
    /// The receiver's status; absent when it gave none.
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    /// The start of the receiver's answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    /// Why there was no answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// The entry the attempt made in the webhook's delivery log.
    log_entry: u64,
}

/// One queued delivery.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Delivery {
    pub(crate) id: u64,
    /// `X-GitHub-Delivery`.
    pub(crate) guid: String,
    /// `X-GitHub-Event`.
    pub(crate) event: String,
    pub(crate) action: Option<String>,
    pub(crate) repository: String,
    /// The destination's index in the configuration.
    pub(crate) webhook: usize,
    pub(crate) url: String,
    pub(crate) state: State,
    pub(crate) payload: Value,
    pub(crate) attempts: Vec<Attempt>,
    /// The delivery this one replays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) replay_of: Option<u64>,
    /// A replay with the same GUID: GitHub's redelivery.
    pub(crate) redelivery: bool,
    pub(crate) created_at: String,
}

/// The queue.
#[derive(Default)]
pub(crate) struct Queue {
    next: u64,
    pub(crate) deliveries: Vec<Delivery>,
    /// How many of the next sends fail before reaching their receiver.
    pub(crate) fail_next: usize,
}

pub(crate) fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl Queue {
    /// Queues `event` about `repository` for every webhook that covers it.
    /// Returns the queued deliveries' IDs.
    pub(crate) fn push(
        &mut self,
        webhooks: &[WebhookConfig],
        repository: &str,
        event: &str,
        payload: &Value,
    ) -> Vec<u64> {
        let mut queued = Vec::new();
        for (index, webhook) in webhooks.iter().enumerate() {
            if !webhook.hook.covers(repository) {
                continue;
            }
            let mut payload = payload.clone();
            if !webhook.hook.app {
                // Only the App's webhook says which installation it serves.
                if let Some(object) = payload.as_object_mut() {
                    object.remove("installation");
                }
            }
            self.next += 1;
            queued.push(self.next);
            self.deliveries.push(Delivery {
                id: self.next,
                guid: uuid::Uuid::new_v4().to_string(),
                event: event.into(),
                action: payload["action"].as_str().map(str::to_owned),
                repository: repository.into(),
                webhook: index,
                url: webhook.url.clone(),
                state: State::Pending,
                payload,
                attempts: Vec::new(),
                replay_of: None,
                redelivery: false,
                created_at: now(),
            });
        }
        queued
    }

    pub(crate) fn get(&self, id: u64) -> Option<&Delivery> {
        self.deliveries.iter().find(|delivery| delivery.id == id)
    }

    pub(crate) fn get_mut(&mut self, id: u64) -> Option<&mut Delivery> {
        self.deliveries
            .iter_mut()
            .find(|delivery| delivery.id == id)
    }

    /// Queues delivery `id` again: with its GUID (GitHub's redelivery) or a
    /// new one.
    pub(crate) fn replay(&mut self, id: u64, new_guid: bool) -> Option<Delivery> {
        let mut copy = self.get(id)?.clone();
        self.next += 1;
        copy.id = self.next;
        if new_guid {
            copy.guid = uuid::Uuid::new_v4().to_string();
        }
        copy.redelivery = !new_guid;
        copy.replay_of = Some(id);
        copy.state = State::Pending;
        copy.attempts = Vec::new();
        copy.created_at = now();
        self.deliveries.push(copy.clone());
        Some(copy)
    }
}

/// Why a delivery cannot be sent now.
pub(crate) enum Refusal {
    Missing,
    NotPending(State),
    /// The simulator is stopping.
    Stopped,
}

/// Sends pending delivery `id` once. Returns the delivery afterwards and
/// whether its receiver accepted it.
pub(crate) async fn send(shared: &Shared, id: u64) -> Result<(bool, Delivery), Refusal> {
    let (delivery, fail) = {
        let mut queue = shared.queue.lock().await;
        let fail = queue.fail_next > 0;
        let delivery = queue.get_mut(id).ok_or(Refusal::Missing)?;
        if delivery.state != State::Pending {
            return Err(Refusal::NotPending(delivery.state));
        }
        delivery.state = State::Sending;
        let delivery = delivery.clone();
        if fail {
            queue.fail_next -= 1;
        }
        (delivery, fail)
    };
    let webhook = &shared.config.webhooks[delivery.webhook];
    let (status, body, error) = if fail {
        (
            None,
            None,
            Some("failed before reaching the receiver".to_owned()),
        )
    } else {
        post(shared, webhook, &delivery).await
    };
    let accepted = status.is_some_and(|status| (200..300).contains(&status));
    // GitHub records an attempt without an answer with status 0.
    let log_entry = shared.fake()?.log_attempt(
        &webhook.hook.log(),
        &delivery.guid,
        &delivery.event,
        &delivery.payload,
        status.unwrap_or(0),
        delivery.redelivery,
    );
    let mut queue = shared.queue.lock().await;
    let stored = queue.get_mut(id).ok_or(Refusal::Missing)?;
    stored.state = if accepted {
        State::Delivered
    } else {
        State::Failed
    };
    stored.attempts.push(Attempt {
        at: now(),
        status,
        body,
        error,
        log_entry,
    });
    Ok((accepted, stored.clone()))
}

/// Posts a delivery as GitHub does, and returns the receiver's status, the
/// start of its answer, or why there was none.
async fn post(
    shared: &Shared,
    webhook: &WebhookConfig,
    delivery: &Delivery,
) -> (Option<u16>, Option<String>, Option<String>) {
    let body = match serde_json::to_vec(&delivery.payload) {
        Ok(body) => body,
        Err(error) => return (None, None, Some(error.to_string())),
    };
    let signature = drasi_github_common::webhook::signature(webhook.secret.as_bytes(), &body);
    let installation = delivery.payload["installation"]["id"]
        .as_u64()
        .map(|id| id.to_string());
    let mut request = shared
        .http
        .post(&webhook.url)
        .header("content-type", "application/json")
        .header("user-agent", "GitHub-Hookshot/drasi-github-simulator")
        .header(drasi_github_common::webhook::EVENT_HEADER, &delivery.event)
        .header(
            drasi_github_common::webhook::DELIVERY_HEADER,
            &delivery.guid,
        )
        .header(drasi_github_common::webhook::SIGNATURE_HEADER, signature)
        .header(
            drasi_github_common::webhook::HOOK_ID_HEADER,
            webhook.hook.id().to_string(),
        )
        .header(
            "x-github-hook-installation-target-type",
            webhook.hook.target_type(),
        )
        .timeout(Duration::from_secs(10))
        .body(body);
    if let Some(installation) = installation {
        request = request.header("x-github-hook-installation-target-id", installation);
    }
    match request.send().await {
        Ok(response) => {
            let status = response.status().as_u16();
            let text = response.text().await.unwrap_or_default();
            let start: String = text.chars().take(4096).collect();
            (Some(status), Some(start), None)
        }
        Err(error) => (None, None, Some(error.to_string())),
    }
}

/// The delivery as the control API shows it.
pub(crate) fn view(delivery: &Delivery) -> Value {
    serde_json::to_value(delivery).unwrap_or_else(|error| json!({"error": error.to_string()}))
}
