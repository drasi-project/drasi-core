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
//! - A re-read request pins the view. A returning subscriber whose edges
//!   skipped changes, of a producer that re-reads its live stream and has no
//!   paired provider answering catch-up requests, waits on those edges for
//!   the re-read. Once the subscriber has recovered, the confirmed position
//!   moves back to the older of its saved position and the last change its
//!   edges delivered (the only time it moves backward), and the view's
//!   `reread_generation` increases. The producer re-reads from there; every edge drops what it
//!   already delivered, so siblings see no repeats. The pin is released when
//!   the waiting edges have received the re-read, or when the subscriber
//!   stops. Several pins take the oldest position.
//! - While no running subscriber holds the producer's history (every member
//!   is stopped or failed, or there is none), the view says so
//!   (`history_unheld`). The producer then keeps history beyond the
//!   confirmed position only up to its own configured limit, releases the
//!   oldest beyond it and records the loss, so a subscriber that returns
//!   behind it takes a new snapshot or fails. Writes to the producer never
//!   fail because of retained history.

use drasi_contracts::sync::MutexExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use bytes::Bytes;
use drasi_core::interface::SourceCheckpoint;
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, Notify};

use super::{edge_delivery::EdgeDelivery, Graph, GraphResult};
use crate::graph::{
    recovery::producer_progress::GraphInputProgress, ChangeEnvelope, ComponentId, ComponentRole,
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
    /// The incarnation the graph assigned each durable output stream at its
    /// first start, kept across restarts.
    pub(super) incarnations: BTreeMap<StreamId, u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct StoredView {
    version: u32,
    checkpoints: Vec<(SourceProgressKey, StoredCheckpoint)>,
    bootstrap_complete: bool,
    reserved: BTreeMap<StreamId, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    incarnations: BTreeMap<StreamId, u64>,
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
            incarnations: self.incarnations.clone(),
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
            incarnations: stored.incarnations,
        })
    }
}

