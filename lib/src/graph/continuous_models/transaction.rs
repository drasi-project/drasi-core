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
use drasi_core::{graph::StateStore, middleware::MiddlewareTypeRegistry};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::graph::{continuous_models::middleware_recovery::TransformStore, *};

/// The transaction model's kind.
pub(in crate::graph) const TRANSACTION_KIND: &str = "drasi.continuous-model/transaction";
const MAX_BATCH_BYTES: usize = 64 * 1024 * 1024;

/// Explicit opt-in to execution inside another component's transaction.
///
/// Ordinary `ContinuousModel` execution is unchanged. The container calls only this
/// method, not the step's standalone lifecycle, transform, wakeup or delivery
/// hooks. Implementations must use the borrowed context for all mutable business
/// state, perform no external side effects, start no workers, and never commit.
/// Immutable configuration and computation-only caches may remain on `self`.
///
/// One input batch produces one output batch. Filtering uses an empty change set;
/// expansion uses multiple ordered operations in that batch. Nothing is published
/// outside the container until all steps and the shared transaction succeed.
#[async_trait]
pub trait TransactionalContinuousModel: ContinuousModel {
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
    /// The step's name, unique among its transaction's steps.
    pub name: String,
    /// The step's ID, which selects its stored data.
    pub id: ComponentId,
    pub implementation: ImplementationIdentity,
    pub configuration_version: u32,
    pub configuration: serde_json::Value,
}

/// Configuration-only construction, with no I/O, workers, storage or activation.
/// The return type makes participation an implementation contract, not a flag
/// that could incorrectly upgrade an ordinary continuous model to transactional use.
pub trait TransactionalContinuousModelFactory: Send + Sync {
    fn implementation(&self) -> ImplementationIdentity;
    fn configuration_version(&self) -> u32;
    fn create(
        &self,
        definition: &TransactionStepDefinition,
    ) -> anyhow::Result<Box<dyn TransactionalContinuousModel>>;
}

#[derive(Default)]
pub struct TransactionalContinuousModelRegistry {
    factories: BTreeMap<ImplementationIdentity, Arc<dyn TransactionalContinuousModelFactory>>,
}

impl TransactionalContinuousModelRegistry {
    // INVARIANT: unique built-in transactional continuous model
    #[allow(clippy::expect_used)]
    pub fn standard(middleware: Arc<MiddlewareTypeRegistry>) -> Self {
        let mut registry = Self::default();
        registry
            .register(Arc::new(TransactionalMiddlewareFactory(middleware)))
            .expect("unique built-in transactional continuous model");
        registry
    }

    pub fn register(
        &mut self,
        factory: Arc<dyn TransactionalContinuousModelFactory>,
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
            "duplicate transactional continuous model implementation"
        );
        self.factories.insert(implementation, factory);
        Ok(())
    }

    fn create(
        &self,
        definition: &TransactionStepDefinition,
    ) -> anyhow::Result<Box<dyn TransactionalContinuousModel>> {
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

pub struct TransactionalContinuousModelRegistryResource(
    pub Arc<TransactionalContinuousModelRegistry>,
);

/// A linear sequence and its shared persistent transaction/storage boundary.
/// Step IDs select isolated storage areas and must remain stable on reopen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransactionModelDefinition {
    pub graph_id: String,
    pub id: ComponentId,
    pub output_stream: StreamId,
    pub steps: Vec<TransactionStepDefinition>,
    pub outbox_capacity: NonZeroUsize,
}

impl TransactionModelDefinition {
    pub fn descriptor(
        &self,
        registry: &TransactionalContinuousModelRegistry,
    ) -> anyhow::Result<ComponentDescriptor> {
        Ok(Prepared::new(self, registry)?.descriptor)
    }

    pub fn specification(
        &self,
        registry: &TransactionalContinuousModelRegistry,
        registry_id: ResourceId,
        indexes_id: ResourceId,
    ) -> anyhow::Result<ComponentSpecification> {
        let prepared = Prepared::new(self, registry)?;
        Ok(ComponentSpecification {
            descriptor: prepared.descriptor.clone(),
            role: ComponentRole::ContinuousModel,
            completion: None,
            implementation: ImplementationIdentity::try_new(TRANSACTION_KIND, "1")?,
            configuration_version: 1,
            configuration: TransactionSettings::of(self, &prepared).configuration()?,
            dependencies: BTreeMap::from([
                (Arc::from("continuous_models"), vec![registry_id]),
                (Arc::from("indexes"), vec![indexes_id]),
            ]),
        })
    }
}

