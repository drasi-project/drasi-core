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

use crate::graph::*;
use drasi_contracts::sync::MutexExt;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::watch;

/// The output of the unit-test query evaluator.
#[cfg(test)]
#[derive(Clone)]
pub(in crate::graph) struct LocalQueryOutput {
    pub config_hash: u64,
    pub results: QueryResults,
    pub reader: Arc<crate::graph::query_output::QueryOutputProvider>,
    pub progress: Option<Arc<QuerySourceProgress>>,
    pub incarnation: Arc<std::sync::RwLock<Option<uuid::Uuid>>>,
    pub _checkpoint:
        Arc<std::sync::RwLock<Option<Arc<dyn drasi_core::interface::CheckpointStore>>>>,
    pub output_persistence: Arc<std::sync::RwLock<Option<bool>>>,
}

#[derive(Clone)]
pub(in crate::graph) struct CatalogQuery {
    pub generation: u64,
    pub output: Arc<crate::graph::query::api::QueryApiOutput>,
    pub telemetry: Arc<crate::observability::QueryProgressObservations>,
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct QueryOutputGenerationReader {
    results: QueryResults,
}

#[cfg(test)]
impl QueryOutputGenerationReader {
    pub(crate) fn generation(&self) -> u64 {
        self.results.observed_generation()
    }
}

struct CatalogState {
    entries: BTreeMap<ComponentId, CatalogQuery>,
    next_generation: u64,
    delivery: BTreeMap<ComponentId, DeliveryConfiguration>,
    subscribers: BTreeMap<(ComponentId, u64), Subscriber>,
    next_subscriber: u64,
    transport: BTreeMap<StreamId, Arc<std::sync::atomic::AtomicU64>>,
    /// Output metrics of each query, for the unit-test query evaluator.
    #[cfg(test)]
    metrics: BTreeMap<ComponentId, Arc<crate::metrics::QueryOutputMetrics>>,
}
struct DeliveryConfiguration {
    mode: crate::DispatchMode,
    capacity: usize,
}
#[derive(Clone)]
enum Subscriber {
    Channel {
        sender: tokio::sync::mpsc::Sender<crate::graph::EnvelopeMessage>,
        lag: Arc<ChannelLag>,
    },
    Broadcast(tokio::sync::broadcast::Sender<crate::graph::EnvelopeMessage>),
}
enum SubscriberReceiver {
    Channel {
        receiver: tokio::sync::mpsc::Receiver<crate::graph::EnvelopeMessage>,
        lag: Arc<ChannelLag>,
    },
    Broadcast(tokio::sync::broadcast::Receiver<crate::graph::EnvelopeMessage>),
}

/// Publications a bounded (Channel) subscriber missed while its query's
/// observers were released for a stop. Once a subscriber lags, it receives
/// nothing more until it has read its buffer and been told the gap, so the
/// reported gap is always in order.
#[derive(Default)]
struct ChannelLag {
    skipped: std::sync::atomic::AtomicU64,
    reported: tokio::sync::Notify,
}

impl ChannelLag {
    /// Records the publication as skipped when the subscriber already lags.
    fn skip_while_lagging(&self) -> bool {
        self.skipped
            .fetch_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |skipped| (skipped > 0).then(|| skipped.saturating_add(1)),
            )
            .is_ok()
    }

    fn skip(&self) {
        self.skipped
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        self.reported.notify_one();
    }
}

/// Whether a query's live result observers are released for a stop. Released
/// observers never hold a publication: a subscriber without capacity lags.
pub(in crate::graph) struct ObserverGate(watch::Sender<bool>);

impl ObserverGate {
    fn new() -> Self {
        Self(watch::channel(false).0)
    }

