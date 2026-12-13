// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Conformance helpers for component tests (feature `test-support`).
//!
//! [`SourceConformance`] drives a source factory through the lifecycle
//! scenarios every production source must pass: start/stop/restart,
//! real Pause gating (or an explicit `unsupported`), Drain and Abort stops,
//! cancelled starts, idempotent erasing disposal, configuration round-trips
//! and the change classes the factory's fingerprints give. A plugin supplies only a
//! [`SourceProbe`] that can offer one event to its source from outside.
//!
//! [`ReactionConformance`] does the same for reactions: start/stop/restart, Pause
//! (host-driven, gated or `unsupported`), Drain and Abort, retrying a failed
//! input without a restart, idempotent erasure, configuration round-trips,
//! the change classes and live updates. A plugin supplies a [`ReactionProbe`] that
//! builds inputs and observes its destination.
//!
//! Both suites run against a [`ConformanceTarget`]. [`SourceConformance::new`]
//! and [`ReactionConformance::new`] wrap a linked [`Factory`]; the Host SDK's
//! loaded-library driver (`drasi_host_sdk::plugins::conformance`, feature
//! `test-support`) supplies a target that drives a built dynamic library
//! through the exported C ABI. The same scenarios and probes then cover both
//! the linked and the loaded path. Live update application (`apply`) needs
//! the linked factory.

use crate::{
    config::PublishedDetails,
    lifecycle::{
        ApplyContext, CancellationToken, DisposeContext, DisposeReason, FailureKind,
        InitializeContext, LifecycleResult, OperationScope, PauseContext, ResumeContext,
        StartContext, StateIntent, StopContext, StopMode, UpdateBoundary,
    },
    wire::ApplyUpdateRequest,
    wire::CreateRequest,
    wire::UpdateRequest,
    Component, ControlSender, Factory, FactoryMetadata, PluginComponent, PluginReaction,
    PluginSource, ServiceBindings,
};
use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_contracts::{ComponentId, InputBinding, InputEnvelope};
use serde_json::Value;
use std::time::Duration;

use crate::config::ensure_camel_case;
mod declaration;
pub use declaration::{
    assert_bootstrap_changes, assert_stateful_continuous_model_claims,
    assert_stateful_continuous_model_marks, bootstrap_fingerprints, claim_sets, KindDeclarations,
};
mod providers;
pub use providers::{identity_conformance, secret_store_conformance, ProviderUnderTest};

/// Bound for each awaited step, so a hung component fails instead of hanging.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(10);

/// Every dispose reason, each with the state intent it permits.
pub const DISPOSE_MATRIX: [(DisposeReason, StateIntent); 5] = [
    (DisposeReason::Shutdown, StateIntent::Preserve),
    (DisposeReason::Removal, StateIntent::Preserve),
    (DisposeReason::Removal, StateIntent::Erase),
    (DisposeReason::Replacement, StateIntent::Preserve),
    (DisposeReason::InitializationFailure, StateIntent::Preserve),
];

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
        Ok(Box::new(Linked(create_source(self.0, id, configuration)?)))
    }
    fn create_reaction(
        &self,
        id: &ComponentId,
        configuration: Value,
        inputs: &[InputBinding],
    ) -> Result<Box<dyn ReactionSubject>> {
        Ok(Box::new(Linked(create_reaction(
            self.0,
            id,
            configuration,
            inputs,
        )?)))
    }
}

struct Linked<T: ?Sized>(Box<T>);

macro_rules! linked_lifecycle {
    ($component:ty) => {
        #[async_trait]
        impl LifecycleSubject for Linked<$component> {
            fn configuration(&self) -> Result<Value> {
                self.0.configuration()
            }
            async fn initialize(&mut self, scope: OperationScope) -> LifecycleResult {
                self.0.initialize(&InitializeContext::new(scope)).await
            }
            async fn start(&mut self, scope: OperationScope) -> LifecycleResult {
                self.0
                    .start(
                        &mut StartContext::new(scope, None)
                            .with_output_incarnations(contexts::incarnations()),
                    )
                    .await
            }
            async fn pause(&mut self, scope: OperationScope) -> LifecycleResult {
                self.0.pause(&PauseContext::new(scope)).await
            }
            async fn resume(&mut self, scope: OperationScope) -> LifecycleResult {
                self.0.resume(&ResumeContext::new(scope)).await
            }
            async fn stop(&mut self, scope: OperationScope, mode: StopMode) -> LifecycleResult {
                self.0.stop(&StopContext::new(scope, mode)).await
            }
            async fn dispose(
                &mut self,
                scope: OperationScope,
                reason: DisposeReason,
                intent: StateIntent,
                attempt: u32,
            ) -> LifecycleResult {
                self.0
                    .dispose(&DisposeContext::new(scope, reason, intent, attempt)?)
                    .await
            }
        }
    };
}
linked_lifecycle!(dyn PluginSource);
linked_lifecycle!(dyn PluginReaction);

