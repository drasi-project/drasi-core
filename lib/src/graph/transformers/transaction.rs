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

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use anyhow::Context;
use async_trait::async_trait;
use bytes::Bytes;
use drasi_core::{graph::IndexProvider, middleware::MiddlewareTypeRegistry};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::graph::{transformers::middleware_recovery::TransformStore, *};

/// The transaction transformer's kind.
pub(in crate::graph) const LIB_TRANSACTION_TRANSFORMER: &str = "drasi.lib/transaction-transformer";
const MAX_BATCH_BYTES: usize = 64 * 1024 * 1024;

/// Explicit opt-in to execution inside another component's transaction.
///
/// Ordinary `Transformer` execution is unchanged. The container calls only this
/// method, not the step's standalone lifecycle, transform, wakeup or delivery
/// hooks. Implementations must use the borrowed context for all mutable business
/// state, perform no external side effects, start no workers, and never commit.
/// Immutable configuration and computation-only caches may remain on `self`.
///
/// One input batch produces one output batch. Filtering uses an empty change set;
/// expansion uses multiple ordered operations in that batch. Nothing is published
/// outside the container until all steps and the shared transaction succeed.
#[async_trait]
pub trait TransactionalTransformer: Transformer {
    fn transaction_input_schema(&self) -> Arc<Schema>;
    fn transaction_output_schema(&self) -> Arc<Schema>;

    async fn transform_in_transaction(
        &self,
        input: ChangeEnvelope,
        context: &TransactionContext<'_>,
    ) -> anyhow::Result<ChangeEnvelope>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransactionStepDefinition {
    pub id: ComponentId,
    pub implementation: ImplementationIdentity,
    pub configuration_version: u32,
    pub configuration: serde_json::Value,
}

/// Configuration-only construction, with no I/O, workers, storage or activation.
/// The return type makes participation an implementation contract, not a flag
/// that could incorrectly upgrade an ordinary transformer to transactional use.
pub trait TransactionalTransformerFactory: Send + Sync {
    fn implementation(&self) -> ImplementationIdentity;
    fn configuration_version(&self) -> u32;
    fn create(
        &self,
        definition: &TransactionStepDefinition,
    ) -> anyhow::Result<Box<dyn TransactionalTransformer>>;
}

#[derive(Default)]
pub struct TransactionalTransformerRegistry {
    factories: BTreeMap<ImplementationIdentity, Arc<dyn TransactionalTransformerFactory>>,
}

impl TransactionalTransformerRegistry {
    // INVARIANT: unique built-in transactional transformer
    #[allow(clippy::expect_used)]
    pub fn standard(middleware: Arc<MiddlewareTypeRegistry>) -> Self {
        let mut registry = Self::default();
        registry
            .register(Arc::new(TransactionalMiddlewareFactory(middleware)))
            .expect("unique built-in transactional transformer");
        registry
    }

    pub fn register(
        &mut self,
        factory: Arc<dyn TransactionalTransformerFactory>,
    ) -> anyhow::Result<()> {
        let implementation = factory.implementation();
        drasi_contracts::data::validate_identifier(
            "transaction implementation",
            &implementation.name,
        )?;
        drasi_contracts::data::validate_identifier(
            "transaction implementation version",
            &implementation.version,
        )?;
        if let Some(plugin) = &implementation.plugin {
            drasi_contracts::data::validate_identifier("transaction plugin", &plugin.id)?;
            drasi_contracts::data::validate_identifier(
                "transaction plugin version",
                &plugin.version,
            )?;
        }
        anyhow::ensure!(
            factory.configuration_version() > 0,
            "invalid step configuration version"
        );
        anyhow::ensure!(
            !self.factories.contains_key(&implementation),
            "duplicate transactional transformer implementation"
        );
        self.factories.insert(implementation, factory);
        Ok(())
    }

    fn create(
        &self,
        definition: &TransactionStepDefinition,
    ) -> anyhow::Result<Box<dyn TransactionalTransformer>> {
        let factory = self
            .factories
            .get(&definition.implementation)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "implementation {} does not have a registered transactional factory",
                    definition.implementation.name
                )
            })?;
        anyhow::ensure!(
            factory.configuration_version() == definition.configuration_version,
            "unsupported transactional step configuration version"
        );
        factory
            .create(definition)
            .with_context(|| format!("construct transaction step {}", definition.id))
    }
}