    async fn released(&self) {
        let mut released = self.0.subscribe();
        if released.wait_for(|released| *released).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl ObserverDelivery for ObserverGate {
    fn release_observers(&self) {
        self.0.send_replace(true);
    }
    fn reclaim_observers(&self) {
        self.0.send_replace(false);
    }
}

enum Delivered {
    Sent,
    Lagged,
    Closed,
}
pub(crate) struct CatalogSubscription {
    receiver: SubscriberReceiver,
    catalog: Weak<CatalogInner>,
    key: (ComponentId, u64),
    head: Option<QuerySubscriptionHead>,
}

#[derive(Clone)]
pub(crate) struct QuerySubscriptionHead {
    pub(crate) sequence: u64,
    pub(crate) generation: u64,
    pub(in crate::graph) config_hash: u64,
    pub(in crate::graph) incarnation: Option<uuid::Uuid>,
    pub(in crate::graph) output: Arc<crate::graph::query::api::QueryApiOutput>,
}

impl QuerySubscriptionHead {}
impl CatalogSubscription {
    pub(crate) fn head(&self) -> anyhow::Result<QuerySubscriptionHead> {
        self.head
            .clone()
            .ok_or_else(|| anyhow::anyhow!("subscription has no captured query head"))
    }

    /// Receives the next publication. A bounded subscriber that missed
    /// publications while its query's observers were released for a stop
    /// receives its buffered publications first and then the same typed
    /// `RecvError::Lagged` gap that a broadcast subscriber reports.
    #[cfg(test)]
    pub(crate) async fn receive(&mut self) -> anyhow::Result<ChangeEnvelope> {
        Ok(self.receive_message().await?.envelope)
    }

    pub(crate) async fn receive_message(
        &mut self,
    ) -> anyhow::Result<crate::graph::EnvelopeMessage> {
        match &mut self.receiver {
            SubscriberReceiver::Channel { receiver, lag } => loop {
                use tokio::sync::mpsc::error::TryRecvError;
                let disconnected = match receiver.try_recv() {
                    Ok(envelope) => return Ok(envelope),
                    Err(TryRecvError::Empty) => false,
                    Err(TryRecvError::Disconnected) => true,
                };
                let skipped = lag.skipped.swap(0, std::sync::atomic::Ordering::AcqRel);
                if skipped > 0 {
                    return Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped).into());
                }
                if disconnected {
                    anyhow::bail!("query output subscription closed");
                }
                tokio::select! {
                    biased;
                    envelope = receiver.recv() => {
                        if let Some(envelope) = envelope {
                            return Ok(envelope);
                        }
                    }
                    () = lag.reported.notified() => {}
                }
            },
            SubscriberReceiver::Broadcast(receiver) => receiver.recv().await.map_err(Into::into),
        }
    }

    #[cfg(test)]
    pub(crate) async fn receive_after_head(&mut self) -> anyhow::Result<ChangeEnvelope> {
        Ok(self.receive_message_after_head().await?.envelope)
    }

    pub(crate) async fn receive_message_after_head(
        &mut self,
    ) -> anyhow::Result<crate::graph::EnvelopeMessage> {
        loop {
            let message = self.receive_message().await?;
            if let Some(head) = &self.head {
                if QueryChangeCodec::query_generation(&message.envelope)? == head.generation
                    && QueryRecoveryIdentity::from_query_output(&message.envelope)?.incarnation()
                        == head.incarnation
                    && QueryChangeCodec::query_sequence(&message.envelope)? <= head.sequence
                {
                    continue;
                }
            }
            return Ok(message);
        }
    }
}
impl Drop for CatalogSubscription {
    fn drop(&mut self) {
        if let Some(catalog) = self.catalog.upgrade() {
            catalog.state.lock_recover().subscribers.remove(&self.key);
        }
    }
}
struct CatalogInner {
    graph: Arc<str>,
    state: Mutex<CatalogState>,
    changed: watch::Sender<u64>,
    events: tokio::sync::broadcast::Sender<ChangeEnvelope>,
}

/// A graph-owned catalogue of actual query readers. It never delegates
/// execution or subscriptions to another query host.
#[derive(Clone)]
pub struct QueryResultsCatalog(Arc<CatalogInner>);

pub(in crate::graph) struct QueryRegistration {
    catalog: Weak<CatalogInner>,
    id: ComponentId,
    generation: u64,
}
impl Drop for QueryRegistration {
    fn drop(&mut self) {
        if let Some(catalog) = self.catalog.upgrade() {
            let mut state = catalog.state.lock_recover();
            if state
                .entries
                .get(&self.id)
                .is_some_and(|entry| entry.generation == self.generation)
            {
                if let Some(entry) = state.entries.remove(&self.id) {
                    entry.telemetry.publish(None);
                }
                catalog.changed.send_modify(|version| *version += 1);
            }
        }
    }
}

