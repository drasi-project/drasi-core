// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! An ordered SourceChange middleware pipeline without a continuous query.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use anyhow::Context;
use async_trait::async_trait;
use drasi_core::{
    graph::IndexProvider,
    in_memory_index::in_memory_element_index::InMemoryElementIndex,
    interface::ElementIndex,
    middleware::{MiddlewareContainer, MiddlewareTypeRegistry, SourceMiddlewarePipeline},
    models::{SourceChange, SourceMiddlewareConfig},
};
use tokio::sync::Notify;

use crate::graph::transformers::middleware_recovery::TransformStore as MiddlewareStore;
use crate::graph::{
    Component, ComponentCreationError, ComponentDescriptor, ComponentFactory, ComponentId,
    ComponentRole, ComponentSpecification, ConfigurationField, ConfigurationSchema,
    ConfigurationType, ConfigurationValue, ConstructedComponent, ConstructionContext,
    DurableMiddlewareOptions, FactoryDescriptor, GraphChangeCodec, GraphProducerIdentity,
    GraphProducerProgress, ImplementationIdentity, InputEnvelope, MiddlewareRecoveryError,
    OutputEnvelope, PipeCapability, PipeRequirements, PortDescriptor, PortDirection, PortId,
    QueryIndexProviderResource, QueryMiddlewareResource, QuerySourceProgress,
    QuerySourceProgressResource, ResourceHandle, ResourceId, ResourceRequirement, ResourceRole,
    ResourceSpecification, StreamId, Transformer, WakeupSource,
};

/// The middleware transformer's kind.
pub const LIB_MIDDLEWARE_TRANSFORMER: &str = "drasi.lib/middleware-transformer";

pub(in crate::graph) use drasi_query_common::validate_middleware_configs;

fn validate_pipeline(names: &BTreeSet<&str>, pipeline: &[String]) -> anyhow::Result<()> {
    for name in pipeline {
        crate::graph::validate_identifier("middleware pipeline step", name)?;
        anyhow::ensure!(
            names.contains(name.as_str()),
            "pipeline references undeclared middleware {name}"
        );
    }
    Ok(())
}

/// Middleware definitions and their execution order, using the query middleware
/// configuration format. All connected producers use the same pipeline.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MiddlewareTransformerDefinition {
    pub id: ComponentId,
    pub output_stream: StreamId,
    pub middleware: Vec<SourceMiddlewareConfig>,
    pub pipeline: Vec<String>,
}

impl MiddlewareTransformerDefinition {
    /// One graph-change input and output. Multiple producers may connect to `in`.
    pub fn descriptor(&self) -> ComponentDescriptor {
        descriptor(self.id.clone(), false)
    }

    /// Durable mode requires FIFO/backpressure input and every outgoing branch
    /// to retain accepted output without loss until explicit consumer acknowledgement.
    pub fn durable_descriptor(&self) -> ComponentDescriptor {
        descriptor(self.id.clone(), true)
    }

    /// Declare this transformer using a supplied middleware registry resource.
    /// Bind the `out` port to `output_stream` when connecting the graph.
    pub fn specification(&self, registry: ResourceId) -> anyhow::Result<ComponentSpecification> {
        self.specify(registry, None, None)
    }

    /// Uses `QueryIndexProviderResource` for the actual persistent index provider.
    /// An optional `source_progress` dependency may name a
    /// `QuerySourceProgressResource` owned by this middleware component.
    pub fn durable_specification(
        &self,
        registry: ResourceId,
        indexes: ResourceId,
        options: DurableMiddlewareOptions,
    ) -> anyhow::Result<ComponentSpecification> {
        crate::graph::validate_identifier("middleware graph", &options.graph_id)?;
        self.specify(registry, Some(indexes), Some(options))
    }

    fn specify(
        &self,
        registry: ResourceId,
        indexes: Option<ResourceId>,
        options: Option<DurableMiddlewareOptions>,
    ) -> anyhow::Result<ComponentSpecification> {
        let settings = MiddlewareSettings {
            stream: Some(self.output_stream.clone()),
            graph_id: options.as_ref().map(|options| options.graph_id.clone()),
            volatile: Some(options.is_none()),
            middleware: self.middleware.clone(),
            pipeline: self.pipeline.clone(),
            outbox_capacity: options.as_ref().map(|options| options.outbox_capacity),
        };
        let mut dependencies = BTreeMap::from([(Arc::from("middleware"), vec![registry])]);
        if let Some(indexes) = indexes {
            dependencies.insert(Arc::from("indexes"), vec![indexes]);
        }
        Ok(ComponentSpecification {
            descriptor: descriptor(self.id.clone(), settings.durable()),
            role: ComponentRole::Transformer,
            completion: None,
            implementation: ImplementationIdentity::try_new(LIB_MIDDLEWARE_TRANSFORMER, "1")?,
            configuration_version: 1,
            configuration: settings.configuration()?,
            dependencies,
        })
    }
}

/// The stored settings (4.5): the authored middleware, pipeline and outbox
/// capacity, and the derived output stream, graph ID and volatility. As a
/// transaction step it takes only `middleware` and `pipeline` and is never
/// durable on its own.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MiddlewareSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stream: Option<StreamId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    graph_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    volatile: Option<bool>,
    middleware: Vec<SourceMiddlewareConfig>,
    pipeline: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outbox_capacity: Option<std::num::NonZeroUsize>,
}

