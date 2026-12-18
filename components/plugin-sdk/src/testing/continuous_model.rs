// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The continuous model kit: volatile, transactional and stateful models.
//!
//! A volatile or transactional model is constructed through its factory as
//! a Host constructs it and driven through its hooks and `transform`. A
//! stateful model's lifecycle, recovery and output belong to the SDK's
//! stateful runtime over the Host's indexed processing, which the kit does
//! not imitate: [`ContinuousModelConformance::stateful_declaration`] checks
//! what its factory supplies, and the Host SDK's suites drive the runtime.

use std::{
    collections::{BTreeMap, HashMap},
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_contracts::{
    sync::MutexExt, BinaryEnvelopeCodec, ChangeEnvelope, ComponentId, GraphProducerProgress,
    InputBinding, InputEnvelope, OutputEnvelope, PortDirection, PortId,
};
use drasi_core_types::models::{Element, ElementReference, ElementValue};
use serde_json::Value;

use super::{
    configuration_round_trip, construct, contexts, dispose_after_failed_initialize, dispose_matrix,
    erase_twice, scoped_request, step, LifecycleSubject, TestHost,
};
use crate::{
    abi,
    lifecycle::{
        DisposeContext, DisposeReason, FailureKind, InitializeContext, LifecycleResult,
        OperationScope, PauseContext, ResumeContext, StartContext, StateIntent, StopContext,
        StopMode, UpdateBoundary,
    },
    services::transaction::{HostTransactionContext, RetainedTransaction},
    transport::{self, Failure},
    wire::{self, ApplyUpdateRequest, UpdateRequest},
    Component, Factory, FactoryMetadata, PluginContinuousModel, TransactionalComponent,
};

/// Plugin-specific inputs and output checks for a continuous model.
pub trait ModelProbe: Send + Sync {
    /// Returns an input envelope for the model's input port carrying one
    /// change numbered `sequence`; successive sequences describe successive
    /// changes the model accepts.
    ///
    /// # Errors
    ///
    /// Returns an error when the input cannot be built.
    fn input(&self, sequence: u64) -> Result<InputEnvelope>;

    /// Checks the outputs `transform` returned for `input(sequence)`. The
    /// kit has already checked that each is on a declared output port.
    ///
    /// # Errors
    ///
    /// Returns an error when the outputs are not what the model must emit.
    fn check_outputs(&self, _sequence: u64, _outputs: &[OutputEnvelope]) -> Result<()> {
        Ok(())
    }
}

/// A volatile or transactional model, linked, given the same output
/// incarnations at every start, as a graph gives one object.
struct Model {
    component: Component,
    incarnations: BTreeMap<PortId, u64>,
}

impl Model {
    fn model(&mut self) -> Result<&mut dyn PluginContinuousModel> {
        self.component.continuous_model_mut()
    }

    async fn transform(&mut self, input: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
        self.model()?.transform(input).await
    }
}

#[async_trait]
impl LifecycleSubject for Model {
    fn configuration(&self) -> Result<Value> {
        self.component.base().configuration()
    }
    async fn initialize(&mut self, scope: OperationScope) -> LifecycleResult {
        self.component
            .base_mut()
            .initialize(&InitializeContext::new(scope))
            .await
    }
    async fn start(&mut self, scope: OperationScope) -> LifecycleResult {
        let incarnations = self.incarnations.clone();
        self.component
            .base_mut()
            .start(&mut StartContext::new(scope, None).with_output_incarnations(incarnations))
            .await
    }
    async fn pause(&mut self, scope: OperationScope) -> LifecycleResult {
        self.component
            .base_mut()
            .pause(&PauseContext::new(scope))
            .await
    }
    async fn resume(&mut self, scope: OperationScope) -> LifecycleResult {
        self.component
            .base_mut()
            .resume(&ResumeContext::new(scope))
            .await
    }
    async fn stop(&mut self, scope: OperationScope, mode: StopMode) -> LifecycleResult {
        self.component
            .base_mut()
            .stop(&StopContext::new(scope, mode))
            .await
    }
    async fn dispose(
        &mut self,
        scope: OperationScope,
        reason: DisposeReason,
        intent: StateIntent,
        attempt: u32,
    ) -> LifecycleResult {
        self.component
            .base_mut()
            .dispose(&DisposeContext::new(scope, reason, intent, attempt)?)
            .await
    }
}

/// Runs the continuous model scenarios against a linked factory.
pub struct ContinuousModelConformance<'a> {
    factory: &'a dyn Factory,
    id: ComponentId,
    inputs: Vec<InputBinding>,
    host: TestHost,
}

