// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! One activation's watch worker.
//!
//! The worker follows a kube-runtime watcher per target and reconciles every
//! observed object against [`Emitted`], the source's record of what it has
//! already emitted. Each Kubernetes event becomes at most one envelope
//! containing the object's node change and its relation changes, so a
//! subscriber never sees an object without its `OWNS` edges.
//!
//! Reconciliation is the same for the first list, a relist after a watch
//! expiry and a restart:
//!
//! - an object not emitted before is inserted with its relations;
//! - an object whose `resourceVersion` (or the mapping) changed replaces its
//!   node and inserts or deletes relations whose owners changed;
//! - when a target's list completes, every object emitted for that target but
//!   not listed is deleted;
//! - once every target has listed, objects of targets no longer configured
//!   are deleted (an object found by a new target is re-homed instead).
//!
//! [`Emitted`] changes only when an envelope is committed to the output
//! channel, which outlives the activation. Work that is read but not yet
//! committed when the source stops is simply reconciled again by the next
//! activation, so no change is lost or duplicated by a restart.

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use drasi_kubernetes_common::{
    clock, mapping, targets, ApiFailure, Mapper, MappingOptions, Owner, Selection, Target,
};
use drasi_plugin_sdk::continuous_model::{apply_operations, Rows};
use drasi_plugin_sdk::contracts::{
    runtime::{
        pause::PauseGate,
        reconnect::{reconnect_loop, Reconnect, ReconnectStatus, Reconnection},
        workers::{Shutdown, StopRequest},
    },
    sync::MutexExt,
    GraphChangeCodec, GraphProducerIdentity, GraphProducerProgress, OutputEnvelope, PortId,
    StreamId,
};
use drasi_plugin_sdk::contracts::{
    OutputCursor, OutputReadError, OutputSnapshot, SnapshotProvider,
};
use drasi_plugin_sdk::types::models::SourceChange;
use futures::stream::{BoxStream, SelectAll};
use futures::StreamExt;
use kube::api::DynamicObject;
use kube::runtime::watcher::{self, Event};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};

/// One output item: an envelope, or the failure that ended the activation.
pub(crate) type Item = Result<OutputEnvelope>;

/// What the source has emitted, by object UID. Owned by the component, so it
/// survives Stop and Start; it is volatile across process restarts.
#[derive(Debug, Default)]
pub(crate) struct Emitted {
    objects: HashMap<String, Known>,
    /// The mapping the current `epoch` was emitted with.
    mapping: Option<MappingOptions>,
    /// Increases when the mapping changes; objects of an older epoch are
    /// re-emitted when next listed.
    epoch: u64,
    /// The last committed output sequence.
    pub sequence: u64,
    rows: Rows,
    cursor: Option<OutputCursor>,
    ready: bool,
    active: bool,
    changed: Arc<Notify>,
}

impl Emitted {
    pub(crate) fn begin(&mut self, identity: GraphProducerIdentity) -> Result<()> {
        self.cursor = Some(OutputCursor::try_new(identity, self.sequence)?);
        self.ready = false;
        self.active = true;
        Ok(())
    }

    pub(crate) fn deactivate(&mut self) {
        self.active = false;
        self.ready = false;
        self.changed.notify_waiters();
    }
}

pub(crate) struct CurrentView(pub Arc<Mutex<Emitted>>);

#[async_trait]
impl SnapshotProvider for CurrentView {
    async fn snapshot(&self) -> Result<OutputSnapshot, OutputReadError> {
        let changed = self.0.lock_recover().changed.clone();
        loop {
            let notified = changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let emitted = self
                    .0
                    .lock_checked("Kubernetes current view")
                    .map_err(|error| OutputReadError::Failed(error.into()))?;
                if !emitted.active {
                    return Err(OutputReadError::NotReady(
                        "Kubernetes source is not running".into(),
                    ));
                }
                if emitted.ready {
                    let cursor = emitted.cursor.clone().ok_or_else(|| {
                        OutputReadError::invalid("Kubernetes current view has no cursor")
                    })?;
                    return OutputSnapshot::try_new(
                        cursor.clone(),
                        cursor.producer().component_id().to_string(),
                        GraphChangeCodec::schema().descriptor().clone(),
                        emitted.rows.clone(),
                    );
                }
            }
            notified.await;
        }
    }
}