impl MiddlewareSettings {
    fn of(configuration: &BTreeMap<Arc<str>, ConfigurationValue>) -> anyhow::Result<Self> {
        let values = configuration
            .iter()
            .map(|(name, value)| match value.literal() {
                Some(value) => Ok((name.to_string(), value)),
                None => anyhow::bail!(
                    "configuration field {name} of a middleware transformer cannot take a reference"
                ),
            })
            .collect::<anyhow::Result<serde_json::Map<_, _>>>()?;
        Ok(serde_json::from_value(serde_json::Value::Object(values))?)
    }

    /// Durable exactly when DrasiLib says the component's store is.
    fn durable(&self) -> bool {
        self.volatile == Some(false)
    }

    /// The durable options, which a durable store requires and a volatile
    /// one refuses.
    fn options(&self) -> anyhow::Result<Option<DurableMiddlewareOptions>> {
        match (self.durable(), self.outbox_capacity, &self.graph_id) {
            (true, Some(outbox_capacity), Some(graph_id)) => {
                crate::graph::validate_identifier("middleware graph", graph_id)?;
                Ok(Some(DurableMiddlewareOptions {
                    graph_id: graph_id.clone(),
                    outbox_capacity,
                }))
            }
            (true, None, _) => anyhow::bail!(
                "missing configuration field outboxCapacity: a middleware transformer on a durable store keeps its accepted outputs until every consumer has acknowledged them"
            ),
            (true, Some(_), None) => anyhow::bail!("missing configuration field graphId"),
            (false, Some(_), _) => anyhow::bail!(
                "configuration field outboxCapacity applies only to a middleware transformer on a durable store"
            ),
            (false, None, _) => Ok(None),
        }
    }

    fn validate(&self) -> anyhow::Result<()> {
        self.options()?;
        for name in &self.pipeline {
            crate::graph::validate_identifier("middleware pipeline step", name)?;
        }
        let names = validate_middleware_configs(&self.middleware, None)?;
        validate_pipeline(&names, &self.pipeline)
    }

    fn configuration(&self) -> anyhow::Result<BTreeMap<Arc<str>, ConfigurationValue>> {
        let serde_json::Value::Object(values) = serde_json::to_value(self)? else {
            anyhow::bail!("middleware settings are an object");
        };
        Ok(values
            .into_iter()
            .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
            .collect())
    }
}

// INVARIANT: the port names are constant and valid, and a descriptor with one
// input and one distinct output is always accepted.
#[allow(clippy::expect_used)]
fn descriptor(id: ComponentId, durable: bool) -> ComponentDescriptor {
    ComponentDescriptor::try_new(
        id,
        vec![
            PortDescriptor::new(
                PortId::try_new("in").expect("constant port"),
                PortDirection::Input,
                GraphChangeCodec::schema().descriptor().clone(),
                if durable {
                    PipeRequirements::new([
                        PipeCapability::FifoPerStream,
                        PipeCapability::Backpressure,
                    ])
                } else {
                    PipeRequirements::default()
                },
            ),
            PortDescriptor::new(
                PortId::try_new("out").expect("constant port"),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                if durable {
                    PipeRequirements::new([
                        PipeCapability::DurableAcceptance,
                        PipeCapability::Replay,
                        PipeCapability::ExplicitAcknowledgement,
                        PipeCapability::Backpressure,
                        PipeCapability::FifoPerStream,
                    ])
                } else {
                    PipeRequirements::default()
                },
            ),
        ],
    )
    .expect("middleware transformer descriptor")
}

struct ProcessingGuard {
    failed: Arc<AtomicBool>,
    progress: Option<Arc<QuerySourceProgress>>,
    complete: bool,
}

impl Drop for ProcessingGuard {
    fn drop(&mut self) {
        if !self.complete {
            self.failed.store(true, Ordering::Release);
            if let Some(progress) = &self.progress {
                progress.fail();
            }
        }
    }
}

#[derive(Default)]
struct PendingWakeup {
    pending: AtomicBool,
    notify: Notify,
}

impl PendingWakeup {
    fn set(&self, pending: bool) {
        self.pending.store(pending, Ordering::Release);
        self.notify.notify_waiters();
    }
}

#[async_trait]
impl WakeupSource for PendingWakeup {
    async fn wait(&self) -> anyhow::Result<()> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.pending.load(Ordering::Acquire) {
                return Ok(());
            }
            notified.await;
        }
    }

    async fn has_pending(&self) -> anyhow::Result<bool> {
        Ok(self.pending.load(Ordering::Acquire))
    }
}

pub(in crate::graph) async fn remember(
    elements: &dyn ElementIndex,
    changes: &[SourceChange],
) -> anyhow::Result<()> {
    let slots = Vec::new();
    for change in changes {
        match change {
            SourceChange::Insert { element } | SourceChange::Replace { element } => {
                elements.set_element(element, &slots).await?;
            }
            SourceChange::Update {
                element,
                removed_properties,
            } => {
                change.validate()?;
                let mut merged = element.clone();
                if let Some(previous) = elements.get_element(element.reference()).await? {
                    anyhow::ensure!(
                        std::mem::discriminant(&merged) == std::mem::discriminant(previous.as_ref()),
                        "middleware update cannot change an existing node into a relationship or vice versa"
                    );
                    merged.merge_missing_properties_except(previous.as_ref(), removed_properties);
                }
                elements.set_element(&merged, &slots).await?;
            }
            SourceChange::Delete { metadata } => {
                elements.delete_element(&metadata.reference).await?;
            }
            SourceChange::Future { .. } => {}
        }
    }
    Ok(())
}

