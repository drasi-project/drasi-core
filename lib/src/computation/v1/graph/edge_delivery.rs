// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Per-edge delivery for volatile pipes.
//!
//! An edge is switched off while its subscriber is stopped or failed, as the
//! graph announces it, so the producer never waits for that subscriber. A
//! subscriber's own readiness never switches an edge: that remains
//! backpressure. While an edge is on, it drops changes at or before the last
//! position it delivered, using the producer's ordering rule, so a re-emitted
//! range reaches no subscriber twice. Durable pipes keep their own read
//! positions and are not switched or filtered.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
};

use bytes::Bytes;

use crate::computation::v1::{
    ChangeEnvelope, ComponentId, ControlMessage, Delivery, InputPositionPolicy, QuerySourceProgress,
};

/// Event-local control kind carried by the first change an edge delivers
/// after it was switched back on with changes skipped. Its payload is the
/// last skipped position. The receiving graph node removes it before the
/// subscriber sees the change, so producers may not emit it themselves.
pub(super) const SUBSCRIPTION_START: &str = "subscription/start";

#[derive(Default)]
struct State {
    policy: Option<Arc<InputPositionPolicy>>,
    high_water: Option<Bytes>,
    /// The first and last positions skipped while the edge was off.
    skipped: Option<(Bytes, Bytes)>,
    /// Switched back on; the next positioned change decides the start marker.
    resumed: bool,
    subscriber: Option<Arc<QuerySourceProgress>>,
}

pub(super) struct EdgeDelivery {
    on: AtomicBool,
    switched_off: tokio::sync::Notify,
    state: Mutex<State>,
}

/// What a producer does with one emission on one edge.
pub(super) enum Admission {
    Skip,
    Send {
        marker: Option<Bytes>,
        /// Delivering this change ends the edge's restart.
        start: bool,
    },
}

