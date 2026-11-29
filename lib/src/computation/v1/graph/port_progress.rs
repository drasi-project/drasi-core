// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A producer's port progress view.
//!
//! A producer that binds its own port view
//! ([`QuerySourceProgress::port_view`]) is told, through that view, the
//! oldest position its active subscribers have saved and a reserved block of
//! change numbers for each output stream. A source receives the view through
//! its existing `source_progress` service; any other producer through its
//! recovery contract. The graph keeps the view:
//!
//! - Members come from the producer's edges, through stateless relays, to
//!   each subscriber that saves its input progress. A durable pipe counts as
//!   one member at the last change it stored; its subscribers read on from
//!   their own read positions.
//! - A member is `Recovering` while it runs but has not recovered its saved
//!   progress, `Active` once it has, and `Excluded` while it is stopped or
//!   failed. An excluded subscriber does not hold the producer's history.
//! - The confirmed position is the oldest saved position of the active
//!   members, by the producer's ordering rule or, without one, by its own
//!   numbering. It never moves while a member is recovering, and never moves
//!   backward.
//! - Every change is saved before it is published, so a crash never leaves
//!   the saved view behind what the producer has confirmed upstream. A view
//!   kept in a store is ready as soon as it is loaded, so after a crash the
//!   producer starts at once from its recorded position and never waits for
//!   a subscriber. A view without a store has no recorded position in a new
//!   process: it is ready once each subscriber has recovered or stopped, and
//!   from then on for the life of the process.
//! - Before a change numbered above the reserved floor is sent, the floor is
//!   moved [`RESERVATION`] above it and saved. After a crash, the producer
//!   numbers its changes above everything it sent before.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use bytes::Bytes;
use drasi_core::interface::SourceCheckpoint;
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, Notify};

use super::{ComputationGraph, GraphResult};
use crate::computation::v1::{
    producer_progress::GraphInputProgress, ChangeEnvelope, ComponentId, ComponentRole,
    ComponentState, InputPositionPolicy, OutputEnvelope, PortId, QuerySourceProgress,
    SourceProgressKey, SourceProgressSnapshot, StateMutation, StreamId,
};

/// The change numbers reserved above the highest one a producer has sent.
pub(super) const RESERVATION: u64 = 1 << 20;
const STORE_SCOPE: &str = "port-progress";
const STORE_KEY: &str = "view";
const STORE_VERSION: u32 = 1;
/// The least time between two saves of a view, so that a fast member does
/// not save the view once per change.
const SAVE_INTERVAL: Duration = Duration::from_millis(20);

/// One member as the view sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MemberState {
    /// Running, but its saved progress is not recovered yet.
    Recovering,
    /// Running with recovered progress, and its saved positions for the
    /// producer's keys.
    Active {
        checkpoints: BTreeMap<SourceProgressKey, SourceCheckpoint>,
        bootstrap_complete: bool,
    },
    /// Stopped by request or failed.
    Excluded,
}

/// What a view records. It is saved before it is published.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Recorded {
    /// The confirmed position for each of the producer's keys.
    pub(super) checkpoints: BTreeMap<SourceProgressKey, SourceCheckpoint>,
    pub(super) bootstrap_complete: bool,
    pub(super) reserved: BTreeMap<StreamId, u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct StoredView {
    version: u32,
    checkpoints: Vec<(SourceProgressKey, StoredCheckpoint)>,
    bootstrap_complete: bool,
    reserved: BTreeMap<StreamId, u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredCheckpoint {
    sequence: u64,
    position: Option<String>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(value: &str) -> anyhow::Result<Bytes> {
    anyhow::ensure!(
        value.len().is_multiple_of(2),
        "saved port view position is malformed"
    );
    (0..value.len())
        .step_by(2)
        .map(|index| {
            value
                .get(index..index + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or_else(|| anyhow::anyhow!("saved port view position is malformed"))
        })
        .collect::<anyhow::Result<Vec<_>>>()
        .map(Bytes::from)
}

impl Recorded {
    fn encode(&self) -> anyhow::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&StoredView {
            version: STORE_VERSION,
            checkpoints: self
                .checkpoints
                .iter()
                .map(|(key, checkpoint)| {
                    (
                        key.clone(),
                        StoredCheckpoint {
                            sequence: checkpoint.sequence,
                            position: checkpoint.source_position.as_deref().map(hex),
                        },
                    )
                })
                .collect(),
            bootstrap_complete: self.bootstrap_complete,
            reserved: self.reserved.clone(),
        })?)
    }

    fn decode(bytes: &[u8]) -> anyhow::Result<Self> {
        let stored: StoredView = serde_json::from_slice(bytes)?;
        anyhow::ensure!(
            stored.version == STORE_VERSION,
            "saved port view has an unknown version"
        );
        Ok(Self {
            checkpoints: stored
                .checkpoints
                .into_iter()
                .map(|(key, checkpoint)| {
                    Ok::<_, anyhow::Error>((
                        key,
                        SourceCheckpoint::new(
                            checkpoint.sequence,
                            checkpoint.position.as_deref().map(unhex).transpose()?,
                        ),
                    ))
                })
                .collect::<anyhow::Result<_>>()?,
            bootstrap_complete: stored.bootstrap_complete,
            reserved: stored.reserved,
        })
    }
}