/// Reuses the continuous-query middleware pipeline for graph-change events.
///
/// Each new input produces one logical output batch, including an empty batch
/// when filtering removes every change. This preserves downstream progress.
/// Expansion stays in that batch, avoiding repeated raw source sequences across
/// separate outputs. Context, timestamp, source position and input lineage remain
/// intact; the transformer assigns its own output stream and sequence.
///
/// [`Self::new`] is explicitly volatile. [`Self::new_durable`] atomically persists
/// previous emitted elements, committed input progress, and exact transformed
/// output. Direct callers must drain continuations and call
/// [`Transformer::delivery_completed`] only after all branches accept durably.
/// Recovery emissions precede live input. Retried input replays retained output
/// without rerunning middleware; already-confirmed, evicted input needs no new
/// emission because the durable outgoing transports own its redelivery.
///
/// Durability covers the supplied index and emitted changes, not hidden mutable
/// state or external side effects inside a custom middleware implementation.
pub struct MiddlewareTransformer {
    definition: MiddlewareTransformerDefinition,
    descriptor: ComponentDescriptor,
    pipeline: SourceMiddlewarePipeline,
    elements: Arc<dyn ElementIndex>,
    /// Set at start, from the incarnation the graph assigned the output.
    identity: Option<GraphProducerIdentity>,
    durable: Option<MiddlewareStore>,
    source_progress: Option<Arc<QuerySourceProgress>>,
    pending: VecDeque<u64>,
    deferred: Option<InputEnvelope>,
    wakeup: Arc<PendingWakeup>,
    output_port: PortId,
    sequence: u64,
    running: bool,
    failed: Arc<AtomicBool>,
}

impl MiddlewareTransformer {
    pub fn new(
        definition: MiddlewareTransformerDefinition,
        registry: Arc<MiddlewareTypeRegistry>,
    ) -> anyhow::Result<Self> {
        let names = validate_middleware_configs(&definition.middleware, Some(&registry))?;
        validate_pipeline(&names, &definition.pipeline)?;
        let container = MiddlewareContainer::new(
            &registry,
            definition
                .middleware
                .iter()
                .cloned()
                .map(Arc::new)
                .collect(),
        )?;
        let pipeline = SourceMiddlewarePipeline::new(
            &container,
            definition
                .pipeline
                .iter()
                .map(|name| Arc::from(name.as_str()))
                .collect(),
        )?;
        Ok(Self {
            descriptor: definition.descriptor(),
            identity: None,
            definition,
            pipeline,
            elements: Arc::new(InMemoryElementIndex::new()),
            durable: None,
            source_progress: None,
            pending: VecDeque::new(),
            deferred: None,
            wakeup: Arc::new(PendingWakeup::default()),
            output_port: PortId::try_new("out")?,
            sequence: 0,
            running: false,
            failed: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Opens actual persistent resources; `start` validates/reloads their state
    /// before admitting input. Memory, incomplete, or non-atomic bundles fail.
    pub async fn new_durable(
        definition: MiddlewareTransformerDefinition,
        registry: Arc<MiddlewareTypeRegistry>,
        provider: Arc<dyn IndexProvider>,
        options: DurableMiddlewareOptions,
    ) -> anyhow::Result<Self> {
        let scope = options.graph_id.clone();
        Self::new_durable_scoped(definition, registry, provider, options, scope).await
    }

    async fn new_durable_scoped(
        definition: MiddlewareTransformerDefinition,
        registry: Arc<MiddlewareTypeRegistry>,
        provider: Arc<dyn IndexProvider>,
        options: DurableMiddlewareOptions,
        scope: String,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !provider.durability().is_volatile(),
            "durable middleware rejects volatile providers"
        );
        crate::graph::validate_identifier("middleware graph", &options.graph_id)?;
        let mut transformer = Self::new(definition, registry)?;
        let indexes = provider
            .create_indexes(&options.graph_id, &transformer.definition.id)
            .await?;
        let store = MiddlewareStore::new(indexes, &transformer.definition, options, scope)?;
        transformer.elements = store.elements();
        transformer.failed = store.bindings.failure.clone();
        transformer.descriptor = transformer.definition.durable_descriptor();
        transformer.durable = Some(store);
        Ok(transformer)
    }

    /// Bind replay-capable, streaming source adapters (`enable_bootstrap=false`)
    /// to this middleware's committed recovery boundary, not a downstream query's
    /// unrelated logical cursor. Query bootstrap/reset is not a middleware bootstrap.
    pub fn with_source_progress(
        mut self,
        progress: Arc<QuerySourceProgress>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !self.running,
            "bind source progress before starting middleware"
        );
        let durable = self.durable.as_ref().ok_or_else(|| {
            anyhow::anyhow!("source recovery progress requires durable middleware")
        })?;
        anyhow::ensure!(
            progress.graph_id() == durable.graph_id() && progress.query_id() == &self.definition.id,
            "source progress belongs to another graph/component"
        );
        progress.require_stream_replay();
        progress.pending();
        self.source_progress = Some(progress);
        Ok(self)
    }

    fn publish_progress(&self) -> anyhow::Result<()> {
        if let (Some(progress), Some(durable)) = (&self.source_progress, &self.durable) {
            progress.publish(durable.progress()?);
        }
        Ok(())
    }

    fn guard(&self) -> ProcessingGuard {
        ProcessingGuard {
            failed: self.failed.clone(),
            progress: self.source_progress.clone(),
            complete: false,
        }
    }

    fn check_running(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.running, "middleware transformer is not running");
        anyhow::ensure!(
            !self.failed.load(Ordering::Acquire),
            "middleware transformer requires reconstruction before processing"
        );
        Ok(())
    }

