// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The service kit: a service constructed through its factory as a Host
//! constructs it, and driven as the graph drives it, with `run` dropped at
//! every Pause and Stop.

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_contracts::{ComponentId, ComponentRole};
use serde_json::Value;

use super::{
    configuration_round_trip, construct, contexts, dispose_after_failed_initialize, dispose_matrix,
    erase_twice, scoped_request, step, LifecycleSubject, TestHost, SETTLE,
};
use crate::{
    lifecycle::{
        DisposeContext, DisposeReason, FailureKind, InitializeContext, LifecycleResult,
        OperationScope, PauseContext, ResumeContext, StartContext, StateIntent, StopContext,
        StopMode, UpdateBoundary,
    },
    providers::identity::Credentials,
    wire::{ApplyUpdateRequest, UpdateRequest},
    Component, Factory, FactoryMetadata, PluginService,
};

/// A linked service with the activation credentials its Host hands it.
struct Service {
    service: Box<dyn PluginService>,
    credentials: Option<Credentials>,
    exhausted: bool,
}

impl Service {
    /// Runs `run` as the graph does between a Start or Resume and the next
    /// Pause or Stop: until it returns, or for [`SETTLE`], after which the
    /// graph drops it. A service whose `run` returned `Ok` is exhausted and
    /// not run again.
    async fn run(&mut self) -> Result<()> {
        if self.exhausted {
            return Ok(());
        }
        match tokio::time::timeout(SETTLE, self.service.run()).await {
            Ok(Ok(())) => {
                self.exhausted = true;
                Ok(())
            }
            Ok(Err(error)) => Err(error.context("run failed")),
            Err(_) => Ok(()),
        }
    }
}

#[async_trait]
impl LifecycleSubject for Service {
    fn configuration(&self) -> Result<Value> {
        self.service.configuration()
    }
    async fn initialize(&mut self, scope: OperationScope) -> LifecycleResult {
        self.service
            .initialize(&InitializeContext::new(scope))
            .await
    }
    async fn start(&mut self, scope: OperationScope) -> LifecycleResult {
        self.service
            .start(&mut StartContext::new(scope, self.credentials.clone()))
            .await
    }
    async fn pause(&mut self, scope: OperationScope) -> LifecycleResult {
        self.service.pause(&PauseContext::new(scope)).await
    }
    async fn resume(&mut self, scope: OperationScope) -> LifecycleResult {
        self.service.resume(&ResumeContext::new(scope)).await
    }
    async fn stop(&mut self, scope: OperationScope, mode: StopMode) -> LifecycleResult {
        self.service.stop(&StopContext::new(scope, mode)).await
    }
    async fn dispose(
        &mut self,
        scope: OperationScope,
        reason: DisposeReason,
        intent: StateIntent,
        attempt: u32,
    ) -> LifecycleResult {
        let context = DisposeContext::new(scope, reason, intent, attempt)?.with_credentials(
            (intent == StateIntent::Erase)
                .then(|| self.credentials.clone())
                .flatten(),
        );
        self.service.dispose(&context).await
    }
}

/// Runs the service scenarios against a linked factory.
pub struct ServiceConformance<'a> {
    factory: &'a dyn Factory,
    id: ComponentId,
    host: TestHost,
}

impl<'a> ServiceConformance<'a> {
    /// Runs against a linked factory.
    pub fn new(factory: &'a dyn Factory, id: &str) -> Result<Self> {
        Ok(Self {
            factory,
            id: ComponentId::try_new(id)?,
            host: TestHost::default(),
        })
    }

    /// Binds the Host services from `host`, for example other credentials.
    pub fn with_host(mut self, host: TestHost) -> Self {
        self.host = host;
        self
    }

    /// Returns the identifier of the service under test.
    pub fn id(&self) -> &ComponentId {
        &self.id
    }

    fn metadata(&self) -> FactoryMetadata {
        self.factory.metadata()
    }

    fn create(&self, configuration: Value) -> Result<Service> {
        let metadata = self.metadata();
        ensure!(
            metadata.role == ComponentRole::Service && metadata.ports.is_empty(),
            "a service declares the service role and no ports"
        );
        let request = scoped_request(&metadata, &self.id, configuration, &[]);
        let constructed = construct(self.factory, &self.host, request)?;
        match constructed.created.component {
            Component::Service(service) => Ok(Service {
                service,
                credentials: constructed.bound.credentials,
                exhausted: false,
            }),
            _ => anyhow::bail!("factory did not create a service"),
        }
    }