/// Whether `event` is after `handled`: by the producer's ordering rule when
/// both have positions, otherwise by the producer's own numbering.
pub(super) fn is_after(
    policy: Option<&InputPositionPolicy>,
    event: &SourceCheckpoint,
    handled: &SourceCheckpoint,
) -> anyhow::Result<bool> {
    match (
        policy,
        event.source_position.as_deref(),
        handled.source_position.as_deref(),
    ) {
        (Some(policy), Some(event), Some(handled)) => policy.is_after(event, handled),
        _ => Ok(event.sequence > handled.sequence),
    }
}

/// The next record of a view from its members. `floors` are the highest
/// numbers any member reported for each stream, whatever its state.
pub(super) fn reduce(
    previous: &Recorded,
    policy: Option<&InputPositionPolicy>,
    members: &[MemberState],
    floors: &BTreeMap<StreamId, u64>,
) -> anyhow::Result<Recorded> {
    let mut next = previous.clone();
    for (stream, floor) in floors {
        let reserved = next.reserved.entry(stream.clone()).or_default();
        *reserved = (*reserved).max(*floor);
    }
    if members.contains(&MemberState::Recovering) {
        return Ok(next);
    }
    let mut oldest: BTreeMap<&SourceProgressKey, &SourceCheckpoint> = BTreeMap::new();
    for member in members {
        let MemberState::Active {
            checkpoints,
            bootstrap_complete,
        } = member
        else {
            continue;
        };
        next.bootstrap_complete |= *bootstrap_complete;
        for (key, checkpoint) in checkpoints {
            match oldest.get(key) {
                Some(current) if is_after(policy, checkpoint, current)? => {}
                _ => {
                    oldest.insert(key, checkpoint);
                }
            }
        }
    }
    for (key, oldest) in oldest {
        let forward = match previous.checkpoints.get(key) {
            Some(current) => !is_after(policy, current, oldest)?,
            None => true,
        };
        if forward {
            next.checkpoints.insert(key.clone(), oldest.clone());
        }
    }
    Ok(next)
}

/// A durable pipe's member: the last change it stored.
pub(super) struct JournalMember {
    stored: Mutex<Option<(SourceProgressKey, SourceCheckpoint)>>,
    changed: Arc<Notify>,
}

impl JournalMember {
    /// Called once the durable pipe accepted `envelope`.
    pub(super) fn stored(&self, envelope: &ChangeEnvelope) {
        let Ok(progress) = GraphInputProgress::from_envelope(envelope) else {
            return;
        };
        *self.stored.lock().unwrap_or_else(PoisonError::into_inner) = Some((
            progress.identity.clone(),
            SourceCheckpoint::new(progress.sequence, progress.position.clone()),
        ));
        self.changed.notify_one();
    }

    fn state(&self, keys: &[SourceProgressKey]) -> MemberState {
        MemberState::Active {
            checkpoints: self
                .stored
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .filter(|(key, _)| keys.contains(key))
                .cloned()
                .collect(),
            bootstrap_complete: false,
        }
    }
}

/// A subscriber member and whether it is switched off.
#[derive(Clone)]
pub(super) struct Subscriber {
    progress: Arc<QuerySourceProgress>,
    excluded: bool,
}

#[derive(Clone, Default)]
pub(super) struct Members {
    subscribers: BTreeMap<ComponentId, Subscriber>,
    journals: BTreeMap<usize, Arc<JournalMember>>,
}

