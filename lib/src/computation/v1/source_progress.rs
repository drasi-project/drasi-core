// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use super::{ComponentId, StreamId};
use drasi_core::interface::SourceCheckpoint;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tokio::sync::watch;

const MAX_INPUT_POSITION_BINDINGS: usize = 4096;

pub use drasi_contracts::{
    SourceProgressKey, SourceProgressProvider, SourceProgressSnapshot, SourceProgressUpdates,
    SourceProgressView,
};

/// Separates readable progress from proof of the actual local transaction owner.
/// An external provider never supplies that proof, even when its names match.
/// FFI adapters must retain the real owner on the host; Rust objects do not cross
/// the plugin boundary.
#[derive(Clone)]
pub enum SourceProgressReader {
    Local(Arc<QuerySourceProgress>),
    External(Arc<dyn SourceProgressProvider>),
}

impl From<Arc<QuerySourceProgress>> for SourceProgressReader {
    fn from(owner: Arc<QuerySourceProgress>) -> Self {
        Self::Local(owner)
    }
}

impl SourceProgressReader {
    /// A data-only view of this exact provider, without local ownership proof.
    pub fn read_only(&self) -> SourceProgressView {
        match self {
            Self::Local(owner) => SourceProgressView::new(owner.clone()),
            Self::External(provider) => SourceProgressView::new(provider.clone()),
        }
    }

    pub fn graph_id(&self) -> &str {
        match self {
            Self::Local(owner) => owner.graph_id(),
            Self::External(provider) => provider.graph_id(),
        }
    }

    pub fn component_id(&self) -> &ComponentId {
        match self {
            Self::Local(owner) => owner.component_id(),
            Self::External(provider) => provider.component_id(),
        }
    }

    pub fn local_owner(&self) -> Option<Arc<QuerySourceProgress>> {
        match self {
            Self::Local(owner) => Some(owner.clone()),
            Self::External(_) => None,
        }
    }

    /// Pair a source and initialization provider using the same actual handle,
    /// not independently constructed providers with matching identifiers.
    pub fn same_owner(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(left), Self::Local(right)) => Arc::ptr_eq(left, right),
            (Self::External(left), Self::External(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }

    pub fn snapshot(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        match self {
            Self::Local(owner) => Ok(owner.snapshot()),
            Self::External(provider) => provider.snapshot(),
        }
    }

    pub fn subscribe(&self) -> anyhow::Result<Box<dyn SourceProgressUpdates>> {
        match self {
            Self::Local(owner) => Ok(Box::new(owner.subscribe())),
            Self::External(provider) => provider.subscribe(),
        }
    }

    pub async fn wait_recovered(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        self.wait_for(|snapshot| snapshot.recovered).await
    }

    pub async fn wait_ready(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        self.wait_for(|snapshot| snapshot.ready).await
    }

    async fn wait_for(
        &self,
        predicate: impl Fn(&SourceProgressSnapshot) -> bool,
    ) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        let mut updates = self.subscribe()?;
        loop {
            let snapshot = updates.snapshot()?;
            if let Some(failure) = &snapshot.failure {
                anyhow::bail!("{failure}");
            }
            if predicate(&snapshot) {
                return Ok(snapshot);
            }
            updates.changed().await?;
        }
    }
}

struct InputPositionBinding {
    producer: super::ProducerBoundary,
    policy: Option<Arc<super::InputPositionPolicy>>,
    paths: BTreeSet<Vec<StreamId>>,
    /// Without an ordering rule: the producer's own key each relay path's
    /// numbering belongs to, learned from the path's changes.
    bases: BTreeMap<Vec<StreamId>, SourceProgressKey>,
}

/// Annotation the graph puts on every change a stateless relay derives from
/// one input after the first, with the relay's output stream as its value.
/// Those changes share their input's position and numbering, so they are
/// numbered by the relay itself, not counted on the producer's path.
pub(super) const RELAY_FANOUT: &str = "graph/relay-fanout";

/// Whether a relay on `path` (after the producer's own stream) derived this
/// change beside an earlier one from the same input.
pub(super) fn fanned_out_on(input: &super::ChangeEnvelope, path: &[StreamId]) -> bool {
    let relays = path.get(1..).unwrap_or_default();
    !relays.is_empty()
        && input.context().entries().any(|entry| {
            entry.key() == RELAY_FANOUT
                && matches!(
                    entry.value(),
                    drasi_contracts::ContextValue::String(stream)
                        if relays.iter().any(|relay| relay.as_str() == &*stream)
                )
        })
}

pub(super) struct InputBoundary {
    pub producer: super::ProducerBoundary,
    pub policy: Option<Arc<super::InputPositionPolicy>>,
    pub system: Arc<super::SystemMetadata>,
    pub distinct_ancestor: bool,
    /// The producer that originates the input's positions.
    pub origin: ComponentId,
    /// The streams from that producer's output to this owner's input.
    pub path: Vec<StreamId>,
}

struct VolatileWriter {
    identity: std::sync::Weak<()>,
    active: bool,
}

pub(super) fn position_origin(
    input: &super::ChangeEnvelope,
    path: &[StreamId],
) -> Option<(Arc<super::SystemMetadata>, bool)> {
    let mut expected = path.iter().rev();
    let mut next = expected.next()?;
    let mut current = input.system();
    let mut ancestor = input.lineage();
    let mut previous = None;
    loop {
        if previous != Some(current.stream()) {
            if current.stream() != next {
                return None;
            }
            let Some(parent) = expected.next() else {
                let mut earlier = ancestor;
                let mut distinct = false;
                while let Some(parent) = earlier {
                    if parent.system().stream() != current.stream() {
                        distinct = true;
                        break;
                    }
                    earlier = parent.parent();
                }
                return Some((current.clone(), distinct));
            };
            next = parent;
            previous = Some(current.stream());
        }
        let parent = ancestor?;
        current = parent.system();
        ancestor = parent.parent();
    }
}

pub struct QuerySourceProgress {
    graph_id: Arc<str>,
    query_id: ComponentId,
    state: watch::Sender<Arc<SourceProgressSnapshot>>,
    replay_only: AtomicBool,
    input_positions: std::sync::RwLock<BTreeMap<ComponentId, InputPositionBinding>>,
    has_input_positions: AtomicBool,
    volatile_writer: std::sync::Mutex<Option<VolatileWriter>>,
    committed_writer: std::sync::Mutex<std::sync::Weak<()>>,
    port: Option<PortViewBinding>,
}