impl QueryResultsCatalog {
    pub fn new(graph: impl Into<Arc<str>>) -> Result<Self> {
        let graph = graph.into();
        crate::graph::validate_identifier("graph", &graph)?;
        Ok(Self(Arc::new(CatalogInner {
            graph,
            state: Mutex::new(CatalogState {
                entries: BTreeMap::new(),
                next_generation: 1,
                delivery: BTreeMap::new(),
                subscribers: BTreeMap::new(),
                next_subscriber: 1,
                transport: BTreeMap::new(),
                #[cfg(test)]
                metrics: BTreeMap::new(),
            }),
            changed: watch::channel(0).0,
            events: tokio::sync::broadcast::channel(256).0,
        })))
    }
    pub fn graph_id(&self) -> &str {
        &self.0.graph
    }
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<ChangeEnvelope> {
        self.0.events.subscribe()
    }
    #[cfg(test)]
    pub(in crate::graph) async fn publish(&self, envelope: ChangeEnvelope) -> anyhow::Result<()> {
        self.publish_observed(envelope, &ObserverGate::new()).await
    }

    /// Publishes to every current subscriber. A bounded subscriber without
    /// capacity backpressures publication until `observers` is released for a
    /// stop; it then lags instead (see [`CatalogSubscription::receive`]).
    #[cfg(test)]
    pub(in crate::graph) async fn publish_observed(
        &self,
        envelope: ChangeEnvelope,
        observers: &ObserverGate,
    ) -> anyhow::Result<()> {
        self.publish_message(
            crate::graph::EnvelopeMessage::new(
                envelope,
                crate::observability::ExecutionContext::current(),
            ),
            observers,
        )
        .await
    }