impl<'a> ContinuousModelConformance<'a> {
    /// Runs against a linked factory; `inputs` are the graph's bindings of
    /// the model's inputs.
    pub fn new(factory: &'a dyn Factory, id: &str, inputs: Vec<InputBinding>) -> Result<Self> {
        Ok(Self {
            factory,
            id: ComponentId::try_new(id)?,
            inputs,
            host: TestHost::default(),
        })
    }

    /// Returns the identifier of the model under test.
    pub fn id(&self) -> &ComponentId {
        &self.id
    }

    fn metadata(&self) -> FactoryMetadata {
        self.factory.metadata()
    }

    fn create(&self, configuration: Value) -> Result<Model> {
        let metadata = self.metadata();
        ensure!(
            !metadata.capabilities.indexed_processing,
            "a stateful continuous model runs over the Host's indexed processing: drive its \
             lifecycle through the Host SDK and check its factory with stateful_declaration"
        );
        let request = scoped_request(&metadata, &self.id, configuration, &self.inputs);
        let constructed = construct(self.factory, &self.host, request)?;
        let mut component = constructed.created.component;
        ensure!(
            matches!(
                component,
                Component::ContinuousModel(_) | Component::Transactional(_)
            ),
            "factory did not create a continuous model"
        );
        ensure!(
            metadata.capabilities.transactional == matches!(component, Component::Transactional(_)),
            "a transactional model is returned as Component::Transactional exactly when \
             `transactional` is declared"
        );
        check_model_handlers(&metadata, &mut component)?;
        let incarnations = metadata
            .ports
            .iter()
            .filter(|port| port.direction() == PortDirection::Output)
            .map(|port| {
                let incarnation = contexts::incarnations()
                    .into_values()
                    .next()
                    .context("an incarnation")?;
                Ok((port.id().clone(), incarnation))
            })
            .collect::<Result<_>>()?;
        Ok(Model {
            component,
            incarnations,
        })
    }

    fn outputs(&self) -> Vec<PortId> {
        self.metadata()
            .ports
            .iter()
            .filter(|port| port.direction() == PortDirection::Output)
            .map(|port| port.id().clone())
            .collect()
    }

    /// Transforms `probe.input(sequence)` and checks the outputs: on
    /// declared output ports, with the probe's own checks.
    async fn transform(
        &self,
        model: &mut Model,
        probe: &dyn ModelProbe,
        sequence: u64,
    ) -> Result<Vec<OutputEnvelope>> {
        let outputs = step("transform", model.transform(probe.input(sequence)?))
            .await?
            .with_context(|| format!("transform of input {sequence} failed"))?;
        let ports = self.outputs();
        ensure!(
            outputs.iter().all(|output| ports.contains(&output.port)),
            "every output is on a declared output port"
        );
        probe.check_outputs(sequence, &outputs)?;
        Ok(outputs)
    }