/// What makes a progress view a producer's own port view: the optional store
/// that keeps it across a crash, and the subscribers the graph found on its
/// edges.
struct PortViewBinding {
    store: Option<Arc<dyn drasi_core::computation::ComputationIndexProvider>>,
    subscribers: std::sync::RwLock<BTreeMap<ComponentId, Arc<QuerySourceProgress>>>,
}

impl SourceProgressProvider for QuerySourceProgress {
    fn graph_id(&self) -> &str {
        QuerySourceProgress::graph_id(self)
    }

    fn component_id(&self) -> &ComponentId {
        QuerySourceProgress::component_id(self)
    }

    fn snapshot(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        Ok(QuerySourceProgress::snapshot(self))
    }

    fn subscribe(&self) -> anyhow::Result<Box<dyn SourceProgressUpdates>> {
        Ok(Box::new(QuerySourceProgress::subscribe(self)))
    }
}

impl std::fmt::Debug for QuerySourceProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuerySourceProgress")
            .field("graph_id", &self.graph_id)
            .field("component_id", &self.query_id)
            .finish_non_exhaustive()
    }
}

impl QuerySourceProgress {
    pub fn new(graph_id: impl Into<Arc<str>>, query_id: ComponentId) -> super::Result<Self> {
        let graph_id = graph_id.into();
        super::data::validate_identifier("graph", &graph_id)?;
        Ok(Self {
            graph_id,
            query_id,
            state: watch::channel(Arc::new(SourceProgressSnapshot::default())).0,
            replay_only: AtomicBool::new(false),
            input_positions: std::sync::RwLock::new(BTreeMap::new()),
            has_input_positions: AtomicBool::new(false),
            volatile_writer: std::sync::Mutex::new(None),
            committed_writer: std::sync::Mutex::new(std::sync::Weak::new()),
            port: None,
        })
    }

    /// A producer's own port progress view. The graph keeps it: the oldest
    /// position the producer's active subscribers have saved, and a reserved
    /// block of change numbers for each output stream. With `store`, the view
    /// is saved in that provider before it is published, so after a crash the
    /// producer starts at once from it. Without one it lasts as long as the
    /// process.
    pub fn port_view(
        graph_id: impl Into<Arc<str>>,
        producer: ComponentId,
        store: Option<Arc<dyn drasi_core::computation::ComputationIndexProvider>>,
    ) -> super::Result<Self> {
        let mut view = Self::new(graph_id, producer)?;
        view.port = Some(PortViewBinding {
            store,
            subscribers: std::sync::RwLock::new(BTreeMap::new()),
        });
        Ok(view)
    }

    /// Whether this is a producer's own port view (see [`Self::port_view`]).
    pub fn is_port_view(&self) -> bool {
        self.port.is_some()
    }

    pub(super) fn port_store(
        &self,
    ) -> Option<Arc<dyn drasi_core::computation::ComputationIndexProvider>> {
        self.port.as_ref().and_then(|port| port.store.clone())
    }

    /// The saved progress of one subscriber of this port view, as the graph
    /// found it on the producer's edges. A bootstrap coordinator serves a
    /// subscriber with this actual owner, never a same-named substitute.
    pub fn subscriber_progress(
        &self,
        subscriber: &ComponentId,
    ) -> Option<Arc<QuerySourceProgress>> {
        self.port.as_ref().and_then(|port| {
            port.subscribers
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(subscriber)
                .cloned()
        })
    }

    /// The subscribers the graph found for this port view.
    pub fn subscriber_ids(&self) -> Vec<ComponentId> {
        self.port.as_ref().map_or_else(Vec::new, |port| {
            port.subscribers
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .keys()
                .cloned()
                .collect()
        })
    }

    pub(super) fn set_subscribers(
        &self,
        subscribers: BTreeMap<ComponentId, Arc<QuerySourceProgress>>,
    ) {
        if let Some(port) = &self.port {
            *port
                .subscribers
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = subscribers;
        }
    }