    async fn publish_message(
        &self,
        message: crate::graph::EnvelopeMessage,
        observers: &ObserverGate,
    ) -> anyhow::Result<()> {
        let envelope = &message.envelope;
        let id = QueryChangeCodec::metadata(envelope)?.query_id;
        let query = self.get(&id)?.ok_or_else(|| {
            anyhow::anyhow!("query publication is not registered in this catalogue")
        })?;
        let identity = QueryRecoveryIdentity::from_query_output(envelope)?;
        query
            .telemetry
            .publish(Some(crate::observability::QueryHead {
                sequence: QueryChangeCodec::query_sequence(envelope)?,
                epoch: crate::observability::QueryEpoch {
                    generation: QueryChangeCodec::query_generation(envelope)?,
                    config_hash: identity.configuration_hash(),
                    incarnation: identity.incarnation(),
                },
            }));
        let subscribers: Vec<_> = self
            .0
            .state
            .lock_checked("query catalogue ownership")?
            .subscribers
            .iter()
            .filter(|((query, _), _)| query == &id)
            .map(|(key, subscriber)| (key.clone(), subscriber.clone()))
            .collect();
        let deliveries = subscribers.into_iter().map(|(key, subscriber)| {
            let message = message.clone();
            async move {
                let delivered = match subscriber {
                    Subscriber::Channel { sender, lag } => {
                        use tokio::sync::mpsc::error::TrySendError;
                        if lag.skip_while_lagging() {
                            Delivered::Lagged
                        } else {
                            // Reserving is cancellation-safe: a release drops
                            // the wait without consuming capacity.
                            let permit = tokio::select! {
                                biased;
                                permit = sender.reserve() => permit.map(Some).map_err(|_| ()),
                                () = observers.released() => match sender.try_reserve() {
                                    Ok(permit) => Ok(Some(permit)),
                                    Err(TrySendError::Full(())) => Ok(None),
                                    Err(TrySendError::Closed(())) => Err(()),
                                },
                            };
                            match permit {
                                Ok(Some(permit)) => {
                                    permit.send(message);
                                    Delivered::Sent
                                }
                                Ok(None) => {
                                    lag.skip();
                                    Delivered::Lagged
                                }
                                Err(()) => Delivered::Closed,
                            }
                        }
                    }
                    Subscriber::Broadcast(sender) => match sender.send(message) {
                        Ok(_) => Delivered::Sent,
                        Err(_) => Delivered::Closed,
                    },
                };
                (key, delivered)
            }
        });
        for (key, delivered) in futures::future::join_all(deliveries).await {
            if matches!(delivered, Delivered::Lagged) {
                log::debug!("A released query result subscriber without capacity lagged");
            }
            if matches!(delivered, Delivered::Closed) {
                self.0
                    .state
                    .lock_checked("query catalogue ownership")?
                    .subscribers
                    .remove(&key);
                log::trace!("Retired a closed query output subscription");
            }
        }
        if self.0.events.send(message.envelope).is_err() {
            log::trace!(
                "Query publication has no live subscribers; retained results remain available"
            );
        }
        Ok(())
    }
    pub(crate) fn same_registry(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub(in crate::graph) fn configure_delivery(
        &self,
        config: &crate::config::ResolvedQueryConfig,
        default_capacity: usize,
    ) -> anyhow::Result<()> {
        let capacity = config.dispatch_buffer_capacity.unwrap_or(default_capacity);
        anyhow::ensure!(capacity > 0, "query delivery capacity must be nonzero");
        let mut state = self.0.state.lock_checked("query catalogue ownership")?;
        let id = config.id.clone();
        state.delivery.insert(
            id,
            DeliveryConfiguration {
                mode: config.dispatch_mode.unwrap_or_default(),
                capacity,
            },
        );
        Ok(())
    }
    pub(in crate::graph) fn transport_sequence(
        &self,
        stream: &StreamId,
    ) -> anyhow::Result<Arc<std::sync::atomic::AtomicU64>> {
        Ok(self
            .0
            .state
            .lock_checked("query catalogue ownership")?
            .transport
            .entry(stream.clone())
            .or_default()
            .clone())
    }
    pub(crate) async fn subscribe_query_at_head(
        &self,
        id: &ComponentId,
    ) -> anyhow::Result<(CatalogSubscription, u64)> {
        let id = id.clone();
        let (query, mut receiver) = {
            let mut state = self.0.state.lock_checked("query catalogue ownership")?;
            let query = state
                .entries
                .get(&id)
                .ok_or_else(|| anyhow::anyhow!("query is not registered"))?
                .clone();
            // Attach before awaiting a remote head, so intervening output cannot be lost.
            let receiver = self.subscribe_query_locked(&mut state, id.clone())?;
            (query, receiver)
        };
        let head = Self::read_head(&query).await?;
        anyhow::ensure!(
            self.get(&id)?
                .is_some_and(|current| current.generation == query.generation),
            "query changed while attaching its result subscription"
        );
        let sequence = head.sequence;
        receiver.head = Some(head);
        Ok((receiver, sequence))
    }

    async fn read_head(query: &CatalogQuery) -> anyhow::Result<QuerySubscriptionHead> {
        let (sequence, generation, incarnation) = query.output.head().await?;
        query
            .telemetry
            .publish(Some(crate::observability::QueryHead {
                sequence,
                epoch: crate::observability::QueryEpoch {
                    generation,
                    config_hash: query.output.configuration_hash(),
                    incarnation,
                },
            }));
        Ok(QuerySubscriptionHead {
            sequence,
            generation,
            config_hash: query.output.configuration_hash(),
            incarnation,
            output: query.output.clone(),
        })
    }

    /// Capture while the query is registered. The reader retains only output
    /// state, not index handles, and remains usable after permanent shutdown.
    #[cfg(test)]
    pub(crate) fn output_generation_reader(
        &self,
        id: &ComponentId,
    ) -> anyhow::Result<QueryOutputGenerationReader> {
        let query = self
            .get(id)?
            .ok_or_else(|| anyhow::anyhow!("query is not registered"))?;
        let crate::graph::query::api::QueryApiOutput::Local(output) = query.output.as_ref() else {
            anyhow::bail!("query generation reads require an active component");
        };
        Ok(QueryOutputGenerationReader {
            results: output.results.clone(),
        })
    }
    fn subscribe_query_locked(
        &self,
        state: &mut CatalogState,
        id: ComponentId,
    ) -> anyhow::Result<CatalogSubscription> {
        let configuration = state
            .delivery
            .get(&id)
            .ok_or_else(|| anyhow::anyhow!("query delivery is not configured"))?;
        let (subscriber, receiver) = match configuration.mode {
            crate::DispatchMode::Channel => {
                let (sender, receiver) = tokio::sync::mpsc::channel(configuration.capacity);
                let lag = Arc::new(ChannelLag::default());
                (
                    Subscriber::Channel {
                        sender,
                        lag: lag.clone(),
                    },
                    SubscriberReceiver::Channel { receiver, lag },
                )
            }
            crate::DispatchMode::Broadcast => {
                let (sender, receiver) = tokio::sync::broadcast::channel(configuration.capacity);
                (
                    Subscriber::Broadcast(sender),
                    SubscriberReceiver::Broadcast(receiver),
                )
            }
        };
        let sequence = state.next_subscriber;
        state.next_subscriber = sequence
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("subscriber generation exhausted"))?;
        let key = (id, sequence);
        state.subscribers.insert(key.clone(), subscriber);
        Ok(CatalogSubscription {
            receiver,
            catalog: Arc::downgrade(&self.0),
            key,
            head: None,
        })
    }
    #[cfg(test)]
    pub(in crate::graph) fn configure_metrics(
        &self,
        id: &ComponentId,
        metrics: Arc<crate::metrics::QueryOutputMetrics>,
    ) -> anyhow::Result<()> {
        self.0
            .state
            .lock_checked("query catalogue ownership")?
            .metrics
            .insert(id.clone(), metrics);
        Ok(())
    }
    #[cfg(test)]
    pub(in crate::graph) fn configured_metrics(
        &self,
        id: &ComponentId,
    ) -> anyhow::Result<Option<Arc<crate::metrics::QueryOutputMetrics>>> {
        Ok(self
            .0
            .state
            .lock_checked("query catalogue ownership")?
            .metrics
            .get(id)
            .cloned())
    }
}