    /// Checks Initialize, Stop before Start, Start, a repeated Start refused,
    /// a transform, Pause (or `unsupported`), Resume and a transform, Drain,
    /// a restart that keeps the model's producer identity and continues its
    /// sequence, Abort and a preserving dispose.
    pub async fn lifecycle(&self, configuration: Value, probe: &dyn ModelProbe) -> Result<()> {
        let mut model = self.create(configuration)?;
        model.initialize(contexts::scope("initialize")).await?;
        step(
            "stop before start",
            model.stop(contexts::scope("stop"), StopMode::Drain),
        )
        .await?
        .context("stop before start must succeed")?;
        step("start", model.start(contexts::scope("start"))).await??;
        ensure!(
            model.start(contexts::scope("start")).await.is_err(),
            "a second start must be refused while running"
        );
        let mut identities = progress(&self.id, &self.transform(&mut model, probe, 1).await?)?;
        match step("pause", model.pause(contexts::scope("pause"))).await? {
            Ok(()) => step("resume", model.resume(contexts::scope("resume"))).await??,
            Err(error) => ensure!(
                error.kind() == FailureKind::Unsupported,
                "pause must succeed or return unsupported: {error:#}"
            ),
        }
        continues(
            &mut identities,
            progress(&self.id, &self.transform(&mut model, probe, 2).await?)?,
        )?;
        step(
            "drain stop",
            model.stop(contexts::scope("stop"), StopMode::Drain),
        )
        .await??;
        step("restart", model.start(contexts::scope("start"))).await??;
        continues(
            &mut identities,
            progress(&self.id, &self.transform(&mut model, probe, 3).await?)?,
        )
        .context("a restart of the same object keeps its producer identity")?;
        step(
            "abort stop",
            model.stop(contexts::scope("stop"), StopMode::Abort),
        )
        .await??;
        step(
            "dispose",
            model.dispose(
                contexts::scope("dispose"),
                DisposeReason::Shutdown,
                StateIntent::Preserve,
                1,
            ),
        )
        .await??;
        Ok(())
    }

    /// Checks that a Start cancelled before it ran reports `Cancelled` (or
    /// succeeds, for a model whose start awaits nothing), and that after Stop
    /// the object starts and transforms.
    pub async fn cancelled_start(
        &self,
        configuration: Value,
        probe: &dyn ModelProbe,
    ) -> Result<()> {
        let mut model = self.create(configuration)?;
        super::cancelled_start(&mut model, true).await?;
        self.transform(&mut model, probe, 1).await?;
        model.stop(contexts::scope("stop"), StopMode::Drain).await?;
        Ok(())
    }

    /// Checks that `transform` refuses, with an error, an envelope on a port
    /// the model does not declare.
    pub async fn unknown_port(&self, configuration: Value, probe: &dyn ModelProbe) -> Result<()> {
        let mut model = self.create(configuration)?;
        model.initialize(contexts::scope("initialize")).await?;
        step("start", model.start(contexts::scope("start"))).await??;
        let mut input = probe.input(1)?;
        input.port = PortId::try_new("conformance-undeclared")?;
        ensure!(
            step("transform on an undeclared port", model.transform(input))
                .await?
                .is_err(),
            "transform must refuse an envelope on an undeclared port"
        );
        model.stop(contexts::scope("stop"), StopMode::Drain).await?;
        Ok(())
    }

    /// Every dispose reason with each intent the Host requests for it ends a
    /// fresh, initialized object, an erasing one too.
    pub async fn dispose_matrix(&self, configuration: Value) -> Result<()> {
        dispose_matrix(
            |configuration| Ok(Box::new(self.create(configuration)?)),
            configuration,
        )
        .await
    }

    /// Checks that an erasing removal succeeds and is idempotent on retry.
    pub async fn erase(&self, configuration: Value) -> Result<()> {
        erase_twice(&mut self.create(configuration)?).await
    }

    /// `configuration` constructs but cannot initialize. Initialize must fail
    /// with a classified error and leave the object disposable for
    /// `InitializationFailure`.
    pub async fn dispose_after_failed_initialize(&self, configuration: Value) -> Result<()> {
        dispose_after_failed_initialize(&mut self.create(configuration)?).await
    }

