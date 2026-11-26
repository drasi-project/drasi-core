// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The mock source component. The Host pulls `next`; the source owns no
//! workers. Each `next` returns one change: a queued one, an injected one
//! (tests), or the first change of the next generation tick.

use crate::config::{self, MockSourceConfig};
use crate::generator::{self, Generator, TickTime};
use async_trait::async_trait;
use drasi_computation_contracts::{
    ComponentDescriptor, GraphChangeCodec, OutputEnvelope, PortId, SourceSchemaReader,
};
use drasi_computation_plugin_sdk::lifecycle::{
    nothing_to_do, ApplyContext, ApplyError, Assessment, DisposeContext, InitializeContext,
    LifecycleError, LifecycleResult, PauseContext, ResumeContext, StartContext, StopContext,
    UpdateBoundary,
};
use drasi_computation_plugin_sdk::{
    ApplyUpdateRequest, NativeComponent, NativeManagement, NativeSource, UpdateRequest,
};
use drasi_core_types::models::SourceChange;
use drasi_core_types::schema::SourceSchema;
use rand::{rngs::StdRng, SeedableRng};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{Interval, MissedTickBehavior};

#[cfg(any(test, feature = "test-support"))]
use crate::injection::{Injected, MockInjector};

/// Without `test-support` nothing can inject, so the source never waits on it.
#[cfg(not(any(test, feature = "test-support")))]
struct Injected;

#[cfg(not(any(test, feature = "test-support")))]
impl Injected {
    async fn recv(&mut self) -> SourceChange {
        std::future::pending().await
    }
}

/// Whether the source is between Start and Stop, and whether it is paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Activity {
    Stopped,
    Running,
    Paused,
}

pub(crate) struct MockSource {
    descriptor: ComponentDescriptor,
    configuration: MockSourceConfig,
    port: PortId,
    generator: Generator,
    rng: StdRng,
    pending: VecDeque<SourceChange>,
    sequence: u64,
    interval: Option<Interval>,
    activity: watch::Sender<Activity>,
    injected: Injected,
    schema: Arc<FixedSchema>,
    #[cfg(any(test, feature = "test-support"))]
    injector: MockInjector,
}

impl MockSource {
    pub(crate) fn new(
        descriptor: ComponentDescriptor,
        configuration: serde_json::Value,
    ) -> anyhow::Result<Self> {
        let configuration = MockSourceConfig::parse(configuration)?;
        let (activity, _) = watch::channel(Activity::Stopped);
        #[cfg(any(test, feature = "test-support"))]
        let (injector, injected) = crate::injection::channel(descriptor.id(), activity.subscribe());
        #[cfg(not(any(test, feature = "test-support")))]
        let injected = Injected;
        Ok(Self {
            generator: Generator::new(configuration.data_type.clone(), descriptor.id().as_str()),
            schema: Arc::new(FixedSchema(generator::schema(&configuration.data_type))),
            port: PortId::try_new(crate::OUT_PORT)?,
            rng: StdRng::from_entropy(),
            pending: VecDeque::new(),
            sequence: 0,
            interval: None,
            activity,
            injected,
            descriptor,
            configuration,
            #[cfg(any(test, feature = "test-support"))]
            injector,
        })
    }

    /// The control handler accepting [`crate::injection::INJECT_CONTROL`].
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn control(&self) -> MockControl {
        MockControl(self.injector.clone())
    }

    #[cfg(test)]
    pub(crate) fn with_seed(mut self, seed: u64) -> Self {
        self.rng = StdRng::seed_from_u64(seed);
        self
    }

    fn activity(&self) -> Activity {
        *self.activity.borrow()
    }

    fn emit(&mut self, change: SourceChange) -> anyhow::Result<OutputEnvelope> {
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("mock sequence exhausted"))?;
        let envelope = GraphChangeCodec::encode_change(
            change,
            self.configuration.stream.clone(),
            sequence,
            None,
        )?;
        self.sequence = sequence;
        Ok(OutputEnvelope {
            execution_context: Default::default(),
            port: self.port.clone(),
            envelope,
        })
    }

    fn refuse(reason: &str) -> ApplyError {
        ApplyError::Refused {
            now_requires: None,
            reason: reason.into(),
        }
    }

    fn check_update(&self, update: &ApplyUpdateRequest) -> Result<MockSourceConfig, ApplyError> {
        if self.activity() == Activity::Running {
            return Err(ApplyError::Refused {
                now_requires: Some(UpdateBoundary::Pause),
                reason: "a mock update applies to a paused or stopped source".into(),
            });
        }
        if self.descriptor.id() != &update.request.current.id {
            return Err(Self::refuse("the update names another component"));
        }
        let plan = config::assess(&update.request)
            .ok()
            .and_then(|assessment| assessment.plan());
        if plan.as_ref() != Some(&update.plan) {
            return Err(Self::refuse("the update does not match its assessed plan"));
        }
        match MockSourceConfig::parse(update.request.current.configuration.clone()) {
            Ok(current) if current == self.configuration => {}
            _ => {
                return Err(Self::refuse(
                    "the mock configuration changed before the update",
                ))
            }
        }
        MockSourceConfig::parse(update.request.proposed.configuration.clone())
            .map_err(|error| Self::refuse(&format!("invalid proposed configuration: {error:#}")))
    }
}