/// One step as stored: its name, ID, kind and settings, and the record
/// schemas its input and output carry, which DrasiLib learned from the
/// step kind's factory and which decide the transaction's ports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredStep {
    name: String,
    id: ComponentId,
    implementation: ImplementationIdentity,
    configuration_version: u32,
    configuration: serde_json::Value,
    input: SchemaDescriptor,
    output: SchemaDescriptor,
}

/// The stored settings (4.5): the authored steps and outbox capacity, and
/// the derived component ID, graph ID and output stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TransactionSettings {
    component_id: ComponentId,
    graph_id: String,
    stream: StreamId,
    steps: Vec<StoredStep>,
    outbox_capacity: NonZeroUsize,
}

impl TransactionSettings {
    fn of(definition: &TransactionModelDefinition, prepared: &Prepared) -> Self {
        Self {
            component_id: definition.id.clone(),
            graph_id: definition.graph_id.clone(),
            stream: definition.output_stream.clone(),
            steps: prepared
                .steps
                .iter()
                .map(|step| StoredStep {
                    name: step.definition.name.clone(),
                    id: step.definition.id.clone(),
                    implementation: step.definition.implementation.clone(),
                    configuration_version: step.definition.configuration_version,
                    configuration: step.definition.configuration.clone(),
                    input: step.input.descriptor().clone(),
                    output: step.output.descriptor().clone(),
                })
                .collect(),
            outbox_capacity: definition.outbox_capacity,
        }
    }

    fn parse(configuration: &BTreeMap<Arc<str>, serde_json::Value>) -> anyhow::Result<Self> {
        Ok(serde_json::from_value(serde_json::Value::Object(
            configuration
                .iter()
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect(),
        ))?)
    }

    fn definition(self) -> TransactionModelDefinition {
        TransactionModelDefinition {
            graph_id: self.graph_id,
            id: self.component_id,
            output_stream: self.stream,
            steps: self
                .steps
                .into_iter()
                .map(|step| TransactionStepDefinition {
                    name: step.name,
                    id: step.id,
                    implementation: step.implementation,
                    configuration_version: step.configuration_version,
                    configuration: step.configuration,
                })
                .collect(),
            outbox_capacity: self.outbox_capacity,
        }
    }

    fn configuration(&self) -> anyhow::Result<BTreeMap<Arc<str>, ConfigurationValue>> {
        let serde_json::Value::Object(values) = serde_json::to_value(self)? else {
            anyhow::bail!("transaction settings are an object");
        };
        Ok(values
            .into_iter()
            .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
            .collect())
    }
}

/// The ports of a transaction: `in` takes what the first step takes and
/// `out` gives what the last step gives, kept until acknowledged.
fn transaction_descriptor(
    id: ComponentId,
    input: SchemaDescriptor,
    output: SchemaDescriptor,
) -> anyhow::Result<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        id,
        vec![
            PortDescriptor::new(
                PortId::try_new("in")?,
                PortDirection::Input,
                input,
                PipeRequirements::new([
                    PipeCapability::FifoPerStream,
                    PipeCapability::Backpressure,
                ]),
            ),
            PortDescriptor::new(
                PortId::try_new("out")?,
                PortDirection::Output,
                output,
                PipeRequirements::new([
                    PipeCapability::FifoPerStream,
                    PipeCapability::Backpressure,
                    PipeCapability::DurableAcceptance,
                    PipeCapability::Replay,
                    PipeCapability::ExplicitAcknowledgement,
                ]),
            ),
        ],
    )?)
}