pub struct TransactionalTransformerRegistryResource(pub Arc<TransactionalTransformerRegistry>);

/// A linear sequence and its shared persistent transaction/storage boundary.
/// Step IDs select isolated storage areas and must remain stable on reopen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransactionTransformerDefinition {
    pub graph_id: String,
    pub id: ComponentId,
    pub output_stream: StreamId,
    pub steps: Vec<TransactionStepDefinition>,
    pub outbox_capacity: NonZeroUsize,
}

impl TransactionTransformerDefinition {
    pub fn descriptor(
        &self,
        registry: &TransactionalTransformerRegistry,
    ) -> anyhow::Result<ComponentDescriptor> {
        Ok(Prepared::new(self, registry)?.descriptor)
    }

    pub fn specification(
        &self,
        registry: &TransactionalTransformerRegistry,
        registry_id: ResourceId,
        indexes_id: ResourceId,
    ) -> anyhow::Result<ComponentSpecification> {
        Ok(ComponentSpecification {
            descriptor: self.descriptor(registry)?,
            role: ComponentRole::Transformer,
            completion: None,
            implementation: ImplementationIdentity::try_new(LIB_TRANSACTION_TRANSFORMER, "1")?,
            configuration_version: 1,
            configuration: BTreeMap::from([(
                Arc::from("transaction"),
                ConfigurationValue::Literal(serde_json::to_value(self)?),
            )]),
            dependencies: BTreeMap::from([
                (Arc::from("transformers"), vec![registry_id]),
                (Arc::from("indexes"), vec![indexes_id]),
            ]),
        })
    }
}

struct Step {
    definition: TransactionStepDefinition,
    descriptor: ComponentDescriptor,
    input: Arc<Schema>,
    output: Arc<Schema>,
    transformer: Box<dyn TransactionalTransformer>,
}

struct Prepared {
    steps: Vec<Step>,
    descriptor: ComponentDescriptor,
    codec: EnvelopeCodec,
    schemas: Vec<Arc<Schema>>,
}