pub struct QueryResultsOutlet {
    descriptor: ComponentDescriptor,
    catalog: QueryResultsCatalog,
    observers: Arc<ObserverGate>,
}

fn outlet_descriptor(id: ComponentId) -> GraphResult<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        id,
        vec![PortDescriptor::new(
            PortId::try_new("in")?,
            PortDirection::Input,
            QueryChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
    )?)
}

impl QueryResultsOutlet {
    // INVARIANT: an outlet descriptor built from a valid component ID is valid.
    #[allow(clippy::expect_used)]
    pub fn new(id: ComponentId, catalog: QueryResultsCatalog) -> Self {
        Self {
            descriptor: outlet_descriptor(id).expect("outlet"),
            catalog,
            observers: Arc::new(ObserverGate::new()),
        }
    }
}
#[async_trait::async_trait]
impl Component for QueryResultsOutlet {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    crate::passive_component_lifecycle!();
}
#[async_trait::async_trait]
impl EnvelopeReaction for QueryResultsOutlet {
    fn observes_handled_branch_latency(&self) -> bool {
        false
    }
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    fn observer_delivery(&self) -> Option<Arc<dyn ObserverDelivery>> {
        // Live result subscribers are observers, not delivery obligations:
        // durable consumers recover gaps from the query's outbox.
        Some(self.observers.clone())
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.catalog
            .publish_message(
                crate::graph::EnvelopeMessage::new(input.envelope, input.execution_context),
                &self.observers,
            )
            .await
    }
}

pub struct QueryResultsOutletFactory {
    descriptor: FactoryDescriptor,
}
/// The kind of a query's own results outlet.
pub(in crate::graph) const LIB_QUERY_RESULTS_OUTLET: &str = "drasi.lib/query-results-outlet";