/// What a stored list of steps decides, read without resolving the
/// references a step's own settings may hold: the steps' names and IDs and
/// the schemas of the transaction's ports.
fn step_facts(steps: &ConfigurationValue) -> anyhow::Result<(SchemaDescriptor, SchemaDescriptor)> {
    let items: Vec<ConfigurationValue> = match steps {
        ConfigurationValue::Literal(serde_json::Value::Array(items)) => items
            .iter()
            .cloned()
            .map(ConfigurationValue::Literal)
            .collect(),
        ConfigurationValue::Array(items) => items.clone(),
        _ => anyhow::bail!("configuration field steps must be a list of steps"),
    };
    anyhow::ensure!(
        !items.is_empty(),
        "configuration field steps needs at least one step"
    );
    let mut names = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut schemas = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let member = |name: &str| -> anyhow::Result<serde_json::Value> {
            let value = match item {
                ConfigurationValue::Literal(serde_json::Value::Object(members)) => {
                    members.get(name).cloned().map(ConfigurationValue::Literal)
                }
                ConfigurationValue::Object(members) => members.get(name).cloned(),
                _ => None,
            }
            .ok_or_else(|| anyhow::anyhow!("configuration field steps[{index}] has no `{name}`"))?;
            value.literal().ok_or_else(|| {
                anyhow::anyhow!(
                    "configuration field steps[{index}].{name} decides the transaction's steps and cannot take a reference"
                )
            })
        };
        let name: String = serde_json::from_value(member("name")?)?;
        let id: ComponentId = serde_json::from_value(member("id")?)?;
        anyhow::ensure!(
            names.insert(name.clone()),
            "configuration field steps[{index}].name: two steps are named `{name}`"
        );
        anyhow::ensure!(
            ids.insert(id),
            "configuration field steps[{index}].id: two steps have one ID"
        );
        let input: SchemaDescriptor = serde_json::from_value(member("input")?)?;
        let output: SchemaDescriptor = serde_json::from_value(member("output")?)?;
        if let Some((_, previous)) = schemas.last() {
            drasi_contracts::data::validate_schema(previous, &input).map_err(|error| {
                anyhow::anyhow!(
                    "configuration field steps[{index}]: step `{name}` does not take what the step before it gives: {error}"
                )
            })?;
        }
        schemas.push((input, output));
    }
    let input = schemas.first().map(|(input, _)| input.clone());
    let output = schemas.last().map(|(_, output)| output.clone());
    input
        .zip(output)
        .ok_or_else(|| anyhow::anyhow!("configuration field steps needs at least one step"))
}

struct Step {
    definition: TransactionStepDefinition,
    descriptor: ComponentDescriptor,
    input: Arc<Schema>,
    output: Arc<Schema>,
    model: Box<dyn TransactionalContinuousModel>,
}

struct Prepared {
    steps: Vec<Step>,
    descriptor: ComponentDescriptor,
    codec: EnvelopeCodec,
    schemas: Vec<Arc<Schema>>,
}

impl Prepared {
    fn new(
        definition: &TransactionModelDefinition,
        registry: &TransactionalContinuousModelRegistry,
    ) -> anyhow::Result<Self> {
        drasi_contracts::data::validate_identifier("transaction graph", &definition.graph_id)?;
        anyhow::ensure!(
            !definition.steps.is_empty(),
            "transaction sequence must not be empty"
        );
        let mut ids = BTreeSet::new();
        let mut schemas: BTreeMap<(SchemaId, u32), Arc<Schema>> = BTreeMap::new();
        let mut steps: Vec<Step> = Vec::new();
        let mut names = BTreeSet::new();
        for config in &definition.steps {
            anyhow::ensure!(
                ids.insert(config.id.clone()),
                "duplicate transaction step ID"
            );
            anyhow::ensure!(
                names.insert(config.name.as_str()),
                "duplicate transaction step name {}",
                config.name
            );
            let model = registry.create(config)?;
            let descriptor = model.descriptor().clone();
            anyhow::ensure!(
                descriptor.id() == &config.id,
                "transaction step descriptor ID mismatch"
            );
            anyhow::ensure!(
                !model.requires_readiness_confirmation()
                    && model.wakeup_source().is_none()
                    && !model.has_pending_emissions(),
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
            let input = model.transaction_input_schema();
            let output = model.transaction_output_schema();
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
                model,
            });
        }
        let descriptor = transaction_descriptor(
            definition.id.clone(),
            steps[0].input.descriptor().clone(),
            steps
                .last()
                .context("nonempty sequence")?
                .output
                .descriptor()
                .clone(),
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
    definition: TransactionModelDefinition,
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
        definition: TransactionModelDefinition,
        registry: Arc<TransactionalContinuousModelRegistry>,
        provider: Arc<dyn StateStore>,
    ) -> anyhow::Result<Self> {
        let scope = definition.graph_id.clone();
        Self::new_scoped(definition, registry, provider, scope).await
    }