    fn outputs(
        &self,
        envelope: crate::graph::ChangeEnvelope,
        context: crate::graph::ExecutionContext,
    ) -> Vec<OutputEnvelope> {
        vec![OutputEnvelope {
            execution_context: context,
            port: self.output_port.clone(),
            envelope,
        }]
    }

    async fn continue_pending(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        if let Some(sequence) = self.pending.front().copied() {
            let output = self
                .durable
                .as_mut()
                .context("durable replay")?
                .replay(sequence)
                .await?;
            self.pending.pop_front();
            self.wakeup
                .set(!self.pending.is_empty() || self.deferred.is_some());
            return Ok(self.outputs(output, crate::graph::ExecutionContext::default()));
        }
        if let Some(input) = self.deferred.take() {
            self.wakeup.set(false);
            let scope = crate::observability::ExecutionScope::capture()
                .with_context(input.execution_context.clone());
            return scope.scope(self.process(input)).await;
        }
        self.wakeup.set(false);
        Ok(Vec::new())
    }

    async fn process(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::ensure!(input.port.as_str() == "in", "unknown middleware input port");
        let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        if let Some(durable) = &mut self.durable {
            let output = durable
                .process(
                    &input.envelope,
                    changes,
                    &self.pipeline,
                    self.source_progress.as_deref(),
                )
                .await?;
            self.publish_progress()?;
            return Ok(output.map_or_else(Vec::new, |envelope| {
                self.outputs(envelope, input.execution_context.clone())
            }));
        }
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("middleware output sequence exhausted"))?;
        let mut output = Vec::new();
        for change in changes {
            let transformed = self
                .pipeline
                .process(change, self.elements.clone())
                .await
                .with_context(|| format!("middleware pipeline failed in {}", self.definition.id))?;
            remember(self.elements.as_ref(), &transformed).await?;
            output.extend(transformed);
        }
        let mut envelope = GraphChangeCodec::derive_changes(
            &input.envelope,
            &output,
            self.definition.output_stream.clone(),
            sequence,
        )?;
        let identity = self
            .identity
            .as_ref()
            .context("middleware transformer has not started")?;
        GraphProducerProgress::annotate(&mut envelope, identity, sequence)?;
        self.sequence = sequence;
        Ok(self.outputs(envelope, input.execution_context))
    }
}

/// The declaration of a middleware transformer, durable exactly when its
/// `indexes` store is ([`super::built_in_declaration`]).
fn middleware_declaration(
    descriptor: &drasi_contracts::ComponentDescriptor,
    durable: bool,
) -> drasi_contracts::InstanceDeclaration {
    super::built_in_declaration(descriptor, durable, "indexes")
}

/// The kind lists of middleware ([`middleware_declaration`]).
fn middleware_kind_capabilities() -> drasi_contracts::KindCapabilities {
    super::built_in_kind_capabilities("indexes")
}

#[async_trait]
impl Component for MiddlewareTransformer {
    fn description(&self) -> crate::graph::ComponentDescription {
        middleware_declaration(self.descriptor(), self.durable.is_some()).relations
    }
    fn claims(&self) -> drasi_contracts::InstanceClaims {
        middleware_declaration(self.descriptor(), self.durable.is_some()).claims()
    }
    // INVARIANT: durable middleware validates atomic resource participation
    #[allow(clippy::expect_used)]
    fn recovery_contract(&self) -> crate::graph::ComponentRecovery {
        match &self.durable {
            Some(store) => {
                let contract =
                    crate::graph::ComponentRecovery::transactional(store.transaction.resources())
                        .expect("durable middleware validates atomic resource participation")
                        .with_output_bindings(store.bindings.clone());
                match &self.source_progress {
                    Some(progress) => contract.with_committed_progress(progress.clone()),
                    None => contract,
                }
            }
            None => crate::graph::ComponentRecovery::default(),
        }
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        let options = self
            .durable
            .as_ref()
            .map(|durable| durable.options().clone());
        Ok(serde_json::to_value(MiddlewareSettings {
            stream: Some(self.definition.output_stream.clone()),
            graph_id: options.as_ref().map(|options| options.graph_id.clone()),
            volatile: Some(options.is_none()),
            middleware: self.definition.middleware.clone(),
            pipeline: self.definition.pipeline.clone(),
            outbox_capacity: options.map(|options| options.outbox_capacity),
        })?)
    }

