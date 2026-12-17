// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Conformance kits for every component and resource role (feature
//! `test-support`).
//!
//! | Role | Kit |
//! |---|---|
//! | Source | [`SourceConformance`] with a [`SourceProbe`] |
//! | Reaction | [`ReactionConformance`] with a [`ReactionProbe`] |
//! | Continuous model | [`ContinuousModelConformance`] with a [`ModelProbe`]; [`TestTransaction`] for a transactional one |
//! | Service | [`ServiceConformance`] |
//! | Bootstrap provider | [`BootstrapConformance`] (standalone), [`PairedBootstrapConformance`] (paired) |
//! | State store | `StateStoreConformance` (feature `state-stores`) |
//! | Secret store | [`secret_store_conformance`] |
//! | Identity provider | [`identity_conformance`] |
//!
//! The component kits construct through the factory as a Host does: in the
//! graph scope [`host::scope`], with exactly the Host services the factory
//! declares bound to test doubles ([`TestHost`]), and through the source's
//! bootstrap coordinator when it declares coordination. Each checks at every
//! construction that the handlers the component returns are those its
//! factory declares.
//!
//! The source and reaction kits run against a [`ConformanceTarget`].
//! [`SourceConformance::new`] and [`ReactionConformance::new`] wrap a linked
//! [`Factory`]; the Host SDK's loaded-library driver
//! (`drasi_host_sdk::plugins::conformance`, feature `test-support`) supplies a
//! target that drives a built dynamic library through the exported C ABI;
//! it binds no Host service. The same scenarios and probes then cover
//! both the linked and the loaded path. Live update application (`apply`)
//! needs the linked factory.

use crate::{
    config::PublishedDetails,
    lifecycle::{
        ApplyContext, CancellationToken, DisposeContext, DisposeReason, FailureKind,
        InitializeContext, LifecycleResult, OperationScope, PauseContext, ResumeContext,
        StartContext, StateIntent, StopContext, StopMode, UpdateBoundary,
    },
    providers::identity::Credentials,
    wire::ApplyUpdateRequest,
    wire::CreateRequest,
    wire::UpdateRequest,
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginComponent,
    PluginReaction, PluginSource, PluginSourceBootstrapCoordinator, ServiceBindings,
};
use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_contracts::{ComponentId, InputBinding, InputEnvelope};
use serde_json::Value;
use std::{sync::Arc, time::Duration};

use crate::config::ensure_camel_case;
mod declaration;
pub use declaration::{
    assert_bootstrap_changes, assert_stateful_continuous_model_claims,
    assert_stateful_continuous_model_marks, bootstrap_fingerprints, claim_sets, KindDeclarations,
};
mod providers;
pub use providers::{identity_conformance, secret_store_conformance, ProviderUnderTest};
pub mod host;
pub use host::{
    host_source_progress, identity_credential_service, OptionalService, TestAdmission,
    TestComponentState, TestHost, TestSourceProgress,
};
mod continuous_model;
pub use continuous_model::{ContinuousModelConformance, ModelProbe, TestTransaction};
mod service;
pub use service::ServiceConformance;
mod bootstrap;
pub use bootstrap::{
    BootstrapConformance, PairedBootstrapConformance, SnapshotExpectation, TestBootstrapState,
};
#[cfg(feature = "state-stores")]
mod state_store;
#[cfg(feature = "state-stores")]
pub use state_store::{StateStoreCase, StateStoreConformance};

/// Bound for each awaited step, so a hung component fails instead of hanging.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(10);

/// Every dispose reason, each with the state intents the Host requests for
/// it: an erasing replacement is the replacement of a reset.
pub const DISPOSE_MATRIX: [(DisposeReason, StateIntent); 6] = [
    (DisposeReason::Shutdown, StateIntent::Preserve),
    (DisposeReason::Removal, StateIntent::Preserve),
    (DisposeReason::Removal, StateIntent::Erase),
    (DisposeReason::Replacement, StateIntent::Preserve),
    (DisposeReason::Replacement, StateIntent::Erase),
    (DisposeReason::InitializationFailure, StateIntent::Preserve),
];

/// How long an accepted offer may take to reach the source's output after
/// the source runs again, and how long the kit waits to see that nothing
/// arrives.
pub const SETTLE: Duration = Duration::from_millis(300);

/// One constructed component under test, linked or loaded. Each hook takes
/// the operation scope; the target builds its own context from it.
#[async_trait]
pub trait LifecycleSubject: Send {
    /// Returns the component's current configuration.
    ///
    /// # Errors
    ///
    /// Returns the component's error.
    fn configuration(&self) -> Result<Value>;
    /// Runs Initialize.
    async fn initialize(&mut self, scope: OperationScope) -> LifecycleResult;
    /// Runs Start.
    async fn start(&mut self, scope: OperationScope) -> LifecycleResult;
    /// Runs Pause.
    async fn pause(&mut self, scope: OperationScope) -> LifecycleResult;
    /// Runs Resume.
    async fn resume(&mut self, scope: OperationScope) -> LifecycleResult;
    /// Runs Stop in `mode`.
    async fn stop(&mut self, scope: OperationScope, mode: StopMode) -> LifecycleResult;
    /// Runs Dispose with a reason, state intent and attempt number.
    async fn dispose(
        &mut self,
        scope: OperationScope,
        reason: DisposeReason,
        intent: StateIntent,
        attempt: u32,
    ) -> LifecycleResult;
}

/// A source under test.
#[async_trait]
pub trait SourceSubject: LifecycleSubject {
    /// Waits for the next output. `false` means the source is exhausted.
    async fn next(&mut self) -> Result<bool>;
    /// The admission bound to the source, when the target binds one: the
    /// source's accepted inputs then reach it instead of `next`.
    fn admission(&self) -> Option<Arc<TestAdmission>> {
        None
    }
}

/// A reaction under test.
#[async_trait]
pub trait ReactionSubject: LifecycleSubject {
    /// Hands the reaction one input.
    ///
    /// # Errors
    ///
    /// Returns the reaction's error.
    async fn handle(&mut self, input: InputEnvelope) -> Result<()>;
    /// Hands a reaction that declares Host-collected batches one batch.
    ///
    /// # Errors
    ///
    /// Returns the reaction's error, or an error when the target cannot
    /// hand over a batch.
    async fn handle_batch(&mut self, _inputs: Vec<InputEnvelope>) -> Result<()> {
        anyhow::bail!("this target does not hand over Host-collected batches")
    }
    /// The batch limits a reaction that declares Host-collected batches
    /// gives now; `None` takes inputs one at a time.
    ///
    /// # Errors
    ///
    /// Returns the reaction's error, or an error when the target cannot
    /// read the policy.
    fn batch_policy(&mut self) -> Result<Option<crate::contracts::ReactionBatching>> {
        anyhow::bail!("this target does not read batch policies")
    }
}