    /// Checks that construction from `configuration()` reproduces the same
    /// configuration, keys are camelCase and published defaults agree with
    /// the constructed values.
    pub fn configuration_round_trip(&self, configurations: &[Value]) -> Result<()> {
        configuration_round_trip(
            &self.metadata(),
            Some(self.factory.configuration().details()),
            "continuous models",
            |configuration| Ok(Box::new(self.create(configuration)?)),
            configurations,
        )
    }

    /// Checks the class of each proposed change by the fingerprints the
    /// factory declares. `None` expects the factory to refuse the proposed
    /// configuration. Every mismatch is reported.
    pub fn change_matrix(
        &self,
        current: &Value,
        cases: &[(Value, Option<drasi_contracts::FingerprintChange>)],
    ) -> Result<()> {
        let metadata = self.metadata();
        super::change_matrix(current, cases, |configuration| {
            super::declared_fingerprints(
                self.factory,
                &scoped_request(&metadata, &self.id, configuration, &self.inputs),
            )
        })
    }

    /// Applies a retained-object update at its assessed boundary on a running
    /// model, then checks the exposed configuration and a transform.
    pub async fn apply(
        &self,
        current: Value,
        proposed: Value,
        probe: &dyn ModelProbe,
    ) -> Result<()> {
        let metadata = self.metadata();
        let mut model = self.create(current.clone())?;
        model.initialize(contexts::scope("initialize")).await?;
        step("start", model.start(contexts::scope("start"))).await??;
        self.transform(&mut model, probe, 1).await?;
        let request = UpdateRequest {
            current: scoped_request(&metadata, &self.id, current, &self.inputs),
            proposed: scoped_request(&metadata, &self.id, proposed.clone(), &self.inputs),
        };
        let assessment = model
            .component
            .base_mut()
            .management()
            .context("model must export management")?
            .assess(&request)?;
        let plan = assessment.plan().context("update must be supported")?;
        let boundary = UpdateBoundary::from(plan.mode);
        let update = ApplyUpdateRequest {
            operation_id: "conformance-apply".into(),
            request,
            plan,
            live_facts: assessment.live_facts().map(str::to_owned),
        };
        match boundary {
            UpdateBoundary::Pause => {
                step("pause", model.pause(contexts::scope("pause"))).await??;
                super::apply(model.component.base_mut(), boundary, &update).await?;
                step("resume", model.resume(contexts::scope("resume"))).await??;
            }
            UpdateBoundary::Stop => {
                step("stop", model.stop(contexts::scope("stop"), StopMode::Drain)).await??;
                super::apply(model.component.base_mut(), boundary, &update).await?;
                step("restart", model.start(contexts::scope("start"))).await??;
            }
            UpdateBoundary::Replace => anyhow::bail!("Replace is not a retained-object update"),
        }
        let details = self.factory.configuration().details();
        let exposed = model.configuration()?;
        ensure!(
            details.equivalent_with_defaults(&metadata.configuration, &proposed, &exposed)?,
            "configuration() must expose the applied configuration: {proposed} vs {exposed}"
        );
        self.transform(&mut model, probe, 2).await?;
        model.stop(contexts::scope("stop"), StopMode::Drain).await?;
        Ok(())
    }