    async fn start(&mut self, context: &crate::graph::StartContext) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.failed.load(Ordering::Acquire),
            "middleware transformer must be reconstructed after failed or cancelled processing"
        );
        if self.running {
            return Ok(());
        }
        let incarnation = context.output_incarnation(&self.output_port)?;
        if self.durable.is_none()
            && self
                .identity
                .as_ref()
                .is_none_or(|identity| identity.incarnation() != incarnation)
        {
            self.identity = Some(GraphProducerIdentity::volatile(
                "volatile".into(),
                "volatile".into(),
                self.definition.id.clone(),
                self.definition.output_stream.clone(),
                incarnation,
            )?);
        }
        let mut guard = self.guard();
        if let Some(progress) = &self.source_progress {
            progress.pending();
        }
        if let Some(durable) = &mut self.durable {
            durable
                .recover(incarnation, context.persistent_connections().clone())
                .await?;
            self.pending = durable.pending()?;
            self.deferred = None;
            self.wakeup.set(!self.pending.is_empty());
            self.publish_progress()?;
        }
        self.running = true;
        guard.complete = true;
        Ok(())
    }

    async fn stop(&mut self, _context: &crate::graph::StopContext) -> anyhow::Result<()> {
        self.running = false;
        self.wakeup.set(false);
        if let Some(durable) = &self.durable {
            if self.failed.load(Ordering::Acquire) || durable.transaction.recovery_required() {
                if let Some(progress) = &self.source_progress {
                    progress.fail();
                }
                durable.transaction.shutdown().await?;
            } else if let Err(error) = durable.transaction.quiesce().await {
                self.failed.store(true, Ordering::Release);
                if let Some(progress) = &self.source_progress {
                    progress.fail();
                }
                return Err(error.into());
            } else if let Some(progress) = &self.source_progress {
                progress.pending();
            }
        }
        Ok(())
    }

    crate::passive_component_lifecycle!(initialize, pause, resume, dispose);
}

#[async_trait]
impl Transformer for MiddlewareTransformer {
    async fn bind_output_destinations(
        &mut self,
        bindings: &crate::graph::OutputBindings,
    ) -> anyhow::Result<()> {
        self.check_running()?;
        let mut guard = self.guard();
        if let Some(store) = &mut self.durable {
            store.bind_output_destinations(bindings).await?;
            self.pending = store.pending()?;
            self.wakeup
                .set(!self.pending.is_empty() || self.deferred.is_some());
        } else {
            anyhow::ensure!(
                bindings.destinations().is_empty(),
                "volatile middleware does not track durable output destinations"
            );
        }
        guard.complete = true;
        Ok(())
    }

    fn has_pending_emissions(&self) -> bool {
        !self.pending.is_empty() || self.deferred.is_some()
    }

    fn wakeup_source(&self) -> Option<Arc<dyn WakeupSource>> {
        self.durable
            .as_ref()
            .map(|_| self.wakeup.clone() as Arc<dyn WakeupSource>)
    }

    async fn on_wakeup(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.continue_transform().await
    }

    async fn continue_transform(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.check_running()?;
        let mut guard = self.guard();
        let result = self.continue_pending().await;
        guard.complete = retryable_result(&result);
        result
    }

    async fn delivery_completed(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        self.check_running()?;
        let mut guard = self.guard();
        if let Some(durable) = &mut self.durable {
            durable.confirm(outputs).await?;
        }
        guard.complete = true;
        Ok(())
    }

    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.check_running()?;
        anyhow::ensure!(
            self.deferred.is_none(),
            "drain middleware continuations before more input"
        );
        let mut guard = self.guard();
        let result = if self.pending.is_empty() {
            self.process(input).await
        } else {
            self.deferred = Some(input);
            self.continue_pending().await
        };
        guard.complete = retryable_result(&result);
        result
    }
}

fn retryable_result(result: &anyhow::Result<Vec<OutputEnvelope>>) -> bool {
    result.as_ref().map_or_else(
        |error| {
            matches!(
                error.downcast_ref::<MiddlewareRecoveryError>(),
                Some(MiddlewareRecoveryError::RetentionExhausted)
            )
        },
        |_| true,
    )
}

/// Builds a MiddlewareTransformer from its `middleware`, `pipeline` and
/// derived `stream` settings and one `QueryMiddlewareResource` dependency.
/// With `volatile: false` it is durable: it needs `graphId`,
/// `outboxCapacity` and persistent `indexes`; `source_progress` optionally
/// exposes the middleware's own committed input boundary.
pub struct MiddlewareTransformerFactory {
    descriptor: FactoryDescriptor,
}

#[async_trait]
impl crate::graph::TransactionalTransformer for MiddlewareTransformer {
    fn transaction_input_schema(&self) -> Arc<crate::graph::Schema> {
        GraphChangeCodec::schema()
    }

    fn transaction_output_schema(&self) -> Arc<crate::graph::Schema> {
        GraphChangeCodec::schema()
    }

    async fn transform_in_transaction(
        &self,
        input: crate::graph::ChangeEnvelope,
        context: &crate::graph::TransactionContext<'_>,
    ) -> anyhow::Result<crate::graph::ChangeEnvelope> {
        anyhow::ensure!(
            self.durable.is_none() && !self.running && !self.failed.load(Ordering::Acquire),
            "transactional middleware must be a fresh non-running participant"
        );
        let mut changes = Vec::new();
        for change in GraphChangeCodec::decode_changes(&input)? {
            let output = self
                .pipeline
                .process_with_index(change, context.middleware_index())
                .await?;
            remember(context.middleware_index(), &output).await?;
            changes.extend(output);
        }
        context.validate()?;
        let batch = GraphChangeCodec::encode_changes(
            &changes,
            self.definition.output_stream.clone(),
            input.system().sequence(),
            input.system().timestamp(),
        )?;
        context.derive_with_control(
            &input,
            batch.changes().clone(),
            batch.system().control().cloned(),
        )
    }
}

