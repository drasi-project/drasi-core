// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Per-edge delivery for volatile pipes.
//!
//! An edge is switched off while its subscriber is stopped or failed, as the
//! graph announces it, so the producer never waits for that subscriber. A
//! subscriber that a reconciliation stops only to start it again (a restart
//! or a replacement) keeps its edges on meanwhile, so nothing is skipped. A
//! subscriber's own readiness never switches an edge: that remains
//! backpressure. While an edge is on, it drops changes at or before the last
//! position it delivered, using the producer's ordering rule, so a re-emitted
//! range reaches no subscriber twice. Durable pipes keep their own read
//! positions and are not switched or filtered.
//!
//! A returning subscriber whose producer re-reads its live stream (and has
//! no paired provider that answers catch-up requests) waits for that re-read:
//! until its pin settles, another subscriber's re-read cannot start this
//! edge's replay. Once requested, the edge skips new changes until the
//! producer sends a position it already skipped.
//! A stateless relay keeps no progress of its own, so a start marker it
//! receives is passed on to the next change on each of its output edges.
//! When a subscriber behind a running relay waits for a re-read, the edges
//! into the relay already delivered what it missed: they pass that range of
//! the re-read on once more, and the relay's other output edges drop it.

use anyhow::Context as _;
use drasi_contracts::sync::MutexExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
};

use bytes::Bytes;

use crate::graph::{
    ChangeEnvelope, ComponentId, ControlMessage, Delivery, InputPositionPolicy,
    QuerySourceProgress, SourceProgressKey, StreamId,
};

/// The positions skipped while waiting for a re-read that an edge keeps
/// individually; beyond them it keeps only their range.
const AWAITED_POSITIONS: usize = 4096;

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

#[derive(Default, PartialEq, Eq)]
enum Reread {
    #[default]
    Idle,
    Recovering,
    Requested,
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
    reread: Reread,
    /// Last position of a sibling's replay seen before our pin settled.
    sibling_replay: Option<Bytes>,
    /// Wait for the re-read if the edge skipped changes when it is next
    /// switched on: decided then, so no change skipped before is missed.
    await_on_resume: bool,
    /// The first and last positions skipped while waiting for the re-read,
    /// after those skipped while the edge was off.
    awaited: Option<(Bytes, Bytes)>,
    /// Each position skipped while waiting, up to [`AWAITED_POSITIONS`]:
    /// the start marker then names the last one before the re-read's first
    /// change, which the subscriber's own saved position may already cover.
    awaited_positions: Option<Vec<Bytes>>,
    /// For a stateless relay's input: the relay's output edges, which carry
    /// a start marker this edge receives on to the relay's subscribers.
    forward: Vec<Arc<EdgeDelivery>>,
    /// A start marker passed on from a stateless relay's input, for the next
    /// change sent on this edge.
    relayed: Option<(Arc<InputPositionPolicy>, Bytes)>,
    /// For an edge into a stateless relay: re-reads to pass on again for
    /// subscribers behind the relay, by subscriber.
    replays: BTreeMap<ComponentId, Replay>,
}

/// A re-read an edge into a stateless relay passes on again: the positions
/// after `after` through `through`, the last this edge delivered before the
/// re-read began.
struct Replay {
    after: Option<Bytes>,
    through: Bytes,
    began: bool,
}