    pub fn graph_id(&self) -> &str {
        &self.graph_id
    }
    pub fn query_id(&self) -> &ComponentId {
        &self.query_id
    }
    /// Generalized owner name; `query_id` remains for source adapter compatibility.
    pub fn component_id(&self) -> &ComponentId {
        &self.query_id
    }
    /// Middleware owns streaming recovery, not a query's bootstrap/reset protocol.
    pub fn replay_only(&self) -> bool {
        self.replay_only.load(Ordering::Acquire)
    }
    pub(super) fn require_stream_replay(&self) {
        self.replay_only.store(true, Ordering::Release);
    }
    pub fn snapshot(&self) -> Arc<SourceProgressSnapshot> {
        self.state.borrow().clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<Arc<SourceProgressSnapshot>> {
        self.state.subscribe()
    }

    pub(super) fn claim_volatile_writer(&self, identity: &Arc<()>) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.is_port_view(),
            "a producer's port view has no input progress writer"
        );
        let committed = self
            .committed_writer
            .lock()
            .map_err(|_| anyhow::anyhow!("query progress writer poisoned"))?;
        anyhow::ensure!(
            committed.upgrade().is_none(),
            "query progress already has a committed writer"
        );
        let mut writer = self
            .volatile_writer
            .lock()
            .map_err(|_| anyhow::anyhow!("volatile input progress ownership is poisoned"))?;
        anyhow::ensure!(
            !writer.as_ref().is_some_and(|writer| writer.active),
            "volatile input progress requires successful cleanup of its previous owner"
        );
        let snapshot = self.snapshot();
        anyhow::ensure!(
            !snapshot.ready && !snapshot.persistent,
            "volatile input progress cannot replace an active or persistent publisher"
        );
        let same = writer
            .as_ref()
            .is_some_and(|writer| writer.identity.ptr_eq(&Arc::downgrade(identity)));
        if !same {
            self.publish(SourceProgressSnapshot {
                reset_generation: snapshot
                    .reset_generation
                    .checked_add(1)
                    .ok_or_else(|| anyhow::anyhow!("volatile input generation exhausted"))?,
                ..Default::default()
            });
        } else {
            self.pending();
        }
        *writer = Some(VolatileWriter {
            identity: Arc::downgrade(identity),
            active: true,
        });
        Ok(())
    }

    pub(super) fn release_volatile_writer(&self, identity: &Arc<()>) -> anyhow::Result<()> {
        let mut writer = self
            .volatile_writer
            .lock()
            .map_err(|_| anyhow::anyhow!("volatile input progress ownership is poisoned"))?;
        let writer = writer
            .as_mut()
            .filter(|writer| writer.active && writer.identity.ptr_eq(&Arc::downgrade(identity)))
            .ok_or_else(|| anyhow::anyhow!("volatile input progress owner changed"))?;
        self.pending();
        writer.active = false;
        Ok(())
    }

    pub(super) fn bind_input_boundary(
        &self,
        producer: &ComponentId,
        boundary: super::ProducerBoundary,
        policy: Option<Arc<super::InputPositionPolicy>>,
        path: Vec<StreamId>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !path.is_empty(),
            "input replay position has no validated data path"
        );
        if let Some(SourceProgressKey::Stream(stream)) = policy.as_ref().map(|policy| policy.key())
        {
            anyhow::ensure!(
                path.first() == Some(stream),
                "input replay position stream does not belong to its producer"
            );
        }
        let mut positions = self
            .input_positions
            .write()
            .map_err(|_| anyhow::anyhow!("input position bindings are poisoned"))?;
        for (bound_producer, bound) in positions.iter() {
            let previous = bound.policy.as_ref().map(|policy| policy.key());
            let next = policy.as_ref().map(|policy| policy.key());
            if bound_producer == producer {
                anyhow::ensure!(previous == next && bound.producer == boundary,
                    "producer changed its input replay identity without reconstructing its consumer");
            } else {
                anyhow::ensure!(
                    next.is_none() || previous != next,
                    "different producers claim the same input replay position"
                );
            }
        }
        if !positions
            .get(producer)
            .is_some_and(|bound| bound.paths.contains(&path))
        {
            anyhow::ensure!(
                positions
                    .values()
                    .map(|binding| binding.paths.len())
                    .sum::<usize>()
                    < MAX_INPUT_POSITION_BINDINGS,
                "input replay position binding limit reached"
            );
        }
        // Queued inputs can outlive a producer/path replacement. Retain the
        // validated old paths, but never promote arbitrary inherited lineage.
        let binding = positions
            .entry(producer.clone())
            .or_insert_with(|| InputPositionBinding {
                producer: boundary,
                policy: policy.clone(),
                paths: BTreeSet::new(),
                bases: BTreeMap::new(),
            });
        binding.policy = policy;
        binding.paths.insert(path);
        self.has_input_positions.store(true, Ordering::Release);
        Ok(())
    }

    /// The paths through stateless relays on which `producer`'s changes
    /// reach this owner, each kept under its own
    /// [`SourceProgressKey::Path`] entry, with the producer's key that the
    /// path's entry is numbered like: the ordering rule's key, or without a
    /// rule the key learned from the path's changes (`None` until then).
    pub(super) fn relayed_paths(
        &self,
        producer: &ComponentId,
    ) -> Vec<(Vec<StreamId>, Option<SourceProgressKey>)> {
        self.input_positions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(producer)
            .map(|binding| {
                binding
                    .paths
                    .iter()
                    .filter(|path| path.len() > 1)
                    .map(|path| {
                        let base = match &binding.policy {
                            Some(policy) => Some(policy.key().clone()),
                            None => binding.bases.get(path).cloned(),
                        };
                        (path.clone(), base)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Record the producer's key that a relay path's entry is numbered like,
    /// for a producer without an ordering rule.
    pub(super) fn note_path_base(
        &self,
        producer: &ComponentId,
        path: &[StreamId],
        base: &SourceProgressKey,
    ) {
        let known = self
            .input_positions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(producer)
            .and_then(|binding| binding.bases.get(path))
            .is_some_and(|known| known == base);
        if known {
            return;
        }
        if let Some(binding) = self
            .input_positions
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(producer)
        {
            binding.bases.insert(path.to_vec(), base.clone());
        }
    }

    /// The path entries that share the positions saved under `key`: one per
    /// path through stateless relays of the producer whose changes are
    /// numbered under `key`, by its ordering rule, or without a rule by its
    /// own source key or its output stream. A bootstrap handover for `key`
    /// covers each of them, so an owner saves its watermark under every one;
    /// a path without a rule is numbered like `key` from then on.
    pub fn relayed_keys(&self, key: &SourceProgressKey) -> Vec<SourceProgressKey> {
        let mut positions = self
            .input_positions
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut keys = Vec::new();
        for (producer, binding) in positions.iter_mut() {
            let paths: Vec<_> = binding
                .paths
                .iter()
                .filter(|path| {
                    path.len() > 1
                        && match &binding.policy {
                            Some(policy) => policy.key() == key,
                            None => match key {
                                SourceProgressKey::Source(source) => source == producer,
                                SourceProgressKey::Stream(stream) => path.first() == Some(stream),
                                SourceProgressKey::Path { .. } => false,
                            },
                        }
                })
                .cloned()
                .collect();
            for path in paths {
                if binding.policy.is_none() {
                    binding.bases.insert(path.clone(), key.clone());
                }
                keys.push(SourceProgressKey::Path {
                    producer: producer.clone(),
                    streams: path,
                });
            }
        }
        keys
    }

    /// The ordering rule bound for `producer`'s positions, if any.
    pub(super) fn input_policy(
        &self,
        producer: &ComponentId,
    ) -> Option<Arc<super::InputPositionPolicy>> {
        self.input_positions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(producer)
            .and_then(|binding| binding.policy.clone())
    }

    pub(super) fn input_binding(
        &self,
        input: &super::ChangeEnvelope,
        fallback: &SourceProgressKey,
    ) -> anyhow::Result<Option<InputBoundary>> {
        if !self.has_input_positions.load(Ordering::Acquire) {
            return Ok(None);
        }
        let bindings = self
            .input_positions
            .read()
            .map_err(|_| anyhow::anyhow!("input position bindings are poisoned"))?;
        let mut selected = None;
        for (origin, binding) in bindings.iter() {
            for path in &binding.paths {
                if let Some((system, distinct_ancestor)) = position_origin(input, path)
                    .filter(|_| path.len() < 2 || !fanned_out_on(input, path))
                {
                    anyhow::ensure!(
                        selected.is_none(),
                        "input matches more than one producer replay position"
                    );
                    selected = Some(InputBoundary {
                        producer: binding.producer,
                        policy: binding.policy.clone(),
                        system,
                        distinct_ancestor,
                        origin: origin.clone(),
                        path: path.clone(),
                    });
                }
            }
        }
        // A ruled path must carry its producer's positions. Without a rule,
        // a relayed change without lineage keeps its immediate numbering.
        anyhow::ensure!(
            selected.is_some()
                || input.lineage().is_some()
                || !bindings.values().any(|binding| {
                    binding.policy.is_some()
                        && binding.paths.iter().any(|path| {
                            path.len() > 1 && path.last() == Some(input.system().stream())
                        })
                }),
            "identity-preserving replay path omitted producer provenance"
        );
        anyhow::ensure!(
            selected.is_some()
                || !bindings.values().any(|binding| {
                    binding
                        .policy
                        .as_ref()
                        .is_some_and(|policy| policy.key() == fallback)
                }),
            "input replay provenance is outside its validated producer path"
        );
        Ok(selected)
    }

    pub(super) fn position_handled(
        &self,
        input: &super::producer_progress::GraphInputProgress,
        checkpoint: Option<&SourceCheckpoint>,
    ) -> anyhow::Result<Option<bool>> {
        let Some(policy) = input
            .positioned
            .as_ref()
            .and_then(|position| position.policy.as_ref())
        else {
            return Ok(None);
        };
        let position = input.position.as_deref().ok_or_else(|| {
            anyhow::anyhow!("producer omitted its required input replay position")
        })?;
        anyhow::ensure!(
            position.len() <= drasi_contracts::MAX_SOURCE_POSITION_BYTES,
            "input replay position exceeds the source cursor limit"
        );
        let published;
        let checkpoint = match checkpoint {
            Some(checkpoint) => Some(checkpoint),
            None => {
                published = self.snapshot();
                published.checkpoints.get(&input.identity)
            }
        };
        let Some(checkpoint) = checkpoint else {
            anyhow::ensure!(
                !policy.is_after(position, position)?,
                "input position ordering must be strictly after, not equal"
            );
            return Ok(Some(false));
        };
        let handled = checkpoint.source_position.as_deref().ok_or_else(|| {
            anyhow::anyhow!("handled input has no position for its declared replay policy")
        })?;
        let after = policy.is_after(position, handled)?;
        anyhow::ensure!(
            !after || input.sequence > checkpoint.sequence,
            "new source position regressed its logical sequence"
        );
        Ok(Some(!after))
    }
    pub async fn wait_recovered(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        let mut receiver = self.state.subscribe();
        let snapshot = receiver
            .wait_for(|snapshot| snapshot.recovered || snapshot.failure.is_some())
            .await?;
        if let Some(failure) = &snapshot.failure {
            anyhow::bail!("{failure}");
        }
        Ok(snapshot.clone())
    }
    pub async fn wait_ready(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        let mut receiver = self.state.subscribe();
        let snapshot = receiver
            .wait_for(|snapshot| snapshot.ready || snapshot.failure.is_some())
            .await?;
        if let Some(failure) = &snapshot.failure {
            anyhow::bail!("{failure}");
        }
        Ok(snapshot.clone())
    }
    pub(super) fn pending(&self) {
        self.state.send_modify(|state| {
            let state = Arc::make_mut(state);
            state.ready = false;
            state.admitting = false;
            state.recovered = false;
            state.failure = None;
        });
    }
    pub(super) fn fail(&self) {
        self.state.send_modify(|state| {
            let state = Arc::make_mut(state);
            state.ready = false;
            state.admitting = false;
            state.failure = Some(Arc::from(
                "owning component progress is fenced after interrupted or failed processing",
            ));
        });
    }
    pub(super) fn publish(&self, snapshot: SourceProgressSnapshot) {
        self.state.send_replace(Arc::new(snapshot));
    }
    #[cfg(test)]
    pub(super) fn admit(&self) {
        self.state.send_modify(|state| {
            Arc::make_mut(state).admitting = true;
        });
    }
    #[cfg(test)]
    pub(super) fn confirm(&self, key: SourceProgressKey, checkpoint: SourceCheckpoint) {
        self.state.send_modify(|state| {
            Arc::make_mut(state).checkpoints.insert(key, checkpoint);
        });
    }
    #[cfg(test)]
    pub(super) fn confirm_input(&self, input: &super::producer_progress::GraphInputProgress) {
        self.state.send_modify(|state| {
            let state = Arc::make_mut(state);
            input.record_transport(&mut state.transport_sequences);
            state.checkpoints.insert(
                input.identity.clone(),
                SourceCheckpoint::new(input.sequence, input.position.clone()),
            );
        });
    }
}

/// Register this actual resource for its owning query/durable middleware and sources.
/// It never controls another pipeline.
pub struct QuerySourceProgressResource(pub Arc<QuerySourceProgress>);

/// One graph component's progress publication, bound to its actual transaction
/// owner. Readers retain only the publication, never the indexes or database.
pub struct CommittedProgressPublication {
    progress: Arc<QuerySourceProgress>,
    owner: std::sync::Mutex<CommittedPublicationOwner>,
    _writer: Arc<()>,
    volatile: bool,
    atomic: bool,
}

struct CommittedPublicationOwner {
    transaction: std::sync::Weak<drasi_core::computation::ComputationTransaction>,
    generation: u64,
    bootstrap_managed: bool,
}

impl CommittedProgressPublication {
    pub fn new(graph: impl Into<Arc<str>>, component: ComponentId) -> anyhow::Result<Self> {
        Self::for_reader(Arc::new(QuerySourceProgress::new(graph, component)?))
    }

    /// Claim one fresh graph-provided progress view. It remains paired with one
    /// actual writer; matching graph/component names cannot create a second owner.
    pub fn for_reader(progress: Arc<QuerySourceProgress>) -> anyhow::Result<Self> {
        Self::with_mode(progress, false, true, false)
    }

    /// Publish completed volatile work without claiming atomicity or restart durability.
    pub fn for_volatile_reader(progress: Arc<QuerySourceProgress>) -> anyhow::Result<Self> {
        Self::with_mode(progress, true, false, false)
    }

    /// Publish only after the non-atomic publication protocol has completed.
    pub fn for_non_atomic_reader(progress: Arc<QuerySourceProgress>) -> anyhow::Result<Self> {
        Self::with_mode(progress, false, false, false)
    }

    /// Reclaim an initialized progress view after the graph has retired its prior
    /// component generation. The old writer must already be released.
    pub fn for_replacement_reader(progress: Arc<QuerySourceProgress>) -> anyhow::Result<Self> {
        Self::with_mode(progress, false, true, true)
    }

    /// Volatile equivalent of [`Self::for_replacement_reader`].
    pub fn for_replacement_volatile_reader(
        progress: Arc<QuerySourceProgress>,
    ) -> anyhow::Result<Self> {
        Self::with_mode(progress, true, false, true)
    }

    /// Non-atomic equivalent of [`Self::for_replacement_reader`].
    pub fn for_replacement_non_atomic_reader(
        progress: Arc<QuerySourceProgress>,
    ) -> anyhow::Result<Self> {
        Self::with_mode(progress, false, false, true)
    }

    fn with_mode(
        progress: Arc<QuerySourceProgress>,
        volatile: bool,
        atomic: bool,
        replacement: bool,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !progress.is_port_view(),
            "a producer's port view has no committed progress writer"
        );
        let mut writer = progress
            .committed_writer
            .lock()
            .map_err(|_| anyhow::anyhow!("query progress writer poisoned"))?;
        anyhow::ensure!(
            writer.upgrade().is_none(),
            "query progress already has a committed writer"
        );
        let snapshot = progress.snapshot();
        if replacement {
            anyhow::ensure!(
                !progress.replay_only(),
                "replacement progress is replay-only"
            );
            progress.state.send_modify(|snapshot| {
                let snapshot = Arc::make_mut(snapshot);
                snapshot.ready = false;
                snapshot.admitting = false;
                snapshot.failure = None;
            });
        } else {
            anyhow::ensure!(
                !snapshot.ready
                    && !snapshot.recovered
                    && snapshot.failure.is_none()
                    && !progress.replay_only(),
                "committed progress requires an uninitialized query progress view"
            );
        }
        anyhow::ensure!(
            progress
                .volatile_writer
                .lock()
                .map_err(|_| anyhow::anyhow!("query progress writer poisoned"))?
                .is_none(),
            "query progress already has a volatile writer"
        );
        let token = Arc::new(());
        *writer = Arc::downgrade(&token);
        drop(writer);
        Ok(Self {
            progress,
            _writer: token,
            volatile,
            atomic,
            owner: std::sync::Mutex::new(CommittedPublicationOwner {
                transaction: std::sync::Weak::new(),
                generation: 1,
                bootstrap_managed: false,
            }),
        })
    }

    pub fn reader(&self) -> Arc<QuerySourceProgress> {
        self.progress.clone()
    }

    pub fn generation(&self) -> anyhow::Result<u64> {
        Ok(self
            .owner
            .lock()
            .map_err(|_| anyhow::anyhow!("committed progress owner poisoned"))?
            .generation)
    }

    pub fn bind_owner(
        &self,
        owner: &Arc<drasi_core::computation::ComputationTransaction>,
    ) -> anyhow::Result<()> {
        if self.volatile {
            anyhow::ensure!(
                !owner
                    .resources()
                    .checkpoint_store()
                    .is_some_and(|store| store.is_persistent()),
                "volatile progress cannot adopt persistent checkpoints"
            );
        } else {
            if self.atomic {
                owner.resources().atomic_result_transaction()?;
                owner
                    .resources()
                    .durability()
                    .require(drasi_core::interface::FailureMode::ProcessRestart)?;
            }
            anyhow::ensure!(
                owner
                    .resources()
                    .checkpoint_store()
                    .is_some_and(|store| store.is_persistent()),
                "committed progress requires the actual persistent checkpoint store"
            );
        }
        let mut current = self
            .owner
            .lock()
            .map_err(|_| anyhow::anyhow!("committed progress owner poisoned"))?;
        anyhow::ensure!(
            current.transaction.upgrade().is_none(),
            "committed progress still has an active storage owner"
        );
        current.transaction = Arc::downgrade(owner);
        Ok(())
    }

    fn active_owner(
        state: &CommittedPublicationOwner,
        generation: u64,
    ) -> anyhow::Result<Arc<drasi_core::computation::ComputationTransaction>> {
        anyhow::ensure!(
            state.generation == generation,
            "committed progress publication is revoked"
        );
        let owner = state
            .transaction
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("committed progress storage owner is inactive"))?;
        anyhow::ensure!(
            !owner.recovery_required(),
            "committed progress storage owner is fenced"
        );
        Ok(owner)
    }

    /// Called only after this owner's operation has confirmed its commit.
    ///
    /// `bootstrap_complete` is the bootstrap marker this operation staged or
    /// recovered. Once a marker is published, readiness requires a completed
    /// bootstrap. Without one, the snapshot's own flag is published: a
    /// component without a configured bootstrap never reports one complete.
    pub fn publish_committed(
        &self,
        generation: u64,
        mut snapshot: SourceProgressSnapshot,
        bootstrap_complete: Option<bool>,
    ) -> anyhow::Result<()> {
        let mut state = self
            .owner
            .lock()
            .map_err(|_| anyhow::anyhow!("committed progress owner poisoned"))?;
        let owner = Self::active_owner(&state, generation)?;
        state.bootstrap_managed |= bootstrap_complete.is_some();
        snapshot.persistent = !self.volatile
            && owner
                .resources()
                .checkpoint_store()
                .is_some_and(|store| store.is_persistent());
        self.progress.state.send_modify(|current| {
            snapshot.ready = current.ready;
            snapshot.admitting = current.admitting;
            if let Some(complete) = bootstrap_complete {
                snapshot.bootstrap_complete = complete;
            }
            snapshot.failure = current.failure.clone();
            *current = Arc::new(snapshot);
        });
        Ok(())
    }

    pub fn ready(&self, generation: u64) -> anyhow::Result<()> {
        let state = self
            .owner
            .lock()
            .map_err(|_| anyhow::anyhow!("committed progress owner poisoned"))?;
        Self::active_owner(&state, generation)?;
        let mut result = Ok(());
        self.progress.state.send_if_modified(|snapshot| {
            if !snapshot.recovered
                || state.bootstrap_managed && !snapshot.bootstrap_complete
                || snapshot.failure.is_some()
            {
                result = Err(anyhow::anyhow!(
                    "processing did not recover its committed input progress"
                ));
                return false;
            }
            let snapshot = Arc::make_mut(snapshot);
            snapshot.ready = true;
            snapshot.admitting = true;
            true
        });
        result
    }

    /// Withdraw readiness without reporting a processing failure or clearing one.
    ///
    /// A retired generation cannot suspend its replacement.
    pub fn suspend(&self, generation: u64) -> anyhow::Result<()> {
        let state = self
            .owner
            .lock()
            .map_err(|_| anyhow::anyhow!("committed progress owner poisoned"))?;
        if state.generation == generation {
            self.progress.state.send_modify(|snapshot| {
                let snapshot = Arc::make_mut(snapshot);
                snapshot.ready = false;
                snapshot.admitting = false;
            });
        }
        Ok(())
    }

    pub fn fail(
        &self,
        generation: u64,
        additional_failure: Option<&std::sync::atomic::AtomicBool>,
    ) {
        match self.owner.lock() {
            Ok(state) if state.generation == generation => {
                if let Some(failure) = additional_failure {
                    failure.store(true, std::sync::atomic::Ordering::Release);
                }
                self.progress.fail();
            }
            Ok(_) => {}
            Err(error) => {
                if let Some(failure) = additional_failure {
                    failure.store(true, std::sync::atomic::Ordering::Release);
                }
                self.progress.fail();
                log::error!("committed progress failure publication poisoned: {error}");
            }
        }
    }

    /// Retire the publisher epoch after cleanup without losing durable cursors
    /// that an upstream producer still needs while it stops.
    pub fn reset_after_close(&self) -> anyhow::Result<()> {
        let mut state = self
            .owner
            .lock()
            .map_err(|_| anyhow::anyhow!("committed progress owner poisoned"))?;
        anyhow::ensure!(
            state.transaction.upgrade().is_none(),
            "committed progress cannot reset before its actual owner is released"
        );
        state.generation = state
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("committed progress generation exhausted"))?;
        state.bootstrap_managed = false;
        if self.progress.snapshot().persistent {
            self.progress.pending();
        } else {
            self.progress.publish(SourceProgressSnapshot::default());
        }
        Ok(())
    }

    pub fn reset_after_quiesce(
        &self,
        owner: &Arc<drasi_core::computation::ComputationTransaction>,
    ) -> anyhow::Result<()> {
        let mut state = self
            .owner
            .lock()
            .map_err(|_| anyhow::anyhow!("committed progress owner poisoned"))?;
        anyhow::ensure!(
            self.volatile
                && !owner.recovery_required()
                && state
                    .transaction
                    .upgrade()
                    .is_some_and(|actual| Arc::ptr_eq(&actual, owner)),
            "only this healthy volatile owner can resume after quiescence"
        );
        state.generation = state
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("committed progress generation exhausted"))?;
        state.bootstrap_managed = false;
        self.progress.publish(SourceProgressSnapshot::default());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;

    struct External(Arc<QuerySourceProgress>);

    impl SourceProgressProvider for External {
        fn graph_id(&self) -> &str {
            self.0.graph_id()
        }
        fn component_id(&self) -> &ComponentId {
            self.0.component_id()
        }
        fn snapshot(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
            Ok(self.0.snapshot())
        }
        fn subscribe(&self) -> anyhow::Result<Box<dyn SourceProgressUpdates>> {
            Ok(Box::new(self.0.subscribe()))
        }
    }

    fn owner() -> Arc<QuerySourceProgress> {
        Arc::new(QuerySourceProgress::new("graph", crate::test_helpers::component_id(46)).unwrap())
    }

    #[test]
    fn committed_publication_claims_the_actual_reader_exclusively() -> anyhow::Result<()> {
        let reader = owner();
        let publication = CommittedProgressPublication::for_reader(reader.clone())?;
        assert!(Arc::ptr_eq(&reader, &publication.reader()));
        assert!(CommittedProgressPublication::for_reader(reader.clone()).is_err());
        assert!(reader.claim_volatile_writer(&Arc::new(())).is_err());
        drop(publication);
        let replacement = CommittedProgressPublication::for_reader(reader.clone())?;
        assert!(Arc::ptr_eq(&reader, &replacement.reader()));
        Ok(())
    }

    #[test]
    fn committed_progress_suspension_preserves_state_and_fences_old_generations(
    ) -> anyhow::Result<()> {
        let reader = owner();
        let publication = CommittedProgressPublication::for_reader(reader.clone())?;
        let generation = publication.generation()?;
        let mut snapshot = SourceProgressSnapshot {
            ready: true,
            admitting: true,
            recovered: true,
            bootstrap_complete: true,
            reset_generation: 11,
            ..Default::default()
        };
        snapshot.checkpoints.insert(
            SourceProgressKey::Source(crate::test_helpers::component_id(77)),
            SourceCheckpoint::new(7, None),
        );
        reader.publish(snapshot.clone());
        publication.suspend(generation)?;
        let suspended = reader.snapshot();
        assert!(!suspended.ready && !suspended.admitting);
        assert!(suspended.recovered && suspended.bootstrap_complete);
        assert_eq!(suspended.checkpoints, snapshot.checkpoints);
        assert_eq!(suspended.reset_generation, snapshot.reset_generation);
        assert!(suspended.failure.is_none());

        publication.fail(generation, None);
        publication.suspend(generation)?;
        assert!(reader.snapshot().failure.is_some());

        publication.reset_after_close()?;
        reader.publish(snapshot);
        publication.suspend(generation)?;
        assert!(reader.snapshot().ready && reader.snapshot().admitting);
        Ok(())
    }

    #[test]
    fn completed_close_retains_only_durable_progress_without_readiness() -> anyhow::Result<()> {
        for persistent in [false, true] {
            let reader = owner();
            let publication = CommittedProgressPublication::for_reader(reader.clone())?;
            let generation = publication.generation()?;
            let mut snapshot = SourceProgressSnapshot {
                ready: true,
                admitting: true,
                recovered: true,
                bootstrap_complete: true,
                persistent,
                reset_generation: 11,
                ..Default::default()
            };
            snapshot.checkpoints.insert(
                SourceProgressKey::Source(crate::test_helpers::component_id(77)),
                SourceCheckpoint::new(7, None),
            );
            reader.publish(snapshot.clone());
            publication.reset_after_close()?;

            let stopped = reader.snapshot();
            assert!(!stopped.ready && !stopped.admitting && !stopped.recovered);
            assert!(stopped.failure.is_none());
            assert_eq!(stopped.persistent, persistent);
            if persistent {
                assert_eq!(stopped.checkpoints, snapshot.checkpoints);
                assert_eq!(stopped.reset_generation, snapshot.reset_generation);
                assert!(stopped.bootstrap_complete);
            } else {
                assert!(stopped.checkpoints.is_empty());
                assert_eq!(stopped.reset_generation, 0);
                assert!(!stopped.bootstrap_complete);
            }
            assert_ne!(publication.generation()?, generation);
            publication.fail(generation, None);
            assert!(reader.snapshot().failure.is_none());
        }
        Ok(())
    }

    #[test]
    fn committed_publication_cannot_adopt_an_existing_writer_or_recovered_state(
    ) -> anyhow::Result<()> {
        let reader = owner();
        let identity = Arc::new(());
        reader.claim_volatile_writer(&identity)?;
        assert!(CommittedProgressPublication::for_reader(reader.clone()).is_err());
        reader.release_volatile_writer(&identity)?;
        assert!(CommittedProgressPublication::for_reader(reader).is_err());
        let reader = owner();
        reader.publish(SourceProgressSnapshot {
            recovered: true,
            ..Default::default()
        });
        assert!(CommittedProgressPublication::for_reader(reader).is_err());
        Ok(())
    }

    #[test]
    fn graph_replacement_reclaims_released_initialized_progress() -> anyhow::Result<()> {
        let reader = owner();
        let publication = CommittedProgressPublication::for_reader(reader.clone())?;
        reader.publish(SourceProgressSnapshot {
            ready: true,
            admitting: true,
            recovered: true,
            bootstrap_complete: true,
            ..Default::default()
        });
        reader.fail();
        assert!(
            CommittedProgressPublication::for_replacement_reader(reader.clone()).is_err(),
            "the old generation still owns publication"
        );
        drop(publication);
        let replacement = CommittedProgressPublication::for_replacement_reader(reader.clone())?;
        assert!(!reader.snapshot().ready);
        assert!(!reader.snapshot().admitting);
        assert!(reader.snapshot().recovered);
        assert!(reader.snapshot().failure.is_none());
        drop(replacement);
        assert!(
            CommittedProgressPublication::for_reader(reader).is_err(),
            "configured construction cannot adopt initialized progress"
        );
        Ok(())
    }

    #[test]
    fn progress_reader_never_promotes_names_or_external_reads_to_local_ownership() {
        let owner = owner();
        let local = SourceProgressReader::from(owner.clone());
        let external = SourceProgressReader::External(Arc::new(External(owner.clone())));
        assert_eq!(local.graph_id(), external.graph_id());
        assert_eq!(local.component_id(), external.component_id());
        assert!(Arc::ptr_eq(&owner, &local.local_owner().unwrap()));
        assert!(local.same_owner(&local.clone()));
        assert!(external.same_owner(&external.clone()));
        assert!(external.local_owner().is_none());
        assert!(!local.same_owner(&external));
        assert!(!external.same_owner(&local));
        assert!(
            !external.same_owner(&SourceProgressReader::External(Arc::new(External(
                owner.clone()
            ))))
        );
        assert!(!local.same_owner(&SourceProgressReader::from(Arc::new(
            QuerySourceProgress::new(owner.graph_id(), owner.component_id().clone()).unwrap()
        ))));
        assert!(local.read_only().same_owner(&local.clone().read_only()));
        assert!(external
            .read_only()
            .same_owner(&external.clone().read_only()));
        assert!(!local.read_only().same_owner(&external.read_only()));
        assert!(!local.read_only().same_owner(
            &SourceProgressReader::from(Arc::new(
                QuerySourceProgress::new(owner.graph_id(), owner.component_id().clone()).unwrap()
            ))
            .read_only()
        ));
        let projected = SourceProgressReader::External(Arc::new(local.read_only()));
        assert!(projected.local_owner().is_none());
        assert!(!projected.same_owner(&local));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn progress_reader_preserves_complete_state_and_independent_subscriptions() {
        let owner = owner();
        for reader in [
            SourceProgressReader::from(owner.clone()),
            SourceProgressReader::External(Arc::new(External(owner.clone()))),
        ] {
            owner.pending();
            let mut left = reader.subscribe().unwrap();
            let view = reader.read_only();
            let mut right = view.subscribe().unwrap();
            left.snapshot().unwrap();
            right.snapshot().unwrap();
            owner.publish(SourceProgressSnapshot {
                ready: true,
                admitting: true,
                recovered: true,
                bootstrap_complete: true,
                persistent: true,
                reset_generation: 7,
                reread_generation: 0,
                history_unheld: false,
                checkpoints: BTreeMap::from([
                    (
                        SourceProgressKey::Source(
                            drasi_core_types::ComponentId::try_new(
                                "00000000-0000-0000-0000-00000000004d",
                            )
                            .expect("fixture UUID"),
                        ),
                        SourceCheckpoint::new(0, Some(bytes::Bytes::new())),
                    ),
                    (
                        SourceProgressKey::Stream(StreamId::try_new("source").unwrap()),
                        SourceCheckpoint::new(42, None),
                    ),
                ]),
                transport_sequences: BTreeMap::from([(
                    StreamId::try_new("source/out").unwrap(),
                    91,
                )]),
                failure: None,
            });
            left.changed().await.unwrap();
            let snapshot = left.snapshot().unwrap();
            assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
            assert!(Arc::ptr_eq(&snapshot, &view.snapshot().unwrap()));
            assert!(Arc::ptr_eq(&snapshot, &view.wait_ready().await.unwrap()));
            assert!(Arc::ptr_eq(
                &snapshot,
                &view.wait_recovered().await.unwrap()
            ));
            assert!(Arc::ptr_eq(&snapshot, &reader.wait_ready().await.unwrap()));
            assert!(Arc::ptr_eq(
                &snapshot,
                &reader.wait_recovered().await.unwrap()
            ));
            assert!(snapshot.admitting && snapshot.bootstrap_complete && snapshot.persistent);
            assert_eq!(snapshot.reset_generation, 7);
            assert_eq!(snapshot.checkpoints.len(), 2);
            assert_eq!(
                snapshot.checkpoints[&SourceProgressKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                        .expect("fixture UUID")
                )],
                SourceCheckpoint::new(0, Some(bytes::Bytes::new()))
            );
            assert_eq!(
                snapshot.transport_sequences[&StreamId::try_new("source/out").unwrap()],
                91
            );
            right.changed().await.unwrap();
            assert!(Arc::ptr_eq(&snapshot, &right.snapshot().unwrap()));
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn progress_reader_cancelled_waits_do_not_consume_updates_or_hide_fencing() {
        let owner = owner();
        for reader in [
            SourceProgressReader::from(owner.clone()),
            SourceProgressReader::External(Arc::new(External(owner.clone()))),
        ] {
            owner.pending();
            let mut ready = Box::pin(reader.wait_ready());
            assert!(futures::poll!(&mut ready).is_pending());
            drop(ready);
            let mut updates = reader.subscribe().unwrap();
            updates.snapshot().unwrap();
            let mut changed = Box::pin(updates.changed());
            assert!(futures::poll!(&mut changed).is_pending());
            drop(changed);
            owner.publish(SourceProgressSnapshot {
                recovered: true,
                ..Default::default()
            });
            updates.changed().await.unwrap();
            assert!(updates.snapshot().unwrap().recovered);
            assert!(reader.wait_recovered().await.unwrap().recovered);
            let mut ready = Box::pin(reader.wait_ready());
            assert!(futures::poll!(&mut ready).is_pending());
            owner.fail();
            assert!(ready.await.unwrap_err().to_string().contains("fenced"));
            assert!(reader.wait_recovered().await.is_err());
        }
    }

    struct Unavailable {
        owner: Arc<QuerySourceProgress>,
        subscribe: bool,
        changed: bool,
    }

    impl SourceProgressProvider for Unavailable {
        fn graph_id(&self) -> &str {
            self.owner.graph_id()
        }
        fn component_id(&self) -> &ComponentId {
            self.owner.component_id()
        }
        fn snapshot(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
            Err(std::io::Error::other("revoked progress").into())
        }
        fn subscribe(&self) -> anyhow::Result<Box<dyn SourceProgressUpdates>> {
            if !self.subscribe {
                return Err(std::io::Error::other("revoked subscription").into());
            }
            Ok(Box::new(UnavailableUpdates(self.changed)))
        }
    }

    struct UnavailableUpdates(bool);

    #[async_trait]
    impl SourceProgressUpdates for UnavailableUpdates {
        fn snapshot(&mut self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
            if self.0 {
                Ok(Arc::new(SourceProgressSnapshot::default()))
            } else {
                Err(std::io::Error::other("revoked snapshot").into())
            }
        }
        async fn changed(&mut self) -> anyhow::Result<()> {
            Err(std::io::Error::other("revoked wait").into())
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn progress_reader_propagates_read_subscription_and_wait_errors() {
        for (subscribe, changed, message) in [
            (false, false, "revoked subscription"),
            (true, false, "revoked snapshot"),
            (true, true, "revoked wait"),
        ] {
            let reader = SourceProgressReader::External(Arc::new(Unavailable {
                owner: owner(),
                subscribe,
                changed,
            }));
            let error = reader.snapshot().unwrap_err();
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().to_string(),
                "revoked progress"
            );
            let view = reader.read_only();
            assert_eq!(
                view.snapshot()
                    .unwrap_err()
                    .downcast_ref::<std::io::Error>()
                    .unwrap()
                    .to_string(),
                "revoked progress"
            );
            for error in [
                reader.wait_ready().await.unwrap_err(),
                reader.wait_recovered().await.unwrap_err(),
                view.wait_ready().await.unwrap_err(),
                view.wait_recovered().await.unwrap_err(),
            ] {
                assert_eq!(
                    error.downcast_ref::<std::io::Error>().unwrap().to_string(),
                    message
                );
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn progress_subscription_reports_owner_closure_after_last_observation() {
        let (sender, receiver) = watch::channel(Arc::new(SourceProgressSnapshot::default()));
        let mut updates: Box<dyn SourceProgressUpdates> = Box::new(receiver);
        sender.send_replace(Arc::new(SourceProgressSnapshot {
            recovered: true,
            ..Default::default()
        }));
        drop(sender);
        updates.changed().await.unwrap();
        assert!(updates.snapshot().unwrap().recovered);
        let error = updates.changed().await.unwrap_err();
        assert!(error.downcast_ref::<watch::error::RecvError>().is_some());
    }

    #[test]
    fn ranked_admission_is_fenced_until_all_resume_preparation_completes() {
        let progress =
            QuerySourceProgress::new("graph", crate::test_helpers::component_id(46)).unwrap();
        progress.publish(SourceProgressSnapshot {
            recovered: true,
            reset_generation: 4,
            ..Default::default()
        });
        assert!(!progress.snapshot().admitting);
        progress.admit();
        assert!(progress.snapshot().admitting);
        assert!(
            !progress.snapshot().ready,
            "admission must not bypass bootstrap"
        );
        progress.pending();
        assert!(!progress.snapshot().admitting);
        progress.publish(SourceProgressSnapshot {
            recovered: true,
            reset_generation: 5,
            ..Default::default()
        });
        assert!(!progress.snapshot().admitting);
        progress.admit();
        progress.fail();
        assert!(!progress.snapshot().admitting);
        assert!(progress.snapshot().failure.is_some());
    }
}