impl Default for QueryResultsOutletFactory {
    // INVARIANT: a constant implementation identity is valid.
    #[allow(clippy::expect_used)]
    fn default() -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(LIB_QUERY_RESULTS_OUTLET, "1")
                    .expect("implementation"),
                role: ComponentRole::Reaction,
                configuration_version: 1,
                configuration: ConfigurationSchema::default(),
                dependencies: BTreeMap::from([(
                    Arc::from("catalog"),
                    ResourceRequirement::exactly_one::<QueryResultsCatalog>(
                        ResourceRole::QueryCatalog,
                    ),
                )]),
            },
        }
    }
}
#[async_trait::async_trait]
impl ComponentFactory for QueryResultsOutletFactory {
    fn describe(
        &self,
        _context: &crate::graph::ConstructionContext,
    ) -> anyhow::Result<crate::graph::ComponentDescription> {
        Ok(crate::graph::ComponentDescription::undeclared())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration: BTreeMap<Arc<str>, serde_json::Value> =
            serde_json::from_value(crate::graph::literal_configuration(configuration)?)?;
        Ok(ComponentSpecification {
            descriptor: outlet_descriptor(id)?,
            role: self.descriptor.role,
            completion: Some(ReactionCompletion::Handled),
            implementation: self.descriptor.implementation.clone(),
            configuration_version: self.descriptor.configuration_version,
            configuration: configuration
                .into_iter()
                .map(|(key, value)| (key, ConfigurationValue::Literal(value)))
                .collect(),
            dependencies: BTreeMap::new(),
        })
    }
    fn validate(&self, spec: &ComponentSpecification) -> anyhow::Result<()> {
        let expected = outlet_descriptor(spec.descriptor.id().clone())?;
        if spec.descriptor != expected || spec.completion != Some(ReactionCompletion::Handled) {
            anyhow::bail!("query result outlet requires a typed, locally handled input");
        }
        Ok(())
    }
    fn validate_scope(
        &self,
        graph: &str,
        spec: &ComponentSpecification,
        _: &BTreeMap<ResourceId, ResourceSpecification>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<()> {
        self.validate(spec)?;
        if let Some(catalog) = spec
            .dependencies
            .get("catalog")
            .and_then(|ids| ids.first())
            .and_then(|id| resources.get(id))
        {
            if catalog.get::<QueryResultsCatalog>()?.graph_id() != graph {
                anyhow::bail!("query outlet catalogue belongs to another graph");
            }
        }
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let catalog = context
            .resources::<QueryResultsCatalog>("catalog")
            .map_err(ComponentCreationError::terminal)?
            .pop()
            .ok_or_else(|| {
                ComponentCreationError::terminal(anyhow::anyhow!("missing query catalogue"))
            })?;
        Ok(ConstructedComponent::reaction(Box::new(
            QueryResultsOutlet::new(context.component_id, catalog.as_ref().clone()),
        )))
    }
}

impl QueryResultsCatalog {
    #[allow(clippy::too_many_arguments)]
    #[cfg(test)]
    pub(in crate::graph) fn register(
        &self,
        id: ComponentId,
        reader: Arc<crate::graph::query_output::QueryOutputProvider>,
        progress: Option<Arc<QuerySourceProgress>>,
        config_hash: u64,
        incarnation: Arc<std::sync::RwLock<Option<uuid::Uuid>>>,
        checkpoint: Arc<std::sync::RwLock<Option<Arc<dyn drasi_core::interface::CheckpointStore>>>>,
        output_persistence: Arc<std::sync::RwLock<Option<bool>>>,
    ) -> anyhow::Result<QueryRegistration> {
        self.register_output(
            id,
            Arc::new(crate::graph::query::api::QueryApiOutput::Local(
                LocalQueryOutput {
                    config_hash,
                    results: reader.results(),
                    reader,
                    progress,
                    incarnation,
                    _checkpoint: checkpoint,
                    output_persistence,
                },
            )),
        )
    }