#[async_trait]
impl NativeComponent for MockSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }
    fn management(&mut self) -> Option<&mut dyn NativeManagement> {
        Some(self)
    }
    async fn initialize(&mut self, _ctx: &InitializeContext) -> LifecycleResult {
        nothing_to_do()
    }
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.activity() != Activity::Stopped {
            return Err(LifecycleError::terminal(anyhow::anyhow!(
                "mock source already started"
            )));
        }
        // The first tick of a new activation is immediate.
        self.interval = None;
        self.activity.send_replace(Activity::Running);
        Ok(())
    }
    // The source has no workers: pausing stops generation and injection
    // because the Host does not pull `next` and injection is refused.
    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.activity() == Activity::Running {
            self.activity.send_replace(Activity::Paused);
        }
        Ok(())
    }
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        if self.activity() == Activity::Paused {
            self.activity.send_replace(Activity::Running);
        }
        Ok(())
    }
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        self.activity.send_replace(Activity::Stopped);
        self.interval = None;
        Ok(())
    }
    // The mock owns no state, so a preserving and an erasing dispose are the
    // same no-op and repeat safely.
    async fn dispose(&mut self, _ctx: &DisposeContext) -> LifecycleResult {
        nothing_to_do()
    }
}

#[async_trait]
impl NativeManagement for MockSource {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        config::assess(request)
    }
    async fn apply(
        &mut self,
        _ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        let proposed = self.check_update(update)?;
        self.configuration.interval_ms = proposed.interval_ms;
        self.interval = None;
        Ok(())
    }
}

#[async_trait]
impl NativeSource for MockSource {
    fn source_schema_reader(&self) -> Option<Arc<dyn SourceSchemaReader>> {
        Some(self.schema.clone())
    }

    /// Never `None`: the source generates until it is stopped.
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        loop {
            match self.activity() {
                Activity::Stopped => anyhow::bail!("mock source is not running"),
                // The Host does not pull a paused source; one that does
                // waits until the operation is cancelled.
                Activity::Paused => std::future::pending::<()>().await,
                Activity::Running => {}
            }
            if let Some(change) = self.pending.pop_front() {
                return self.emit(change).map(Some);
            }
            let period = Duration::from_millis(self.configuration.interval_ms);
            let interval = self.interval.get_or_insert_with(|| {
                let mut interval = tokio::time::interval(period);
                interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
                interval
            });
            // Both branches are cancel-safe; generation happens only after
            // a branch completes.
            tokio::select! {
                biased;
                change = self.injected.recv() => self.pending.push_back(change),
                _ = interval.tick() => {
                    let changes = self.generator.tick(&mut self.rng, &TickTime::now());
                    self.pending.extend(changes);
                }
            }
        }
    }
}

/// The schema is fixed by `dataType`, which no update changes.
struct FixedSchema(SourceSchema);

#[async_trait]
impl SourceSchemaReader for FixedSchema {
    async fn describe_schema(&self) -> anyhow::Result<Option<SourceSchema>> {
        Ok(Some(self.0.clone()))
    }
}

/// Accepts [`crate::injection::INJECT_CONTROL`] notifications.
#[cfg(any(test, feature = "test-support"))]
pub(crate) struct MockControl(MockInjector);

#[cfg(any(test, feature = "test-support"))]
#[async_trait]
impl drasi_computation_plugin_sdk::NativeControlHandler for MockControl {
    async fn on_message(
        &self,
        message: drasi_computation_plugin_sdk::ControlMessage,
        _control: drasi_computation_plugin_sdk::ControlSender,
    ) -> anyhow::Result<()> {
        use drasi_computation_plugin_sdk::ControlNotification;
        match message.notification {
            ControlNotification::Custom { kind, payload }
                if kind == crate::injection::INJECT_CONTROL =>
            {
                let change: SourceChange = serde_json::from_value(payload)?;
                anyhow::ensure!(
                    self.0.inject(change),
                    "mock source refused the injected change: it is not running or its \
                     injection queue is full"
                );
            }
            ControlNotification::Custom { kind, .. } => {
                anyhow::bail!("unsupported mock control notification {kind}")
            }
            ControlNotification::Ready
            | ControlNotification::NotReady
            | ControlNotification::Available
            | ControlNotification::Unavailable { .. } => {}
            ControlNotification::BootstrapRequest(_) => {
                anyhow::bail!("the mock source relays bootstrap requests through the Host")
            }
        }
        Ok(())
    }
}