pub(super) struct EdgeDelivery {
    on: AtomicBool,
    /// Whether the edge has a relay route, read on the hot path.
    routed: AtomicBool,
    /// Whether a relayed start marker is pending, read on the hot path.
    relayed: AtomicBool,
    /// Whether the edge skipped a change since it was last switched off.
    skipped_off: AtomicBool,
    /// Removed from the graph: nothing more is handled through it.
    retired: AtomicBool,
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
            skipped_off: AtomicBool::new(false),
            retired: AtomicBool::new(false),
            switched_off: tokio::sync::Notify::new(),
            state: Mutex::new(State::default()),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock_recover()
    }

    pub(super) fn is_on(&self) -> bool {
        self.on.load(Ordering::Acquire)
    }

    /// Switch the edge; switching it back on returns whether it skipped a
    /// change while it was off. Skips record under the same lock, so the
    /// answer covers every change the producer skipped before the switch.
    fn switch(&self, on: bool) -> bool {
        let mut state = self.state();
        let was = self.on.swap(on, Ordering::AcqRel);
        let mut skipped = false;
        if was && !on {
            self.skipped_off.store(false, Ordering::Release);
            state.reread = Reread::Idle;
            state.sibling_replay = None;
            state.awaited_positions = None;
            if let Some((_, last)) = state.awaited.take() {
                if let Some((_, through)) = &mut state.skipped {
                    *through = last;
                }
            }
            self.switched_off.notify_waiters();
        } else if !was && on {
            skipped = self.skipped_off.load(Ordering::Acquire);
            state.resumed = state.skipped.is_some();
            if std::mem::take(&mut state.await_on_resume) && state.resumed {
                state.reread = Reread::Recovering;
            }
        }
        skipped
    }

    /// Before the edge is switched back on: wait for the producer's re-read
    /// if the edge has skipped changes by then.
    pub(super) fn await_reread_on_resume(&self) {
        let mut state = self.state();
        state.await_on_resume = !self.is_on();
    }

    /// After the edge was switched back on: whether it waits for the
    /// producer's re-read. Returns the last position the edge delivered
    /// (`Some(None)` when it delivered none), or `None` when it skipped
    /// nothing.
    pub(super) fn awaits_reread(&self) -> Option<Option<Bytes>> {
        let mut state = self.state();
        state.await_on_resume = false;
        (state.reread != Reread::Idle).then(|| state.high_water.clone())
    }

    /// What the edge skipped while it was off and has not delivered since.
    fn skipped(&self) -> Option<Skipped> {
        let state = self.state();
        let mut skipped = state.skipped.clone()?;
        if let Some((_, last)) = &state.awaited {
            skipped.1 = last.clone();
        }
        Some((state.policy.clone()?, skipped))
    }

    /// Take on what a replaced edge skipped.
    fn inherit_skipped(&self, policy: Arc<InputPositionPolicy>, skipped: (Bytes, Bytes)) {
        let mut state = self.state();
        state.policy = Some(policy);
        state.skipped = Some(skipped);
    }

    pub(super) fn request_reread(&self) {
        let mut state = self.state();
        if state.reread == Reread::Recovering {
            state.reread = Reread::Requested;
        }
    }

    /// Stop waiting for a re-read that will not come; the next change decides
    /// the start marker as usual.
    pub(super) fn abandon_reread(&self) {
        let mut state = self.state();
        state.reread = Reread::Idle;
        state.sibling_replay = None;
    }

    pub(super) fn is_awaiting(&self) -> bool {
        self.state().reread != Reread::Idle
    }

    /// On an edge into a stateless relay, pass on again the re-read that
    /// `subscriber` behind the relay waits for: the positions after `after`
    /// through the last this edge delivered.
    pub(super) fn open_replay(&self, subscriber: &ComponentId, after: Option<Bytes>) {
        let mut state = self.state();
        if let Some(through) = state.high_water.clone() {
            state.replays.insert(
                subscriber.clone(),
                Replay {
                    after,
                    through,
                    began: false,
                },
            );
        }
    }

    /// The re-read for `subscriber` will not come.
    pub(super) fn close_replay(&self, subscriber: &ComponentId) {
        self.state().replays.remove(subscriber);
    }

    /// Whether `position` belongs to a re-read this edge passes on again.
    /// Until the re-read begins, the producer's new changes extend it: the
    /// waiting subscriber skipped them too. A re-read that reached the last
    /// position it covers is complete.
    fn replay(state: &mut State, policy: &InputPositionPolicy, position: &Bytes) -> bool {
        if state.replays.is_empty() {
            return false;
        }
        let mut covered = false;
        state.replays.retain(|_, replay| {
            if policy.is_after(position, &replay.through).unwrap_or(false) {
                if !replay.began {
                    replay.through = position.clone();
                }
                return true;
            }
            let inside = replay
                .after
                .as_ref()
                .is_none_or(|after| policy.is_after(position, after).unwrap_or(false));
            if !inside {
                return true;
            }
            covered = true;
            replay.began = true;
            policy.is_after(&replay.through, position).unwrap_or(false)
        });
        covered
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

    /// Completes once the subscriber will not handle more of this edge's
    /// changes: the edge is off, so the subscriber is stopped or failed, or
    /// it was removed. A producer that confirms its output only once the
    /// subscriber has handled it stops waiting then, as it never waits for a
    /// stopped subscriber.
    pub(super) async fn released(&self) {
        loop {
            let notified = self.switched_off.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.is_on() || self.retired.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }

    fn retire(&self) {
        self.retired.store(true, Ordering::Release);
        self.switched_off.notify_waiters();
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
        if crate::graph::recovery::source_progress::fanned_out_on(envelope, &route.path) {
            return None;
        }
        let position =
            crate::graph::recovery::source_progress::position_origin(envelope, &route.path)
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
            if on {
                return Admission::Send {
                    marker: None,
                    start: false,
                };
            }
            // Under the lock a switch takes, as below.
            let _state = self.state();
            if self.is_on() {
                return Admission::Send {
                    marker: None,
                    start: false,
                };
            }
            self.skipped_off.store(true, Ordering::Release);
            return Admission::Skip;
        };
        let policy = &policy;
        let position = position.as_ref();
        let mut state = self.state();
        // A switch takes the state lock: read it again under the lock, so a
        // change is never recorded as skipped on an edge already back on.
        let on = self.is_on();
        if !on {
            self.skipped_off.store(true, Ordering::Release);
            Self::record_skip(&mut state, policy, position);
            return Admission::Skip;
        }
        let Some(position) = position else {
            return Admission::Send {
                marker: None,
                start: false,
            };
        };
        if state.reread != Reread::Idle {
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
                state.sibling_replay = None;
                if state.awaited.is_none() {
                    state.awaited_positions = Some(Vec::new());
                }
                match &mut state.awaited_positions {
                    Some(positions) if positions.len() < AWAITED_POSITIONS => {
                        positions.push(position.clone());
                    }
                    _ => state.awaited_positions = None,
                }
                state.awaited = Some(match state.awaited.take() {
                    Some((first, _)) => (first, position.clone()),
                    None => (position.clone(), position.clone()),
                });
                return Admission::Skip;
            }
            // A sibling's replay may still be moving forward when our pin
            // settles. Wait for a fresh rewind, or the first missed change.
            let continuing = state.sibling_replay.as_ref().is_some_and(|last| {
                policy.is_after(position, last).unwrap_or(false)
                    && state
                        .skipped
                        .as_ref()
                        .is_some_and(|(first, _)| policy.is_after(position, first).unwrap_or(false))
            });
            if state.reread == Reread::Recovering || continuing {
                state.sibling_replay = Some(position.clone());
                return Admission::Skip;
            }
            state.sibling_replay = None;
            state.reread = Reread::Idle;
            // The subscriber's own progress drops what it already has.
            state.high_water = None;
        }
        let replay = Self::replay(&mut state, policy, position);
        match Self::decide(&state, policy, position, envelope, replay) {
            Ok(admission) => admission,
            // Positions the rule cannot order, such as those of a new source
            // binding after a reset, start a new history on this edge; the
            // subscriber's own input progress still checks them.
            Err(error) => {
                log::warn!(
                    "edge repeat filter restarts after an unordered position: {chain_error}",
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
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
        replay: bool,
    ) -> anyhow::Result<Admission> {
        if let Some(high_water) = &state.high_water {
            if !replay && !policy.is_after(position, high_water)? {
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
            .context("a resumed edge has skipped changes")?;
        // A producer that re-reads from the first skipped change, or
        // earlier, delivers everything it skipped.
        let mut marker = policy.is_after(position, first)?.then(|| through.clone());
        // So does a re-read that starts at or before the first change
        // skipped while waiting for it. Otherwise the subscriber must already
        // hold the last change skipped before the re-read's first.
        if let Some((first, last)) = &state.awaited {
            if policy.is_after(position, first)? {
                let mut before = None;
                for skipped in state.awaited_positions.iter().flatten() {
                    if policy.is_after(position, skipped)?
                        && before.is_none_or(|current: &Bytes| {
                            policy.is_after(skipped, current).unwrap_or(true)
                        })
                    {
                        before = Some(skipped);
                    }
                }
                let awaited = before.unwrap_or(last).clone();
                marker = Some(match marker {
                    Some(through) if policy.is_after(&through, &awaited)? => through,
                    _ => awaited,
                });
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
        let Some((policy, Some(position))) = self.locate(policy, envelope) else {
            return;
        };
        let mut state = self.state();
        // A re-read passed on again never lowers the last delivery.
        let raised = state
            .high_water
            .as_ref()
            .is_none_or(|current| policy.is_after(&position, current).unwrap_or(true));
        if raised {
            // A change admitted before a re-read was requested is delivered
            // after it: the waiting subscriber skipped it too.
            for replay in state.replays.values_mut() {
                if !replay.began && policy.is_after(&position, &replay.through).unwrap_or(false) {
                    replay.through = position.clone();
                }
            }
            state.high_water = Some(position);
        }
        if start {
            state.resumed = false;
            state.skipped = None;
            state.awaited = None;
            state.awaited_positions = None;
        }
    }

    fn record_skip(state: &mut State, policy: &Arc<InputPositionPolicy>, position: Option<&Bytes>) {
        let Some(position) = position else {
            return;
        };
        // A change it already delivered or skipped, sent again by a re-read
        // for another subscriber, is not missed again.
        let repeat = |bound: &Bytes| !policy.is_after(position, bound).unwrap_or(true);
        if state.high_water.as_ref().is_some_and(repeat)
            || state.skipped.as_ref().is_some_and(|(_, last)| repeat(last))
        {
            return;
        }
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
    /// Subscribers a reconciliation stops only to start them again (a
    /// restart or a replacement): their edges stay on, so what their
    /// producers send meanwhile waits in the pipes for them.
    held: BTreeSet<ComponentId>,
    /// What a removed edge skipped, by subscriber and producer, for the edge
    /// that replaces it.
    retired: BTreeMap<(ComponentId, ComponentId), Skipped>,
}

/// The changes an edge skipped while it was off, by its ordering rule.
type Skipped = (Arc<InputPositionPolicy>, (Bytes, Bytes));

impl Switches {
    pub(super) fn install(
        &mut self,
        edge: usize,
        subscriber: &ComponentId,
        delivery: Arc<EdgeDelivery>,
    ) {
        let _ = delivery.switch(!self.off.contains(subscriber));
        self.edges.insert(edge, (subscriber.clone(), delivery));
    }

    #[cfg(test)]
    pub(super) fn remove(&mut self, edge: usize) {
        self.edges.remove(&edge);
    }

    /// Install the edge that replaces a removed one from `producer`: it
    /// inherits what that edge skipped, so the subscriber is still caught
    /// up on it.
    fn install_replacement(
        &mut self,
        edge: usize,
        subscriber: &ComponentId,
        producer: &ComponentId,
        delivery: Arc<EdgeDelivery>,
    ) {
        if let Some((policy, skipped)) =
            self.retired.remove(&(subscriber.clone(), producer.clone()))
        {
            delivery.inherit_skipped(policy, skipped);
        }
        self.install(edge, subscriber, delivery);
    }

    /// Remove an edge from `producer`, keeping what it skipped for a
    /// replacement.
    fn retire(&mut self, edge: usize, producer: &ComponentId) {
        if let Some((subscriber, delivery)) = self.edges.remove(&edge) {
            delivery.retire();
            let key = (subscriber, producer.clone());
            match delivery.skipped() {
                Some(skipped) => {
                    self.retired.insert(key, skipped);
                }
                None => {
                    self.retired.remove(&key);
                }
            }
        }
    }

    pub(super) fn forget(&mut self, subscriber: &ComponentId) {
        self.off.remove(subscriber);
        self.held.remove(subscriber);
        self.retired.retain(|(owner, _), _| owner != subscriber);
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

    /// Keep `subscriber`'s edges on through its stops until released.
    pub(super) fn hold(&mut self, subscriber: ComponentId) {
        self.held.insert(subscriber);
    }

    /// End the hold of `subscriber`; whether it was held.
    pub(super) fn release(&mut self, subscriber: &ComponentId) -> bool {
        self.held.remove(subscriber)
    }

    /// Switch on a starting subscriber's edges, or off a stopped one's
    /// unless it is held; whether they were switched.
    pub(super) fn switch(&mut self, subscriber: &ComponentId, on: bool) -> bool {
        if !on && self.held.contains(subscriber) {
            return false;
        }
        let _ = self.set(subscriber, on);
        true
    }

    /// Switch `subscriber`'s edges; switching them on returns whether any
    /// skipped a change while it was off.
    pub(super) fn set(&mut self, subscriber: &ComponentId, on: bool) -> bool {
        if on {
            self.off.remove(subscriber);
        } else {
            self.off.insert(subscriber.clone());
        }
        let mut skipped = false;
        for (owner, delivery) in self.edges.values() {
            if owner == subscriber {
                skipped |= delivery.switch(on);
            }
        }
        skipped
    }
}

impl super::Graph {
    fn edge_switches(&self) -> MutexGuard<'_, Switches> {
        self.edge_switches.lock_recover()
    }

    pub(super) fn install_edge_delivery(
        &self,
        edge: usize,
        subscriber: &ComponentId,
        producer: &ComponentId,
        delivery: Arc<EdgeDelivery>,
    ) {
        self.edge_switches()
            .install_replacement(edge, subscriber, producer, delivery);
    }

    pub(super) fn remove_edge_delivery(&self, edge: usize, producer: &ComponentId) {
        self.edge_switches().retire(edge, producer);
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
    /// stops holding its producers' port views. A stop of a held subscriber
    /// leaves its edges on.
    pub(super) fn switch_subscriber(&self, subscriber: &ComponentId, on: bool) {
        if !self.edge_switches().switch(subscriber, on) {
            return;
        }
        if !on {
            for port in self.port_views().values() {
                port.release_reread(subscriber);
            }
        }
        if let Err(error) = self.refresh_port_views() {
            log::error!("port views were not refreshed after switching {subscriber}: {error}");
        }
    }

    /// Keep the edges of `subscribers` on while a reconciliation stops them
    /// to start them again.
    pub(super) fn hold_subscribers(&self, subscribers: impl IntoIterator<Item = ComponentId>) {
        let mut switches = self.edge_switches();
        for subscriber in subscribers {
            switches.hold(subscriber);
        }
    }

    /// End the hold of `subscribers`; each that is not running or starting
    /// again (a failed or deferred start) is switched off as its stop was.
    pub(super) fn release_subscribers(
        &self,
        subscribers: &BTreeSet<ComponentId>,
        running: impl Fn(&ComponentId) -> bool,
    ) {
        let stopped: Vec<_> = subscribers
            .iter()
            .filter(|subscriber| !running(subscriber))
            .collect();
        let released: Vec<_> = {
            let mut switches = self.edge_switches();
            subscribers
                .iter()
                .filter(|subscriber| switches.release(subscriber))
                .filter(|subscriber| stopped.contains(subscriber))
                .cloned()
                .collect()
        };
        for subscriber in released {
            self.switch_subscriber(&subscriber, false);
        }
    }

    /// End the hold of a failed subscriber.
    pub(super) fn release_failed_subscriber(&self, subscriber: &ComponentId) {
        self.edge_switches().release(subscriber);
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
    ///
    /// Returns whether its edges skipped a change while it was stopped, as
    /// of the moment they are switched on: a producer may skip a change up
    /// to that moment, so an earlier answer could miss it.
    pub(super) fn start_subscriber(
        &self,
        subscriber: &ComponentId,
        progress: Option<Arc<QuerySourceProgress>>,
    ) -> super::GraphResult<bool> {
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
        let mut relay_inputs = BTreeMap::new();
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
                    if routed {
                        // The relay keeps running: the edges into it pass
                        // the re-read on.
                        relay_inputs.insert(
                            *edge,
                            self.relay_inputs(
                                &self.edges[edge].definition.from.component,
                                &producer,
                                &mut BTreeSet::new(),
                            )?,
                        );
                    }
                    waiting.insert(*edge);
                    origins.insert(*edge, producer);
                }
            }
        }
        type Waiting = Vec<(Arc<EdgeDelivery>, Option<Bytes>)>;
        let mut rereads: BTreeMap<ComponentId, (Waiting, Waiting)> = BTreeMap::new();
        let missed;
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
                if waiting.contains(edge) {
                    delivery.await_reread_on_resume();
                }
            }
            missed = switches.set(subscriber, true);
            for (edge, delivery) in &incoming {
                if !waiting.contains(edge) {
                    continue;
                }
                if let Some(delivered) = delivery.awaits_reread() {
                    let (edges, upstream) = rereads.entry(origins[edge].clone()).or_default();
                    for input in relay_inputs.get(edge).into_iter().flatten() {
                        if let Some(input) = switches.delivery(*input) {
                            upstream.push((input, delivered.clone()));
                        }
                    }
                    edges.push((delivery.clone(), delivered));
                }
            }
        }
        for (producer, (edges, upstream)) in rereads {
            match self.port_view(&producer) {
                Some(port) => {
                    port.request_reread(subscriber.clone(), edges, upstream, owners.clone())
                }
                None => edges.iter().for_each(|(edge, _)| edge.abandon_reread()),
            }
        }
        self.refresh_port_views()?;
        Ok(missed)
    }

    /// The edges from `origin` into the stateless relay `relay`, directly or
    /// through other stateless relays.
    fn relay_inputs(
        &self,
        relay: &ComponentId,
        origin: &ComponentId,
        seen: &mut BTreeSet<ComponentId>,
    ) -> super::GraphResult<Vec<usize>> {
        let mut found = Vec::new();
        if !seen.insert(relay.clone()) {
            return Ok(found);
        }
        for (index, edge) in &self.edges {
            if &edge.definition.to.component != relay {
                continue;
            }
            let from = &edge.definition.from.component;
            if from == origin {
                found.push(*index);
            } else if super::position_binding::is_stateless_relay(self, from)? {
                let above = self.relay_inputs(from, origin, seen)?;
                if !above.is_empty() {
                    found.push(*index);
                    found.extend(above);
                }
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests;