#[derive(Debug, Clone)]
struct Known {
    kind: String,
    target: String,
    version: String,
    owners: BTreeSet<Owner>,
    epoch: u64,
}

enum Delta {
    Upsert(String, Known),
    Remove(String),
    Ready,
}

/// One Kubernetes event's changes and the record update that commits with
/// them.
struct Batch {
    changes: Vec<SourceChange>,
    delta: Delta,
}

fn lock(emitted: &Mutex<Emitted>) -> MutexGuard<'_, Emitted> {
    // Updates under this lock are infallible map mutations; a panic cannot
    // leave a half-applied externally committed record.
    emitted.lock_recover()
}

/// Everything one activation needs.
pub(crate) struct Activation {
    pub source: String,
    pub stream: StreamId,
    pub identity: GraphProducerIdentity,
    pub selection: Selection,
    pub client: kube::Client,
    pub targets: Vec<Target>,
    pub emitted: Arc<Mutex<Emitted>>,
    pub output: mpsc::Sender<Item>,
    pub gate: PauseGate,
    pub shutdown: StopRequest,
    pub reconnect_budget: Duration,
    pub activation_client: Arc<crate::credentials::ActivationClient>,
}

/// Reconciliation state of one activation.
struct Session {
    mapper: Mapper,
    /// `(key, kind)` of each target, by watcher index.
    targets: Vec<(String, String)>,
    emitted: Arc<Mutex<Emitted>>,
    /// UIDs listed so far while a target lists (between `Init` and `InitDone`).
    listing: Vec<Option<HashSet<String>>>,
    /// Targets whose first list of this activation completed.
    listed: Vec<bool>,
    orphans_settled: bool,
}

/// Commits batches to the output in order.
struct Committer {
    stream: StreamId,
    identity: GraphProducerIdentity,
    port: PortId,
    emitted: Arc<Mutex<Emitted>>,
}

type Watch = BoxStream<'static, Result<Event<DynamicObject>, ApiFailure>>;
type TaggedWatch = BoxStream<'static, (usize, Result<Event<DynamicObject>, ApiFailure>)>;

fn watch(client: kube::Client, target: &Target, selection: &Selection) -> Watch {
    let description = format!("watch {}", target.describe());
    watcher::watcher(target.api(client), targets::watcher_config(selection))
        .map(move |event| event.map_err(|error| ApiFailure::from_watcher(&description, error)))
        .boxed()
}

// Remove a failed watch after its first error. Recovery alone opens its
// replacement, so kube-runtime cannot retry outside the shared budget.
fn tagged(index: usize, stream: Watch) -> TaggedWatch {
    stream
        .scan(false, move |failed, event| {
            let next = if *failed {
                None
            } else {
                *failed = event.is_err();
                Some((index, event))
            };
            futures::future::ready(next)
        })
        .boxed()
}

fn watch_set(
    client: &kube::Client,
    targets: &[Target],
    selection: &Selection,
    mut replacement: Option<(usize, Watch)>,
) -> SelectAll<TaggedWatch> {
    let mut streams = SelectAll::new();
    for (index, target) in targets.iter().enumerate() {
        let stream = if replacement
            .as_ref()
            .is_some_and(|(selected, _)| *selected == index)
        {
            replacement.take().map(|(_, stream)| stream)
        } else {
            None
        }
        .unwrap_or_else(|| watch(client.clone(), target, selection));
        streams.push(tagged(index, stream));
    }
    streams
}

struct WatchRecovery<'a> {
    client: kube::Client,
    activation_client: &'a crate::credentials::ActivationClient,
    target: &'a Target,
    selection: &'a Selection,
    gate: &'a mut PauseGate,
    stream: Option<Watch>,
}