    /// For a transactional model: its transaction schemas are its ports',
    /// `transform_in_transaction` keeps every piece of state in the
    /// transaction (a fresh object continuing from the same transaction
    /// state gives what one object gives for the same inputs), and it
    /// refuses while the object is started on its own.
    pub async fn transactional(&self, configuration: Value, probe: &dyn ModelProbe) -> Result<()> {
        let metadata = self.metadata();
        ensure!(
            metadata.capabilities.transactional,
            "factory does not declare transactional"
        );
        let schema = |direction: PortDirection| {
            metadata
                .ports
                .iter()
                .find(|port| port.direction() == direction)
                .map(|port| port.schema().clone())
                .context("a transactional model has one input and one output")
        };
        let (input, output) = (
            schema(PortDirection::Input)?,
            schema(PortDirection::Output)?,
        );
        let changes = |envelope: &ChangeEnvelope| format!("{:?}", envelope.changes());
        let single = TestTransaction::new(&self.id)?;
        let mut one = self.create(configuration.clone())?;
        let mut expected = Vec::new();
        {
            let step_one = transactional(&mut one)?;
            ensure!(
                step_one.transaction_input_schema().descriptor() == &input
                    && step_one.transaction_output_schema().descriptor() == &output,
                "the transaction schemas are the factory's port schemas"
            );
            for sequence in [1, 2] {
                expected.push(changes(
                    &step_one
                        .transform_in_transaction(
                            probe.input(sequence)?.envelope,
                            &single.context(),
                        )
                        .await?,
                ));
            }
        }
        let shared = TestTransaction::new(&self.id)?;
        let mut actual = Vec::new();
        for sequence in [1, 2] {
            let mut fresh = self.create(configuration.clone())?;
            actual.push(changes(
                &transactional(&mut fresh)?
                    .transform_in_transaction(probe.input(sequence)?.envelope, &shared.context())
                    .await?,
            ));
        }
        ensure!(
            expected == actual,
            "a transaction step keeps its state in the transaction, not on the object"
        );
        let mut started = self.create(configuration)?;
        started.initialize(contexts::scope("initialize")).await?;
        step("start", started.start(contexts::scope("start"))).await??;
        ensure!(
            transactional(&mut started)?
                .transform_in_transaction(probe.input(1)?.envelope, &shared.context())
                .await
                .is_err(),
            "transform_in_transaction must refuse while the object is started on its own"
        );
        started
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await?;
        Ok(())
    }

    /// For a stateful model: the factory declares the stateful runtime's
    /// capabilities (with its own `management` choice) and kind lists, its
    /// schema carries the runtime's shared options with `bootstrap`,
    /// `volatile` and `publication` derived, its claims and change marks are
    /// those of [`super::assert_stateful_continuous_model_claims`] and
    /// [`super::assert_stateful_continuous_model_marks`] over `base`, and
    /// construction without the Host's indexed processing is refused.
    pub fn stateful_declaration(&self, base: &Value, live_retention: bool) -> Result<()> {
        let metadata = self.metadata();
        let declared = &metadata.capabilities;
        let runtime = crate::continuous_model::capabilities(declared.management);
        ensure!(
            declared.indexed_processing == runtime.indexed_processing
                && declared.volatile_processing == runtime.volatile_processing
                && declared.non_atomic_publication == runtime.non_atomic_publication
                && declared.committed_input_progress == runtime.committed_input_progress
                && declared.durable_bootstrap == runtime.durable_bootstrap
                && declared.durable_output == runtime.durable_output
                && declared.continuations == runtime.continuations
                && declared.startup_continuation == runtime.startup_continuation
                && declared.wakeups == runtime.wakeups
                && declared.input_binding_updates == runtime.input_binding_updates
                && declared.erases_owned_state == runtime.erases_owned_state
                && declared.output_progress == runtime.output_progress,
            "a stateful model declares continuous_model::capabilities with only its own additions"
        );
        ensure!(
            metadata.kind_capabilities == crate::continuous_model::kind_capabilities(),
            "a stateful model publishes continuous_model::kind_capabilities()"
        );
        for name in crate::continuous_model::OPTION_FIELDS {
            let field = metadata
                .configuration
                .fields
                .get(name)
                .with_context(|| format!("the schema carries the shared option {name}"))?;
            if ["bootstrap", "volatile", "publication"].contains(&name) {
                ensure!(
                    field.derived_setting().is_some(),
                    "the shared option {name} is derived"
                );
            }
        }
        let declarations = super::KindDeclarations::new(self.factory);
        super::assert_stateful_continuous_model_claims(&declarations, base);
        super::assert_stateful_continuous_model_marks(&declarations, base, live_retention);
        let mut request = scoped_request(&metadata, &self.id, base.clone(), &self.inputs);
        let bound = self.host.bind(&metadata, &mut request)?;
        ensure!(
            self.factory
                .create(&request, crate::ControlSender::default(), bound.bindings)
                .is_err(),
            "a stateful model refuses construction without its indexed processing"
        );
        Ok(())
    }
}