impl Prepared {
    fn new(
        definition: &TransactionTransformerDefinition,
        registry: &TransactionalTransformerRegistry,
    ) -> anyhow::Result<Self> {
        drasi_contracts::data::validate_identifier("transaction graph", &definition.graph_id)?;
        anyhow::ensure!(
            !definition.steps.is_empty(),
            "transaction sequence must not be empty"
        );
        let mut ids = BTreeSet::new();
        let mut schemas: BTreeMap<(SchemaId, u32), Arc<Schema>> = BTreeMap::new();
        let mut steps: Vec<Step> = Vec::new();
        for config in &definition.steps {
            anyhow::ensure!(
                ids.insert(config.id.clone()),
                "duplicate transaction step ID"
            );
            let transformer = registry.create(config)?;
            let descriptor = transformer.descriptor().clone();
            anyhow::ensure!(
                descriptor.id() == &config.id,
                "transaction step descriptor ID mismatch"
            );
            anyhow::ensure!(
                !transformer.requires_readiness_confirmation()
                    && transformer.wakeup_source().is_none()
                    && !transformer.has_pending_emissions(),
                "transaction steps cannot run independent wakeups or pending work"
            );
            let inputs: Vec<_> = descriptor
                .ports()
                .iter()
                .filter(|port| port.direction() == PortDirection::Input)
                .collect();
            let outputs: Vec<_> = descriptor
                .ports()
                .iter()
                .filter(|port| port.direction() == PortDirection::Output)
                .collect();
            anyhow::ensure!(
                inputs.len() == 1 && outputs.len() == 1,
                "transaction steps require exactly one input and one output"
            );
            let input = transformer.transaction_input_schema();
            let output = transformer.transaction_output_schema();
            drasi_contracts::data::validate_schema(inputs[0].schema(), input.descriptor())?;
            drasi_contracts::data::validate_schema(outputs[0].schema(), output.descriptor())?;
            if let Some(previous) = steps.last() {
                drasi_contracts::data::validate_schema(
                    previous.output.descriptor(),
                    input.descriptor(),
                )?;
            }
            for schema in [&input, &output] {
                let key = (
                    schema.descriptor().id().clone(),
                    schema.descriptor().version().value(),
                );
                if let Some(previous) = schemas.get(&key) {
                    drasi_contracts::data::validate_schema(
                        previous.descriptor(),
                        schema.descriptor(),
                    )?;
                } else {
                    schemas.insert(key, schema.clone());
                }
            }
            steps.push(Step {
                definition: config.clone(),
                descriptor,
                input,
                output,
                transformer,
            });
        }
        let descriptor = ComponentDescriptor::try_new(
            definition.id.clone(),
            vec![
                PortDescriptor::new(
                    PortId::try_new("in")?,
                    PortDirection::Input,
                    steps[0].input.descriptor().clone(),
                    PipeRequirements::new([
                        PipeCapability::FifoPerStream,
                        PipeCapability::Backpressure,
                    ]),
                ),
                PortDescriptor::new(
                    PortId::try_new("out")?,
                    PortDirection::Output,
                    steps
                        .last()
                        .context("nonempty sequence")?
                        .output
                        .descriptor()
                        .clone(),
                    PipeRequirements::new([
                        PipeCapability::FifoPerStream,
                        PipeCapability::Backpressure,
                        PipeCapability::DurableAcceptance,
                        PipeCapability::Replay,
                        PipeCapability::ExplicitAcknowledgement,
                    ]),
                ),
            ],
        )?;
        let mut codec =
            EnvelopeCodec::new(const { NonZeroUsize::new(MAX_BATCH_BYTES).expect("limit") });
        let schemas: Vec<_> = schemas.into_values().collect();
        for schema in &schemas {
            codec.register_schema(schema.clone())?;
        }
        Ok(Self {
            steps,
            descriptor,
            codec,
            schemas,
        })
    }
}

#[derive(Default)]
struct TransactionWakeup {
    pending: AtomicBool,
    notify: Notify,
}

impl TransactionWakeup {
    fn set(&self, pending: bool) {
        self.pending.store(pending, Ordering::Release);
        self.notify.notify_waiters();
    }
}

#[async_trait]
impl WakeupSource for TransactionWakeup {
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

struct RunGuard {
    failed: Arc<AtomicBool>,
    progress: Option<Arc<QuerySourceProgress>>,
    complete: bool,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if !self.complete {
            self.failed.store(true, Ordering::Release);
            if let Some(progress) = &self.progress {
                progress.fail();
            }
        }
    }
}

/// One graph component, one shared commit, no pipes between its ordered steps.
/// State, input progress and final output commit before the output is returned.
/// Failed/cancelled processing requires reconstruction; retained committed output
/// is replayed without invoking any of the steps again.
struct LinearTransaction {
    definition: TransactionTransformerDefinition,
    prepared: Prepared,
    store: TransformStore,
    step_stream_prefix: String,
    pending: VecDeque<u64>,
    deferred: Option<InputEnvelope>,
    wakeup: Arc<TransactionWakeup>,
    progress: Option<Arc<QuerySourceProgress>>,
    failed: Arc<AtomicBool>,
    running: bool,
}

impl LinearTransaction {
    pub(crate) async fn new(
        definition: TransactionTransformerDefinition,
        registry: Arc<TransactionalTransformerRegistry>,
        provider: Arc<dyn IndexProvider>,
    ) -> anyhow::Result<Self> {
        let scope = definition.graph_id.clone();
        Self::new_scoped(definition, registry, provider, scope).await
    }