/// Where conformance subjects come from: a linked factory or a loaded library.
pub trait ConformanceTarget: Send + Sync {
    /// Returns the factory's metadata.
    fn metadata(&self) -> FactoryMetadata;
    /// Returns the factory's published configuration description, if any.
    fn configuration_details(&self) -> Option<PublishedDetails>;
    /// Returns the fingerprints the factory declares for `request` (the SDK
    /// computes those the factory leaves out), from which the Host plans a
    /// change.
    ///
    /// # Errors
    ///
    /// Returns an error when the factory refuses the configuration.
    fn fingerprints(&self, request: &CreateRequest) -> Result<drasi_contracts::Fingerprints>;
    /// Constructs a source with a configuration.
    ///
    /// # Errors
    ///
    /// Returns an error when construction fails or the factory makes no source.
    fn create_source(
        &self,
        id: &ComponentId,
        configuration: Value,
    ) -> Result<Box<dyn SourceSubject>>;
    /// Constructs a reaction with a configuration and input bindings.
    ///
    /// # Errors
    ///
    /// Returns an error when construction fails or the factory makes no
    /// reaction.
    fn create_reaction(
        &self,
        id: &ComponentId,
        configuration: Value,
        inputs: &[InputBinding],
    ) -> Result<Box<dyn ReactionSubject>>;
    /// Constructs a source as a Host does, with the services its factory
    /// declares bound from `host`. A target that binds its own Host's
    /// services keeps the default, [`Self::create_source`].
    ///
    /// # Errors
    ///
    /// Returns an error when construction fails or the factory makes no source.
    fn create_bound_source(
        &self,
        _host: &TestHost,
        id: &ComponentId,
        configuration: Value,
    ) -> Result<Box<dyn SourceSubject>> {
        self.create_source(id, configuration)
    }
    /// Constructs a reaction as a Host does, with the services its factory
    /// declares bound from `host`. A target that binds its own Host's
    /// services keeps the default, [`Self::create_reaction`].
    ///
    /// # Errors
    ///
    /// Returns an error when construction fails or the factory makes no
    /// reaction.
    fn create_bound_reaction(
        &self,
        _host: &TestHost,
        id: &ComponentId,
        configuration: Value,
        inputs: &[InputBinding],
    ) -> Result<Box<dyn ReactionSubject>> {
        self.create_reaction(id, configuration, inputs)
    }
    /// Returns the linked factory, when there is one. Live update application needs it.
    fn linked_factory(&self) -> Option<&dyn Factory> {
        None
    }
    /// Returns whether a repeated, already completed transition is acknowledged
    /// rather than refused. The plugin ABI acknowledges a retried transition
    /// without rerunning the hook, so a host retry after a lost reply is
    /// safe; a linked component refuses it. Either way the component must
    /// keep working afterwards.
    fn acknowledges_repeated_transitions(&self) -> bool {
        false
    }
}

/// Checks a second Start while running: refused, or acknowledged without
/// effect when the target says so.
async fn repeated_start(
    subject: &mut (dyn LifecycleSubject + '_),
    acknowledged: bool,
) -> Result<()> {
    let repeated = subject.start(contexts::scope("start")).await;
    if acknowledged {
        if let Err(error) = repeated {
            anyhow::bail!("a repeated start must be acknowledged: {error:#}");
        }
    } else {
        ensure!(
            repeated.is_err(),
            "a second start must be refused while running"
        );
    }
    Ok(())
}

/// A [`ConformanceTarget`] over a linked factory.
pub struct LinkedTarget<'a>(pub &'a dyn Factory);

impl ConformanceTarget for LinkedTarget<'_> {
    fn linked_factory(&self) -> Option<&dyn Factory> {
        Some(self.0)
    }
    fn metadata(&self) -> FactoryMetadata {
        self.0.metadata()
    }
    fn configuration_details(&self) -> Option<PublishedDetails> {
        Some(self.0.configuration().details())
    }
    fn fingerprints(&self, request: &CreateRequest) -> Result<drasi_contracts::Fingerprints> {
        declared_fingerprints(self.0, request)
    }
    fn create_source(
        &self,
        id: &ComponentId,
        configuration: Value,
    ) -> Result<Box<dyn SourceSubject>> {
        self.create_bound_source(&TestHost::default(), id, configuration)
    }
    fn create_reaction(
        &self,
        id: &ComponentId,
        configuration: Value,
        inputs: &[InputBinding],
    ) -> Result<Box<dyn ReactionSubject>> {
        self.create_bound_reaction(&TestHost::default(), id, configuration, inputs)
    }
    fn create_bound_source(
        &self,
        host: &TestHost,
        id: &ComponentId,
        configuration: Value,
    ) -> Result<Box<dyn SourceSubject>> {
        Ok(Box::new(bound_source(self.0, host, id, configuration)?))
    }
    fn create_bound_reaction(
        &self,
        host: &TestHost,
        id: &ComponentId,
        configuration: Value,
        inputs: &[InputBinding],
    ) -> Result<Box<dyn ReactionSubject>> {
        Ok(Box::new(bound_reaction(
            self.0,
            host,
            id,
            configuration,
            inputs,
        )?))
    }
}

/// A linked component with what its Host bound: the activation credentials
/// each Start and erasing Dispose receives, the admission its inputs reach
/// and the bootstrap coordinator that built it, stopped once the component
/// is disposed.
struct Linked<T: ?Sized> {
    component: Box<T>,
    credentials: Option<Credentials>,
    admission: Option<Arc<TestAdmission>>,
    coordinator: Option<Arc<dyn PluginSourceBootstrapCoordinator>>,
}

/// A component constructed as a Host constructs it: in the kit's graph
/// scope, with exactly the declared services bound, through the source's
/// bootstrap coordinator when it declares coordination, and checked against
/// its declared handlers.
struct Constructed {
    created: CreatedComponent,
    bound: host::Bound,
    coordinator: Option<Arc<dyn PluginSourceBootstrapCoordinator>>,
}

fn construct(
    factory: &dyn Factory,
    host: &TestHost,
    mut request: CreateRequest,
) -> Result<Constructed> {
    let metadata = factory.metadata();
    let services = metadata.capabilities.services.clone();
    let bound = host.bind(&metadata, &mut request)?;
    ensure!(
        factory.activation_credentials().is_some() == services.activation_credentials,
        "the activation credential endpoint must be present exactly when declared"
    );
    if let Some(endpoint) = factory
        .activation_credentials()
        .filter(|_| request.activation_credentials_bound)
    {
        endpoint
            .activation_credential_context(&request)
            .and_then(|context| context.validate())
            .context("the activation credential endpoint must be named from configuration alone")?;
    }
    ensure!(
        factory.bootstrap_coordination().is_some() == services.bootstrap_coordination,
        "the bootstrap coordinator constructor must be present exactly when declared"
    );
    let coordination = factory.bootstrap_coordination().filter(|_| {
        host.binds(
            services.bootstrap_coordination,
            host::OptionalService::BootstrapCoordination,
        )
    });
    let (mut created, coordinator, bound) = match coordination {
        Some(coordination) => {
            let mut bound = bound;
            let services = std::mem::take(&mut bound.bindings);
            let progress = services
                .source_progress
                .clone()
                .context("bootstrap coordination requires the source's progress")?;
            bound.bindings.source_progress = Some(progress.clone());
            let coordinator = coordination.create_bootstrap_coordinator(
                &request,
                crate::SourceBootstrapProgress::Single(progress.reader()),
            )?;
            let created = coordinator.create_source(
                &request,
                ControlSender::default(),
                crate::SourceBootstrapLiveProgress::Single(progress.reader()),
                services,
            )?;
            (created, Some(coordinator), bound)
        }
        None => {
            let mut bound = bound;
            let services = std::mem::take(&mut bound.bindings);
            bound.bindings.source_progress = services.source_progress.clone();
            let created = factory.create(&request, ControlSender::default(), services)?;
            (created, None, bound)
        }
    };
    check_handlers(
        &metadata,
        &mut created,
        bound.bindings.source_progress.as_ref(),
    )?;
    Ok(Constructed {
        created,
        bound,
        coordinator,
    })
}

