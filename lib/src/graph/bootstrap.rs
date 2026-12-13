// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bootstrap sessions over the graph's bootstrap edges.
//!
//! A subscriber asks each producer connected to its bootstrap input for one
//! snapshot by sending a [`BootstrapRequest`] upstream over the control plane.
//! The producer answers only on the bootstrap pipe to that subscriber (see
//! [`BootstrapPorts`]), framing the reply as `begin`, tagged records, and one
//! `complete` or `failed` marker.
//!
//! - [`PipeBootstrapProvider`] is the subscriber side. It implements
//!   [`SubscriberBootstrapProvider`], so a query or continuous model bootstraps
//!   from its bootstrap edges exactly as it would from a local provider.
//! - [`BootstrapProviderComponent`] is a [`BootstrapProvider`] graph node
//!   that serves each session from a fresh [`SubscriberBootstrapProvider`].
//! - [`BootstrapRelay`] lets a source serve a downstream session from the
//!   provider on its own bootstrap input, replacing the provider's watermarks
//!   with the source's live handover boundary.
//! - [`BootstrapSnapshotServer`] serves a component's committed output
//!   snapshot or retained suffix through its bootstrap output. A persistent
//!   subscriber saves the producer at the snapshot cut and supplies its own
//!   applied logical position on restart; replay completion advances no cursor.

pub(in crate::graph) mod composite;
pub(in crate::graph) mod output;
pub(in crate::graph) mod ports;
pub(in crate::graph) mod window;

mod component;
mod handover;
mod provider;
mod relay;
mod reply;
mod serve;
mod session;
mod snapshot_server;

pub use component::{BootstrapProviderComponent, BootstrapProviderFactory};
use handover::*;
pub use provider::PipeBootstrapProvider;
pub use relay::BootstrapRelay;
pub(crate) use reply::BootstrapReply;
use reply::*;
pub(in crate::graph) use serve::materialized_session;
#[cfg(test)]
pub(crate) use serve::serve_bootstrap_session;
pub(crate) use serve::serve_output_snapshot;
use serve::*;
pub use session::{BootstrapSessionItem, BootstrapSessionReader, BootstrapStateIntent};
pub use snapshot_server::BootstrapSnapshotServer;
use snapshot_server::*;

use crate::graph::*;
use anyhow::Context as _;
use async_trait::async_trait;
use bytes::Bytes;
use drasi_contracts::sync::MutexExt;
use drasi_core::interface::{FailureSurvival, SourceCheckpoint, StorageDurability};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

pub use drasi_contracts::{
    BootstrapLabels, BootstrapMarker, BootstrapRequest, BootstrapSessionEvent, BootstrapSessionId,
    CatchUpFailure, SourceCatchUp, BOOTSTRAP_COMPLETE,
};
use drasi_contracts::{BootstrapReplayError, MAX_BOOTSTRAP_FAILURE_REASON_BYTES};

/// A source's answer to a catch-up request its paired provider cannot serve:
/// `Ok(true)` when it can re-read its live stream from after the subscriber's
/// position (the graph then asks it to, through its port view), `Ok(false)`
/// when that position is no longer retained. It may ask the source's
/// datastore, so it is asynchronous; it must not wait on the source's own
/// processing.
pub(super) type RereadCheck = Arc<
    dyn Fn(SourceCatchUp) -> futures::future::BoxFuture<'static, anyhow::Result<bool>>
        + Send
        + Sync,
>;

/// Whether `error` is the typed catch-up failure `failure`.
pub fn is_catch_up_failure(error: &anyhow::Error, failure: CatchUpFailure) -> bool {
    error.downcast_ref::<CatchUpFailure>() == Some(&failure)
}

/// Bootstrap output port of a [`BootstrapProviderComponent`].
pub const BOOTSTRAP_PROVIDER_OUTPUT_PORT: &str = "snapshot";

/// The derivation name of a query's owned scheduled-notification helper
/// (`ComponentId::derive_owned(query, QUERY_SCHEDULED_HELPER)`).
pub const QUERY_SCHEDULED_HELPER: &str = "query-scheduled";

/// The source whose element namespace a provider connected to `subscriber`'s
/// bootstrap input serves, and the stream its records belong to.
///
/// A subscriber with no data input is a source relaying its subscribers'
/// sessions: the provider serves the source itself and its single output
/// stream. Any other subscriber (a query or continuous model with a local provider)
/// is served the namespace of the single producer of its data inputs (its own
/// scheduled-notification helper aside). `None`
/// when that is ambiguous (no single source or stream). The graph applies
/// the same rule when it binds the provider's edge, so a provider never
/// names the source it serves.
pub fn served_source<'a>(
    subscriber: &ComponentId,
    node: impl Fn(&ComponentId) -> Option<&'a NodeSnapshot>,
    edges: impl IntoIterator<Item = &'a EdgeDefinition>,
) -> Option<(ComponentId, StreamId)> {
    let subscriber_node = node(subscriber)?;
    let data_inputs: std::collections::BTreeSet<&PortId> = subscriber_node
        .descriptor
        .ports()
        .iter()
        .filter(|port| port.direction() == PortDirection::Input && port.kind() == PortKind::Data)
        .map(|port| port.id())
        .collect();
    if data_inputs.is_empty() {
        let streams: std::collections::BTreeSet<&StreamId> =
            subscriber_node.output_streams.values().collect();
        let mut streams = streams.into_iter();
        return match (streams.next(), streams.next()) {
            (Some(stream), None) => Some((subscriber.clone(), stream.clone())),
            _ => None,
        };
    }
    // The subscriber's own scheduled-notification helper produces no source
    // elements, so it has no namespace to serve.
    let scheduled = ComponentId::derive_owned(subscriber, QUERY_SCHEDULED_HELPER).ok();
    let producers: std::collections::BTreeSet<&Endpoint> = edges
        .into_iter()
        .filter(|edge| &edge.to.component == subscriber && data_inputs.contains(&edge.to.port))
        .map(|edge| &edge.from)
        .filter(|endpoint| scheduled.as_ref() != Some(&endpoint.component))
        .collect();
    let mut producers = producers.into_iter();
    let (Some(producer), None) = (producers.next(), producers.next()) else {
        return None;
    };
    let stream = node(&producer.component)?
        .output_streams
        .get(&producer.port)?
        .clone();
    Some((producer.component.clone(), stream))
}

/// Pacing of bootstrap requests refused by a full control queue: the queue
/// drains within milliseconds, so retries start at 10 ms, stay short and
/// give up after two seconds.
const REQUEST_RETRY: drasi_contracts::runtime::reconnect::BackoffPolicy =
    drasi_contracts::runtime::reconnect::BackoffPolicy {
        initial: Duration::from_millis(10),
        max: Duration::from_millis(100),
        budget: Duration::from_secs(2),
        max_attempts: None,
    };
const STOP_GRACE: Duration = Duration::from_secs(5);
const DEFAULT_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(30);

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock_recover()
}

fn failure_reason(error: impl std::fmt::Display) -> String {
    let mut reason = error.to_string();
    if reason.len() > MAX_BOOTSTRAP_FAILURE_REASON_BYTES {
        let mut end = MAX_BOOTSTRAP_FAILURE_REASON_BYTES;
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        reason.truncate(end);
    }
    reason
}

fn persistent(state: &dyn BootstrapState) -> bool {
    state.durability().process_restart == FailureSurvival::Guaranteed
}

#[cfg(test)]
mod tests;
