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
//!
//! A returning subscriber whose producer re-reads its live stream (and has
//! no paired provider that answers catch-up requests) waits for that re-read:
//! from its start until the producer sends a position it already skipped, the
//! edge skips the producer's new changes too, which the re-read sends again.
//! A stateless relay keeps no progress of its own, so a start marker it
//! receives is passed on to the next change on each of its output edges.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
};

use bytes::Bytes;

use crate::computation::v1::{
    ChangeEnvelope, ComponentId, ControlMessage, Delivery, InputPositionPolicy,
    QuerySourceProgress, SourceProgressKey, StreamId,
};

/// Event-local control kind carried by the first change an edge delivers
/// after it was switched back on with changes skipped. Its payload is the
/// last skipped position. The receiving graph node removes it before the
/// subscriber sees the change, so producers may not emit it themselves.
pub(super) const SUBSCRIPTION_START: &str = "subscription/start";

/// A relay's output edge that carries one ruled producer's changes: the
/// edge switches and filters by that producer's positions, found through the
/// changes' lineage, and its subscriber keeps them under `key`.
#[derive(Clone)]
pub(super) struct Route {
    pub(super) origin: ComponentId,
    pub(super) policy: Arc<InputPositionPolicy>,
    pub(super) path: Vec<StreamId>,
    pub(super) key: SourceProgressKey,
}

#[derive(Default)]
struct State {
    route: Option<Route>,
    policy: Option<Arc<InputPositionPolicy>>,
    high_water: Option<Bytes>,
    /// The first and last positions skipped while the edge was off.
    skipped: Option<(Bytes, Bytes)>,
    /// Switched back on; the next positioned change decides the start marker.
    resumed: bool,
    subscriber: Option<Arc<QuerySourceProgress>>,
    /// Waiting for the producer to re-read what this edge skipped.
    awaiting: bool,
    /// The first and last positions skipped while waiting for the re-read,
    /// after those skipped while the edge was off.
    awaited: Option<(Bytes, Bytes)>,
    /// For a stateless relay's input: the relay's output edges, which carry
    /// a start marker this edge receives on to the relay's subscribers.
    forward: Vec<Arc<EdgeDelivery>>,
    /// A start marker passed on from a stateless relay's input, for the next
    /// change sent on this edge.
    relayed: Option<(Arc<InputPositionPolicy>, Bytes)>,
}