    async fn new_scoped(
        definition: TransactionTransformerDefinition,
        registry: Arc<TransactionalTransformerRegistry>,
        provider: Arc<dyn IndexProvider>,
        scope: String,
    ) -> anyhow::Result<Self> {
        let prepared = Prepared::new(&definition, &registry)?;
        anyhow::ensure!(
            !provider.is_volatile(),
            "transaction transformer requires persistent atomic storage"
        );
        let indexes = provider
            .create_indexes(&definition.graph_id, &definition.id)
            .await?;
        let store = TransformStore::configured(
            indexes,
            definition.id.clone(),
            definition.output_stream.clone(),
            DurableMiddlewareOptions {
                graph_id: definition.graph_id.clone(),
                outbox_capacity: definition.outbox_capacity,
            },
            scope.clone(),
            serde_json::to_value((
                LIB_TRANSACTION_TRANSFORMER,
                1u32,
                &scope,
                &definition,
                &prepared.descriptor,
                prepared
                    .steps
                    .iter()
                    .map(|step| &step.descriptor)
                    .collect::<Vec<_>>(),
            ))?,
            prepared
                .steps
                .last()
                .context("nonempty sequence")?
                .output
                .clone(),
            prepared.schemas.clone(),
        )?;
        store
            .bindings
            .bind_standalone_owner(&provider, Arc::downgrade(&store.transaction))?;
        let step_stream_prefix = format!(
            "transaction-step/{}/{}/{}",
            crate::graph::inspection::entities::encode_entity_key(&scope),
            crate::graph::inspection::entities::encode_entity_key(&definition.graph_id),
            crate::graph::inspection::entities::encode_entity_key(definition.id.as_str()),
        );
        Ok(Self {
            definition,
            prepared,
            failed: store.bindings.failure.clone(),
            store,
            step_stream_prefix,
            pending: VecDeque::new(),
            deferred: None,
            wakeup: Arc::new(TransactionWakeup::default()),
            progress: None,
            running: false,
        })
    }

    pub(crate) fn step_descriptors(&self) -> impl Iterator<Item = &ComponentDescriptor> {
        self.prepared.steps.iter().map(|step| &step.descriptor)
    }

    pub(crate) fn with_source_progress(
        mut self,
        progress: Arc<QuerySourceProgress>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !self.running,
            "bind transaction source progress before start"
        );
        anyhow::ensure!(
            progress.graph_id() == self.definition.graph_id
                && progress.component_id() == &self.definition.id,
            "source progress belongs to another transaction transformer"
        );
        progress.require_stream_replay();
        progress.pending();
        self.progress = Some(progress);
        Ok(self)
    }

    fn guard(&self) -> RunGuard {
        RunGuard {
            failed: self.failed.clone(),
            progress: self.progress.clone(),
            complete: false,
        }
    }

    fn check_running(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.running, "transaction transformer is not running");
        anyhow::ensure!(
            !self.failed.load(Ordering::Acquire),
            "transaction transformer requires reconstruction after failed or cancelled processing"
        );
        Ok(())
    }

    // INVARIANT: port
    #[allow(clippy::expect_used)]
    fn outputs(
        envelope: ChangeEnvelope,
        context: crate::graph::ExecutionContext,
    ) -> Vec<OutputEnvelope> {
        vec![OutputEnvelope {
            execution_context: context,
            port: PortId::try_new("out").expect("port"),
            envelope,
        }]
    }

    async fn process(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::ensure!(
            input.port.as_str() == "in",
            "unknown transaction input port"
        );
        let prepared = &self.prepared;
        let stream = self.definition.output_stream.clone();
        let step_stream_prefix = &self.step_stream_prefix;
        let envelope = &input.envelope;
        drasi_contracts::data::validate_schema(
            prepared.steps[0].input.descriptor(),
            envelope.changes().schema(),
        )?;
        prepared.codec.decode(&prepared.codec.encode(envelope)?)?;
        let output = self
            .store
            .process_envelope(
                envelope,
                self.progress.as_deref(),
                |elements, emission| async move {
                    let mut current = envelope.clone();
                    for step in &prepared.steps {
                        anyhow::ensure!(
                            step.transformer.descriptor() == &step.descriptor,
                            "transaction step changed its descriptor"
                        );
                        drasi_contracts::data::validate_schema(
                            step.input.descriptor(),
                            current.changes().schema(),
                        )?;
                        let context = TransactionContext::new(
                            &step.definition.id,
                            elements.as_ref(),
                            StreamId::try_new(format!(
                                "{step_stream_prefix}/{}",
                                crate::graph::inspection::entities::encode_entity_key(
                                    step.definition.id.as_str()
                                ),
                            ))?,
                            emission,
                        );
                        current = step
                            .transformer
                            .transform_in_transaction(current, &context)
                            .await
                            .with_context(|| {
                                format!("transaction step {} failed", step.definition.id)
                            })?;
                        context.validate()?;
                        drasi_contracts::data::validate_schema(
                            step.output.descriptor(),
                            current.changes().schema(),
                        )?;
                        current = context.finish(current)?;
                        // Decode through the registered validator before a later step can
                        // consume records produced with a permissive or foreign validator.
                        prepared.codec.decode(&prepared.codec.encode(&current)?)?;
                    }
                    let changes = ChangeSet::try_new(
                        ChangeSetId::try_new(
                            stream.as_str(),
                            Bytes::copy_from_slice(&emission.to_be_bytes()),
                        )?,
                        current.changes().schema().clone(),
                        current.changes().operations().to_vec(),
                    )?;
                    let mut system = SystemMetadata::new(stream.clone(), emission)
                        .with_ordering(current.system().ordering());
                    if let Some(timestamp) = envelope.system().timestamp() {
                        system = system.with_timestamp(timestamp);
                    }
                    if let Some(position) = envelope.system().source_position() {
                        system = system.with_source_position(position.clone());
                    }
                    if let Some(control) = current.system().control() {
                        system = system.with_control(control.clone());
                    }
                    Ok(current.derive(emission_id(&stream, emission)?, changes, system))
                },
            )
            .await?;
        if let Some(progress) = &self.progress {
            progress.publish(self.store.progress()?);
        }
        Ok(output.map_or_else(Vec::new, |envelope| {
            Self::outputs(envelope, input.execution_context.clone())
        }))
    }

    async fn continue_pending(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        if let Some(sequence) = self.pending.front().copied() {
            let envelope = self.store.replay(sequence).await?;
            self.pending.pop_front();
            self.wakeup
                .set(!self.pending.is_empty() || self.deferred.is_some());
            return Ok(Self::outputs(
                envelope,
                crate::graph::ExecutionContext::default(),
            ));
        }
        self.wakeup.set(false);
        match self.deferred.take() {
            Some(input) => {
                let scope = crate::observability::ExecutionScope::capture()
                    .with_context(input.execution_context.clone());
                scope.scope(self.process(input)).await
            }
            None => Ok(Vec::new()),
        }
    }

    fn completed(result: &anyhow::Result<Vec<OutputEnvelope>>) -> bool {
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
}