impl Reconnect for WatchRecovery<'_> {
    fn pause_gate(&mut self) -> &mut PauseGate {
        self.gate
    }
    fn is_transient(&self, error: &anyhow::Error) -> bool {
        error
            .downcast_ref::<ApiFailure>()
            .is_some_and(|error| !error.is_fatal())
            || error.is::<tokio::time::error::Elapsed>()
            || error
                .downcast_ref::<drasi_plugin_sdk::CredentialError>()
                .is_some_and(|error| error.is_retryable())
    }
    async fn disconnect(&mut self) {
        self.stream = None;
    }
    async fn reopen(&mut self) -> Result<()> {
        self.client = self.activation_client.connect().await?;
        let mut stream = watch(self.client.clone(), self.target, self.selection);
        let mut prefix = Vec::new();
        loop {
            let event = stream
                .next()
                .await
                .context("Kubernetes watch ended while reopening")??;
            let ready = !matches!(event, Event::Init);
            prefix.push(Ok(event));
            if ready {
                break;
            }
        }
        self.stream = Some(futures::stream::iter(prefix).chain(stream).boxed());
        Ok(())
    }
    // This plugin has no separately bound status endpoint.
    fn report(&mut self, _: ReconnectStatus) {}
}

impl Activation {
    /// Runs until Stop. A fatal API failure, or any unexpected error, is
    /// delivered through the output (and so through `next`), not returned:
    /// the component reports a processing failure once.
    pub(crate) async fn run(self) -> Result<()> {
        let output = self.output.clone();
        let mut shutdown = self.shutdown.clone();
        let emitted = self.emitted.clone();
        if let Err(error) = self.follow().await {
            lock(&emitted).deactivate();
            let error = drasi_kubernetes_common::errors::classify(error);
            log::error!("Kubernetes source stopped: {error:#}");
            tokio::select! {
                biased;
                _ = shutdown.requested() => {}
                _ = output.send(Err(error)) => {}
            }
            lock(&emitted).deactivate();
        }
        Ok(())
    }

    async fn follow(self) -> Result<()> {
        let Self {
            source,
            stream,
            identity,
            selection,
            mut client,
            targets,
            emitted,
            output,
            mut gate,
            mut shutdown,
            reconnect_budget,
            activation_client,
        } = self;
        let mapper = Mapper::new(&source, selection.mapping());
        {
            let mut record = lock(&emitted);
            if record.mapping.as_ref() != Some(mapper.options()) {
                if record.mapping.is_some() {
                    record.epoch += 1;
                }
                record.mapping = Some(mapper.options().clone());
            }
        }
        let mut streams = watch_set(&client, &targets, &selection, None);
        let mut session = Session {
            mapper,
            targets: targets
                .iter()
                .map(|target| (target.key(), target.kind.clone()))
                .collect(),
            emitted: emitted.clone(),
            listing: vec![None; targets.len()],
            listed: vec![false; targets.len()],
            orphans_settled: false,
        };
        let committer = Committer {
            stream,
            identity,
            port: PortId::output(),
            emitted,
        };
        let mut pending: VecDeque<Batch> = VecDeque::new();
        let mut renew_at = tokio::time::Instant::now() + activation_client.renewal_delay();
        loop {
            // A boundary: nothing read is half-handled. Pause is acknowledged
            // here and nothing more is read or committed until Resume.
            if !gate.wait_running().await || shutdown.is_requested() {
                break;
            }
            while pending
                .front()
                .is_some_and(|batch| batch.changes.is_empty())
            {
                if let Some(batch) = pending.pop_front() {
                    committer.apply(batch.delta);
                }
            }
            tokio::select! {
                biased;
                _ = shutdown.requested() => {}
                _ = gate.pause_requested() => {}
                _ = tokio::time::sleep_until(renew_at), if pending.is_empty() && activation_client.identity_bound() => {
                    let mut recovery = WatchRecovery {
                        client: client.clone(), activation_client: &activation_client,
                        target: targets.first().context("Kubernetes source has no targets")?,
                        selection: &selection, gate: &mut gate, stream: None,
                    };
                    tokio::select! {
                        biased;
                        _ = shutdown.requested() => break,
                        result = reconnect_loop(&mut recovery, anyhow!("Kubernetes credential refresh"),
                            Reconnection { database: "Kubernetes", budget: reconnect_budget, reopen_timeout: Duration::from_secs(10), deliberate: true }) => result?,
                    }
                    client = recovery.client;
                    streams = watch_set(&client, &targets, &selection,
                        Some((0,recovery.stream.context("renewed watch is missing")?)));
                    renew_at = tokio::time::Instant::now() + activation_client.renewal_delay();
                }
                permit = output.reserve(), if !pending.is_empty() => {
                    let permit = permit.map_err(|_| anyhow!("the source's output was dropped"))?;
                    if let Some(batch) = pending.pop_front() {
                        committer.commit(permit, batch)?;
                    }
                }
                event = streams.next(), if pending.is_empty() => match event {
                    Some((index, Ok(event))) => pending.extend(session.handle(index, event)),
                    Some((index, Err(failure))) => {
                        if failure.is_fatal() {
                            return Err(failure.into());
                        }
                        let expired = failure.is_expired();
                        let mut recovery = WatchRecovery {
                            client: client.clone(), activation_client: &activation_client, target: &targets[index], selection: &selection,
                            gate: &mut gate, stream: None,
                        };
                        let settings = Reconnection { database: "Kubernetes", budget: reconnect_budget,
                            reopen_timeout: Duration::from_secs(10), deliberate: expired };
                        tokio::select! {
                            biased;
                            _ = shutdown.requested() => break,
                            result = reconnect_loop(&mut recovery, failure.into(), settings) => result?,
                        }
                        client = recovery.client;
                        renew_at = tokio::time::Instant::now() + activation_client.renewal_delay();
                        streams = watch_set(&client, &targets, &selection,
                            Some((index,recovery.stream.context("reconnected watch is missing")?)));
                    }
                    None => return Err(anyhow!("every Kubernetes watch ended unexpectedly")),
                },
            }
        }
        if shutdown.current() == Shutdown::Drain {
            committer.drain(&output, pending)?;
        }
        Ok(())
    }
}