/// The settings a definition writes and those DrasiLib derives (4.5).
// INVARIANT: constant middleware settings
#[allow(clippy::expect_used)]
fn settings_schema() -> ConfigurationSchema {
    use drasi_contracts::definition::{DerivedSetting, DERIVED_KEYWORD};
    let setting = |value_type, required, description: &str, keywords| {
        ConfigurationField::described(value_type, required, description, keywords)
            .expect("constant middleware settings")
    };
    let derived = |value_type, description: &str, setting_kind: DerivedSetting| {
        setting(
            value_type,
            false,
            description,
            serde_json::json!({DERIVED_KEYWORD: setting_kind.as_str()}),
        )
    };
    ConfigurationSchema {
        fields: BTreeMap::from([
            (
                Arc::from("stream"),
                derived(
                    ConfigurationType::String,
                    "The stream of the `out` port.",
                    DerivedSetting::Stream,
                ),
            ),
            (
                Arc::from("graphId"),
                derived(
                    ConfigurationType::String,
                    "The ID of the graph, which scopes durable state.",
                    DerivedSetting::GraphId,
                ),
            ),
            (
                Arc::from("volatile"),
                derived(
                    ConfigurationType::Boolean,
                    "Whether the component's store is volatile; with a durable store the transformer is durable.",
                    DerivedSetting::Volatile,
                ),
            ),
            (
                Arc::from("middleware"),
                setting(
                    ConfigurationType::Array,
                    true,
                    "The middleware definitions, in the format the query plugin's middleware settings use: each has a `name`, a `kind` the host's middleware registry holds, and that kind's `config`.",
                    serde_json::json!({"items": {
                        "type": "object",
                        "required": ["name", "kind", "config"],
                        "properties": {
                            "name": {"type": "string", "minLength": 1, "pattern": drasi_contracts::ComponentName::JSON_SCHEMA_PATTERN},
                            "kind": {"type": "string", "minLength": 1},
                            "config": {"type": "object"},
                        },
                        "additionalProperties": false,
                    }}),
                ),
            ),
            (
                Arc::from("pipeline"),
                setting(
                    ConfigurationType::Array,
                    true,
                    "Names from `middleware`, in the order they run. Every input goes through the same pipeline.",
                    serde_json::json!({"items": {"type": "string", "minLength": 1}}),
                ),
            ),
            (
                Arc::from("outboxCapacity"),
                setting(
                    ConfigurationType::Integer,
                    false,
                    "How many accepted outputs are kept until every consumer has acknowledged them. Required with a durable store; refused with a volatile one.",
                    serde_json::json!({"minimum": 1}),
                ),
            ),
        ]),
        allow_additional: false,
    }
}

impl Default for MiddlewareTransformerFactory {
    // INVARIANT: middleware implementation
    #[allow(clippy::expect_used)]
    fn default() -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(LIB_MIDDLEWARE_TRANSFORMER, "1")
                    .expect("middleware implementation"),
                role: ComponentRole::Transformer,
                configuration_version: 1,
                configuration: settings_schema(),
                dependencies: BTreeMap::from([
                    (
                        Arc::from("middleware"),
                        ResourceRequirement::exactly_one::<QueryMiddlewareResource>(
                            ResourceRole::Middleware,
                        ),
                    ),
                    (
                        Arc::from("indexes"),
                        ResourceRequirement {
                            minimum: 0,
                            ..ResourceRequirement::exactly_one::<QueryIndexProviderResource>(
                                ResourceRole::IndexBackend,
                            )
                        },
                    ),
                    (
                        Arc::from("source_progress"),
                        ResourceRequirement {
                            minimum: 0,
                            ..ResourceRequirement::exactly_one::<QuerySourceProgressResource>(
                                ResourceRole::Checkpoint,
                            )
                        },
                    ),
                ]),
            },
        }
    }
}