#[async_trait]
impl SourceSubject for Linked<dyn PluginSource> {
    async fn next(&mut self) -> Result<bool> {
        Ok(self.0.next().await?.is_some())
    }
}

#[async_trait]
impl ReactionSubject for Linked<dyn PluginReaction> {
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.0.handle(input).await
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
        crate::wire::DeclareResponse::Declared(declaration) => declaration
            .fingerprints
            .context("the SDK fills a declaration's fingerprints"),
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
}

async fn step<T>(name: &str, future: impl std::future::Future<Output = T>) -> Result<T> {
    tokio::time::timeout(STEP_TIMEOUT, future)
        .await
        .with_context(|| format!("conformance step `{name}` timed out"))
}

impl<'a> SourceConformance<'a> {
    /// Runs against a linked factory, including live update application.
    pub fn new(factory: &'a dyn Factory, id: &str) -> Result<Self> {
        Ok(Self {
            target: LinkedTarget(factory),
            _linked: std::marker::PhantomData,
            id: ComponentId::try_new(id)?,
        })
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
        })
    }

    /// Returns the identifier of the source under test.
    pub fn id(&self) -> &ComponentId {
        &self.id
    }

    fn create(&self, configuration: Value) -> Result<Box<dyn SourceSubject>> {
        self.target.create_source(&self.id, configuration)
    }

    fn linked(&self) -> Result<&dyn Factory> {
        self.target
            .linked_factory()
            .context("live update application needs the linked factory")
    }

    fn request(&self, configuration: Value) -> CreateRequest {
        let metadata = self.target.metadata();
        CreateRequest {
            id: self.id.clone(),
            implementation: metadata.implementation,
            configuration_version: metadata.configuration_version,
            configuration,
            scope: None,
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
        }
    }

    fn update_request(&self, current: Value, proposed: Value) -> UpdateRequest {
        UpdateRequest {
            current: self.request(current),
            proposed: self.request(proposed),
        }
    }

    /// Every dispose reason with each intent it permits ends a fresh,
    /// initialized object, an erasing one too: a component that owns nothing
    /// erases as a no-op.
    pub async fn dispose_matrix(&self, configuration: Value) -> Result<()> {
        for (reason, intent) in DISPOSE_MATRIX {
            let mut subject = self.create(configuration.clone())?;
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

    /// `configuration` constructs but cannot initialize (for example an
    /// unreachable dependency). Initialize must fail with a classified error
    /// and leave the object disposable for `InitializationFailure`.
    pub async fn dispose_after_failed_initialize(&self, configuration: Value) -> Result<()> {
        let mut subject = self.create(configuration)?;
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

    async fn offer_and_receive(
        &self,
        source: &mut dyn SourceSubject,
        probe: &dyn SourceProbe,
    ) -> Result<()> {
        let configuration = source.configuration()?;
        ensure!(
            step("offer", probe.offer(&configuration)).await?? == Offer::Accepted,
            "a running source must accept an offered event"
        );
        ensure!(
            step("next", source.next()).await??,
            "an accepted event must reach next"
        );
        Ok(())
    }

    /// Checks Initialize, Start, an offer, restart, Drain and Abort stops, and a
    /// preserving dispose. Pause must gate admission or report `unsupported`.
    pub async fn lifecycle(&self, configuration: Value, probe: &dyn SourceProbe) -> Result<()> {
        let mut source = self.create(configuration)?;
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
        self.offer_and_receive(source.as_mut(), probe).await?;

        match step("pause", source.pause(contexts::scope("pause"))).await? {
            Ok(()) => {
                let configuration = source.configuration()?;
                ensure!(
                    step("offer while paused", probe.offer(&configuration)).await?? == Offer::Refused,
                    "a paused source must refuse new events; return `unsupported` from pause if it cannot"
                );
                step("resume", source.resume(contexts::scope("resume"))).await??;
                self.offer_and_receive(source.as_mut(), probe).await?;
            }
            Err(error) => ensure!(
                error.kind() == FailureKind::Unsupported,
                "pause must succeed with real gating or return unsupported: {error:#}"
            ),
        }

        step(
            "drain stop",
            source.stop(contexts::scope("stop"), StopMode::Drain),
        )
        .await??;
        let configuration = source.configuration()?;
        ensure!(
            step("offer while stopped", probe.offer(&configuration)).await?? == Offer::Refused,
            "a stopped source must not accept events"
        );
        step("restart", source.start(contexts::scope("start"))).await??;
        self.offer_and_receive(source.as_mut(), probe).await?;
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

    /// Checks that a Start cancelled before it ran leaves nothing listening and
    /// the object startable.
    pub async fn cancelled_start(
        &self,
        configuration: Value,
        probe: &dyn SourceProbe,
    ) -> Result<()> {
        let mut source = self.create(configuration)?;
        source.initialize(contexts::scope("initialize")).await?;
        let error = step(
            "cancelled start",
            source.start(contexts::cancelled_scope("start")),
        )
        .await?
        .err()
        .context("a pre-cancelled start must not succeed")?;
        ensure!(
            error.kind() == FailureKind::Cancelled,
            "a pre-cancelled start must report cancellation: {error:#}"
        );
        source
            .stop(contexts::scope("stop"), StopMode::Abort)
            .await?;
        step(
            "start after cancellation",
            source.start(contexts::scope("start")),
        )
        .await??;
        self.offer_and_receive(source.as_mut(), probe).await?;
        source
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await?;
        Ok(())
    }

    /// Checks that a removal that erases owned state succeeds and is idempotent on retry.
    pub async fn erase(&self, configuration: Value) -> Result<()> {
        let mut source = self.create(configuration)?;
        source.initialize(contexts::scope("initialize")).await?;
        step("start", source.start(contexts::scope("start"))).await??;
        step(
            "stop",
            source.stop(contexts::scope("stop"), StopMode::Drain),
        )
        .await??;
        for attempt in [1, 2] {
            step(
                "erase",
                source.dispose(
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

    /// Checks that construction from `configuration()` reproduces the same configuration,
    /// and published defaults agree with the constructed values.
    pub fn configuration_round_trip(&self, configurations: &[Value]) -> Result<()> {
        let metadata = self.target.metadata();
        let details = self
            .target
            .configuration_details()
            .context("production sources publish configuration details")?;
        details.validate_schema(&metadata.configuration)?;
        ensure_camel_case(&metadata.configuration)?;
        for configuration in configurations {
            let exposed = self.create(configuration.clone())?.configuration()?;
            ensure!(
                details.equivalent_with_defaults(&metadata.configuration, configuration, &exposed)?,
                "configuration() must equal the constructed configuration: {configuration} vs {exposed}"
            );
            let again = self.create(exposed.clone())?.configuration()?;
            ensure!(
                exposed == again,
                "configuration() must round-trip through create"
            );
        }
        Ok(())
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
        let mut source = Linked(create_source(factory, &self.id, current.clone())?);
        source.initialize(contexts::scope("initialize")).await?;
        step("start", source.start(contexts::scope("start"))).await??;
        let request = self.update_request(current, proposed.clone());
        let assessment = source
            .0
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
                apply(source.0.as_mut(), boundary, &update).await?;
                step("resume", source.resume(contexts::scope("resume"))).await??;
            }
            UpdateBoundary::Stop => {
                step(
                    "stop",
                    source.stop(contexts::scope("stop"), StopMode::Drain),
                )
                .await??;
                apply(source.0.as_mut(), boundary, &update).await?;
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
        self.offer_and_receive(&mut source, probe).await?;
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
}

impl<'a> ReactionConformance<'a> {
    /// Runs against a linked factory, including live update application.
    pub fn new(factory: &'a dyn Factory, id: &str, inputs: Vec<InputBinding>) -> Result<Self> {
        Ok(Self {
            target: LinkedTarget(factory),
            _linked: std::marker::PhantomData,
            id: ComponentId::try_new(id)?,
            inputs,
        })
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
        })
    }

    /// Returns the identifier of the reaction under test.
    pub fn id(&self) -> &ComponentId {
        &self.id
    }

    fn create(&self, configuration: Value) -> Result<Box<dyn ReactionSubject>> {
        self.target
            .create_reaction(&self.id, configuration, &self.inputs)
    }

    fn linked(&self) -> Result<&dyn Factory> {
        self.target
            .linked_factory()
            .context("live update application needs the linked factory")
    }

    fn request(&self, configuration: Value) -> CreateRequest {
        let metadata = self.target.metadata();
        CreateRequest {
            id: self.id.clone(),
            implementation: metadata.implementation,
            configuration_version: metadata.configuration_version,
            configuration,
            scope: None,
            inputs: self.inputs.clone(),
            activation_credentials_bound: false,
            update_directive: None,
        }
    }

    fn update_request(&self, current: Value, proposed: Value) -> UpdateRequest {
        UpdateRequest {
            current: self.request(current),
            proposed: self.request(proposed),
        }
    }

    /// Every dispose reason with each intent it permits ends a fresh,
    /// initialized object, an erasing one too: a component that owns nothing
    /// erases as a no-op.
    pub async fn dispose_matrix(&self, configuration: Value) -> Result<()> {
        for (reason, intent) in DISPOSE_MATRIX {
            let mut subject = self.create(configuration.clone())?;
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

    /// `configuration` constructs but cannot initialize (for example an
    /// unreachable dependency). Initialize must fail with a classified error
    /// and leave the object disposable for `InitializationFailure`.
    pub async fn dispose_after_failed_initialize(&self, configuration: Value) -> Result<()> {
        let mut subject = self.create(configuration)?;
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
    pub async fn erase(&self, configuration: Value) -> Result<()> {
        ensure!(
            self.target.metadata().capabilities.erases_owned_state,
            "factory does not declare erases_owned_state"
        );
        let mut reaction = self.create(configuration)?;
        reaction.initialize(contexts::scope("initialize")).await?;
        step("start", reaction.start(contexts::scope("start"))).await??;
        step(
            "stop",
            reaction.stop(contexts::scope("stop"), StopMode::Drain),
        )
        .await??;
        for attempt in [1, 2] {
            step(
                "erase",
                reaction.dispose(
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

    /// Checks that construction from `configuration()` reproduces the same configuration,
    /// and published defaults agree with the constructed values.
    pub fn configuration_round_trip(&self, configurations: &[Value]) -> Result<()> {
        let metadata = self.target.metadata();
        let details = self
            .target
            .configuration_details()
            .context("production reactions publish configuration details")?;
        details.validate_schema(&metadata.configuration)?;
        ensure_camel_case(&metadata.configuration)?;
        for configuration in configurations {
            let exposed = self.create(configuration.clone())?.configuration()?;
            ensure!(
                details.equivalent_with_defaults(&metadata.configuration, configuration, &exposed)?,
                "configuration() must equal the constructed configuration: {configuration} vs {exposed}"
            );
            let again = self.create(exposed.clone())?.configuration()?;
            ensure!(
                exposed == again,
                "configuration() must round-trip through create"
            );
        }
        Ok(())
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
        let mut reaction = Linked(create_reaction(
            factory,
            &self.id,
            current.clone(),
            &self.inputs,
        )?);
        reaction.initialize(contexts::scope("initialize")).await?;
        step("start", reaction.start(contexts::scope("start"))).await??;
        self.deliver(&mut reaction, probe, 1, 1).await?;
        let request = self.update_request(current, proposed.clone());
        let assessment = reaction
            .0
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
                apply(reaction.0.as_mut(), boundary, &update).await?;
                step("resume", reaction.resume(contexts::scope("resume"))).await??;
            }
            UpdateBoundary::Stop => {
                step(
                    "stop",
                    reaction.stop(contexts::scope("stop"), StopMode::Drain),
                )
                .await??;
                apply(reaction.0.as_mut(), boundary, &update).await?;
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