pub(super) struct EdgeDelivery {
    on: AtomicBool,
    /// Whether the edge has a relay route, read on the hot path.
    routed: AtomicBool,
    /// Whether a relayed start marker is pending, read on the hot path.
    relayed: AtomicBool,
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
            routed: AtomicBool::new(false),
            relayed: AtomicBool::new(false),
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
            state.awaiting = false;
            if let Some((_, last)) = state.awaited.take() {
                if let Some((_, through)) = &mut state.skipped {
                    *through = last;
                }
            }
            self.switched_off.notify_waiters();
        } else if !was && on {
            state.resumed = state.skipped.is_some();
        }
    }

    /// Before the edge is switched back on: wait for the producer's re-read
    /// when the edge skipped changes. Returns the last position the edge
    /// delivered (`Some(None)` when it delivered none), or `None` when
    /// nothing was skipped.
    pub(super) fn await_reread(&self) -> Option<Option<Bytes>> {
        let mut state = self.state();
        if self.is_on() || state.skipped.is_none() {
            return None;
        }
        state.awaiting = true;
        Some(state.high_water.clone())
    }

    /// Stop waiting for a re-read that will not come; the next change decides
    /// the start marker as usual.
    pub(super) fn abandon_reread(&self) {
        self.state().awaiting = false;
    }

    pub(super) fn is_awaiting(&self) -> bool {
        self.state().awaiting
    }

    /// Pass a start marker received on a stateless relay's input to its
    /// output edges.
    pub(super) fn bind_forward(&self, outputs: Vec<Arc<EdgeDelivery>>) {
        self.state().forward = outputs;
    }

    fn relay_marker(&self, policy: &Arc<InputPositionPolicy>, through: &Bytes) {
        let mut state = self.state();
        let later = match &state.relayed {
            Some((_, current)) => policy.is_after(through, current).unwrap_or(true),
            None => true,
        };
        if later {
            state.relayed = Some((policy.clone(), through.clone()));
            self.relayed.store(true, Ordering::Release);
        }
    }

    /// Take a relayed start marker for a change that carries no control.
    fn take_relayed(&self, envelope: &ChangeEnvelope) -> Option<Bytes> {
        if !self.relayed.load(Ordering::Acquire) || envelope.system().control().is_some() {
            return None;
        }
        let mut state = self.state();
        let (policy, through) = state.relayed.take()?;
        self.relayed.store(false, Ordering::Release);
        state.policy = Some(policy);
        Some(through)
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

    /// Route a relay's output edge by the producer whose changes it carries.
    pub(super) fn bind_route(&self, route: Option<Route>) {
        let mut state = self.state();
        self.routed.store(route.is_some(), Ordering::Release);
        state.route = route;
    }

    /// The route's producer, for a relay's output edge.
    pub(super) fn route_origin(&self) -> Option<ComponentId> {
        if !self.routed.load(Ordering::Acquire) {
            return None;
        }
        self.state()
            .route
            .as_ref()
            .map(|route| route.origin.clone())
    }

    /// The rule and position an emission is filtered by: the producer's own,
    /// or for a routed relay output, the origin's through the lineage.
    fn locate(
        &self,
        policy: Option<&Arc<InputPositionPolicy>>,
        envelope: &ChangeEnvelope,
    ) -> Option<(Arc<InputPositionPolicy>, Option<Bytes>)> {
        if let Some(policy) = policy {
            return Some((policy.clone(), envelope.system().source_position().cloned()));
        }
        if !self.routed.load(Ordering::Acquire) {
            return None;
        }
        let route = self.state().route.clone()?;
        // A change the relay derived beside an earlier one from the same
        // input is numbered by the relay: the edge does not filter it.
        if crate::computation::v1::source_progress::fanned_out_on(envelope, &route.path) {
            return None;
        }
        let position =
            crate::computation::v1::source_progress::position_origin(envelope, &route.path)
                .and_then(|(system, _)| system.source_position().cloned());
        Some((route.policy, position))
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
        if on {
            if let Some(marker) = self.take_relayed(envelope) {
                return Admission::Send {
                    marker: Some(marker),
                    start: false,
                };
            }
        }
        let Some((policy, position)) = self.locate(policy, envelope) else {
            return if on {
                Admission::Send {
                    marker: None,
                    start: false,
                }
            } else {
                Admission::Skip
            };
        };
        let policy = &policy;
        let position = position.as_ref();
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
        if state.awaiting {
            // Only a position the edge already skipped is the re-read; the
            // producer's new changes are skipped until it arrives.
            let offered = state
                .awaited
                .as_ref()
                .or(state.skipped.as_ref())
                .map(|(_, last)| last.clone());
            let rewound = offered
                .as_ref()
                .is_none_or(|offered| !policy.is_after(position, offered).unwrap_or(false));
            if !rewound {
                state.awaited = Some(match state.awaited.take() {
                    Some((first, _)) => (first, position.clone()),
                    None => (position.clone(), position.clone()),
                });
                return Admission::Skip;
            }
            state.awaiting = false;
            // The subscriber's own progress drops what it already has.
            state.high_water = None;
        }
        match Self::decide(&state, policy, position, envelope) {
            Ok(admission) => admission,
            // Positions the rule cannot order, such as those of a new source
            // binding after a reset, start a new history on this edge; the
            // subscriber's own input progress still checks them.
            Err(error) => {
                log::warn!("edge repeat filter restarts after an unordered position: {error:#}");
                *state = State {
                    subscriber: state.subscriber.take(),
                    forward: std::mem::take(&mut state.forward),
                    route: state.route.take(),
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
        let mut marker = policy.is_after(position, first)?.then(|| through.clone());
        // So does a re-read that starts at or before the first change
        // skipped while waiting for it.
        if let Some((first, last)) = &state.awaited {
            if policy.is_after(position, first)? {
                marker = Some(last.clone());
            }
        }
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
        if let Some((policy, position)) = self.locate(policy, envelope) {
            Self::record_skip(&mut self.state(), &policy, position.as_ref());
        }
    }

    pub(super) fn delivered(
        &self,
        policy: Option<&Arc<InputPositionPolicy>>,
        envelope: &ChangeEnvelope,
        start: bool,
    ) {
        let Some((_, Some(position))) = self.locate(policy, envelope) else {
            return;
        };
        let mut state = self.state();
        state.high_water = Some(position);
        if start {
            state.resumed = false;
            state.skipped = None;
            state.awaited = None;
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
        let (policy, subscriber, forward, key) = {
            let state = self.state();
            (
                state.policy.clone(),
                state.subscriber.clone(),
                state.forward.clone(),
                state.route.as_ref().map(|route| route.key.clone()),
            )
        };
        if let (Some(policy), None) = (&policy, &subscriber) {
            for output in &forward {
                output.relay_marker(policy, &marker);
            }
        }
        if let (Some(policy), Some(subscriber)) = (policy, subscriber) {
            let snapshot = subscriber.snapshot();
            // A relay path's subscriber keeps that path's own entry.
            if let Some(handled) = snapshot
                .checkpoints
                .get(key.as_ref().unwrap_or(policy.key()))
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

    /// A subscriber's switchable input edges, by edge index.
    pub(super) fn incoming(&self, subscriber: &ComponentId) -> Vec<(usize, Arc<EdgeDelivery>)> {
        self.edges
            .iter()
            .filter(|(_, (owner, _))| owner == subscriber)
            .map(|(edge, (_, delivery))| (*edge, delivery.clone()))
            .collect()
    }

    pub(super) fn delivery(&self, edge: usize) -> Option<Arc<EdgeDelivery>> {
        self.edges.get(&edge).map(|(_, delivery)| delivery.clone())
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
        if !on {
            for port in self.port_views().values() {
                port.release_reread(subscriber);
            }
        }
        if let Err(error) = self.refresh_port_views() {
            log::error!("port views were not refreshed after switching {subscriber}: {error}");
        }
    }

    /// Prepare a starting component's edges for its current instance, which
    /// may have replaced the one its edges were installed with: bind the
    /// ordering rules on its input and output edges again and check start
    /// markers against its own progress, then switch its inputs on.
    ///
    /// A returning subscriber (or stateless relay) whose edges skipped changes
    /// of a producer that re-reads its live stream, and that does not catch
    /// up from that producer's history, waits on those edges for the re-read
    /// and pins the producer's port view.
    pub(super) fn start_subscriber(
        &self,
        subscriber: &ComponentId,
        progress: Option<Arc<QuerySourceProgress>>,
    ) -> super::GraphResult<()> {
        for (index, edge) in &self.edges {
            if &edge.definition.to.component == subscriber
                || &edge.definition.from.component == subscriber
            {
                super::position_binding::bind_edge(self, &edge.definition)?;
                let route = super::position_binding::relay_route(self, &edge.definition)?;
                if let Some(delivery) = self.edge_switches().delivery(*index) {
                    delivery.bind_route(route);
                }
            }
        }
        let relay = super::position_binding::is_stateless_relay(self, subscriber)?;
        let owners = if relay {
            self.subscriber_owners(subscriber)?
        } else {
            progress.iter().cloned().collect()
        };
        let incoming = self.edge_switches().incoming(subscriber);
        let mut waiting = BTreeSet::new();
        let mut origins = BTreeMap::new();
        if !owners.is_empty() {
            for (edge, delivery) in &incoming {
                // A relay path cannot be caught up from the producer's
                // history: its changes are the relay's. Only a re-read
                // covers it.
                let (producer, routed) = match delivery.route_origin() {
                    Some(origin) => (origin, true),
                    None => (self.edges[edge].definition.from.component.clone(), false),
                };
                if self.port_view(&producer).is_some()
                    && self.rereads(&producer)?
                    && (relay || routed || !self.catches_up(&producer, subscriber)?)
                {
                    waiting.insert(*edge);
                    origins.insert(*edge, producer);
                }
            }
        }
        let mut rereads: BTreeMap<ComponentId, Vec<(Arc<EdgeDelivery>, Option<Bytes>)>> =
            BTreeMap::new();
        {
            let mut switches = self.edge_switches();
            switches.bind_progress(subscriber, progress);
            if relay {
                let outputs: Vec<_> = self
                    .edges
                    .iter()
                    .filter(|(_, edge)| &edge.definition.from.component == subscriber)
                    .filter_map(|(edge, _)| switches.delivery(*edge))
                    .collect();
                for (_, delivery) in &incoming {
                    delivery.bind_forward(outputs.clone());
                }
            }
            for (edge, delivery) in &incoming {
                if !waiting.contains(edge) {
                    continue;
                }
                if let Some(delivered) = delivery.await_reread() {
                    rereads
                        .entry(origins[edge].clone())
                        .or_default()
                        .push((delivery.clone(), delivered));
                }
            }
            switches.set(subscriber, true);
        }
        for (producer, edges) in rereads {
            match self.port_view(&producer) {
                Some(port) => port.request_reread(subscriber.clone(), edges, owners.clone()),
                None => edges.iter().for_each(|(edge, _)| edge.abandon_reread()),
            }
        }
        self.refresh_port_views()
    }
}

#[cfg(test)]
#[path = "edge_delivery_tests.rs"]
mod tests;