fn transactional(model: &mut Model) -> Result<&mut dyn TransactionalComponent> {
    match &mut model.component {
        Component::Transactional(step) => Ok(step.as_mut()),
        _ => anyhow::bail!("the model is not transactional"),
    }
}

/// Checks that a constructed model returns exactly the handlers its factory
/// declares: bootstrap input, durable output, continuations and wakeups.
fn check_model_handlers(metadata: &FactoryMetadata, component: &mut Component) -> Result<()> {
    use drasi_contracts::BootstrapAcceptance;
    let capabilities = &metadata.capabilities;
    let model = component.continuous_model_mut()?;
    let bootstrap = model.bootstrap_input().map(|input| match input {
        crate::BootstrapInput::Quiescent(_) => BootstrapAcceptance::Quiescent,
        crate::BootstrapInput::Bounded(_) => BootstrapAcceptance::Bounded,
        crate::BootstrapInput::Durable(_) => BootstrapAcceptance::Durable,
    });
    ensure!(
        bootstrap == capabilities.bootstrap_input().map(|(profile, _)| profile),
        "the bootstrap handler must match the declared bootstrap input"
    );
    ensure!(
        model.durable_output().is_some() == capabilities.durable_output,
        "the durable output handler must be present exactly when declared"
    );
    ensure!(
        model.continuations().is_some() == capabilities.continuations,
        "the continuation handler must be present exactly when declared"
    );
    ensure!(
        model.wakeups().is_some() == capabilities.wakeups,
        "the wakeup handler must be present exactly when declared"
    );
    Ok(())
}

/// The model's own producer positions on its outputs, by stream.
fn progress(id: &ComponentId, outputs: &[OutputEnvelope]) -> Result<HashMap<String, (u64, u64)>> {
    let mut positions = HashMap::new();
    for output in outputs {
        if let Some(progress) = GraphProducerProgress::from_envelope(&output.envelope)? {
            if progress.identity().component_id() == id {
                positions.insert(
                    progress.identity().stream().as_str().to_owned(),
                    progress.position(),
                );
            }
        }
    }
    Ok(positions)
}

/// Checks that each stream's later outputs keep the incarnation of the
/// earlier ones and continue their sequence.
fn continues(
    known: &mut HashMap<String, (u64, u64)>,
    later: HashMap<String, (u64, u64)>,
) -> Result<()> {
    for (stream, (incarnation, sequence)) in later {
        if let Some((known_incarnation, known_sequence)) = known.get(&stream) {
            ensure!(
                incarnation == *known_incarnation && sequence > *known_sequence,
                "the producer identity of {stream} must be kept and its sequence continued"
            );
        }
        known.insert(stream, (incarnation, sequence));
    }
    Ok(())
}

#[derive(Default)]
struct Values {
    values: HashMap<String, ElementValue>,
    elements: HashMap<ElementReference, Element>,
}

struct Producer {
    values: Mutex<Values>,
    active: AtomicBool,
}

/// One host transaction kept in memory, for a transactional model's
/// `transform_in_transaction`: values and element images by key, kept
/// across steps that share it.
pub struct TestTransaction {
    step: ComponentId,
    producer: Arc<Producer>,
    retained: RetainedTransaction,
    codec: BinaryEnvelopeCodec,
}