#[async_trait]
impl ComponentFactory for MiddlewareTransformerFactory {
    /// Durable exactly when its store is.
    fn declare(
        &self,
        request: &crate::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_contracts::InstanceDeclaration> {
        Ok(middleware_declaration(
            &request.specification.descriptor,
            MiddlewareSettings::of(&request.specification.configuration)?.durable(),
        ))
    }
    fn kind_capabilities(&self) -> drasi_contracts::KindCapabilities {
        middleware_kind_capabilities()
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn record_namespace(
        &self,
        _specification: &ComponentSpecification,
        _port: &PortId,
    ) -> Option<drasi_contracts::definition::RecordNamespace> {
        Some(drasi_contracts::definition::RecordNamespace::FromInput)
    }

    fn transactional_step(&self) -> bool {
        true
    }

    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration =
            crate::graph::configuration_settings(&self.descriptor.configuration, configuration)?;
        for name in ["volatile", "outboxCapacity"] {
            crate::graph::literal_setting(
                &configuration,
                name,
                "whether the transformer is durable",
            )?;
        }
        let durable = matches!(
            configuration.get("volatile"),
            Some(ConfigurationValue::Literal(serde_json::Value::Bool(false)))
        );
        let specification = ComponentSpecification {
            descriptor: descriptor(id, durable),
            role: ComponentRole::Transformer,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: self.descriptor.configuration_version,
            configuration,
            dependencies: BTreeMap::new(),
        };
        if specification
            .configuration
            .values()
            .all(|value| value.literal().is_some())
        {
            MiddlewareSettings::of(&specification.configuration)?.validate()?;
        }
        Ok(specification)
    }

    fn validate(&self, spec: &ComponentSpecification) -> anyhow::Result<()> {
        let settings = MiddlewareSettings::of(&spec.configuration)?;
        let durable = settings.durable();
        anyhow::ensure!(
            spec.role == ComponentRole::Transformer
                && spec.completion.is_none()
                && spec.descriptor == descriptor(spec.descriptor.id().clone(), durable),
            "middleware transformer requires graph-change input and output ports"
        );
        let indexes = spec.dependencies.get("indexes").map_or(0, Vec::len);
        anyhow::ensure!(
            if durable { indexes == 1 } else { indexes == 0 },
            "durable middleware requires exactly one index provider; volatile mode takes none"
        );
        anyhow::ensure!(
            durable
                || spec
                    .dependencies
                    .get("source_progress")
                    .is_none_or(Vec::is_empty),
            "volatile middleware cannot declare persistent source progress"
        );
        anyhow::ensure!(
            settings.stream.is_some(),
            "missing configuration field stream"
        );
        settings.validate()
    }

    fn validate_resources(
        &self,
        spec: &ComponentSpecification,
        _declarations: &BTreeMap<ResourceId, ResourceSpecification>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<()> {
        self.validate(spec)?;
        for id in spec.dependencies.get("indexes").into_iter().flatten() {
            if let Some(handle) = resources.get(id) {
                anyhow::ensure!(
                    !handle
                        .get::<QueryIndexProviderResource>()?
                        .0
                        .durability()
                        .is_volatile(),
                    "durable middleware rejects volatile providers"
                );
            }
        }
        let configs = MiddlewareSettings::of(&spec.configuration)?.middleware;
        for id in spec.dependencies.get("middleware").into_iter().flatten() {
            if let Some(resource) = resources.get(id) {
                let registry = resource.get::<QueryMiddlewareResource>()?;
                validate_middleware_configs(&configs, Some(&registry.0))?;
            }
        }
        Ok(())
    }

    fn validate_scope(
        &self,
        graph_id: &str,
        spec: &ComponentSpecification,
        declarations: &BTreeMap<ResourceId, ResourceSpecification>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<()> {
        self.validate_resources(spec, declarations, resources)?;
        if let Some(options) = MiddlewareSettings::of(&spec.configuration)?.options()? {
            anyhow::ensure!(
                options.graph_id == graph_id,
                "middleware durability belongs to another graph"
            );
        }
        for id in spec
            .dependencies
            .get("source_progress")
            .into_iter()
            .flatten()
        {
            if let Some(handle) = resources.get(id) {
                let progress = handle.get::<QuerySourceProgressResource>()?;
                anyhow::ensure!(
                    progress.0.graph_id() == graph_id
                        && progress.0.query_id() == spec.descriptor.id(),
                    "source progress belongs to another graph/component"
                );
            }
        }
        Ok(())
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> Result<ConstructedComponent, ComponentCreationError> {
        let registry = context
            .resources::<QueryMiddlewareResource>("middleware")
            .map_err(ComponentCreationError::terminal)?
            .pop()
            .ok_or_else(|| {
                ComponentCreationError::terminal(anyhow::anyhow!("missing middleware registry"))
            })?;
        let settings: MiddlewareSettings = serde_json::from_value(serde_json::Value::Object(
            context
                .configuration()
                .iter()
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect(),
        ))
        .map_err(ComponentCreationError::terminal)?;
        let stream = settings.stream.clone().ok_or_else(|| {
            ComponentCreationError::terminal(anyhow::anyhow!("missing middleware output stream"))
        })?;
        let options = settings
            .options()
            .map_err(ComponentCreationError::terminal)?;
        let definition = MiddlewareTransformerDefinition {
            id: context.component_id.clone(),
            output_stream: stream,
            middleware: settings.middleware,
            pipeline: settings.pipeline,
        };
        let mut transformer = if let Some(options) = options {
            if options.graph_id != context.graph_id.as_ref() {
                return Err(ComponentCreationError::terminal(anyhow::anyhow!(
                    "middleware durability belongs to another graph"
                )));
            }
            let provider = context
                .resources::<QueryIndexProviderResource>("indexes")
                .map_err(ComponentCreationError::terminal)?
                .pop()
                .ok_or_else(|| {
                    ComponentCreationError::terminal(anyhow::anyhow!(
                        "missing durable middleware indexes"
                    ))
                })?;
            MiddlewareTransformer::new_durable_scoped(
                definition,
                registry.0.clone(),
                provider.0.clone(),
                options,
                context.instance_id.to_string(),
            )
            .await
            .map_err(ComponentCreationError::terminal)?
        } else {
            MiddlewareTransformer::new(definition, registry.0.clone())
                .map_err(ComponentCreationError::terminal)?
        };
        if context
            .specification
            .dependencies
            .contains_key("source_progress")
        {
            if let Some(progress) = context
                .resources::<QuerySourceProgressResource>("source_progress")
                .map_err(ComponentCreationError::terminal)?
                .pop()
            {
                transformer = transformer
                    .with_source_progress(progress.0.clone())
                    .map_err(ComponentCreationError::terminal)?;
            }
        }
        Ok(ConstructedComponent::transformer(Box::new(transformer)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::lifecycle_contexts;
    use drasi_core::{
        interface::{
            MiddlewareError, MiddlewareSetupError, SourceMiddleware, SourceMiddlewareFactory,
        },
        models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
    };
    use tokio::sync::Notify;

    fn definition() -> MiddlewareTransformerDefinition {
        MiddlewareTransformerDefinition {
            id: crate::test_fixtures::component_id(731),
            output_stream: StreamId::try_new("middleware/out").expect("stream"),
            middleware: Vec::new(),
            pipeline: Vec::new(),
        }
    }

    fn input(sequence: u64) -> InputEnvelope {
        InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in").expect("port"),
            envelope: GraphChangeCodec::encode_change(
                SourceChange::Insert {
                    element: Element::Node {
                        metadata: ElementMetadata {
                            reference: ElementReference::new("source", &sequence.to_string()),
                            labels: Arc::from([Arc::from("Item")]),
                            effective_from: sequence,
                        },
                        properties: ElementPropertyMap::from(serde_json::json!({"value":sequence})),
                    },
                },
                StreamId::try_new("source/out").expect("stream"),
                sequence,
                None,
            )
            .expect("input"),
        }
    }

    struct WaitingMiddleware(Arc<Notify>);

    impl SourceMiddlewareFactory for WaitingMiddleware {
        fn name(&self) -> String {
            "waiting".into()
        }

        fn create(
            &self,
            _: &SourceMiddlewareConfig,
        ) -> Result<Arc<dyn SourceMiddleware>, MiddlewareSetupError> {
            Ok(Arc::new(Self(self.0.clone())))
        }
    }

    #[async_trait]
    impl SourceMiddleware for WaitingMiddleware {
        async fn process(
            &self,
            _: SourceChange,
            _: &dyn ElementIndex,
        ) -> Result<Vec<SourceChange>, MiddlewareError> {
            self.0.notify_one();
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn cancelled_processing_cannot_restart_with_potentially_partial_state() {
        let entered = Arc::new(Notify::new());
        let mut registry = MiddlewareTypeRegistry::new();
        registry.register(Arc::new(WaitingMiddleware(entered.clone())));
        let mut definition = definition();
        definition.middleware.push(SourceMiddlewareConfig::new(
            "waiting",
            "wait",
            serde_json::Map::new(),
        ));
        definition.pipeline.push("wait".into());
        let mut transformer = MiddlewareTransformer::new(definition.clone(), Arc::new(registry))
            .expect("transformer");
        transformer
            .start(&lifecycle_contexts::start())
            .await
            .expect("start");
        {
            let processing = transformer.transform(input(1));
            tokio::pin!(processing);
            tokio::select! {
                result = &mut processing => panic!("unexpected completion: {result:?}"),
                _ = entered.notified() => {}
            }
        }
        transformer
            .stop(&lifecycle_contexts::stop())
            .await
            .expect("stop");
        assert!(transformer
            .start(&lifecycle_contexts::start())
            .await
            .is_err());
        assert_eq!(transformer.sequence, 0);
    }

    #[tokio::test]
    async fn sequence_exhaustion_fails_before_changing_element_state() {
        let mut transformer =
            MiddlewareTransformer::new(definition(), Arc::new(MiddlewareTypeRegistry::new()))
                .expect("transformer");
        transformer.sequence = u64::MAX;
        transformer
            .start(&lifecycle_contexts::start())
            .await
            .expect("start");
        assert!(transformer.transform(input(1)).await.is_err());
        assert_eq!(transformer.sequence, u64::MAX);
        assert!(transformer
            .elements
            .get_element(&ElementReference::new("source", "1"))
            .await
            .expect("lookup")
            .is_none());
        transformer
            .stop(&lifecycle_contexts::stop())
            .await
            .expect("stop");
        assert!(transformer
            .start(&lifecycle_contexts::start())
            .await
            .is_err());
    }

    #[tokio::test]
    async fn stopping_preserves_state_and_the_output_sequence() {
        let mut transformer =
            MiddlewareTransformer::new(definition(), Arc::new(MiddlewareTypeRegistry::new()))
                .expect("transformer");
        assert!(transformer.transform(input(1)).await.is_err());
        transformer
            .start(&lifecycle_contexts::start())
            .await
            .expect("start");
        let first = transformer.transform(input(1)).await.expect("first");
        transformer
            .stop(&lifecycle_contexts::stop())
            .await
            .expect("stop");
        assert!(transformer.transform(input(2)).await.is_err());
        transformer
            .start(&lifecycle_contexts::start())
            .await
            .expect("restart");
        let second = transformer.transform(input(2)).await.expect("second");
        assert_eq!(first[0].envelope.system().sequence(), 1);
        assert_eq!(second[0].envelope.system().sequence(), 2);
        assert!(transformer
            .elements
            .get_element(&ElementReference::new("source", "1"))
            .await
            .expect("retained state")
            .is_some());
    }
}