/// Whether `event` is after `handled`: by the producer's ordering rule when
/// both have positions, otherwise by the producer's own numbering.
pub(in crate::graph) fn is_after(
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

/// A member's saved position for `key` of `producer`: the oldest of its
/// entry for the producer's direct edge and its entry for each path through
/// stateless relays numbered like `key`, each of which advances at its own
/// rate. With an ordering rule every path keeps the rule's positions; without
/// one, `bases` says which of the producer's keys each path is numbered like.
pub(super) fn oldest_entry(
    policy: Option<&InputPositionPolicy>,
    producer: &ComponentId,
    key: &SourceProgressKey,
    checkpoints: &BTreeMap<SourceProgressKey, SourceCheckpoint>,
    bases: &BTreeMap<Vec<StreamId>, SourceProgressKey>,
) -> Option<SourceCheckpoint> {
    let mut oldest = checkpoints.get(key).cloned();
    let folds = |path: &SourceProgressKey| match (policy, path) {
        (
            _,
            SourceProgressKey::Path {
                producer: owner, ..
            },
        ) if owner != producer => false,
        (Some(policy), SourceProgressKey::Path { .. }) => policy.key() == key,
        (None, SourceProgressKey::Path { streams, .. }) => bases.get(streams) == Some(key),
        _ => false,
    };
    for (path, saved) in checkpoints {
        if !folds(path) {
            continue;
        }
        let older = match &oldest {
            Some(current) => is_after(policy, current, saved).unwrap_or(true),
            None => true,
        };
        if older {
            oldest = Some(saved.clone());
        }
    }
    oldest
}

/// The next record of a view from its members. `floors` are the highest
/// numbers any member reported for each stream, whatever its state. `pins`
/// are re-read requests: positions the confirmed position moves back to.
pub(super) fn reduce(
    previous: &Recorded,
    policy: Option<&InputPositionPolicy>,
    members: &[MemberState],
    floors: &BTreeMap<StreamId, u64>,
    pins: &[SourceCheckpoint],
) -> anyhow::Result<Recorded> {
    let mut next = previous.clone();
    for (stream, floor) in floors {
        let reserved = next.reserved.entry(stream.clone()).or_default();
        *reserved = (*reserved).max(*floor);
    }
    if !members.contains(&MemberState::Recovering) {
        confirm(previous, policy, members, &mut next)?;
    }
    if let Some(policy) = policy {
        for pin in pins {
            let key = policy.key();
            let behind = match next.checkpoints.get(key) {
                Some(current) => is_after(Some(policy), current, pin)?,
                None => true,
            };
            if behind {
                next.checkpoints.insert(key.clone(), pin.clone());
            }
        }
    }
    Ok(next)
}

fn confirm(
    previous: &Recorded,
    policy: Option<&InputPositionPolicy>,
    members: &[MemberState],
    next: &mut Recorded,
) -> anyhow::Result<()> {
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
    Ok(())
}

/// A re-read the graph asked a producer for, on behalf of a returning
/// subscriber or a stateless relay whose edges skipped changes.
struct Pin {
    /// The component the re-read is for.
    switched: ComponentId,
    /// The edges waiting for the re-read.
    edges: Vec<Arc<EdgeDelivery>>,
    /// The edges into running stateless relays that pass the re-read on.
    upstream: Vec<(Arc<EdgeDelivery>, Option<Bytes>)>,
    /// The subscribers whose saved positions bound the re-read.
    owners: Vec<Arc<QuerySourceProgress>>,
    /// The last position each waiting edge delivered, if any.
    delivered: Vec<Option<Bytes>>,
    /// Where the producer re-reads after, once every owner has recovered.
    target: Option<SourceCheckpoint>,
}

impl Pin {
    fn abandon(&self) {
        for edge in &self.edges {
            edge.abandon_reread();
        }
        for (edge, _) in &self.upstream {
            edge.close_replay(&self.switched);
        }
    }

    /// Settle the target once every owner has recovered: the oldest of their
    /// saved positions and the edges' last deliveries. `None` while an owner
    /// is still recovering; `Some(None)` when there is nothing to re-read
    /// after.
    fn settle(
        &self,
        producer: &ComponentId,
        policy: &InputPositionPolicy,
        started_after: Option<&SourceCheckpoint>,
    ) -> Option<Option<SourceCheckpoint>> {
        let mut oldest: Option<SourceCheckpoint> = None;
        let mut older = |candidate: SourceCheckpoint| {
            let replace = match &oldest {
                Some(current) => is_after(Some(policy), current, &candidate).unwrap_or(false),
                None => true,
            };
            if replace {
                oldest = Some(candidate);
            }
        };
        for owner in &self.owners {
            let snapshot = owner.snapshot();
            if !snapshot.ready && snapshot.failure.is_none() {
                return None;
            }
            if let Some(saved) = oldest_entry(
                Some(policy),
                producer,
                policy.key(),
                &snapshot.checkpoints,
                &BTreeMap::new(),
            )
            .filter(|saved| saved.source_position.is_some())
            {
                older(saved);
            }
        }
        for delivered in &self.delivered {
            match delivered {
                Some(delivered) => older(SourceCheckpoint::new(0, Some(delivered.clone()))),
                // An edge that delivered nothing in this activation skipped
                // changes from its start.
                None => {
                    if let Some(started_after) = started_after {
                        older(started_after.clone());
                    }
                }
            }
        }
        Some(oldest)
    }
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
        *self.stored.lock_recover() = Some((
            progress.identity.clone(),
            SourceCheckpoint::new(progress.sequence, progress.position.clone()),
        ));
        self.changed.notify_one();
    }

    fn state(&self, keys: &[SourceProgressKey]) -> MemberState {
        MemberState::Active {
            checkpoints: self
                .stored
                .lock_recover()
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
    /// The confirmed position this activation of the producer started
    /// after: it sends every change after it in this activation.
    started_after: Mutex<Option<SourceCheckpoint>>,
    /// Re-read requests, by the component whose edges wait for them.
    pins: Mutex<BTreeMap<ComponentId, Pin>>,
    pins_changed: Notify,
    /// How many re-reads the producer was asked for (`reread_generation`).
    rereads: AtomicU64,
    /// No running member holds the producer's history (`history_unheld`).
    unheld: AtomicBool,
    /// A copy of the recorded confirmed positions, read by `observe`.
    confirmed: Mutex<BTreeMap<SourceProgressKey, SourceCheckpoint>>,
    /// Where each subscriber's relay path stood when it appeared without an
    /// entry the view can fold: the view holds there until the path saves
    /// its first position (and, without an ordering rule, until the path's
    /// changes say which key they are numbered like).
    path_starts: Mutex<PathStarts>,
    shutdown: watch::Sender<bool>,
    /// Holds each save between persisting and publishing, for crash tests.
    #[cfg(test)]
    hold: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
}

type PathStarts =
    BTreeMap<(ComponentId, Vec<StreamId>), BTreeMap<SourceProgressKey, SourceCheckpoint>>;

/// The graph's state for one producer's port view.
pub(super) struct PortView {
    inner: Arc<Inner>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drop for PortView {
    fn drop(&mut self) {
        self.inner.shutdown.send_replace(true);
        if let Some(task) = self.task.get_mut_recover().take() {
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
                started_after: Mutex::new(None),
                pins: Mutex::new(BTreeMap::new()),
                pins_changed: Notify::new(),
                rereads: AtomicU64::new(0),
                unheld: AtomicBool::new(false),
                confirmed: Mutex::new(BTreeMap::new()),
                path_starts: Mutex::new(BTreeMap::new()),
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
        let mut task = self.task.lock_recover();
        if task.as_ref().is_none_or(|task| task.is_finished()) {
            let inner = self.inner.clone();
            *task = Some(tokio::spawn(async move { inner.run().await }));
        }
        Ok(())
    }

    /// The incarnation kept for durable output `stream` in the view's store,
    /// saving `assign()` as it at the output's first start; `None` when the
    /// view is not kept in a persistent store.
    pub(super) async fn durable_incarnation(
        &self,
        stream: &StreamId,
        assign: impl FnOnce() -> u64,
    ) -> anyhow::Result<Option<u64>> {
        self.inner.load().await?;
        let mut saved = self.inner.saved.lock().await;
        if saved.store.is_none() || !saved.persistent {
            return Ok(None);
        }
        if let Some(incarnation) = saved.recorded.incarnations.get(stream) {
            return Ok(Some(*incarnation));
        }
        let incarnation = assign();
        let mut next = saved.recorded.clone();
        next.incarnations.insert(stream.clone(), incarnation);
        self.inner.save(&mut saved, next).await?;
        Ok(Some(incarnation))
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
            let mut sent = self.inner.sent.lock_recover();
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
                .lock_recover()
                .get(&stream)
                .copied()
                .unwrap_or(0);
            if highest > reserved {
                self.inner.reserve(&stream, highest).await?;
            }
        }
        Ok(())
    }

    /// Ask the producer to re-read for `switched`, whose `edges` wait for
    /// it. The `upstream` edges into running stateless relays pass it on
    /// after the given positions. Without an ordering rule there is nothing
    /// to re-read after.
    pub(super) fn request_reread(
        &self,
        switched: ComponentId,
        edges: Vec<(Arc<EdgeDelivery>, Option<Bytes>)>,
        upstream: Vec<(Arc<EdgeDelivery>, Option<Bytes>)>,
        owners: Vec<Arc<QuerySourceProgress>>,
    ) {
        let (edges, delivered): (Vec<_>, Vec<_>) = edges.into_iter().unzip();
        let pin = Pin {
            switched: switched.clone(),
            edges,
            upstream,
            owners,
            delivered,
            target: None,
        };
        if self.inner.policy.is_none() {
            pin.abandon();
            return;
        }
        {
            let mut pins = self.inner.pins();
            if let Some(previous) = pins.remove(&switched) {
                previous.abandon();
            }
            pins.insert(switched, pin);
        }
        self.inner.pins_changed.notify_one();
    }

    /// Release the re-read requested for `switched`, which stopped.
    pub(super) fn release_reread(&self, switched: &ComponentId) {
        if let Some(pin) = self.inner.pins().remove(switched) {
            pin.abandon();
            self.inner.pins_changed.notify_one();
        }
    }

    /// A new activation of the producer may send its positions again.
    pub(super) fn restart(&self) {
        self.inner.sent.lock_recover().clear();
    }

    /// Record the confirmed position the producer's new activation starts
    /// after, once the view is loaded.
    pub(super) fn record_start(&self) {
        let started_after = self.inner.policy.as_ref().and_then(|policy| {
            self.inner
                .view
                .snapshot()
                .checkpoints
                .get(policy.key())
                .cloned()
        });
        *self.inner.started_after.lock_recover() = started_after;
    }
}

impl Inner {
    fn pins(&self) -> std::sync::MutexGuard<'_, BTreeMap<ComponentId, Pin>> {
        self.pins.lock_recover()
    }

    /// Settle new pins, release those whose edges received the re-read, and
    /// return the positions the view is pinned at. Settling a pin asks the
    /// producer for a re-read.
    fn pinned_targets(&self) -> Vec<SourceCheckpoint> {
        let Some(policy) = &self.policy else {
            return Vec::new();
        };
        let mut requested = false;
        let mut pins = self.pins();
        pins.retain(|switched, pin| {
            if pin.target.is_none() {
                let started_after = self.started_after.lock_recover().clone();
                match pin.settle(&self.producer, policy, started_after.as_ref()) {
                    None => return true,
                    Some(None) => {
                        log::warn!(
                            "{switched} has no position {} can re-read after",
                            self.producer
                        );
                        pin.abandon();
                        return false;
                    }
                    Some(target) => {
                        // Arm this subscriber's route before publishing the request.
                        // Opening it earlier could consume a sibling's shorter replay.
                        for edge in &pin.edges {
                            edge.request_reread();
                        }
                        for (edge, after) in &pin.upstream {
                            edge.open_replay(switched, after.clone());
                        }
                        pin.target = target;
                        requested = true;
                    }
                }
                return true;
            }
            pin.edges.iter().any(|edge| edge.is_awaiting())
        });
        if requested {
            self.rereads.fetch_add(1, Ordering::AcqRel);
        }
        pins.values().filter_map(|pin| pin.target.clone()).collect()
    }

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
            reread_generation: self.rereads.load(Ordering::Acquire),
            history_unheld: self.unheld.load(Ordering::Acquire),
            checkpoints,
            transport_sequences: recorded.reserved.clone(),
            failure: None,
        }
    }

    fn publish(&self, saved: &Saved) {
        *self.reserved.lock_recover() = saved.recorded.reserved.clone();
        *self.confirmed.lock_recover() = saved.recorded.checkpoints.clone();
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
            saved.persistent = !provider.durability().is_volatile();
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
            let hold = self.hold.lock_recover().clone();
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
        let streams: BTreeSet<StreamId> = self.reserved.lock_recover().keys().cloned().collect();
        let mut starts = self.path_starts.lock_recover();
        let confirmed = self.confirmed.lock_recover().clone();
        let mut seen = BTreeSet::new();
        for (id, member) in &members.subscribers {
            let snapshot = member.progress.snapshot();
            // A relay path that has saved nothing yet holds the view where
            // it stood when the path appeared, so a crash cannot release
            // changes still on their way through the relay. So does a path
            // without an ordering rule whose numbering is not known yet.
            let mut bases = BTreeMap::new();
            let mut holds = Vec::new();
            for (streams, base) in member.progress.relayed_paths(&self.producer) {
                let key = SourceProgressKey::Path {
                    producer: self.producer.clone(),
                    streams: streams.clone(),
                };
                let start = (id.clone(), streams.clone());
                seen.insert(start.clone());
                if let Some(base) = base {
                    bases.insert(streams, base);
                    if snapshot.checkpoints.contains_key(&key) {
                        starts.remove(&start);
                        continue;
                    }
                }
                let held = starts.entry(start).or_default();
                if held.is_empty() {
                    *held = self
                        .keys
                        .iter()
                        .filter_map(|key| {
                            confirmed
                                .get(key)
                                .or_else(|| snapshot.checkpoints.get(key))
                                .map(|checkpoint| (key.clone(), checkpoint.clone()))
                        })
                        .collect();
                }
                holds.push(held.clone());
            }
            for (stream, sequence) in &snapshot.transport_sequences {
                floor(stream, *sequence);
            }
            let checkpoints: BTreeMap<_, _> = self
                .keys
                .iter()
                .filter_map(|key| {
                    let mut oldest = oldest_entry(
                        self.policy.as_deref(),
                        &self.producer,
                        key,
                        &snapshot.checkpoints,
                        &bases,
                    );
                    for held in holds.iter().filter_map(|held| held.get(key)) {
                        let older = match &oldest {
                            Some(current) => {
                                is_after(self.policy.as_deref(), current, held).unwrap_or(true)
                            }
                            None => true,
                        };
                        if older {
                            oldest = Some(held.clone());
                        }
                    }
                    Some((key.clone(), oldest?))
                })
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
        starts.retain(|start, _| seen.contains(start));
        for journal in members.journals.values() {
            states.push(journal.state(&self.keys));
        }
        (states, floors)
    }

    async fn apply(&self, members: &Members) -> anyhow::Result<bool> {
        let (states, floors) = self.observe(members);
        let requested = self.rereads.load(Ordering::Acquire);
        let pins = self.pinned_targets();
        let requested = self.rereads.load(Ordering::Acquire) != requested;
        let mut saved = self.saved.lock().await;
        let next = match reduce(
            &saved.recorded,
            self.policy.as_deref(),
            &states,
            &floors,
            &pins,
        ) {
            Ok(next) => next,
            // Positions the rule cannot order leave the view where it is.
            Err(error) => {
                log::warn!(
                    "port view of {} keeps its confirmed position: {chain_error}",
                    self.producer,
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
                return Ok(false);
            }
        };
        // Without a store, the view has no starting point of its own in a new
        // process: it is ready once every member was found running with its
        // progress recovered, or stopped.
        let settled = !saved.settled && !states.contains(&MemberState::Recovering);
        // Only a settled view can say nobody holds the history: a member
        // that has not recovered yet in a new process may still return.
        let unheld = (saved.settled || settled)
            && states.iter().all(|state| *state == MemberState::Excluded);
        let unheld_changed = self.unheld.swap(unheld, Ordering::AcqRel) != unheld;
        if next == saved.recorded {
            if settled || requested || unheld_changed {
                saved.settled |= settled;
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
            let pins = self.pins_changed.notified();
            tokio::pin!(pins);
            pins.as_mut().enable();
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
                    log::error!(
                        "port view of {} cannot be saved: {chain_error}",
                        self.producer,
                        chain_error = drasi_contracts::ErrorChain(&error)
                    );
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
                () = &mut pins => {}
            }
        }
    }
}

impl Graph {
    pub(super) fn port_views(
        &self,
    ) -> std::sync::MutexGuard<'_, BTreeMap<ComponentId, Arc<PortView>>> {
        self.port_views.lock_recover()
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
                        contract.subscriber_positions,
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

    /// The saved progress of the subscribers `from` reaches, directly or
    /// through stateless relays.
    pub(super) fn subscriber_owners(
        &self,
        from: &ComponentId,
    ) -> GraphResult<Vec<Arc<QuerySourceProgress>>> {
        let mut found = BTreeMap::new();
        self.port_members(from, false, &mut BTreeSet::new(), &mut found)?;
        Ok(found.into_values().map(|member| member.progress).collect())
    }

    /// Whether `subscriber` catches up with `producer` from history: its data
    /// binding carries a bootstrap lane from the producer, and the producer's coordination offer
    /// says its paired providers answer catch-up requests, and a provider
    /// paired through that offer serves the producer's bootstrap input.
    pub(super) fn catches_up(
        &self,
        producer: &ComponentId,
        subscriber: &ComponentId,
    ) -> GraphResult<bool> {
        let description =
            |id: &ComponentId| -> GraphResult<Option<super::super::ComponentDescription>> {
                match self.ids.get(id) {
                    Some(&index) => self.components[index].description(),
                    None => Ok(None),
                }
            };
        let Some(offer) = description(producer)?
            .and_then(|description| description.coordination)
            .filter(|offer| offer.catch_up)
        else {
            return Ok(false);
        };
        if !self.bootstraps_through_lane(producer, subscriber)? {
            return Ok(false);
        }
        for edge in self.edges.values() {
            if &edge.definition.to.component != producer
                || !self.snapshot.is_bootstrap_relationship(&edge.definition)
            {
                continue;
            }
            if description(&edge.definition.from.component)?.is_some_and(|provider| {
                provider
                    .bootstrap_output(&edge.definition.from.port)
                    .pairing
                    == Some(offer.protocol.clone())
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether `subscriber` keeps its input progress across a restart: it
    /// commits progress and provides `persistence`. A subscriber without it
    /// takes a new snapshot when it returns, so it never asks its producers
    /// to catch it up.
    fn commits_progress(&self, subscriber: usize) -> GraphResult<bool> {
        let component = &self.components[subscriber];
        Ok(component.recovery_contract()?.committed_progress.is_some()
            && component.declaration()?.is_none_or(|declaration| {
                declaration.claims().provides(
                    drasi_contracts::Capability::Persistence,
                    &drasi_contracts::Site::Component,
                )
            }))
    }

    /// Whether `subscriber` takes its state from `producer` through a
    /// bootstrap lane on their data edge, as `StateLane::resolve` decides: a
    /// subscriber with a seed of its own, or one that declines initial state
    /// on that edge, has none.
    fn bootstraps_through_lane(
        &self,
        producer: &ComponentId,
        subscriber: &ComponentId,
    ) -> GraphResult<bool> {
        let description = match self.ids.get(subscriber) {
            Some(&index) => self.components[index].description()?,
            None => None,
        };
        if description
            .as_ref()
            .is_some_and(|description| description.local_seed)
        {
            return Ok(false);
        }
        let declined = description
            .as_ref()
            .and_then(|description| description.upstream_initial_state);
        Ok(self.edges.values().any(|edge| {
            &edge.definition.from.component == producer
                && &edge.definition.to.component == subscriber
                && edge.policy.initial_state.or(declined) != Some(false)
                && super::state_lane::StateLane::for_edge(&self.snapshot, edge).is_some()
        }))
    }

    /// The bind-time catch-up check for a data edge from `producer` to
    /// `subscriber`. A subscriber that commits its input progress can come
    /// back behind the producer's port view, and must then be caught up:
    /// the producer re-reads its live stream, or the subscriber's bootstrap
    /// lane from the producer reaches a provider paired through the
    /// producer's coordination offer that answers catch-up from history.
    ///
    /// Every producer with a port view is checked: one that declares
    /// neither (`ComponentDescription::rereads`,
    /// `BootstrapCoordination::catch_up`) refuses such a subscriber. A
    /// provider that is not constructed yet counts as paired; its own edge
    /// is checked when it binds.
    pub(super) fn check_catch_up(
        &self,
        producer: &ComponentId,
        subscriber: &ComponentId,
    ) -> GraphResult<Result<(), drasi_contracts::Incompatibility>> {
        let (Some(&producer_index), Some(&subscriber_index)) =
            (self.ids.get(producer), self.ids.get(subscriber))
        else {
            return Ok(Ok(()));
        };
        let has_view = self.components[producer_index]
            .recovery_contract()?
            .replay_progress
            .is_some_and(|view| view.is_port_view() && view.component_id() == producer);
        let commits = self.commits_progress(subscriber_index)?;
        let Some(description) = self.components[producer_index].description()? else {
            return Ok(Ok(()));
        };
        if !has_view || !commits || description.rereads {
            return Ok(Ok(()));
        }
        let Some(offer) = description
            .coordination
            .as_ref()
            .filter(|offer| offer.catch_up)
        else {
            return Ok(Err(drasi_contracts::Incompatibility::CatchUpUnavailable));
        };
        let lane = self.bootstraps_through_lane(producer, subscriber)?;
        let mut paired = false;
        for edge in self.edges.values() {
            if &edge.definition.to.component != producer
                || !self.snapshot.is_bootstrap_relationship(&edge.definition)
            {
                continue;
            }
            let provider = match self.ids.get(&edge.definition.from.component) {
                Some(&index) => self.components[index].description()?,
                None => None,
            };
            paired |= provider.is_none_or(|provider| {
                provider
                    .bootstrap_output(&edge.definition.from.port)
                    .pairing
                    == Some(offer.protocol.clone())
            });
        }
        Ok(if lane && paired {
            Ok(())
        } else {
            Err(drasi_contracts::Incompatibility::CatchUpUnavailable)
        })
    }

    /// Whether `producer` re-reads its live stream when its port view moves
    /// backward, as it declares.
    pub(super) fn rereads(&self, producer: &ComponentId) -> GraphResult<bool> {
        let Some(&index) = self.ids.get(producer) else {
            return Ok(false);
        };
        Ok(self.components[index]
            .description()?
            .is_some_and(|description| description.rereads))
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
mod tests;