#[async_trait]
impl Component for LinearTransaction {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    // INVARIANT: transaction store validates atomic resource participation
    #[allow(clippy::expect_used)]
    fn recovery_contract(&self) -> crate::graph::ComponentRecovery {
        let contract =
            crate::graph::ComponentRecovery::transactional(self.store.transaction.resources())
                .expect("transaction store validates atomic resource participation")
                .with_output_bindings(self.store.bindings.clone());
        match &self.progress {
            Some(progress) => contract.with_committed_progress(progress.clone()),
            None => contract,
        }
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.prepared.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({"transaction": self.definition}))
    }

    async fn start(&mut self, _context: &crate::graph::StartContext) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.failed.load(Ordering::Acquire),
            "failed transaction transformer requires reconstruction"
        );
        if self.running {
            return Ok(());
        }
        let mut guard = self.guard();
        if let Some(progress) = &self.progress {
            progress.pending();
        }
        self.store.recover().await?;
        self.pending = self.store.pending()?;
        self.deferred = None;
        self.wakeup.set(!self.pending.is_empty());
        if let Some(progress) = &self.progress {
            progress.publish(self.store.progress()?);
        }
        self.running = true;
        guard.complete = true;
        Ok(())
    }

    async fn stop(&mut self, _context: &crate::graph::StopContext) -> anyhow::Result<()> {
        self.running = false;
        self.wakeup.set(false);
        if self.failed.load(Ordering::Acquire) || self.store.transaction.recovery_required() {
            if let Some(progress) = &self.progress {
                progress.fail();
            }
            self.store.transaction.shutdown().await?;
        } else {
            let mut guard = self.guard();
            self.store.transaction.quiesce().await?;
            if let Some(progress) = &self.progress {
                progress.pending();
            }
            guard.complete = true;
        }
        Ok(())
    }

    crate::passive_component_lifecycle!(initialize, pause, resume, dispose);
}