    async fn new_scoped(
        definition: TransactionModelDefinition,
        registry: Arc<TransactionalContinuousModelRegistry>,
        provider: Arc<dyn StateStore>,
        scope: String,
    ) -> anyhow::Result<Self> {
        let prepared = Prepared::new(&definition, &registry)?;
        anyhow::ensure!(
            !provider.durability().is_volatile(),
            "transaction model requires persistent atomic storage"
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
                TRANSACTION_KIND,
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
            "source progress belongs to another transaction model"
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
        anyhow::ensure!(self.running, "transaction model is not running");
        anyhow::ensure!(
            !self.failed.load(Ordering::Acquire),
            "transaction model requires reconstruction after failed or cancelled processing"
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
                            step.model.descriptor() == &step.descriptor,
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
                            .model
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
        Ok(serde_json::to_value(TransactionSettings::of(
            &self.definition,
            &self.prepared,
        ))?)
    }

    async fn start(&mut self, context: &crate::graph::StartContext) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.failed.load(Ordering::Acquire),
            "failed transaction model requires reconstruction"
        );
        if self.running {
            return Ok(());
        }
        let mut guard = self.guard();
        if let Some(progress) = &self.progress {
            progress.pending();
        }
        self.store
            .recover(
                context.output_incarnation(&PortId::try_new("out")?)?,
                context.persistent_connections().clone(),
            )
            .await?;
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
impl ContinuousModel for LinearTransaction {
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
pub struct TransactionModel {
    body: Box<LinearTransaction>,
}

impl TransactionModel {
    pub async fn new(
        definition: TransactionModelDefinition,
        registry: Arc<TransactionalContinuousModelRegistry>,
        provider: Arc<dyn StateStore>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            body: Box::new(LinearTransaction::new(definition, registry, provider).await?),
        })
    }

    async fn new_scoped(
        definition: TransactionModelDefinition,
        registry: Arc<TransactionalContinuousModelRegistry>,
        provider: Arc<dyn StateStore>,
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

    fn processor(&self) -> &dyn ContinuousModel {
        self.body.as_ref()
    }
    fn processor_mut(&mut self) -> &mut dyn ContinuousModel {
        self.body.as_mut()
    }
}

#[async_trait]
impl Component for TransactionModel {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    /// Construction requires persistent atomic storage: outputs carry the
    /// store's durable producer identity.
    fn claims(&self) -> drasi_contracts::InstanceClaims {
        super::built_in_declaration(self.descriptor(), true, "indexes").claims()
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
impl ContinuousModel for TransactionModel {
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

pub struct TransactionModelFactory {
    descriptor: FactoryDescriptor,
}

/// The settings a definition writes and those DrasiLib derives (4.5).
// INVARIANT: constant transaction settings
#[allow(clippy::expect_used)]
fn settings_schema() -> ConfigurationSchema {
    use drasi_contracts::definition::{
        DerivedSetting, NestedKind, DERIVED_KEYWORD, NESTED_KEYWORD,
    };
    let setting = |value_type, description: &str, keywords| {
        ConfigurationField::described(value_type, true, description, keywords)
            .expect("constant transaction settings")
    };
    let derived = |value_type, description: &str, kind: DerivedSetting| {
        setting(
            value_type,
            description,
            serde_json::json!({DERIVED_KEYWORD: kind.as_str()}),
        )
    };
    ConfigurationSchema {
        fields: BTreeMap::from([
            (
                Arc::from("componentId"),
                derived(
                    ConfigurationType::String,
                    "The transaction's own component ID.",
                    DerivedSetting::ComponentId,
                ),
            ),
            (
                Arc::from("graphId"),
                derived(
                    ConfigurationType::String,
                    "The ID of the graph.",
                    DerivedSetting::GraphId,
                ),
            ),
            (
                Arc::from("stream"),
                derived(
                    ConfigurationType::String,
                    "The stream of the `out` port.",
                    DerivedSetting::Stream,
                ),
            ),
            (
                Arc::from("steps"),
                setting(
                    ConfigurationType::Array,
                    "The steps, in the order they run; at least one. Each has a unique `name`, a `kind` that can take part in a transaction, an optional `version` and `id`, and that kind's `config`. All steps commit together or not at all, and the ports are the first step's input and the last step's output, so nothing in a step that decides a port takes a reference.",
                    serde_json::json!({NESTED_KEYWORD: NestedKind::Steps.as_str(), "minItems": 1}),
                ),
            ),
            (
                Arc::from("outboxCapacity"),
                setting(
                    ConfigurationType::Integer,
                    "How many accepted outputs are kept until every subscriber has acknowledged them.",
                    serde_json::json!({"minimum": 1}),
                ),
            ),
        ]),
        allow_additional: false,
    }
}

impl Default for TransactionModelFactory {
    // INVARIANT: a constant implementation identity is valid.
    #[allow(clippy::expect_used)]
    fn default() -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(TRANSACTION_KIND, "1")
                    .expect("implementation"),
                role: ComponentRole::ContinuousModel,
                configuration_version: 1,
                configuration: settings_schema(),
                dependencies: BTreeMap::from([
                    (
                        Arc::from("continuous_models"),
                        ResourceRequirement::exactly_one::<
                            TransactionalContinuousModelRegistryResource,
                        >(ResourcePurpose::Component),
                    ),
                    (
                        Arc::from("indexes"),
                        ResourceRequirement::exactly_one::<QueryStateStoreResource>(
                            ResourcePurpose::StateStore,
                        ),
                    ),
                    (
                        Arc::from("source_progress"),
                        ResourceRequirement {
                            minimum: 0,
                            ..ResourceRequirement::exactly_one::<QuerySourceProgressResource>(
                                ResourcePurpose::Checkpoint,
                            )
                        },
                    ),
                ]),
            },
        }
    }
}

#[async_trait]
impl ComponentFactory for TransactionModelFactory {
    fn declare(
        &self,
        request: &crate::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_contracts::InstanceDeclaration> {
        Ok(super::built_in_declaration(
            &request.specification.descriptor,
            true,
            "indexes",
        ))
    }
    /// Always persistent: its `indexes` store must be persistent and atomic.
    fn kind_capabilities(&self) -> drasi_contracts::KindCapabilities {
        use drasi_contracts::{Capability, Claim, IdentityGrade, KindCapabilities};
        KindCapabilities::new()
            .with_provides(Claim::component(Capability::Persistence))
            .with_provides(Claim::any_output(Capability::OutputIdentity(
                IdentityGrade::Durable,
            )))
            .with_provides(Claim::any_output(Capability::Replay))
            .with_provides(Claim::any_output(Capability::AtomicCommit))
            .with_requires(Claim::slot(Capability::Persistence, "indexes"))
            .with_requires(Claim::slot(Capability::IndexedState, "indexes"))
            .with_requires(Claim::any_input(Capability::RestartableOutput))
            .with_requires(Claim::component(Capability::StableComponentIds))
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

    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration =
            crate::graph::configuration_settings(&self.descriptor.configuration, configuration)?;
        let component: Option<ComponentId> =
            crate::graph::literal_setting(&configuration, "componentId", "its identity")?
                .map(|value| serde_json::from_value(value.clone()))
                .transpose()?;
        anyhow::ensure!(
            component.as_ref() == Some(&id),
            "transaction settings belong to another component"
        );
        let steps = configuration
            .get("steps")
            .ok_or_else(|| anyhow::anyhow!("missing configuration field steps"))?;
        let (input, output) = step_facts(steps)?;
        Ok(ComponentSpecification {
            descriptor: transaction_descriptor(id, input, output)?,
            role: ComponentRole::ContinuousModel,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: self.descriptor.configuration_version,
            configuration,
            dependencies: BTreeMap::new(),
        })
    }

    fn validate(&self, spec: &ComponentSpecification) -> anyhow::Result<()> {
        anyhow::ensure!(
            spec.role == ComponentRole::ContinuousModel && spec.completion.is_none(),
            "transaction container must be a continuous model"
        );
        if let Some(ConfigurationValue::Literal(value)) = spec.configuration.get("componentId") {
            anyhow::ensure!(
                value.as_str() == Some(spec.descriptor.id().as_str()),
                "transaction settings belong to another component"
            );
        }
        let steps = spec
            .configuration
            .get("steps")
            .ok_or_else(|| anyhow::anyhow!("missing configuration field steps"))?;
        let (input, output) = step_facts(steps)?;
        anyhow::ensure!(
            spec.descriptor == transaction_descriptor(spec.descriptor.id().clone(), input, output)?,
            "transaction descriptor does not match its steps"
        );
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
        if let Some(ConfigurationValue::Literal(value)) = spec.configuration.get("graphId") {
            anyhow::ensure!(
                value.as_str() == Some(graph_id),
                "transaction settings belong to another graph"
            );
        }
        let literal = spec
            .configuration
            .iter()
            .map(|(name, value)| Some((name.clone(), value.literal()?)))
            .collect::<Option<BTreeMap<_, _>>>();
        if let Some(configuration) = literal {
            let definition = TransactionSettings::parse(&configuration)?.definition();
            for id in spec
                .dependencies
                .get("continuous_models")
                .into_iter()
                .flatten()
            {
                if let Some(handle) = resources.get(id) {
                    let registry = handle.get::<TransactionalContinuousModelRegistryResource>()?;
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
                    !handle
                        .get::<QueryStateStoreResource>()?
                        .0
                        .durability()
                        .is_volatile(),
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
            let definition = TransactionSettings::parse(context.configuration())?.definition();
            anyhow::ensure!(
                definition.graph_id == context.graph_id.as_ref()
                    && definition.id == context.component_id,
                "transaction scope mismatch"
            );
            let registry = context
                .resources::<TransactionalContinuousModelRegistryResource>("continuous_models")?
                .pop()
                .ok_or_else(|| {
                    anyhow::anyhow!("missing transactional continuous model registry")
                })?;
            let provider = context
                .resources::<QueryStateStoreResource>("indexes")?
                .pop()
                .ok_or_else(|| anyhow::anyhow!("missing shared transaction storage"))?;
            let mut model = TransactionModel::new_scoped(
                definition,
                registry.0.clone(),
                provider.0.clone(),
                context.instance_id.to_string(),
            )
            .await?;
            anyhow::ensure!(
                model.descriptor() == &context.specification.descriptor,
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
                model = model.with_source_progress(progress.0.clone())?;
            }
            Ok(ConstructedComponent::continuous_model(Box::new(model)))
        };
        create.await.map_err(ComponentCreationError::terminal)
    }
}

struct TransactionalMiddlewareFactory(Arc<MiddlewareTypeRegistry>);

impl TransactionalContinuousModelFactory for TransactionalMiddlewareFactory {
    // INVARIANT: a constant implementation identity is valid.
    #[allow(clippy::expect_used)]
    fn implementation(&self) -> ImplementationIdentity {
        ImplementationIdentity::try_new(super::middleware::TRANSACTIONAL_MIDDLEWARE_KIND, "1")
            .expect("implementation")
    }
    fn configuration_version(&self) -> u32 {
        1
    }
    fn create(
        &self,
        definition: &TransactionStepDefinition,
    ) -> anyhow::Result<Box<dyn TransactionalContinuousModel>> {
        // A step's derived settings name the step and its graph; its
        // output stream is the transaction's own step stream.
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Configuration {
            middleware: Vec<drasi_core::models::SourceMiddlewareConfig>,
            pipeline: Vec<String>,
            #[serde(default)]
            #[allow(dead_code)]
            stream: Option<StreamId>,
            #[serde(default)]
            #[allow(dead_code)]
            graph_id: Option<String>,
        }
        let config: Configuration = serde_json::from_value(definition.configuration.clone())?;
        Ok(Box::new(MiddlewareModel::new(
            MiddlewareModelDefinition {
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