struct Saved {
    loaded: bool,
    /// The view has a starting point: it is kept in a store, or every member
    /// was found running or stopped once in this process.
    settled: bool,
    persistent: bool,
    store: Option<ComponentState>,
    recorded: Recorded,
}

struct Inner {
    producer: ComponentId,
    view: Arc<QuerySourceProgress>,
    /// The keys its subscribers save its positions under: the ordering
    /// rule's, or without one, the producer's and each output stream's.
    keys: Vec<SourceProgressKey>,
    policy: Option<Arc<InputPositionPolicy>>,
    members: watch::Sender<Arc<Members>>,
    journals_changed: Arc<Notify>,
    saved: tokio::sync::Mutex<Saved>,
    /// A copy of the saved reservations, read on the hot path.
    reserved: Mutex<BTreeMap<StreamId, u64>>,
    /// The newest position sent on each port, with its logical number.
    sent: Mutex<BTreeMap<PortId, SourceCheckpoint>>,
    shutdown: watch::Sender<bool>,
    /// Holds each save between persisting and publishing, for crash tests.
    #[cfg(test)]
    hold: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
}

/// The graph's state for one producer's port view.
pub(super) struct PortView {
    inner: Arc<Inner>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drop for PortView {
    fn drop(&mut self) {
        self.inner.shutdown.send_replace(true);
        if let Some(task) = self
            .task
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }
}

impl PortView {
    fn new(
        producer: ComponentId,
        view: Arc<QuerySourceProgress>,
        role: ComponentRole,
        policy: Option<Arc<InputPositionPolicy>>,
        streams: &BTreeMap<PortId, StreamId>,
        journals_changed: Arc<Notify>,
    ) -> Self {
        let keys = match &policy {
            Some(policy) => vec![policy.key().clone()],
            None => (role == ComponentRole::Source)
                .then(|| SourceProgressKey::Source(producer.clone()))
                .into_iter()
                .chain(
                    streams
                        .values()
                        .map(|stream| SourceProgressKey::Stream(stream.clone())),
                )
                .collect(),
        };
        Self {
            inner: Arc::new(Inner {
                producer,
                view,
                keys,
                policy,
                members: watch::channel(Arc::new(Members::default())).0,
                journals_changed,
                saved: tokio::sync::Mutex::new(Saved {
                    loaded: false,
                    settled: false,
                    persistent: false,
                    store: None,
                    recorded: Recorded::default(),
                }),
                reserved: Mutex::new(BTreeMap::new()),
                sent: Mutex::new(BTreeMap::new()),
                shutdown: watch::channel(false).0,
                #[cfg(test)]
                hold: Mutex::new(None),
            }),
            task: Mutex::new(None),
        }
    }

    pub(super) fn view(&self) -> &Arc<QuerySourceProgress> {
        &self.inner.view
    }

    /// The member for one durable edge of this producer.
    pub(super) fn journal(&self) -> Arc<JournalMember> {
        Arc::new(JournalMember {
            stored: Mutex::new(None),
            changed: self.inner.journals_changed.clone(),
        })
    }

    fn set_members(&self, members: Members) {
        self.inner.view.set_subscribers(
            members
                .subscribers
                .iter()
                .map(|(id, member)| (id.clone(), member.progress.clone()))
                .collect(),
        );
        self.inner.members.send_replace(Arc::new(members));
    }

    /// Load the saved view and keep it from now on. The view is recovered
    /// once loaded; nothing waits for a subscriber.
    pub(super) async fn activate(&self) -> anyhow::Result<()> {
        self.inner.load().await?;
        let mut task = self.task.lock().unwrap_or_else(PoisonError::into_inner);
        if task.as_ref().is_none_or(|task| task.is_finished()) {
            let inner = self.inner.clone();
            *task = Some(tokio::spawn(async move { inner.run().await }));
        }
        Ok(())
    }