#[async_trait]
impl Transformer for LinearTransaction {
    async fn bind_output_destinations(&mut self, bindings: &OutputBindings) -> anyhow::Result<()> {
        self.check_running()?;
        let mut guard = self.guard();
        self.store.bind_output_destinations(bindings).await?;
        self.pending = self.store.pending()?;
        self.wakeup
            .set(!self.pending.is_empty() || self.deferred.is_some());
        guard.complete = true;
        Ok(())
    }

    fn has_pending_emissions(&self) -> bool {
        !self.pending.is_empty() || self.deferred.is_some()
    }
    fn wakeup_source(&self) -> Option<Arc<dyn WakeupSource>> {
        Some(self.wakeup.clone())
    }
    async fn on_wakeup(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.continue_transform().await
    }
    async fn continue_transform(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.check_running()?;
        let mut guard = self.guard();
        let result = self.continue_pending().await;
        guard.complete = Self::completed(&result);
        result
    }
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.check_running()?;
        anyhow::ensure!(
            self.deferred.is_none(),
            "drain transaction continuations before accepting more input"
        );
        let mut guard = self.guard();
        let result = if self.pending.is_empty() {
            self.process(input).await
        } else {
            self.deferred = Some(input);
            self.continue_pending().await
        };
        guard.complete = Self::completed(&result);
        result
    }
    async fn delivery_completed(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        self.check_running()?;
        let mut guard = self.guard();
        self.store.confirm(outputs).await?;
        guard.complete = true;
        Ok(())
    }
}

/// A graph-owned linear sequence of processing steps in one Core transaction.
/// Continuous queries are separate query plugin components.
pub struct TransactionTransformer {
    body: Box<LinearTransaction>,
}

impl TransactionTransformer {
    pub async fn new(
        definition: TransactionTransformerDefinition,
        registry: Arc<TransactionalTransformerRegistry>,
        provider: Arc<dyn IndexProvider>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            body: Box::new(LinearTransaction::new(definition, registry, provider).await?),
        })
    }

    async fn new_scoped(
        definition: TransactionTransformerDefinition,
        registry: Arc<TransactionalTransformerRegistry>,
        provider: Arc<dyn IndexProvider>,
        scope: String,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            body: Box::new(
                LinearTransaction::new_scoped(definition, registry, provider, scope).await?,
            ),
        })
    }

    pub fn step_descriptors(&self) -> Box<dyn Iterator<Item = &ComponentDescriptor> + '_> {
        Box::new(self.body.step_descriptors())
    }

    pub fn with_source_progress(self, progress: Arc<QuerySourceProgress>) -> anyhow::Result<Self> {
        Ok(Self {
            body: Box::new(self.body.with_source_progress(progress)?),
        })
    }

    fn processor(&self) -> &dyn Transformer {
        self.body.as_ref()
    }
    fn processor_mut(&mut self) -> &mut dyn Transformer {
        self.body.as_mut()
    }
}