impl TestTransaction {
    /// An empty transaction for the step `step`.
    ///
    /// # Errors
    ///
    /// Returns an error when the transaction table cannot be bound.
    pub fn new(step: &ComponentId) -> Result<Self> {
        let producer = Arc::new(Producer {
            values: Mutex::default(),
            active: AtomicBool::new(true),
        });
        let table = abi::Transaction {
            header: abi::Header::new::<abi::Transaction>(),
            context: Arc::as_ptr(&producer) as *mut c_void,
            retain: Some(transport::retain_arc::<Producer>),
            release: Some(transport::release_arc::<Producer>),
            request: Some(transaction_request),
        };
        // SAFETY: the table serves `producer`, which outlives this call, and its callbacks obey
        // the transaction contract; binding retains its own reference.
        let retained = unsafe { RetainedTransaction::new(&table) }?;
        Ok(Self {
            step: step.clone(),
            producer,
            retained,
            codec: wire::codec(&[drasi_contracts::GraphChangeCodec::schema()])?,
        })
    }

    /// The step's context in this transaction.
    pub fn context(&self) -> HostTransactionContext<'_> {
        HostTransactionContext::new(&self.step, &self.retained, &self.codec)
    }

    /// The value of `key` in this transaction.
    pub fn value(&self, key: &str) -> Option<ElementValue> {
        self.producer.values.lock_recover().values.get(key).cloned()
    }

    /// The element image of `reference` in this transaction.
    pub fn element(&self, reference: &ElementReference) -> Option<Element> {
        self.producer
            .values
            .lock_recover()
            .elements
            .get(reference)
            .cloned()
    }

    /// Ends the transaction: every later request fails as closed.
    pub fn close(&self) {
        self.producer.active.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn transaction_request(
    context: *mut c_void,
    code: u32,
    input: abi::BorrowedBytes,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        if context.is_null() || out.is_null() {
            return Err(Failure::protocol("null transaction handle or output"));
        }
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let input = unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? }.to_vec();
        // SAFETY: the context is the `Arc` this side handed out with the table, alive until
        // its release; the clone owns a counted reference of its own.
        let producer = unsafe { transport::clone_arc::<Producer>(context) };
        let operation = transport::export_operation(
            async move {
                if !producer.active.load(Ordering::Acquire) {
                    return Err(Failure::closed());
                }
                transaction_apply(&producer, code, &input).map_err(Failure::from)
            },
            None,
        );
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}

fn transaction_apply(producer: &Producer, code: u32, input: &[u8]) -> Result<Vec<u8>> {
    let mut state = producer
        .values
        .lock_checked("test transaction")
        .map_err(|poisoned| anyhow::anyhow!("{poisoned}"))?;
    match code {
        abi::transaction::GET => wire::encode(&state.values.get(&wire::decode::<String>(input)?)),
        abi::transaction::PUT => {
            let (key, value): (String, ElementValue) = wire::decode(input)?;
            state.values.insert(key, value);
            wire::encode(&())
        }
        abi::transaction::REMOVE => {
            state.values.remove(&wire::decode::<String>(input)?);
            wire::encode(&())
        }
        abi::transaction::GET_ELEMENT => wire::encode(
            &state
                .elements
                .get(&wire::decode::<ElementReference>(input)?),
        ),
        abi::transaction::PUT_ELEMENT => {
            let element: Element = wire::decode(input)?;
            let reference = match &element {
                Element::Node { metadata, .. } | Element::Relation { metadata, .. } => {
                    metadata.reference.clone()
                }
            };
            state.elements.insert(reference, element);
            wire::encode(&())
        }
        abi::transaction::REMOVE_ELEMENT => {
            state
                .elements
                .remove(&wire::decode::<ElementReference>(input)?);
            wire::encode(&())
        }
        abi::transaction::DERIVE => {
            let request: wire::DeriveRequest<'_> = wire::decode(input)?;
            wire::encode_buffer(&request.output)
        }
        _ => anyhow::bail!("unsupported transaction request"),
    }
}