    pub(in crate::graph) fn register_output(
        &self,
        id: ComponentId,
        output: Arc<crate::graph::query::api::QueryApiOutput>,
    ) -> anyhow::Result<QueryRegistration> {
        let mut state = self.0.state.lock_checked("query catalogue ownership")?;
        let generation = state.next_generation;
        state.next_generation = generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("query reader generation exhausted"))?;
        if let Some(previous) = state.entries.insert(
            id.clone(),
            CatalogQuery {
                generation,
                output,
                telemetry: Arc::new(Default::default()),
            },
        ) {
            previous.telemetry.publish(None);
        }
        self.0.changed.send_modify(|version| *version += 1);
        Ok(QueryRegistration {
            catalog: Arc::downgrade(&self.0),
            id,
            generation,
        })
    }
    #[cfg(test)]
    pub(crate) async fn snapshot_response(
        &self,
        id: &ComponentId,
        timeout: Duration,
    ) -> anyhow::Result<crate::query_results::SnapshotResponse> {
        let (snapshot, hash) = self.query_snapshot(id, timeout).await?;
        if let Some(metrics) = self.configured_metrics(&id.clone())? {
            metrics.record_snapshot_fetch();
        }
        crate::graph::query::api::snapshot_response_parts(id, &snapshot, hash)
    }
    #[cfg(test)]
    pub(crate) async fn outbox_response(
        &self,
        id: &ComponentId,
        after: u64,
        timeout: Duration,
    ) -> std::result::Result<crate::query_results::OutboxResponse, crate::query_results::FetchError>
    {
        let view = self.query_view(id, timeout).await.map_err(|error| {
            log::warn!("Outbox is not available: {error:#}");
            if error
                .downcast_ref::<tokio::time::error::Elapsed>()
                .is_some()
            {
                crate::query_results::FetchError::TimedOut
            } else {
                crate::query_results::FetchError::NotRunning {
                    status: crate::ComponentStatus::Error,
                }
            }
        })?;
        crate::graph::query::api::outbox_response(&view, after)
    }
    pub(in crate::graph) fn get(&self, id: &ComponentId) -> anyhow::Result<Option<CatalogQuery>> {
        Ok(self
            .0
            .state
            .lock_checked("query catalogue ownership")?
            .entries
            .get(id)
            .cloned())
    }
    pub(in crate::graph) async fn ready(
        &self,
        id: &ComponentId,
        timeout: Duration,
    ) -> anyhow::Result<CatalogQuery> {
        let id = id.clone();
        let mut changed = self.0.changed.subscribe();
        tokio::time::timeout(timeout, async {
            loop {
                let entry = self.get(&id)?;
                if let Some(entry) = entry {
                    let wait = entry.output.wait_ready();
                    tokio::select! {
                        result = wait => {
                            if self.get(&id)?.is_some_and(|current| current.generation == entry.generation) {
                                result?;
                                return Ok(entry);
                            }
                        }
                        result = changed.changed() => { result?; }
                    }
                } else { changed.changed().await?; }
            }
        }).await?
    }

    fn require_registration(&self, id: &ComponentId, entry: &CatalogQuery) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.get(&id.clone())?
                .is_some_and(|current| current.generation == entry.generation),
            GraphError::StaleGeneration
        );
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::graph) async fn query_view(
        &self,
        id: &ComponentId,
        timeout: Duration,
    ) -> anyhow::Result<drasi_contracts::QueryOutputView> {
        tokio::time::timeout(timeout, async {
            let entry = self.ready(id, timeout).await?;
            let view = entry.output.view().await?;
            self.require_registration(id, &entry)?;
            Ok(view)
        })
        .await?
    }

    pub(in crate::graph) async fn query_snapshot(
        &self,
        id: &ComponentId,
        timeout: Duration,
    ) -> anyhow::Result<(QueryResultSnapshot, u64)> {
        tokio::time::timeout(timeout, async {
            let entry = self.ready(id, timeout).await?;
            let snapshot = entry.output.snapshot().await?;
            self.require_registration(id, &entry)?;
            Ok((snapshot, entry.output.configuration_hash()))
        })
        .await?
    }

    pub async fn snapshot(
        &self,
        id: &ComponentId,
        timeout: Duration,
    ) -> anyhow::Result<QueryResultSnapshot> {
        Ok(self.query_snapshot(id, timeout).await?.0)
    }
    pub async fn replay(
        &self,
        id: &ComponentId,
        after: u64,
        timeout: Duration,
    ) -> anyhow::Result<Vec<ChangeEnvelope>> {
        tokio::time::timeout(timeout, async {
            let entry = self.ready(id, timeout).await?;
            let replay = entry.output.replay(after).await?;
            self.require_registration(id, &entry)?;
            Ok(replay)
        })
        .await?
    }
}

#[cfg(test)]
mod tests;