/// Checks that the constructed component returns exactly the handlers its
/// factory declares, as the SDK checks a loaded component when it is
/// constructed.
fn check_handlers(
    metadata: &FactoryMetadata,
    created: &mut CreatedComponent,
    progress: Option<&crate::HostSourceProgress>,
) -> Result<()> {
    let capabilities = &metadata.capabilities;
    ensure!(
        created.control_handler.is_some() == capabilities.control,
        "the control handler must be present exactly when `control` is declared"
    );
    let component = created.component.base_mut();
    ensure!(
        component.management().is_some() == capabilities.management,
        "management must be present exactly when declared"
    );
    ensure!(
        component.input_bindings().is_some() == capabilities.input_binding_updates,
        "the input-binding handler must be present exactly when declared"
    );
    let configuration = component.configuration()?;
    metadata.configuration.validate(&configuration)?;
    match &mut created.component {
        Component::Source(source) => {
            ensure!(
                source.reread_check().is_some() == capabilities.reread_check,
                "the reread check must be present exactly when declared"
            );
            match progress {
                Some(progress) => ensure!(
                    source
                        .recovery_reader()
                        .is_some_and(|reader| reader.same_owner(&progress.reader())),
                    "a source bound to progress returns that progress from recovery_reader"
                ),
                None => ensure!(
                    source.recovery_reader().is_none(),
                    "a source without bound progress has no recovery reader"
                ),
            }
        }
        Component::Reaction(reaction) => {
            ensure!(
                metadata.completion == Some(reaction.completion()),
                "the reaction's completion must be the declared one"
            );
            let batching = reaction.batching();
            ensure!(
                batching.is_some() == capabilities.services.reaction_batching,
                "the batch handler must be present exactly when `reaction_batching` is declared"
            );
            if let Some(policy) = batching
                .map(|handler| handler.policy())
                .transpose()?
                .flatten()
            {
                policy.validate()?;
            }
            for port in &metadata.ports {
                if port.direction() == drasi_contracts::PortDirection::Input {
                    ensure!(
                        reaction.snapshot_reader(port.id()).is_some()
                            == capabilities.snapshot_inputs.contains(port.id()),
                        "a snapshot reader must be present exactly for the declared snapshot inputs"
                    );
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn bound_source(
    factory: &dyn Factory,
    host: &TestHost,
    id: &ComponentId,
    configuration: Value,
) -> Result<Linked<dyn PluginSource>> {
    let constructed = construct(factory, host, create_request(factory, id, configuration))?;
    match constructed.created.component {
        Component::Source(source) => Ok(Linked {
            component: source,
            credentials: constructed.bound.credentials,
            admission: constructed.bound.admission,
            coordinator: constructed.coordinator,
        }),
        _ => anyhow::bail!("factory did not create a source"),
    }
}

fn bound_reaction(
    factory: &dyn Factory,
    host: &TestHost,
    id: &ComponentId,
    configuration: Value,
    inputs: &[InputBinding],
) -> Result<Linked<dyn PluginReaction>> {
    let mut request = create_request(factory, id, configuration);
    request.inputs = inputs.to_vec();
    let constructed = construct(factory, host, request)?;
    match constructed.created.component {
        Component::Reaction(reaction) => Ok(Linked {
            component: reaction,
            credentials: constructed.bound.credentials,
            admission: None,
            coordinator: None,
        }),
        _ => anyhow::bail!(
            "factory did not create a plain reaction; a delivery reaction runs through the Host's delivery runner"
        ),
    }
}

macro_rules! linked_lifecycle {
    ($component:ty) => {
        #[async_trait]
        impl LifecycleSubject for Linked<$component> {
            fn configuration(&self) -> Result<Value> {
                self.component.configuration()
            }
            async fn initialize(&mut self, scope: OperationScope) -> LifecycleResult {
                self.component
                    .initialize(&InitializeContext::new(scope))
                    .await
            }
            async fn start(&mut self, scope: OperationScope) -> LifecycleResult {
                self.component
                    .start(
                        &mut StartContext::new(scope, self.credentials.clone())
                            .with_output_incarnations(contexts::incarnations()),
                    )
                    .await
            }
            async fn pause(&mut self, scope: OperationScope) -> LifecycleResult {
                self.component.pause(&PauseContext::new(scope)).await
            }
            async fn resume(&mut self, scope: OperationScope) -> LifecycleResult {
                self.component.resume(&ResumeContext::new(scope)).await
            }
            async fn stop(&mut self, scope: OperationScope, mode: StopMode) -> LifecycleResult {
                self.component.stop(&StopContext::new(scope, mode)).await
            }
            async fn dispose(
                &mut self,
                scope: OperationScope,
                reason: DisposeReason,
                intent: StateIntent,
                attempt: u32,
            ) -> LifecycleResult {
                let context = DisposeContext::new(scope, reason, intent, attempt)?
                    .with_credentials(
                        (intent == StateIntent::Erase)
                            .then(|| self.credentials.clone())
                            .flatten(),
                    );
                self.component.dispose(&context).await?;
                if let Some(coordinator) = self.coordinator.take() {
                    coordinator
                        .stop()
                        .await
                        .map_err(crate::lifecycle::LifecycleError::from)?;
                }
                Ok(())
            }
        }
    };
}
linked_lifecycle!(dyn PluginSource);
linked_lifecycle!(dyn PluginReaction);

#[async_trait]
impl SourceSubject for Linked<dyn PluginSource> {
    async fn next(&mut self) -> Result<bool> {
        Ok(self.component.next().await?.is_some())
    }
    fn admission(&self) -> Option<Arc<TestAdmission>> {
        self.admission.clone()
    }
}

#[async_trait]
impl ReactionSubject for Linked<dyn PluginReaction> {
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.component.handle(input).await
    }
    async fn handle_batch(&mut self, inputs: Vec<InputEnvelope>) -> Result<()> {
        self.component
            .batching()
            .context("the reaction declares no Host-collected batches")?
            .handle_batch(inputs)
            .await
    }
    fn batch_policy(&mut self) -> Result<Option<crate::contracts::ReactionBatching>> {
        self.component
            .batching()
            .context("the reaction declares no Host-collected batches")?
            .policy()
    }
}

pub mod network;

/// Lifecycle hook contexts with fresh operation identities.
pub mod contexts {
    use super::*;

    /// Returns a fresh operation scope named after `operation`, with a
    /// [`STEP_TIMEOUT`] deadline.
    pub fn scope(operation: &str) -> OperationScope {
        scope_with_deadline(operation, Some(STEP_TIMEOUT))
    }
    /// Returns a fresh operation scope named after `operation` whose deadline
    /// is `deadline` from now, or none.
    pub fn scope_with_deadline(operation: &str, deadline: Option<Duration>) -> OperationScope {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        OperationScope::new(
            format!("{operation}-{id}"),
            "conformance",
            1,
            deadline.map(|deadline| tokio::time::Instant::now() + deadline),
            CancellationToken::new(),
        )
    }
    /// Returns a scope whose cancellation was already requested.
    pub fn cancelled_scope(operation: &str) -> OperationScope {
        let scope = scope(operation);
        scope.cancellation().cancel();
        scope
    }
    /// Returns an Initialize context.
    pub fn initialize() -> InitializeContext {
        InitializeContext::new(scope("initialize"))
    }
    /// Returns a Start context without credentials.
    pub fn start() -> StartContext {
        StartContext::new(scope("start"), None).with_output_incarnations(incarnations())
    }
    /// Returns a Start whose cancellation was already requested.
    pub fn cancelled_start() -> StartContext {
        let scope = scope("cancelled-start");
        scope.cancellation().cancel();
        StartContext::new(scope, None).with_output_incarnations(incarnations())
    }
    /// The incarnation a host assigns the primary output port at a start:
    /// from the clock, above every one this test process assigned before,
    /// with its block reserved ([`crate::contracts::INCARNATION_BLOCK`]).
    pub fn incarnations() -> std::collections::BTreeMap<crate::contracts::PortId, u64> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAST: AtomicU64 = AtomicU64::new(0);
        let now = crate::contracts::incarnation_clock();
        let mut last = LAST.load(Ordering::Acquire);
        let incarnation = loop {
            let next = crate::contracts::next_incarnation(now, last);
            let reserved = next.saturating_add(crate::contracts::INCARNATION_BLOCK - 1);
            match LAST.compare_exchange_weak(last, reserved, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => break next,
                Err(current) => last = current,
            }
        };
        std::collections::BTreeMap::from([(crate::contracts::PortId::output(), incarnation)])
    }
    /// Returns a Pause context.
    pub fn pause() -> PauseContext {
        PauseContext::new(scope("pause"))
    }
    /// Returns a Resume context.
    pub fn resume() -> ResumeContext {
        ResumeContext::new(scope("resume"))
    }
    /// Returns a Stop context in `mode`.
    pub fn stop(mode: StopMode) -> StopContext {
        StopContext::new(scope("stop"), mode)
    }
    /// Returns a Dispose context.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid reason and intent pair or a zero attempt.
    pub fn dispose(
        reason: DisposeReason,
        intent: StateIntent,
        attempt: u32,
    ) -> Result<DisposeContext> {
        Ok(DisposeContext::new(
            scope("dispose"),
            reason,
            intent,
            attempt,
        )?)
    }
    /// Returns an Apply context at `boundary`.
    pub fn apply(boundary: UpdateBoundary) -> ApplyContext {
        ApplyContext::new(scope("apply"), boundary)
    }
}

/// Returns a creation request for `factory` with the given configuration.
pub fn create_request(
    factory: &dyn Factory,
    id: &ComponentId,
    configuration: Value,
) -> CreateRequest {
    let metadata = factory.metadata();
    CreateRequest {
        id: id.clone(),
        implementation: metadata.implementation,
        configuration_version: metadata.configuration_version,
        configuration,
        scope: None,
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
    }
}

/// The fingerprints `factory` declares for `request`, with the SDK's
/// computed ones where the factory leaves them out
/// ([`crate::checked_declaration`]).
///
/// # Errors
///
/// Returns an error when the factory refuses the configuration or declares a
/// defect.
pub fn declared_fingerprints(
    factory: &dyn Factory,
    request: &CreateRequest,
) -> Result<drasi_contracts::Fingerprints> {
    declared_declaration(factory, request)?
        .fingerprints
        .context("the SDK fills a declaration's fingerprints")
}

/// The declaration `factory` makes for `request`, checked as the SDK checks
/// every declaration ([`crate::checked_declaration`]).
///
/// # Errors
///
/// Returns an error when the factory refuses the configuration or declares a
/// defect.
pub fn declared_declaration(
    factory: &dyn Factory,
    request: &CreateRequest,
) -> Result<drasi_contracts::InstanceDeclaration> {
    let metadata = factory.metadata();
    let descriptor = metadata
        .for_configuration(&request.configuration)?
        .descriptor(request.id.clone())?;
    match crate::checked_declaration(
        factory,
        &metadata,
        &crate::wire::DeclareRequest {
            request: request.clone(),
            descriptor,
            bound: Default::default(),
            unresolved: Vec::new(),
        },
    )? {
        crate::wire::DeclareResponse::Declared(declaration) => Ok(declaration),
        crate::wire::DeclareResponse::Refused(refusal) => {
            anyhow::bail!("the configuration is refused: {refusal}")
        }
    }
}

/// The class of the change from `current` to `proposed` by the fingerprints
/// `factory` declares for each: what the Host plans the change from.
///
/// # Errors
///
/// Returns an error when the factory refuses either configuration.
pub fn change_class(
    factory: &dyn Factory,
    current: Value,
    proposed: Value,
) -> Result<drasi_contracts::FingerprintChange> {
    let id = ComponentId::generate();
    let before = declared_fingerprints(factory, &create_request(factory, &id, current))?;
    let after = declared_fingerprints(factory, &create_request(factory, &id, proposed))?;
    Ok(after.change_from(&before))
}

fn change_matrix(
    current: &Value,
    cases: &[(Value, Option<drasi_contracts::FingerprintChange>)],
    fingerprints: impl Fn(Value) -> Result<drasi_contracts::Fingerprints>,
) -> Result<()> {
    let before = fingerprints(current.clone())?;
    let mismatches: Vec<String> = cases
        .iter()
        .filter_map(|(proposed, expected)| {
            let actual = fingerprints(proposed.clone())
                .ok()
                .map(|after| after.change_from(&before));
            (actual != *expected)
                .then(|| format!("the change to {proposed} is {actual:?}, expected {expected:?}"))
        })
        .collect();
    ensure!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    Ok(())
}

/// Returns an update request between two configurations of the same component.
pub fn update_request(
    factory: &dyn Factory,
    id: &ComponentId,
    current: Value,
    proposed: Value,
) -> UpdateRequest {
    UpdateRequest {
        current: create_request(factory, id, current),
        proposed: create_request(factory, id, proposed),
    }
}

/// Constructs a volatile source through the factory's standalone path.
pub fn create_source(
    factory: &dyn Factory,
    id: &ComponentId,
    configuration: Value,
) -> Result<Box<dyn PluginSource>> {
    match factory
        .create(
            &create_request(factory, id, configuration),
            ControlSender::default(),
            ServiceBindings::none(),
        )?
        .component
    {
        Component::Source(source) => Ok(source),
        _ => anyhow::bail!("factory did not create a source"),
    }
}

/// Result of offering one event to a source from outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// The source acknowledged the event.
    Accepted,
    /// The source refused it (paused, stopped or not listening).
    Refused,
}

/// Plugin-specific access to a running source.
#[async_trait]
pub trait SourceProbe: Send + Sync {
    /// Offers one event through the source's external interface. The probe
    /// reads the endpoint from `configuration`, the source's current exposed
    /// configuration, so updated listener settings are followed.
    async fn offer(&self, configuration: &Value) -> Result<Offer>;
}

/// Runs the standard source scenarios against one target.
pub struct SourceConformance<'a, T = LinkedTarget<'a>> {
    target: T,
    _linked: std::marker::PhantomData<&'a ()>,
    id: ComponentId,
    host: TestHost,
}

async fn step<T>(name: &str, future: impl std::future::Future<Output = T>) -> Result<T> {
    tokio::time::timeout(STEP_TIMEOUT, future)
        .await
        .with_context(|| format!("conformance step `{name}` timed out"))
}

/// The dispose matrix of a component made by `create`: every dispose reason
/// with each intent the Host requests for it ends a fresh, initialized
/// object, an erasing one too.
async fn dispose_matrix(
    create: impl Fn(Value) -> Result<Box<dyn LifecycleSubject>>,
    configuration: Value,
) -> Result<()> {
    for (reason, intent) in DISPOSE_MATRIX {
        let mut subject = create(configuration.clone())?;
        subject.initialize(contexts::scope("initialize")).await?;
        if reason != DisposeReason::InitializationFailure {
            step("start", subject.start(contexts::scope("start"))).await??;
            step(
                "stop",
                subject.stop(contexts::scope("stop"), StopMode::Drain),
            )
            .await??;
        }
        step(
            "dispose",
            subject.dispose(contexts::scope("dispose"), reason, intent, 1),
        )
        .await?
        .with_context(|| format!("dispose for {reason:?}/{intent:?} failed"))?;
    }
    Ok(())
}

/// An erasing removal of a started and stopped object succeeds, and its
/// retry with the next attempt number succeeds too.
async fn erase_twice(subject: &mut (dyn LifecycleSubject + '_)) -> Result<()> {
    subject.initialize(contexts::scope("initialize")).await?;
    step("start", subject.start(contexts::scope("start"))).await??;
    step(
        "stop",
        subject.stop(contexts::scope("stop"), StopMode::Drain),
    )
    .await??;
    for attempt in [1, 2] {
        step(
            "erase",
            subject.dispose(
                contexts::scope("dispose"),
                DisposeReason::Removal,
                StateIntent::Erase,
                attempt,
            ),
        )
        .await?
        .with_context(|| format!("erase attempt {attempt} failed"))?;
    }
    Ok(())
}

/// Initialize of `subject` must fail with a classified error and leave it
/// disposable for `InitializationFailure`.
async fn dispose_after_failed_initialize(subject: &mut (dyn LifecycleSubject + '_)) -> Result<()> {
    let error = step(
        "initialize",
        subject.initialize(contexts::scope("initialize")),
    )
    .await?
    .err()
    .context("initialize was expected to fail for this configuration")?;
    ensure!(
        error.kind() != FailureKind::Unsupported,
        "a failed initialize is retryable or terminal, not unsupported: {error:#}"
    );
    step(
        "dispose",
        subject.dispose(
            contexts::scope("dispose"),
            DisposeReason::InitializationFailure,
            StateIntent::Preserve,
            1,
        ),
    )
    .await?
    .context("an object whose initialize failed must dispose")?;
    Ok(())
}

/// A Start whose cancellation was already requested reports `Cancelled`, or
/// succeeds when `succeeds_without_waiting` and it has nothing to await.
/// Either way Stop leaves nothing running and the object starts again.
async fn cancelled_start(
    subject: &mut (dyn LifecycleSubject + '_),
    succeeds_without_waiting: bool,
) -> Result<()> {
    subject.initialize(contexts::scope("initialize")).await?;
    match step(
        "cancelled start",
        subject.start(contexts::cancelled_scope("start")),
    )
    .await?
    {
        Err(error) => ensure!(
            error.kind() == FailureKind::Cancelled,
            "a pre-cancelled start must report cancellation: {error:#}"
        ),
        Ok(()) => ensure!(
            succeeds_without_waiting,
            "a pre-cancelled start must not succeed"
        ),
    }
    step(
        "stop after a cancelled start",
        subject.stop(contexts::scope("stop"), StopMode::Abort),
    )
    .await?
    .context("stop after a cancelled start must succeed")?;
    step(
        "start after cancellation",
        subject.start(contexts::scope("start")),
    )
    .await?
    .context("the object must start after a cancelled start and a stop")?;
    Ok(())
}

/// Checks that construction by `create` from `configuration()` reproduces
/// the same configuration, and published defaults agree with the constructed
/// values. `role` names the target's components (`sources`, `reactions`).
fn configuration_round_trip(
    metadata: &FactoryMetadata,
    details: Option<PublishedDetails>,
    role: &str,
    create: impl Fn(Value) -> Result<Box<dyn LifecycleSubject>>,
    configurations: &[Value],
) -> Result<()> {
    let details =
        details.with_context(|| format!("production {role} publish configuration details"))?;
    details.validate_schema(&metadata.configuration)?;
    ensure_camel_case(&metadata.configuration)?;
    for configuration in configurations {
        let exposed = create(configuration.clone())?.configuration()?;
        ensure!(
            details.equivalent_with_defaults(&metadata.configuration, configuration, &exposed)?,
            "configuration() must equal the constructed configuration: {configuration} vs {exposed}"
        );
        let again = create(exposed.clone())?.configuration()?;
        ensure!(
            exposed == again,
            "configuration() must round-trip through create"
        );
    }
    Ok(())
}

/// A creation request in the kit's graph scope.
fn scoped_request(
    metadata: &FactoryMetadata,
    id: &ComponentId,
    configuration: Value,
    inputs: &[InputBinding],
) -> CreateRequest {
    CreateRequest {
        id: id.clone(),
        implementation: metadata.implementation.clone(),
        configuration_version: metadata.configuration_version,
        configuration,
        scope: Some(host::scope()),
        inputs: inputs.to_vec(),
        activation_credentials_bound: false,
        update_directive: None,
    }
}

impl<'a> SourceConformance<'a> {
    /// Runs against a linked factory, including live update application.
    pub fn new(factory: &'a dyn Factory, id: &str) -> Result<Self> {
        Self::with_target(LinkedTarget(factory), id)
    }
}

impl<'a, T: ConformanceTarget> SourceConformance<'a, T> {
    /// Runs against any target, such as a loaded dynamic library.
    /// [`Self::apply`] needs a linked target.
    pub fn with_target(target: T, id: &str) -> Result<Self> {
        Ok(Self {
            target,
            _linked: std::marker::PhantomData,
            id: ComponentId::try_new(id)?,
            host: TestHost::default(),
        })
    }

    /// Binds the Host services from `host`: a progress view the test keeps,
    /// other credentials.
    pub fn with_host(mut self, host: TestHost) -> Self {
        self.host = host;
        self
    }

    /// Returns the Host services the kit binds.
    pub fn host(&self) -> &TestHost {
        &self.host
    }

    /// Returns the identifier of the source under test.
    pub fn id(&self) -> &ComponentId {
        &self.id
    }

    fn create(&self, configuration: Value) -> Result<Box<dyn SourceSubject>> {
        self.target
            .create_bound_source(&self.host, &self.id, configuration)
    }

    fn linked(&self) -> Result<&dyn Factory> {
        self.target
            .linked_factory()
            .context("live update application needs the linked factory")
    }

    fn request(&self, configuration: Value) -> CreateRequest {
        scoped_request(&self.target.metadata(), &self.id, configuration, &[])
    }

    fn update_request(&self, current: Value, proposed: Value) -> UpdateRequest {
        UpdateRequest {
            current: self.request(current),
            proposed: self.request(proposed),
        }
    }

    /// Every dispose reason with each intent the Host requests for it
    /// (`DISPOSE_MATRIX`) ends a fresh, initialized object, an erasing one
    /// too: a component that owns nothing erases as a no-op.
    pub async fn dispose_matrix(&self, configuration: Value) -> Result<()> {
        dispose_matrix(
            |configuration| Ok(self.create(configuration)?),
            configuration,
        )
        .await
    }

    /// `configuration` constructs but cannot initialize (for example an
    /// unreachable dependency). Initialize must fail with a classified error
    /// and leave the object disposable for `InitializationFailure`.
    pub async fn dispose_after_failed_initialize(&self, configuration: Value) -> Result<()> {
        dispose_after_failed_initialize(self.create(configuration)?.as_mut()).await
    }

    /// Waits for the next accepted event: at the bound admission when the
    /// source admits through the Host, otherwise from `next`.
    async fn receive(&self, source: &mut dyn SourceSubject, received: &mut usize) -> Result<()> {
        *received += 1;
        match source.admission() {
            Some(admission) => step("admitted", admission.wait_for(*received))
                .await?
                .context("an accepted event must be admitted")?,
            None => ensure!(
                step("next", source.next()).await??,
                "an accepted event must reach next"
            ),
        }
        Ok(())
    }

    async fn offer_and_receive(
        &self,
        source: &mut dyn SourceSubject,
        probe: &dyn SourceProbe,
        received: &mut usize,
    ) -> Result<()> {
        let configuration = source.configuration()?;
        ensure!(
            step("offer", probe.offer(&configuration)).await?? == Offer::Accepted,
            "a running source must accept an offered event"
        );
        self.receive(source, received).await
    }

    /// Offers one event while the source is paused or stopped (`state`).
    /// Returns whether it was accepted, so the caller checks that it is not
    /// lost. A source bound to Host admission refuses: whatever it accepts
    /// the graph admits, also while it is paused or stopped. Any other
    /// source may refuse, or accept what its upstream keeps (a change feed
    /// written while the source is paused) or what the graph pulls only
    /// while it runs.
    async fn offer_while_held(
        &self,
        source: &mut dyn SourceSubject,
        probe: &dyn SourceProbe,
        state: &str,
        received: usize,
    ) -> Result<bool> {
        let configuration = source.configuration()?;
        let offer = step(&format!("offer while {state}"), probe.offer(&configuration)).await??;
        if let Some(admission) = source.admission() {
            ensure!(
                offer == Offer::Refused,
                "a {state} source bound to admission must refuse client input"
            );
            tokio::time::sleep(SETTLE).await;
            ensure!(
                admission.admitted().len() == received,
                "a {state} source must admit nothing"
            );
        }
        Ok(offer == Offer::Accepted)
    }

    /// Checks Initialize, Stop before Start, Start, a repeated Start refused,
    /// an offer that reaches the output, Pause (or `unsupported`), an offer
    /// while paused that is refused or reaches the output after Resume,
    /// Drain, an offer while stopped that is refused or reaches the output
    /// after the restart, Abort and a preserving dispose. A source bound to
    /// Host admission refuses every offer while paused or stopped.
    pub async fn lifecycle(&self, configuration: Value, probe: &dyn SourceProbe) -> Result<()> {
        let mut source = self.create(configuration)?;
        let mut received = 0;
        source.initialize(contexts::scope("initialize")).await?;
        source
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await
            .context("stop before start must succeed")?;
        step("start", source.start(contexts::scope("start"))).await??;
        repeated_start(
            source.as_mut(),
            self.target.acknowledges_repeated_transitions(),
        )
        .await?;
        self.offer_and_receive(source.as_mut(), probe, &mut received)
            .await?;

        match step("pause", source.pause(contexts::scope("pause"))).await? {
            Ok(()) => {
                let held = self
                    .offer_while_held(source.as_mut(), probe, "paused", received)
                    .await?;
                step("resume", source.resume(contexts::scope("resume"))).await??;
                if held {
                    self.receive(source.as_mut(), &mut received)
                        .await
                        .context("an event accepted while paused must not be lost")?;
                }
                self.offer_and_receive(source.as_mut(), probe, &mut received)
                    .await?;
            }
            Err(error) => ensure!(
                error.kind() == FailureKind::Unsupported,
                "pause must succeed or return unsupported: {error:#}"
            ),
        }

        step(
            "drain stop",
            source.stop(contexts::scope("stop"), StopMode::Drain),
        )
        .await??;
        let held = self
            .offer_while_held(source.as_mut(), probe, "stopped", received)
            .await?;
        step("restart", source.start(contexts::scope("start"))).await??;
        if held {
            self.receive(source.as_mut(), &mut received)
                .await
                .context("an event accepted while stopped must not be lost")?;
        }
        self.offer_and_receive(source.as_mut(), probe, &mut received)
            .await?;
        step(
            "abort stop",
            source.stop(contexts::scope("stop"), StopMode::Abort),
        )
        .await??;
        step(
            "dispose",
            source.dispose(
                contexts::scope("dispose"),
                DisposeReason::Shutdown,
                StateIntent::Preserve,
                1,
            ),
        )
        .await??;
        Ok(())
    }

    /// Checks that a Start cancelled before it ran reports `Cancelled`,
    /// leaves nothing listening, and that the object starts after Stop and
    /// its offers reach the output.
    pub async fn cancelled_start(
        &self,
        configuration: Value,
        probe: &dyn SourceProbe,
    ) -> Result<()> {
        let mut source = self.create(configuration)?;
        let mut received = 0;
        cancelled_start(source.as_mut(), false).await?;
        self.offer_and_receive(source.as_mut(), probe, &mut received)
            .await?;
        source
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await?;
        Ok(())
    }

    /// Checks that a removal that erases owned state succeeds and is idempotent on retry.
    pub async fn erase(&self, configuration: Value) -> Result<()> {
        erase_twice(self.create(configuration)?.as_mut()).await
    }

    /// Checks that construction from `configuration()` reproduces the same configuration,
    /// and published defaults agree with the constructed values.
    pub fn configuration_round_trip(&self, configurations: &[Value]) -> Result<()> {
        configuration_round_trip(
            &self.target.metadata(),
            self.target.configuration_details(),
            "sources",
            |configuration| Ok(self.create(configuration)?),
            configurations,
        )
    }

    /// Checks the class of each proposed change by the fingerprints the
    /// factory declares: what the Host plans it from (a state change rebuilds
    /// or resets the state, a runtime change rebuilds the component, any
    /// other change keeps both). `None` expects the factory to refuse the
    /// proposed configuration. Every mismatch is reported.
    pub fn change_matrix(
        &self,
        current: &Value,
        cases: &[(Value, Option<drasi_contracts::FingerprintChange>)],
    ) -> Result<()> {
        change_matrix(current, cases, |configuration| {
            self.target.fingerprints(&self.request(configuration))
        })
    }

    /// Applies a retained-object update at its assessed boundary on a running
    /// source, then checks the exposed configuration and that the source
    /// still accepts events.
    pub async fn apply(
        &self,
        current: Value,
        proposed: Value,
        probe: &dyn SourceProbe,
    ) -> Result<()> {
        let factory = self.linked()?;
        let mut source = bound_source(factory, &self.host, &self.id, current.clone())?;
        let mut received = 0;
        source.initialize(contexts::scope("initialize")).await?;
        step("start", source.start(contexts::scope("start"))).await??;
        let request = self.update_request(current, proposed.clone());
        let assessment = source
            .component
            .management()
            .context("source must export management")?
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
                step("pause", source.pause(contexts::scope("pause"))).await??;
                apply(source.component.as_mut(), boundary, &update).await?;
                step("resume", source.resume(contexts::scope("resume"))).await??;
            }
            UpdateBoundary::Stop => {
                step(
                    "stop",
                    source.stop(contexts::scope("stop"), StopMode::Drain),
                )
                .await??;
                apply(source.component.as_mut(), boundary, &update).await?;
                step("restart", source.start(contexts::scope("start"))).await??;
            }
            UpdateBoundary::Replace => anyhow::bail!("Replace is not a retained-object update"),
        }
        let metadata = factory.metadata();
        let details = factory.configuration().details();
        let exposed = source.configuration()?;
        ensure!(
            details.equivalent_with_defaults(&metadata.configuration, &proposed, &exposed)?,
            "configuration() must expose the applied configuration: {proposed} vs {exposed}"
        );
        self.offer_and_receive(&mut source, probe, &mut received)
            .await?;
        source
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await?;
        Ok(())
    }
}

async fn apply(
    source: &mut dyn PluginComponent,
    boundary: UpdateBoundary,
    update: &ApplyUpdateRequest,
) -> Result<()> {
    let management = source
        .management()
        .context("source must export management")?;
    step(
        "apply",
        management.apply(&contexts::apply(boundary), update),
    )
    .await?
    .map_err(|error| anyhow::anyhow!("apply failed: {error}"))
}

/// Constructs a reaction bound to `inputs` through the factory's standalone path.
pub fn create_reaction(
    factory: &dyn Factory,
    id: &ComponentId,
    configuration: Value,
    inputs: &[InputBinding],
) -> Result<Box<dyn PluginReaction>> {
    let mut request = create_request(factory, id, configuration);
    request.inputs = inputs.to_vec();
    match factory
        .create(&request, ControlSender::default(), ServiceBindings::none())?
        .component
    {
        Component::Reaction(reaction) => Ok(reaction),
        _ => anyhow::bail!("factory did not create a plain reaction"),
    }
}

/// Plugin-specific access to a reaction's inputs and destination.
#[async_trait]
pub trait ReactionProbe: Send + Sync {
    /// Returns an input envelope for the reaction's input port carrying one change with
    /// the given producer sequence.
    fn input(&self, sequence: u64) -> Result<InputEnvelope>;
    /// Waits until the destination has observed at least `count` deliveries
    /// in total, failing after a bounded wait. Reactions whose destination is a
    /// subscriber (SSE) observe through their own client.
    async fn expect_delivered(&self, configuration: &Value, count: usize) -> Result<()>;
    /// Makes the destination fail (`false`) or succeed (`true`). Returns
    /// `false` when the probe cannot control its destination.
    async fn set_available(&self, _available: bool) -> Result<bool> {
        Ok(false)
    }
}

/// Runs the standard reaction scenarios against one target.
pub struct ReactionConformance<'a, T = LinkedTarget<'a>> {
    target: T,
    _linked: std::marker::PhantomData<&'a ()>,
    id: ComponentId,
    inputs: Vec<InputBinding>,
    host: TestHost,
}

impl<'a> ReactionConformance<'a> {
    /// Runs against a linked factory, including live update application.
    pub fn new(factory: &'a dyn Factory, id: &str, inputs: Vec<InputBinding>) -> Result<Self> {
        Self::with_target(LinkedTarget(factory), id, inputs)
    }
}

impl<'a, T: ConformanceTarget> ReactionConformance<'a, T> {
    /// Runs against any target, such as a loaded dynamic library.
    /// [`Self::apply`] needs a linked target.
    pub fn with_target(target: T, id: &str, inputs: Vec<InputBinding>) -> Result<Self> {
        Ok(Self {
            target,
            _linked: std::marker::PhantomData,
            id: ComponentId::try_new(id)?,
            inputs,
            host: TestHost::default(),
        })
    }

    /// Binds the Host services from `host`, for example other credentials.
    pub fn with_host(mut self, host: TestHost) -> Self {
        self.host = host;
        self
    }

    /// Returns the Host services the kit binds.
    pub fn host(&self) -> &TestHost {
        &self.host
    }

    /// Returns the identifier of the reaction under test.
    pub fn id(&self) -> &ComponentId {
        &self.id
    }

    fn create(&self, configuration: Value) -> Result<Box<dyn ReactionSubject>> {
        self.target
            .create_bound_reaction(&self.host, &self.id, configuration, &self.inputs)
    }

    fn linked(&self) -> Result<&dyn Factory> {
        self.target
            .linked_factory()
            .context("live update application needs the linked factory")
    }

    fn request(&self, configuration: Value) -> CreateRequest {
        scoped_request(
            &self.target.metadata(),
            &self.id,
            configuration,
            &self.inputs,
        )
    }

    fn update_request(&self, current: Value, proposed: Value) -> UpdateRequest {
        UpdateRequest {
            current: self.request(current),
            proposed: self.request(proposed),
        }
    }

    /// Every dispose reason with each intent the Host requests for it
    /// (`DISPOSE_MATRIX`) ends a fresh, initialized object, an erasing one
    /// too: a component that owns nothing erases as a no-op.
    pub async fn dispose_matrix(&self, configuration: Value) -> Result<()> {
        dispose_matrix(
            |configuration| Ok(self.create(configuration)?),
            configuration,
        )
        .await
    }

    /// `configuration` constructs but cannot initialize (for example an
    /// unreachable dependency). Initialize must fail with a classified error
    /// and leave the object disposable for `InitializationFailure`.
    pub async fn dispose_after_failed_initialize(&self, configuration: Value) -> Result<()> {
        dispose_after_failed_initialize(self.create(configuration)?.as_mut()).await
    }

    async fn deliver(
        &self,
        reaction: &mut dyn ReactionSubject,
        probe: &dyn ReactionProbe,
        sequence: u64,
        delivered: usize,
    ) -> Result<()> {
        step("handle", reaction.handle(probe.input(sequence)?))
            .await?
            .with_context(|| format!("handle of sequence {sequence} failed"))?;
        let configuration = reaction.configuration()?;
        step(
            "expect delivered",
            probe.expect_delivered(&configuration, delivered),
        )
        .await??;
        Ok(())
    }

    /// Checks Initialize, Stop before Start, start, double start refused, delivery,
    /// Pause/Resume (or `unsupported`), Drain, refusal while stopped, restart,
    /// Abort and a preserving dispose.
    pub async fn lifecycle(&self, configuration: Value, probe: &dyn ReactionProbe) -> Result<()> {
        let mut reaction = self.create(configuration)?;
        reaction.initialize(contexts::scope("initialize")).await?;
        reaction
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await
            .context("stop before start must succeed")?;
        step("start", reaction.start(contexts::scope("start"))).await??;
        repeated_start(
            reaction.as_mut(),
            self.target.acknowledges_repeated_transitions(),
        )
        .await?;
        let mut delivered = 1;
        self.deliver(reaction.as_mut(), probe, 1, delivered).await?;
        match step("pause", reaction.pause(contexts::scope("pause"))).await? {
            Ok(()) => {
                step("resume", reaction.resume(contexts::scope("resume"))).await??;
                delivered += 1;
                self.deliver(reaction.as_mut(), probe, 2, delivered).await?;
            }
            Err(error) => ensure!(
                error.kind() == FailureKind::Unsupported,
                "pause must succeed or return unsupported: {error:#}"
            ),
        }
        step(
            "drain stop",
            reaction.stop(contexts::scope("stop"), StopMode::Drain),
        )
        .await??;
        ensure!(
            step("handle while stopped", reaction.handle(probe.input(3)?))
                .await?
                .is_err(),
            "a stopped reaction must refuse input"
        );
        step("restart", reaction.start(contexts::scope("start"))).await??;
        delivered += 1;
        self.deliver(reaction.as_mut(), probe, 4, delivered).await?;
        step(
            "abort stop",
            reaction.stop(contexts::scope("stop"), StopMode::Abort),
        )
        .await??;
        step(
            "dispose",
            reaction.dispose(
                contexts::scope("dispose"),
                DisposeReason::Shutdown,
                StateIntent::Preserve,
                1,
            ),
        )
        .await??;
        Ok(())
    }

    /// Checks that a Start cancelled before it ran reports `Cancelled`,
    /// leaves the reaction refusing input, and that the object starts after
    /// Stop and delivers.
    pub async fn cancelled_start(
        &self,
        configuration: Value,
        probe: &dyn ReactionProbe,
    ) -> Result<()> {
        let mut reaction = self.create(configuration)?;
        reaction.initialize(contexts::scope("initialize")).await?;
        let error = step(
            "cancelled start",
            reaction.start(contexts::cancelled_scope("start")),
        )
        .await?
        .err()
        .context("a pre-cancelled start must not succeed")?;
        ensure!(
            error.kind() == FailureKind::Cancelled,
            "a pre-cancelled start must report cancellation: {error:#}"
        );
        ensure!(
            step(
                "handle after a cancelled start",
                reaction.handle(probe.input(1)?)
            )
            .await?
            .is_err(),
            "a reaction whose start was cancelled must refuse input"
        );
        step(
            "stop after a cancelled start",
            reaction.stop(contexts::scope("stop"), StopMode::Abort),
        )
        .await?
        .context("stop after a cancelled start must succeed")?;
        step("start", reaction.start(contexts::scope("start"))).await??;
        self.deliver(reaction.as_mut(), probe, 2, 1).await?;
        reaction
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await?;
        Ok(())
    }

    /// For a reaction that declares Host-collected batches, configured to
    /// collect them: its policy is within the bounds and collects up to at
    /// least `size` inputs, and one batch of `size` inputs is delivered whole,
    /// which the probe observes as `delivered` deliveries.
    pub async fn batching(
        &self,
        configuration: Value,
        probe: &dyn ReactionProbe,
        size: usize,
        delivered: usize,
    ) -> Result<()> {
        ensure!(
            self.target
                .metadata()
                .capabilities
                .services
                .reaction_batching,
            "factory does not declare reaction_batching"
        );
        ensure!(size > 0, "a batch holds at least one input");
        let mut reaction = self.create(configuration)?;
        reaction.initialize(contexts::scope("initialize")).await?;
        step("start", reaction.start(contexts::scope("start"))).await??;
        let policy = reaction
            .batch_policy()?
            .context("this configuration takes inputs one at a time: give one that batches")?;
        policy.validate()?;
        ensure!(
            policy.max_inputs >= size,
            "the policy collects at most {} inputs, fewer than {size}",
            policy.max_inputs
        );
        let inputs = (1..=size as u64)
            .map(|sequence| probe.input(sequence))
            .collect::<Result<Vec<_>>>()?;
        step("handle batch", reaction.handle_batch(inputs))
            .await?
            .context("a batch must be delivered")?;
        let configuration = reaction.configuration()?;
        step(
            "expect delivered",
            probe.expect_delivered(&configuration, delivered),
        )
        .await??;
        reaction
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await?;
        Ok(())
    }

    /// Checks that a failed input is retried successfully on the same running object,
    /// without Stop/Start. Skipped when the probe cannot control the
    /// destination.
    pub async fn retry_after_failure(
        &self,
        configuration: Value,
        probe: &dyn ReactionProbe,
    ) -> Result<()> {
        if !probe.set_available(false).await? {
            return Ok(());
        }
        let mut reaction = self.create(configuration)?;
        reaction.initialize(contexts::scope("initialize")).await?;
        step("start", reaction.start(contexts::scope("start"))).await??;
        let input = probe.input(1)?;
        let failure = step("failed handle", reaction.handle(input.clone()))
            .await?
            .err()
            .context("delivery to an unavailable destination must fail")?;
        ensure!(
            !drasi_contracts::delivery_failure_class(&failure)
                .is_some_and(|class| class.is_permanent()),
            "an unavailable destination is a transient failure the graph retries, not a \
             permanent one: {failure:#}"
        );
        probe.set_available(true).await?;
        step("retried handle", reaction.handle(input))
            .await?
            .context("a failed input must be retryable without a restart")?;
        let configuration = reaction.configuration()?;
        step(
            "expect delivered",
            probe.expect_delivered(&configuration, 1),
        )
        .await??;
        reaction
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await?;
        Ok(())
    }

    /// Checks that a removal that erases owned state succeeds and is idempotent on retry.
    /// A reaction that owns nothing completes it as a no-op, so the scenario applies
    /// whether or not the factory declares `erases_owned_state`.
    pub async fn erase(&self, configuration: Value) -> Result<()> {
        erase_twice(self.create(configuration)?.as_mut()).await
    }

    /// Checks that construction from `configuration()` reproduces the same configuration,
    /// and published defaults agree with the constructed values.
    pub fn configuration_round_trip(&self, configurations: &[Value]) -> Result<()> {
        configuration_round_trip(
            &self.target.metadata(),
            self.target.configuration_details(),
            "reactions",
            |configuration| Ok(self.create(configuration)?),
            configurations,
        )
    }

    /// Checks the class of each proposed change by the fingerprints the
    /// factory declares: what the Host plans it from (a state change rebuilds
    /// or resets the state, a runtime change rebuilds the component, any
    /// other change keeps both). `None` expects the factory to refuse the
    /// proposed configuration. Every mismatch is reported.
    pub fn change_matrix(
        &self,
        current: &Value,
        cases: &[(Value, Option<drasi_contracts::FingerprintChange>)],
    ) -> Result<()> {
        change_matrix(current, cases, |configuration| {
            self.target.fingerprints(&self.request(configuration))
        })
    }

    /// Applies a retained-object update at its assessed boundary on a running
    /// reaction, then checks the exposed configuration and that delivery works.
    pub async fn apply(
        &self,
        current: Value,
        proposed: Value,
        probe: &dyn ReactionProbe,
    ) -> Result<()> {
        let factory = self.linked()?;
        let mut reaction =
            bound_reaction(factory, &self.host, &self.id, current.clone(), &self.inputs)?;
        reaction.initialize(contexts::scope("initialize")).await?;
        step("start", reaction.start(contexts::scope("start"))).await??;
        self.deliver(&mut reaction, probe, 1, 1).await?;
        let request = self.update_request(current, proposed.clone());
        let assessment = reaction
            .component
            .management()
            .context("reaction must export management")?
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
                step("pause", reaction.pause(contexts::scope("pause"))).await??;
                apply(reaction.component.as_mut(), boundary, &update).await?;
                step("resume", reaction.resume(contexts::scope("resume"))).await??;
            }
            UpdateBoundary::Stop => {
                step(
                    "stop",
                    reaction.stop(contexts::scope("stop"), StopMode::Drain),
                )
                .await??;
                apply(reaction.component.as_mut(), boundary, &update).await?;
                step("restart", reaction.start(contexts::scope("start"))).await??;
            }
            UpdateBoundary::Replace => anyhow::bail!("Replace is not a retained-object update"),
        }
        let metadata = factory.metadata();
        let details = factory.configuration().details();
        let exposed = reaction.configuration()?;
        ensure!(
            details.equivalent_with_defaults(&metadata.configuration, &proposed, &exposed)?,
            "configuration() must expose the applied configuration: {proposed} vs {exposed}"
        );
        self.deliver(&mut reaction, probe, 2, 2).await?;
        reaction
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await?;
        Ok(())
    }
}

/// Calls a plugin's exported `drasi_plugin_metadata` symbol as a Host does:
/// `Ok` when the plugin's definition exports, otherwise the definition's
/// error as the Host reports it.
pub fn exported_metadata(metadata: crate::abi::MetadataFn) -> anyhow::Result<()> {
    let mut out = std::ptr::null();
    // SAFETY: `metadata` is a plugin's exported metadata symbol, called as the ABI
    // specifies with a writable output slot.
    unsafe { crate::transport::take_status(metadata(&mut out)) }?;
    anyhow::ensure!(!out.is_null(), "the plugin exported no metadata");
    Ok(())
}

#[cfg(test)]
mod camel_case_tests {
    use crate::config::ensure_camel_case;
    use crate::{config::PublishedSchema, config::ValueType};

    #[test]
    fn only_lower_camel_case_keys_pass() {
        let good = PublishedSchema::from_fields([
            ("host", ValueType::String, true),
            ("intervalMs", ValueType::Integer, false),
            ("tlsCaPem", ValueType::String, false),
        ]);
        assert!(ensure_camel_case(&good).is_ok());
        for bad in ["interval_ms", "IntervalMs", "on-failure", "2fa"] {
            let schema = PublishedSchema::from_fields([(bad, ValueType::String, false)]);
            assert!(ensure_camel_case(&schema).is_err(), "{bad}");
        }
    }
}