#[async_trait]
impl Component for TransactionTransformer {
    /// Construction requires persistent atomic storage: outputs carry the
    /// store's durable producer identity.
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::new(crate::graph::ProgressPersistence::Durable)
            .with_outputs(self.descriptor(), crate::graph::OutputDescription::DURABLE)
    }
    fn recovery_contract(&self) -> crate::graph::ComponentRecovery {
        self.processor().recovery_contract()
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        self.processor().descriptor()
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        self.processor().configuration()
    }
    fn bind_control(&mut self, control: ComponentControl) {
        self.processor_mut().bind_control(control);
    }
    fn bind_bootstrap(&mut self, ports: crate::graph::BootstrapPorts) {
        self.processor_mut().bind_bootstrap(ports);
    }
    fn control_handler(&self) -> Option<Arc<dyn ControlHandler>> {
        self.processor().control_handler()
    }
    fn requires_readiness_confirmation(&self) -> bool {
        self.processor().requires_readiness_confirmation()
    }
    async fn initialize(
        &mut self,
        context: &crate::graph::InitializeContext,
    ) -> anyhow::Result<()> {
        self.processor_mut().initialize(context).await
    }
    async fn start(&mut self, context: &crate::graph::StartContext) -> anyhow::Result<()> {
        self.processor_mut().start(context).await
    }
    async fn pause(&mut self, context: &crate::graph::PauseContext) -> anyhow::Result<()> {
        self.processor_mut().pause(context).await
    }
    async fn resume(&mut self, context: &crate::graph::ResumeContext) -> anyhow::Result<()> {
        self.processor_mut().resume(context).await
    }
    async fn stop(&mut self, context: &crate::graph::StopContext) -> anyhow::Result<()> {
        self.processor_mut().stop(context).await
    }
    async fn dispose(&mut self, context: &crate::graph::DisposeContext) -> anyhow::Result<()> {
        self.processor_mut().dispose(context).await
    }
    fn management(&self) -> Option<&dyn crate::graph::ComponentManagement> {
        self.processor().management()
    }
    fn management_mut(&mut self) -> Option<&mut dyn crate::graph::ComponentManagement> {
        self.processor_mut().management_mut()
    }
}

#[async_trait]
impl Transformer for TransactionTransformer {
    async fn bind_output_destinations(&mut self, bindings: &OutputBindings) -> anyhow::Result<()> {
        self.processor_mut()
            .bind_output_destinations(bindings)
            .await
    }

    fn has_pending_emissions(&self) -> bool {
        self.processor().has_pending_emissions()
    }
    fn wakeup_source(&self) -> Option<Arc<dyn WakeupSource>> {
        self.processor().wakeup_source()
    }
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.processor_mut().transform(input).await
    }
    async fn on_wakeup(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.processor_mut().on_wakeup().await
    }
    async fn continue_transform(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.processor_mut().continue_transform().await
    }
    async fn delivery_completed(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        self.processor_mut().delivery_completed(outputs).await
    }
}

pub struct TransactionTransformerFactory {
    descriptor: FactoryDescriptor,
}