    /// Check one batch of emissions before it is sent. A change at a new
    /// position (after the last one sent, by the producer's ordering rule)
    /// must have a higher logical number than that one, so a producer whose
    /// numbering goes back fails clearly; a re-sent position is a repeat the
    /// edges drop. Numbers above the reserved floor move the floor, saved
    /// before the send.
    pub(super) async fn admit(
        &self,
        streams: &BTreeMap<PortId, StreamId>,
        emissions: &[OutputEnvelope],
    ) -> anyhow::Result<()> {
        let mut highest: BTreeMap<StreamId, u64> = BTreeMap::new();
        {
            let mut sent = self
                .inner
                .sent
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for emission in emissions {
                let Some(stream) = streams.get(&emission.port) else {
                    continue;
                };
                let progress = GraphInputProgress::from_envelope(&emission.envelope)?;
                let entry = highest.entry(stream.clone()).or_default();
                *entry = (*entry)
                    .max(emission.envelope.system().sequence())
                    .max(progress.sequence);
                let (Some(policy), Some(position)) = (&self.inner.policy, &progress.position)
                else {
                    continue;
                };
                if &progress.identity != policy.key() {
                    continue;
                }
                let next = SourceCheckpoint::new(progress.sequence, Some(position.clone()));
                let after = sent.get(&emission.port).and_then(|last| {
                    let handled = last.source_position.as_deref()?;
                    // Positions the rule cannot order start a new history.
                    policy
                        .is_after(position, handled)
                        .ok()
                        .map(|after| (after, last.sequence))
                });
                match after {
                    Some((false, _)) => {}
                    Some((true, last)) => {
                        anyhow::ensure!(
                            progress.sequence > last,
                            "producer {} numbered a new position {} on port {}, not above {}; \
                             its logical numbering must increase",
                            self.inner.producer,
                            progress.sequence,
                            emission.port,
                            last
                        );
                        sent.insert(emission.port.clone(), next);
                    }
                    None => {
                        sent.insert(emission.port.clone(), next);
                    }
                }
            }
        }
        for (stream, highest) in highest {
            let reserved = self
                .inner
                .reserved
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&stream)
                .copied()
                .unwrap_or(0);
            if highest > reserved {
                self.inner.reserve(&stream, highest).await?;
            }
        }
        Ok(())
    }