impl Session {
    fn handle(&mut self, index: usize, event: Event<DynamicObject>) -> Vec<Batch> {
        match event {
            Event::Init => {
                self.listing[index] = Some(HashSet::new());
                Vec::new()
            }
            Event::InitApply(object) => {
                if let (Ok(uid), Some(seen)) = (mapping::uid(&object), &mut self.listing[index]) {
                    seen.insert(uid.to_owned());
                }
                self.reconcile(index, &object).into_iter().collect()
            }
            Event::InitDone => self.finish_listing(index),
            Event::Apply(object) => self.reconcile(index, &object).into_iter().collect(),
            Event::Delete(object) => {
                let Ok(uid) = mapping::uid(&object) else {
                    return Vec::new();
                };
                let emitted = lock(&self.emitted);
                emitted
                    .objects
                    .get(uid)
                    .map(|known| self.delete(uid, known))
                    .into_iter()
                    .collect()
            }
        }
    }

    fn reconcile(&self, index: usize, object: &DynamicObject) -> Option<Batch> {
        let (key, kind) = &self.targets[index];
        let uid = match mapping::uid(object) {
            Ok(uid) => uid,
            Err(error) => {
                log::warn!("Kubernetes source skipped a {kind}: {error:#}");
                return None;
            }
        };
        let version = object.metadata.resource_version.clone().unwrap_or_default();
        let owners = self.mapper.owners(object);
        let emitted = lock(&self.emitted);
        let epoch = emitted.epoch;
        let known = emitted.objects.get(uid);
        if let Some(known) = known.filter(|known| known.version == version && known.epoch == epoch)
        {
            // Unchanged; a new target may only take ownership of it.
            return (known.target != *key).then(|| Batch {
                changes: Vec::new(),
                delta: Delta::Upsert(
                    uid.to_owned(),
                    Known {
                        target: key.clone(),
                        ..known.clone()
                    },
                ),
            });
        }
        let at = clock::observed_at();
        let node = match self.mapper.node(kind, object, at) {
            Ok(node) => node,
            Err(error) => {
                log::warn!("Kubernetes source skipped {kind} {uid}: {error:#}");
                return None;
            }
        };
        let relation = |owner: &Owner| self.mapper.relation(owner, kind, uid, at);
        let mut changes = Vec::new();
        match known {
            None => {
                changes.push(SourceChange::Insert { element: node });
                changes.extend(owners.iter().map(|owner| SourceChange::Insert {
                    element: relation(owner),
                }));
            }
            Some(known) => {
                changes.push(SourceChange::Replace { element: node });
                changes.extend(
                    known
                        .owners
                        .difference(&owners)
                        .map(|owner| self.mapper.delete_relation(&owner.uid, uid, at)),
                );
                for owner in &owners {
                    if !known.owners.contains(owner) {
                        changes.push(SourceChange::Insert {
                            element: relation(owner),
                        });
                    } else if known.epoch != epoch {
                        changes.push(SourceChange::Replace {
                            element: relation(owner),
                        });
                    }
                }
            }
        }
        Some(Batch {
            changes,
            delta: Delta::Upsert(
                uid.to_owned(),
                Known {
                    kind: kind.clone(),
                    target: key.clone(),
                    version,
                    owners,
                    epoch,
                },
            ),
        })
    }