    /// Checks Initialize, Stop before Start, Start, a repeated Start refused,
    /// `run`, Pause (or `unsupported`) after `run` is dropped, Resume and
    /// `run` again, Drain, a restart and `run`, Abort and a preserving
    /// dispose. `run` must not fail.
    pub async fn lifecycle(&self, configuration: Value) -> Result<()> {
        let mut service = self.create(configuration)?;
        service.initialize(contexts::scope("initialize")).await?;
        step(
            "stop before start",
            service.stop(contexts::scope("stop"), StopMode::Drain),
        )
        .await?
        .context("stop before start must succeed")?;
        step("start", service.start(contexts::scope("start"))).await??;
        ensure!(
            service.start(contexts::scope("start")).await.is_err(),
            "a second start must be refused while running"
        );
        service.run().await?;
        match step("pause", service.pause(contexts::scope("pause"))).await? {
            Ok(()) => {
                step("resume", service.resume(contexts::scope("resume"))).await??;
                service.run().await?;
            }
            Err(error) => ensure!(
                error.kind() == FailureKind::Unsupported,
                "pause must succeed or return unsupported: {error:#}"
            ),
        }
        step(
            "drain stop",
            service.stop(contexts::scope("stop"), StopMode::Drain),
        )
        .await??;
        step("restart", service.start(contexts::scope("start"))).await??;
        service.run().await?;
        step(
            "abort stop",
            service.stop(contexts::scope("stop"), StopMode::Abort),
        )
        .await??;
        step(
            "dispose",
            service.dispose(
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
    /// succeeds, when it awaits nothing), and that after Stop the service
    /// starts and runs.
    pub async fn cancelled_start(&self, configuration: Value) -> Result<()> {
        let mut service = self.create(configuration)?;
        super::cancelled_start(&mut service, true).await?;
        service.run().await?;
        service
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await?;
        Ok(())
    }

    /// Every dispose reason with each intent the Host requests for it,
    /// `(Replacement, Erase)` included, ends a fresh, initialized object.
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
            "services",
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
                &scoped_request(&metadata, &self.id, configuration, &[]),
            )
        })
    }

    /// Applies a retained-object update at its assessed boundary on a
    /// running service, then checks the exposed configuration and `run`.
    pub async fn apply(&self, current: Value, proposed: Value) -> Result<()> {
        let metadata = self.metadata();
        let mut service = self.create(current.clone())?;
        service.initialize(contexts::scope("initialize")).await?;
        step("start", service.start(contexts::scope("start"))).await??;
        service.run().await?;
        let request = UpdateRequest {
            current: scoped_request(&metadata, &self.id, current, &[]),
            proposed: scoped_request(&metadata, &self.id, proposed.clone(), &[]),
        };
        let assessment = service
            .service
            .management()
            .context("service must export management")?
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
                step("pause", service.pause(contexts::scope("pause"))).await??;
                super::apply(service.service.as_mut(), boundary, &update).await?;
                step("resume", service.resume(contexts::scope("resume"))).await??;
            }
            UpdateBoundary::Stop => {
                step(
                    "stop",
                    service.stop(contexts::scope("stop"), StopMode::Drain),
                )
                .await??;
                super::apply(service.service.as_mut(), boundary, &update).await?;
                step("restart", service.start(contexts::scope("start"))).await??;
            }
            UpdateBoundary::Replace => anyhow::bail!("Replace is not a retained-object update"),
        }
        let details = self.factory.configuration().details();
        let exposed = service.configuration()?;
        ensure!(
            details.equivalent_with_defaults(&metadata.configuration, &proposed, &exposed)?,
            "configuration() must expose the applied configuration: {proposed} vs {exposed}"
        );
        service.run().await?;
        service
            .stop(contexts::scope("stop"), StopMode::Drain)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{Field, Schema, ValueType},
        lifecycle::LifecycleError,
        wire::{CreateRequest, DeclareRequest},
        ControlSender, CreatedComponent, PluginComponent, ServiceBindings,
    };
    use drasi_contracts::{ChangeClass, ComponentDescriptor, FingerprintChange};
    use serde_json::json;

    fn schema() -> Schema {
        Schema::new([Field::new(
            "intervalMs",
            ValueType::Integer,
            false,
            "How long each run waits.",
        )
        .default(1000)
        .minimum(1)
        .change(ChangeClass::Runtime)])
    }

    struct Ticker;

    impl Factory for Ticker {
        fn metadata(&self) -> FactoryMetadata {
            FactoryMetadata::service("test.service/ticker", &schema())
        }
        fn configuration(&self) -> Schema {
            schema()
        }
        fn declare(
            &self,
            request: &DeclareRequest,
        ) -> Result<drasi_contracts::InstanceDeclaration> {
            Ok(request.declaration())
        }
        fn create(
            &self,
            request: &CreateRequest,
            _control: ControlSender,
            _services: ServiceBindings,
        ) -> Result<CreatedComponent> {
            let interval = request
                .configuration
                .get("intervalMs")
                .and_then(Value::as_u64)
                .unwrap_or(1000);
            Ok(Component::Service(Box::new(Tick {
                descriptor: self.metadata().descriptor(request.id.clone())?,
                interval,
                started: false,
                ticks: 0,
            }))
            .into())
        }
    }

    /// Ticks while it runs; the count it keeps survives a dropped `run`.
    struct Tick {
        descriptor: ComponentDescriptor,
        interval: u64,
        started: bool,
        ticks: u64,
    }

    #[async_trait]
    impl PluginComponent for Tick {
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        fn configuration(&self) -> Result<Value> {
            Ok(json!({"intervalMs": self.interval}))
        }
        crate::passive_lifecycle!(initialize, pause, resume, dispose);
        async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
            if ctx.cancellation().is_cancelled() {
                return Err(LifecycleError::cancelled());
            }
            if self.started {
                return Err(LifecycleError::terminal(anyhow::anyhow!("already started")));
            }
            self.started = true;
            Ok(())
        }
        async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
            self.started = false;
            Ok(())
        }
    }

    #[async_trait]
    impl PluginService for Tick {
        async fn run(&mut self) -> Result<()> {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(self.interval)).await;
                self.ticks += 1;
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_service_passes_the_kit() -> Result<()> {
        let suite = ServiceConformance::new(&Ticker, "9f3a2c61-7d4e-4b8a-a1c5-0e6f2b9d8c47")?;
        let configuration = json!({"intervalMs": 10});
        suite.lifecycle(configuration.clone()).await?;
        suite.cancelled_start(configuration.clone()).await?;
        suite.dispose_matrix(configuration.clone()).await?;
        suite.erase(configuration.clone()).await?;
        suite.configuration_round_trip(&[json!({}), configuration.clone()])?;
        suite.change_matrix(
            &configuration,
            &[(json!({"intervalMs": 20}), Some(FingerprintChange::Runtime))],
        )
    }
}