impl EdgeDelivery {
    pub(super) fn new() -> Self {
        Self {
            on: AtomicBool::new(true),
            switched_off: tokio::sync::Notify::new(),
            state: Mutex::new(State::default()),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn is_on(&self) -> bool {
        self.on.load(Ordering::Acquire)
    }

    fn switch(&self, on: bool) {
        let mut state = self.state();
        let was = self.on.swap(on, Ordering::AcqRel);
        if was && !on {
            self.switched_off.notify_waiters();
        } else if !was && on {
            state.resumed = state.skipped.is_some();
        }
    }

    /// Completes once the edge is off. A send blocked on the subscriber's
    /// full pipe is abandoned then, so the producer and its siblings go on.
    pub(super) async fn off(&self) {
        loop {
            let notified = self.switched_off.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.is_on() {
                return;
            }
            notified.await;
        }
    }

    /// The subscriber's input progress, checked against a start marker.
    pub(super) fn bind_subscriber(&self, progress: Option<Arc<QuerySourceProgress>>) {
        self.state().subscriber = progress;
    }

    /// Decide one emission. Only the producer's node loop calls this, so
    /// admission, sending and [`Self::delivered`] never interleave per edge.
    pub(super) fn admit(
        &self,
        policy: Option<&Arc<InputPositionPolicy>>,
        envelope: &ChangeEnvelope,
    ) -> Admission {
        let on = self.is_on();
        let Some(policy) = policy else {
            return if on {
                Admission::Send {
                    marker: None,
                    start: false,
                }
            } else {
                Admission::Skip
            };
        };
        let position = envelope.system().source_position();
        let mut state = self.state();
        if !on {
            Self::record_skip(&mut state, policy, position);
            return Admission::Skip;
        }
        let Some(position) = position else {
            return Admission::Send {
                marker: None,
                start: false,
            };
        };
        match Self::decide(&state, policy, position, envelope) {
            Ok(admission) => admission,
            // Positions the rule cannot order, such as those of a new source
            // binding after a reset, start a new history on this edge; the
            // subscriber's own input progress still checks them.
            Err(error) => {
                log::warn!("edge repeat filter restarts after an unordered position: {error:#}");
                *state = State {
                    subscriber: state.subscriber.take(),
                    ..State::default()
                };
                Admission::Send {
                    marker: None,
                    start: false,
                }
            }
        }
    }

    fn decide(
        state: &State,
        policy: &InputPositionPolicy,
        position: &Bytes,
        envelope: &ChangeEnvelope,
    ) -> anyhow::Result<Admission> {
        if let Some(high_water) = &state.high_water {
            if !policy.is_after(position, high_water)? {
                return Ok(Admission::Skip);
            }
        }
        if !state.resumed || envelope.system().control().is_some() {
            return Ok(Admission::Send {
                marker: None,
                start: false,
            });
        }
        let (first, through) = state
            .skipped
            .as_ref()
            .expect("a resumed edge has skipped changes");
        // A producer that re-reads from the first skipped change, or
        // earlier, delivers everything it skipped.
        let marker = policy.is_after(position, first)?.then(|| through.clone());
        Ok(Admission::Send {
            marker,
            start: true,
        })
    }

    /// A send abandoned because the edge switched off is a skipped change.
    pub(super) fn interrupted(
        &self,
        policy: Option<&Arc<InputPositionPolicy>>,
        envelope: &ChangeEnvelope,
    ) {
        if let Some(policy) = policy {
            Self::record_skip(
                &mut self.state(),
                policy,
                envelope.system().source_position(),
            );
        }
    }

    pub(super) fn delivered(
        &self,
        policy: Option<&Arc<InputPositionPolicy>>,
        envelope: &ChangeEnvelope,
        start: bool,
    ) {
        if policy.is_none() {
            return;
        }
        let Some(position) = envelope.system().source_position() else {
            return;
        };
        let mut state = self.state();
        state.high_water = Some(position.clone());
        if start {
            state.resumed = false;
            state.skipped = None;
        }
    }

    fn record_skip(state: &mut State, policy: &Arc<InputPositionPolicy>, position: Option<&Bytes>) {
        let Some(position) = position else {
            return;
        };
        state.policy = Some(policy.clone());
        state.skipped = Some(match state.skipped.take() {
            Some((first, _)) => (first, position.clone()),
            None => (position.clone(), position.clone()),
        });
    }

    /// Remove a start marker before the subscriber sees the change, and fail
    /// when the subscriber's saved position is before the last change the
    /// edge skipped. A subscriber without saved progress ignores it.
    pub(super) fn receive(&self, delivery: Delivery) -> anyhow::Result<Delivery> {
        let Some(marker) = delivery
            .envelope()
            .system()
            .control()
            .filter(|control| control.kind() == SUBSCRIPTION_START)
            .map(|control| control.payload().clone())
        else {
            return Ok(delivery);
        };
        let (policy, subscriber) = {
            let state = self.state();
            (state.policy.clone(), state.subscriber.clone())
        };
        if let (Some(policy), Some(subscriber)) = (policy, subscriber) {
            let snapshot = subscriber.snapshot();
            if let Some(handled) = snapshot
                .checkpoints
                .get(policy.key())
                .and_then(|checkpoint| checkpoint.source_position.as_deref())
            {
                if policy.is_after(&marker, handled)? {
                    return Err(anyhow::Error::new(
                        drasi_contracts::QueryRecoveryError::SourceResetRequired,
                    )
                    .context(
                        "the producer skipped changes after this subscriber's saved \
                                 position while it was stopped",
                    ));
                }
            }
        }
        let execution_context = delivery.execution_context().clone();
        let (envelope, _, acknowledgement) = delivery.into_parts();
        Ok(
            Delivery::new(envelope.with_event_control(None), acknowledgement)
                .with_execution_context(execution_context),
        )
    }
}

/// Attach the start marker to a change that carries no control of its own.
pub(super) fn mark(envelope: &ChangeEnvelope, marker: Bytes) -> anyhow::Result<ChangeEnvelope> {
    Ok(envelope.with_event_control(Some(ControlMessage::try_new(SUBSCRIPTION_START, marker)?)))
}

/// The graph's switchable edges, by stable edge index, and the subscribers
/// whose edges are off. Readiness handling uses this without the producer's
/// instance lease.
#[derive(Default)]
pub(super) struct Switches {
    edges: BTreeMap<usize, (ComponentId, Arc<EdgeDelivery>)>,
    off: BTreeSet<ComponentId>,
}

impl Switches {
    pub(super) fn install(
        &mut self,
        edge: usize,
        subscriber: &ComponentId,
        delivery: Arc<EdgeDelivery>,
    ) {
        delivery.switch(!self.off.contains(subscriber));
        self.edges.insert(edge, (subscriber.clone(), delivery));
    }

    pub(super) fn remove(&mut self, edge: usize) {
        self.edges.remove(&edge);
    }

    pub(super) fn forget(&mut self, subscriber: &ComponentId) {
        self.off.remove(subscriber);
    }

    /// The progress a subscriber's current instance checks markers against.
    pub(super) fn bind_progress(
        &self,
        subscriber: &ComponentId,
        progress: Option<Arc<QuerySourceProgress>>,
    ) {
        for (owner, delivery) in self.edges.values() {
            if owner == subscriber {
                delivery.bind_subscriber(progress.clone());
            }
        }
    }

    pub(super) fn is_off(&self, subscriber: &ComponentId) -> bool {
        self.off.contains(subscriber)
    }

    pub(super) fn set(&mut self, subscriber: &ComponentId, on: bool) {
        if on {
            self.off.remove(subscriber);
        } else {
            self.off.insert(subscriber.clone());
        }
        for (owner, delivery) in self.edges.values() {
            if owner == subscriber {
                delivery.switch(on);
            }
        }
    }
}

impl super::ComputationGraph {
    fn edge_switches(&self) -> MutexGuard<'_, Switches> {
        self.edge_switches
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn install_edge_delivery(
        &self,
        edge: usize,
        subscriber: &ComponentId,
        delivery: Arc<EdgeDelivery>,
    ) {
        self.edge_switches().install(edge, subscriber, delivery);
    }

    pub(super) fn remove_edge_delivery(&self, edge: usize) {
        self.edge_switches().remove(edge);
    }

    pub(super) fn forget_subscriber(&self, subscriber: &ComponentId) {
        self.edge_switches().forget(subscriber);
    }

    /// Whether a subscriber is stopped or failed, as the graph announced it.
    pub(super) fn subscriber_is_off(&self, subscriber: &ComponentId) -> bool {
        self.edge_switches().is_off(subscriber)
    }

    /// Switch a subscriber's incoming volatile edges. Only the graph's start,
    /// stop and failure announcements call this. A switched-off subscriber
    /// stops holding its producers' port views.
    pub(super) fn switch_subscriber(&self, subscriber: &ComponentId, on: bool) {
        self.edge_switches().set(subscriber, on);
        if let Err(error) = self.refresh_port_views() {
            log::error!("port views were not refreshed after switching {subscriber}: {error}");
        }
    }

    /// Prepare a starting component's edges for its current instance, which
    /// may have replaced the one its edges were installed with: bind the
    /// ordering rules on its input and output edges again and check start
    /// markers against its own progress, then switch its inputs on.
    pub(super) fn start_subscriber(
        &self,
        subscriber: &ComponentId,
        progress: Option<Arc<QuerySourceProgress>>,
    ) -> super::GraphResult<()> {
        for edge in self.edges.values() {
            if &edge.definition.to.component == subscriber
                || &edge.definition.from.component == subscriber
            {
                super::position_binding::bind_edge(self, &edge.definition)?;
            }
        }
        {
            let mut switches = self.edge_switches();
            switches.bind_progress(subscriber, progress);
            switches.set(subscriber, true);
        }
        self.refresh_port_views()
    }
}

#[cfg(test)]
#[path = "edge_delivery_tests.rs"]
mod tests;