    fn delete(&self, uid: &str, known: &Known) -> Batch {
        let at = clock::observed_at();
        let mut changes: Vec<SourceChange> = known
            .owners
            .iter()
            .map(|owner| self.mapper.delete_relation(&owner.uid, uid, at))
            .collect();
        changes.push(self.mapper.delete_node(&known.kind, uid, at));
        Batch {
            changes,
            delta: Delta::Remove(uid.to_owned()),
        }
    }

    /// A target's list completed: objects it no longer contains were deleted
    /// while unobserved. After the first list of every target, objects of
    /// targets that are no longer configured are deleted too.
    fn finish_listing(&mut self, index: usize) -> Vec<Batch> {
        let Some(seen) = self.listing[index].take() else {
            return Vec::new();
        };
        self.listed[index] = true;
        let key = &self.targets[index].0;
        let emitted = lock(&self.emitted);
        let mut batches: Vec<Batch> = emitted
            .objects
            .iter()
            .filter(|(uid, known)| known.target == *key && !seen.contains(*uid))
            .map(|(uid, known)| self.delete(uid, known))
            .collect();
        if !self.orphans_settled && self.listed.iter().all(|listed| *listed) {
            self.orphans_settled = true;
            let current: HashSet<&String> = self.targets.iter().map(|(key, _)| key).collect();
            batches.extend(
                emitted
                    .objects
                    .iter()
                    .filter(|(_, known)| !current.contains(&known.target))
                    .map(|(uid, known)| self.delete(uid, known)),
            );
            batches.push(Batch {
                changes: Vec::new(),
                delta: Delta::Ready,
            });
        }
        batches
    }
}

impl Committer {
    fn apply(&self, delta: Delta) {
        let mut emitted = lock(&self.emitted);
        match delta {
            Delta::Upsert(uid, known) => {
                emitted.objects.insert(uid, known);
            }
            Delta::Remove(uid) => {
                emitted.objects.remove(&uid);
            }
            Delta::Ready => {
                emitted.ready = true;
                emitted.changed.notify_waiters();
            }
        }
    }

    /// Encodes the batch under the next sequence, records it and hands it to
    /// the output, atomically with respect to the record.
    fn commit(&self, permit: mpsc::Permit<'_, Item>, batch: Batch) -> Result<()> {
        let mut emitted = lock(&self.emitted);
        let sequence = emitted
            .sequence
            .checked_add(1)
            .context("Kubernetes source sequence exhausted")?;
        let mut envelope = GraphChangeCodec::encode_changes(
            &batch.changes,
            self.stream.clone(),
            sequence,
            Some(chrono::Utc::now()),
        )?;
        GraphProducerProgress::annotate(&mut envelope, &self.identity, sequence)?;
        let mut rows = emitted.rows.clone();
        apply_operations(&mut rows, envelope.changes().operations())?;
        let cursor = OutputCursor::try_new(self.identity.clone(), sequence)?;
        emitted.sequence = sequence;
        emitted.rows = rows;
        emitted.cursor = Some(cursor);
        match batch.delta {
            Delta::Upsert(uid, known) => {
                emitted.objects.insert(uid, known);
            }
            Delta::Remove(uid) => {
                emitted.objects.remove(&uid);
            }
            Delta::Ready => {
                emitted.ready = true;
                emitted.changed.notify_waiters();
            }
        }
        permit.send(Ok(OutputEnvelope {
            execution_context: drasi_plugin_sdk::contracts::telemetry::ExecutionContext::current(),
            port: self.port.clone(),
            envelope,
        }));
        Ok(())
    }

    /// Commits already-read work while the output has room; the rest is
    /// reconciled by the next activation.
    fn drain(&self, output: &mpsc::Sender<Item>, pending: VecDeque<Batch>) -> Result<()> {
        for batch in pending {
            if batch.changes.is_empty() {
                self.apply(batch.delta);
                continue;
            }
            let Ok(permit) = output.try_reserve() else {
                break;
            };
            self.commit(permit, batch)?;
        }
        Ok(())
    }
}