    /// A new activation of the producer may send its positions again.
    pub(super) fn restart(&self) {
        self.inner
            .sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

impl Inner {
    fn snapshot(&self, saved: &Saved) -> SourceProgressSnapshot {
        let recorded = &saved.recorded;
        // The reserved floor is the logical floor too, under the stream's key,
        // unless subscribers may save this producer's positions under that
        // key; it is always the transport floor.
        let mut checkpoints = recorded.checkpoints.clone();
        for (stream, reserved) in &recorded.reserved {
            let key = SourceProgressKey::Stream(stream.clone());
            if !self.keys.contains(&key) {
                checkpoints.insert(key, SourceCheckpoint::new(*reserved, None));
            }
        }
        SourceProgressSnapshot {
            ready: saved.settled,
            admitting: saved.settled,
            recovered: true,
            bootstrap_complete: recorded.bootstrap_complete,
            persistent: saved.persistent,
            reset_generation: 0,
            checkpoints,
            transport_sequences: recorded.reserved.clone(),
            failure: None,
        }
    }

    fn publish(&self, saved: &Saved) {
        *self.reserved.lock().unwrap_or_else(PoisonError::into_inner) =
            saved.recorded.reserved.clone();
        self.view.publish(self.snapshot(saved));
    }

    async fn load(&self) -> anyhow::Result<()> {
        let mut saved = self.saved.lock().await;
        if saved.loaded {
            return Ok(());
        }
        if let Some(provider) = self.view.port_store() {
            let store = ComponentState::open_scope(
                provider.as_ref(),
                STORE_SCOPE,
                self.view.graph_id(),
                &self.producer,
            )
            .await?;
            if let Some(bytes) = store.get(STORE_KEY).await? {
                saved.recorded = Recorded::decode(&bytes)?;
            }
            saved.store = Some(store);
            saved.persistent = !provider.is_volatile();
            saved.settled = true;
        }
        saved.loaded = true;
        self.publish(&saved);
        Ok(())
    }

    /// Save `next`, then publish it.
    async fn save(&self, saved: &mut Saved, next: Recorded) -> anyhow::Result<()> {
        if let Some(store) = &saved.store {
            store
                .commit(vec![StateMutation::put(STORE_KEY, next.encode()?)])
                .await?;
        }
        #[cfg(test)]
        {
            let hold = self
                .hold
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(hold) = hold {
                hold.acquire().await?.forget();
            }
        }
        saved.recorded = next;
        self.publish(saved);
        Ok(())
    }

    async fn reserve(&self, stream: &StreamId, highest: u64) -> anyhow::Result<()> {
        let mut saved = self.saved.lock().await;
        anyhow::ensure!(saved.loaded, "the producer's port view is not loaded");
        if saved
            .recorded
            .reserved
            .get(stream)
            .is_some_and(|reserved| highest <= *reserved)
        {
            return Ok(());
        }
        let mut next = saved.recorded.clone();
        next.reserved.insert(
            stream.clone(),
            highest
                .checked_add(RESERVATION)
                .ok_or_else(|| anyhow::anyhow!("producer change numbers exhausted"))?,
        );
        self.save(&mut saved, next).await
    }

    fn observe(&self, members: &Members) -> (Vec<MemberState>, BTreeMap<StreamId, u64>) {
        let mut states = Vec::new();
        let mut floors: BTreeMap<StreamId, u64> = BTreeMap::new();
        let mut floor = |stream: &StreamId, value: u64| {
            let entry = floors.entry(stream.clone()).or_default();
            *entry = (*entry).max(value);
        };
        let streams: BTreeSet<StreamId> = self
            .reserved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        for member in members.subscribers.values() {
            let snapshot = member.progress.snapshot();
            for (stream, sequence) in &snapshot.transport_sequences {
                floor(stream, *sequence);
            }
            let checkpoints: BTreeMap<_, _> = self
                .keys
                .iter()
                .filter_map(|key| Some((key.clone(), snapshot.checkpoints.get(key)?.clone())))
                .collect();
            for checkpoint in checkpoints.values() {
                for stream in &streams {
                    floor(stream, checkpoint.sequence);
                }
            }
            states.push(if member.excluded || snapshot.failure.is_some() {
                MemberState::Excluded
            } else if snapshot.ready {
                MemberState::Active {
                    checkpoints,
                    bootstrap_complete: snapshot.bootstrap_complete,
                }
            } else {
                MemberState::Recovering
            });
        }
        for journal in members.journals.values() {
            states.push(journal.state(&self.keys));
        }
        (states, floors)
    }

    async fn apply(&self, members: &Members) -> anyhow::Result<bool> {
        let (states, floors) = self.observe(members);
        let mut saved = self.saved.lock().await;
        let next = match reduce(&saved.recorded, self.policy.as_deref(), &states, &floors) {
            Ok(next) => next,
            // Positions the rule cannot order leave the view where it is.
            Err(error) => {
                log::warn!(
                    "port view of {} keeps its confirmed position: {error:#}",
                    self.producer
                );
                return Ok(false);
            }
        };
        // Without a store, the view has no starting point of its own in a new
        // process: it is ready once every member was found running with its
        // progress recovered, or stopped.
        let settled = !saved.settled && !states.contains(&MemberState::Recovering);
        if next == saved.recorded {
            if settled {
                saved.settled = true;
                self.publish(&saved);
            }
            return Ok(false);
        }
        saved.settled |= settled;
        self.save(&mut saved, next).await?;
        Ok(true)
    }

    async fn run(self: Arc<Self>) {
        let mut members = self.members.subscribe();
        let mut shutdown = self.shutdown.subscribe();
        loop {
            if *shutdown.borrow_and_update() {
                return;
            }
            let current = members.borrow_and_update().clone();
            // Subscribe before reading, so no update is missed.
            let mut updates: Vec<_> = current
                .subscribers
                .values()
                .map(|member| member.progress.subscribe())
                .collect();
            let journals = self.journals_changed.notified();
            tokio::pin!(journals);
            journals.as_mut().enable();
            match self.apply(&current).await {
                Ok(true) => {
                    tokio::select! {
                        biased;
                        _ = shutdown.changed() => return,
                        () = tokio::time::sleep(SAVE_INTERVAL) => {}
                    }
                }
                Ok(false) => {}
                Err(error) => {
                    log::error!("port view of {} cannot be saved: {error:#}", self.producer);
                    self.view.fail();
                    return;
                }
            }
            let changed = async {
                if updates.is_empty() {
                    futures::future::pending::<()>().await;
                }
                let _ = futures::future::select_all(
                    updates.iter_mut().map(|update| Box::pin(update.changed())),
                )
                .await;
            };
            tokio::select! {
                biased;
                _ = shutdown.changed() => return,
                result = members.changed() => if result.is_err() { return },
                () = changed => {}
                () = &mut journals => {}
            }
        }
    }
}

impl ComputationGraph {
    fn port_views(&self) -> std::sync::MutexGuard<'_, BTreeMap<ComponentId, Arc<PortView>>> {
        self.port_views
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The port view a producer binds, if any.
    pub(super) fn port_view(&self, producer: &ComponentId) -> Option<Arc<PortView>> {
        self.port_views().get(producer).cloned()
    }

    /// Bring every producer's port view up to date with the graph: create it
    /// for a producer that binds one, drop it for one that no longer does,
    /// and recompute its members from the edges and the switches.
    pub(super) fn refresh_port_views(&self) -> GraphResult<()> {
        let mut views = self.port_views();
        let mut current = BTreeMap::new();
        for (id, &index) in &self.ids {
            let contract = self.components[index].recovery_contract()?;
            let Some(view) = contract
                .replay_progress
                .filter(|view| view.is_port_view() && view.component_id() == id)
            else {
                continue;
            };
            let node = &self.nodes[index];
            let port = match views.remove(id) {
                Some(port) if Arc::ptr_eq(port.view(), &view) => port,
                // A replacement instance binds a new view; durable edges
                // moved to it keep their members.
                previous => {
                    let port = PortView::new(
                        id.clone(),
                        view,
                        node.role,
                        contract.consumer_positions,
                        &node.output_streams,
                        previous.as_ref().map_or_else(
                            || Arc::new(Notify::new()),
                            |previous| previous.inner.journals_changed.clone(),
                        ),
                    );
                    if let Some(previous) = previous {
                        port.inner
                            .members
                            .send_replace(previous.inner.members.borrow().clone());
                    }
                    Arc::new(port)
                }
            };
            current.insert(id.clone(), port);
        }
        *views = current;
        let views: Vec<_> = views.values().cloned().collect();
        for port in views {
            let mut members = Members {
                journals: port.inner.members.borrow().journals.clone(),
                ..Members::default()
            };
            let mut visited = BTreeSet::new();
            self.port_members(
                &port.inner.producer,
                false,
                &mut visited,
                &mut members.subscribers,
            )?;
            port.set_members(members);
        }
        Ok(())
    }

    /// Register a durable edge of a producer with a port view.
    pub(super) fn port_journal(
        &self,
        producer: &ComponentId,
        edge: usize,
    ) -> Option<Arc<JournalMember>> {
        let port = self.port_view(producer)?;
        let journal = port.journal();
        let mut members = (**port.inner.members.borrow()).clone();
        members.journals.insert(edge, journal.clone());
        port.inner.members.send_replace(Arc::new(members));
        Some(journal)
    }

    /// Forget a removed edge's durable member.
    pub(super) fn forget_port_journal(&self, edge: usize) {
        for port in self.port_views().values() {
            if port.inner.members.borrow().journals.contains_key(&edge) {
                let mut members = (**port.inner.members.borrow()).clone();
                members.journals.remove(&edge);
                port.inner.members.send_replace(Arc::new(members));
            }
        }
    }

    fn port_members(
        &self,
        from: &ComponentId,
        excluded: bool,
        visited: &mut BTreeSet<ComponentId>,
        found: &mut BTreeMap<ComponentId, Subscriber>,
    ) -> GraphResult<()> {
        if !visited.insert(from.clone()) {
            return Ok(());
        }
        for edge in self.edges.values() {
            if &edge.definition.from.component != from
                || self.snapshot.is_bootstrap_relationship(&edge.definition)
                || matches!(
                    edge.pipe,
                    super::DesiredPipe::Qos(_) | super::DesiredPipe::Retained(_)
                )
            {
                continue;
            }
            let to = &edge.definition.to.component;
            let Some(&index) = self.ids.get(to) else {
                continue;
            };
            let off = excluded || self.subscriber_is_off(to);
            let contract = self.components[index].recovery_contract()?;
            if let Some(progress) = contract
                .committed_progress
                .or(contract.volatile_input_progress)
            {
                let member = found.entry(to.clone()).or_insert(Subscriber {
                    progress,
                    excluded: off,
                });
                member.excluded &= off;
                continue;
            }
            if super::position_binding::is_stateless_relay(self, to)? {
                self.port_members(to, off, visited, found)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "port_progress_tests.rs"]
mod tests;