impl Default for TransactionTransformerFactory {
    // INVARIANT: a constant implementation identity is valid.
    #[allow(clippy::expect_used)]
    fn default() -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(LIB_TRANSACTION_TRANSFORMER, "1")
                    .expect("implementation"),
                role: ComponentRole::Transformer,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([(
                        Arc::from("transaction"),
                        ConfigurationField {
                            constraint: None,
                            value_type: ConfigurationType::Object,
                            required: true,
                            secret: false,
                        },
                    )]),
                    allow_additional: false,
                },
                dependencies: BTreeMap::from([
                    (
                        Arc::from("transformers"),
                        ResourceRequirement::exactly_one::<TransactionalTransformerRegistryResource>(
                            ResourceRole::Component,
                        ),
                    ),
                    (
                        Arc::from("indexes"),
                        ResourceRequirement::exactly_one::<QueryIndexProviderResource>(
                            ResourceRole::IndexBackend,
                        ),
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
impl ComponentFactory for TransactionTransformerFactory {
    fn describe(
        &self,
        context: &crate::graph::ConstructionContext,
    ) -> anyhow::Result<crate::graph::ComponentDescription> {
        Ok(
            crate::graph::ComponentDescription::new(crate::graph::ProgressPersistence::Durable)
                .with_outputs(
                    &context.specification.descriptor,
                    crate::graph::OutputDescription::DURABLE,
                ),
        )
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn validate(&self, spec: &ComponentSpecification) -> anyhow::Result<()> {
        anyhow::ensure!(
            spec.role == ComponentRole::Transformer && spec.completion.is_none(),
            "transaction container must be a transformer"
        );
        if let Some(ConfigurationValue::Literal(value)) = spec.configuration.get("transaction") {
            let definition: TransactionTransformerDefinition =
                serde_json::from_value(value.clone())?;
            anyhow::ensure!(
                &definition.id == spec.descriptor.id(),
                "transaction definition ID mismatch"
            );
            anyhow::ensure!(
                !definition.steps.is_empty(),
                "transaction sequence must not be empty"
            );
        }
        Ok(())
    }

    fn validate_scope(
        &self,
        graph_id: &str,
        spec: &ComponentSpecification,
        _: &BTreeMap<ResourceId, ResourceSpecification>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<()> {
        self.validate(spec)?;
        if let Some(ConfigurationValue::Literal(value)) = spec.configuration.get("transaction") {
            let definition: TransactionTransformerDefinition =
                serde_json::from_value(value.clone())?;
            anyhow::ensure!(
                definition.graph_id == graph_id,
                "transaction definition belongs to another graph"
            );
            for id in spec.dependencies.get("transformers").into_iter().flatten() {
                if let Some(handle) = resources.get(id) {
                    let registry = handle.get::<TransactionalTransformerRegistryResource>()?;
                    anyhow::ensure!(
                        definition.descriptor(&registry.0)? == spec.descriptor,
                        "transaction descriptor does not match its steps"
                    );
                }
            }
        }
        for id in spec.dependencies.get("indexes").into_iter().flatten() {
            if let Some(handle) = resources.get(id) {
                anyhow::ensure!(
                    !handle.get::<QueryIndexProviderResource>()?.0.is_volatile(),
                    "transaction storage must be persistent and atomic"
                );
            }
        }
        Ok(())
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let create = async {
            let definition: TransactionTransformerDefinition = serde_json::from_value(
                context
                    .configuration()
                    .get("transaction")
                    .ok_or_else(|| anyhow::anyhow!("missing transaction definition"))?
                    .clone(),
            )?;
            anyhow::ensure!(
                definition.graph_id == context.graph_id.as_ref()
                    && definition.id == context.component_id,
                "transaction scope mismatch"
            );
            let registry = context
                .resources::<TransactionalTransformerRegistryResource>("transformers")?
                .pop()
                .ok_or_else(|| anyhow::anyhow!("missing transactional transformer registry"))?;
            let provider = context
                .resources::<QueryIndexProviderResource>("indexes")?
                .pop()
                .ok_or_else(|| anyhow::anyhow!("missing shared transaction storage"))?;
            let mut transformer = TransactionTransformer::new_scoped(
                definition,
                registry.0.clone(),
                provider.0.clone(),
                context.instance_id.to_string(),
            )
            .await?;
            anyhow::ensure!(
                transformer.descriptor() == &context.specification.descriptor,
                "resolved transaction descriptor mismatch"
            );
            if context
                .specification
                .dependencies
                .contains_key("source_progress")
            {
                let progress = context
                    .resources::<QuerySourceProgressResource>("source_progress")?
                    .pop()
                    .ok_or_else(|| anyhow::anyhow!("missing source progress"))?;
                transformer = transformer.with_source_progress(progress.0.clone())?;
            }
            Ok(ConstructedComponent::transformer(Box::new(transformer)))
        };
        create.await.map_err(ComponentCreationError::terminal)
    }
}

struct TransactionalMiddlewareFactory(Arc<MiddlewareTypeRegistry>);

impl TransactionalTransformerFactory for TransactionalMiddlewareFactory {
    // INVARIANT: a constant implementation identity is valid.
    #[allow(clippy::expect_used)]
    fn implementation(&self) -> ImplementationIdentity {
        ImplementationIdentity::try_new(super::middleware::LIB_MIDDLEWARE_TRANSFORMER, "1")
            .expect("implementation")
    }
    fn configuration_version(&self) -> u32 {
        1
    }
    fn create(
        &self,
        definition: &TransactionStepDefinition,
    ) -> anyhow::Result<Box<dyn TransactionalTransformer>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Configuration {
            middleware: Vec<drasi_core::models::SourceMiddlewareConfig>,
            pipeline: Vec<String>,
        }
        let config: Configuration = serde_json::from_value(definition.configuration.clone())?;
        Ok(Box::new(MiddlewareTransformer::new(
            MiddlewareTransformerDefinition {
                id: definition.id.clone(),
                output_stream: StreamId::try_new(format!(
                    "transaction-step/{}/out",
                    definition.id
                ))?,
                middleware: config.middleware,
                pipeline: config.pipeline,
            },
            self.0.clone(),
        )?))
    }
}
