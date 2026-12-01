// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The stored-procedure sink, implemented once over a database
//! [`StoredProcBackend`]: its factory, update planning, lifecycle, erase and
//! delivery. A backend supplies only what differs per database: the
//! configuration, the activation login, the [`Connector`] (with its
//! [`crate::Session`] and error classification), the placeholder style and
//! the conversion of bound values.
//!
//! **Lifecycle.** Initialize opens nothing. Start connects and prepares the
//! tables: one attempt within `connectTimeoutMs`, the start deadline and
//! cancellation; a transient failure or an expired deadline is retryable and
//! a failed or cancelled start leaves nothing open. Pause and Resume only
//! gate in-place updates (the host calls no `handle` while paused). Stop
//! (`Drain`) closes the idle connection within `shutdownTimeoutMs` and the
//! deadline; `Abort` drops it, and a session a dropped call left
//! mid-operation is discarded. Dispose with `Erase` first deletes this
//! owner's cursor and dead-letter rows (idempotently), within cancellation and
//! the deadline. A backend whose discarded sessions need proof that they are
//! gone (MySQL) keeps the cleanup pending, retryably, until it succeeds.

use crate::{
    commands::Commands,
    cursor::ProgressTable,
    driver::{Connector, Delivery, ErrorClass, Session},
    settings, update, OperationContext, Position,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_contracts::{
    ComponentDescriptor, ComponentRole, ComponentUpdateMode, DeliveryGuarantee, DeliveryHandler,
    DeliveryItem, GraphChangeCodec, ImplementationIdentity, OutputAliases, PermanentFailurePolicy,
    PipeRequirements, PortDescriptor, PortDirection, PortId, SinkCompletion, SinkOutputs,
};
use drasi_plugin_sdk::{
    lifecycle::{
        nothing_to_do, ApplyContext, ApplyError, Assessment, CancellationToken, DisposeContext,
        InitializeContext, LifecycleError, LifecycleResult, PauseContext, ResumeContext,
        StartContext, StopContext, StopMode, UpdateBoundary,
    },
    update_planning::BoundaryPlanner,
    ActivationCredentialContext, ActivationCredentials, ApplyUpdateRequest, Capabilities,
    Component, ConfigDefinition, ConfigDetails, ConsumerMode, ControlSender, CreateRequest,
    CreatedComponent, Factory, FactoryMetadata, PluginComponent, PluginManagement, UpdateRequest,
};
use drasi_reaction_common::OperationType;
use drasi_template_common::{BoundCommand, Placeholder};
use serde::Serialize;
use serde_json::Value;
use std::{fmt, future::Future, marker::PhantomData, time::Duration};
use tokio::time::Instant;

/// The command a backend's session runs.
pub type Command<B> = <<B as StoredProcBackend>::Session as Session>::Command;

/// The settings every stored-procedure configuration has, with the same
/// meaning (see [`crate::settings`]).
#[derive(Clone, Copy, Debug)]
pub struct Settings<'a> {
    pub host: &'a str,
    pub port: u16,
    pub database: &'a str,
    pub progress_table: &'a str,
    pub outputs: &'a OutputAliases,
    pub delivery_guarantee: DeliveryGuarantee,
    pub on_permanent_failure: PermanentFailurePolicy,
    pub max_streams: u32,
    pub command_timeout_ms: u64,
    pub connect_timeout_ms: u64,
    pub shutdown_timeout_ms: u64,
}

impl Settings<'_> {
    pub fn shutdown_timeout(&self) -> Duration {
        Duration::from_millis(self.shutdown_timeout_ms)
    }
}

/// What one database contributes to the stored-procedure sink.
#[async_trait]
pub trait StoredProcBackend: Send + Sync + Sized + 'static {
    /// The parsed and validated configuration.
    type Config: Clone + PartialEq + Serialize + Send + Sync + 'static;
    /// The account of one activation: the configured one or host activation
    /// credentials. Kept in memory only, for Erase after Stop.
    type Login: Clone + Send + Sync + 'static;
    type Session: Session + Sync + 'static;
    type Connector: Connector<Session = Self::Session> + Sync + 'static;

    /// The sink's name in messages, such as `PostgreSQL sink`.
    const NAME: &'static str;
    /// The implementation type, such as `drasi.postgres/storedproc`.
    const IMPLEMENTATION: &'static str;
    /// How rendered commands write bound values.
    const PLACEHOLDER: Placeholder;

    /// The published configuration fields.
    fn definition() -> ConfigDefinition;
    /// Deserializes and validates everything that does not depend on the
    /// incoming edges. `credentials_bound` tells whether the host binds
    /// activation credentials.
    fn parse(value: &Value, credentials_bound: bool) -> Result<Self::Config>;
    fn settings(config: &Self::Config) -> Settings<'_>;
    /// Checks that depend on the incoming edges (every route names an
    /// output).
    fn validate_outputs(config: &Self::Config, outputs: &SinkOutputs) -> Result<()>;
    /// Every configured template with a description of where it is.
    fn templates(config: &Self::Config) -> Vec<(String, &str)>;
    /// The template the shared routing rule selects for an output alias and
    /// operation, if any.
    fn template<'a>(
        config: &'a Self::Config,
        alias: &str,
        operation: OperationType,
    ) -> Option<&'a str>;
    /// Converts a rendered command and its bound values for the session.
    fn command(command: BoundCommand) -> Result<Command<Self>>;
    /// The activation's login: `credentials` from the host, or the
    /// configured account when there are none.
    fn login(
        config: &Self::Config,
        credentials: Option<ActivationCredentials>,
        credentials_bound: bool,
    ) -> Result<Self::Login>;
    fn connector(
        config: &Self::Config,
        login: &Self::Login,
        owner: &str,
    ) -> Result<Self::Connector>;
    /// Classifies the backend's own fields (login, transport and routes);
    /// the cursor identity, edges, guarantees, `maxStreams` and timeouts are
    /// classified by [`plan`].
    fn plan(planner: &mut BoundaryPlanner, current: &Self::Config, proposed: &Self::Config);
    /// Whether an in-place update must replace the idle connection.
    fn reconnects(current: &Self::Config, proposed: &Self::Config) -> bool;
    /// The statements an operator runs to delete `owner`'s dead-letter and
    /// cursor rows when the sink cannot (no activation login).
    fn erase_statements(config: &Self::Config, owner: &str) -> Result<String>;
    /// Applies an in-place update to the activation's connector.
    fn reconfigure(
        connector: &mut Self::Connector,
        proposed: &Self::Config,
        login: &Self::Login,
        owner: &str,
    ) -> Result<()>;
    /// Called before each Start connects, for example to warn about
    /// transport settings.
    fn starting(_config: &Self::Config) {}
    /// Whether discarded sessions still await proof that they are gone.
    fn cleanup_pending(_connector: &Self::Connector) -> bool {
        false
    }
    /// Proves discarded sessions gone within `budget`.
    async fn retire(_connector: &mut Self::Connector, _budget: Duration) -> Result<()> {
        Ok(())
    }
    /// Whether a lifecycle failure is retryable beyond the session's
    /// transient classification.
    fn retryable(_error: &anyhow::Error) -> bool {
        false
    }
}

/// The sink's single input port.
pub fn input_port() -> PortDescriptor {
    PortDescriptor::new(
        PortId::try_new("in").expect("constant port"),
        PortDirection::Input,
        GraphChangeCodec::schema().descriptor().clone(),
        PipeRequirements::default(),
    )
}

/// The update rules of every stored-procedure sink, then the backend's own
/// fields. Changing `host`, `port`, `database` or `progressTable` is
/// unsupported (they locate the destination cursor); the incoming edges,
/// `outputs`, `deliveryGuarantee` and `onPermanentFailure` need a Replace;
/// `maxStreams` and the timeouts apply in place.
pub fn plan<B: StoredProcBackend>(
    current: &B::Config,
    proposed: &B::Config,
    inputs_changed: bool,
) -> Assessment {
    use UpdateBoundary::*;
    let (c, p) = (B::settings(current), B::settings(proposed));
    let table = |name| ProgressTable::parse(name).ok();
    for (field, changed) in [
        ("host", c.host != p.host),
        ("port", c.port != p.port),
        ("database", c.database != p.database),
        (
            "progressTable",
            table(c.progress_table) != table(p.progress_table),
        ),
    ] {
        if changed {
            return Assessment::unsupported(settings::cursor_identity_changed(field));
        }
    }
    let mut planner = BoundaryPlanner::default();
    planner.field("inputs", inputs_changed, Replace);
    planner.field("outputs", c.outputs != p.outputs, Replace);
    planner.field(
        "deliveryGuarantee",
        c.delivery_guarantee != p.delivery_guarantee,
        Replace,
    );
    planner.field(
        "onPermanentFailure",
        c.on_permanent_failure != p.on_permanent_failure,
        Replace,
    );
    B::plan(&mut planner, current, proposed);
    planner.field("maxStreams", c.max_streams != p.max_streams, Pause);
    planner.field(
        "commandTimeoutMs",
        c.command_timeout_ms != p.command_timeout_ms,
        Pause,
    );
    planner.field(
        "connectTimeoutMs",
        c.connect_timeout_ms != p.connect_timeout_ms,
        Pause,
    );
    planner.field(
        "shutdownTimeoutMs",
        c.shutdown_timeout_ms != p.shutdown_timeout_ms,
        Pause,
    );
    planner.assessment()
}

fn compile<B: StoredProcBackend>(config: &B::Config) -> Result<Commands> {
    Commands::compile(B::PLACEHOLDER, B::templates(config))
}

/// The factory of a stored-procedure sink.
pub struct StoredProcFactory<B>(PhantomData<fn() -> B>);

impl<B> StoredProcFactory<B> {
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<B> Default for StoredProcFactory<B> {
    fn default() -> Self {
        Self::new()
    }
}

impl<B: StoredProcBackend> StoredProcFactory<B> {
    /// Constructs the consumer for a creation request without I/O.
    pub fn build(&self, request: &CreateRequest) -> Result<StoredProcSink<B>> {
        update::ensure_preserving_reconstruction(
            B::NAME,
            request
                .update_directive
                .as_ref()
                .map(|directive| (directive.plan.mode, directive.plan.data)),
        )?;
        let config = B::parse(&request.configuration, request.activation_credentials_bound)?;
        let scope = request.scope.as_ref().with_context(|| {
            format!(
                "{} requires its construction scope: the graph identity names the destination \
                 cursor owner",
                B::NAME
            )
        })?;
        let owner = crate::owner(&scope.graph_id, request.id.as_str());
        let outputs = SinkOutputs::from_inputs(&request.inputs, B::settings(&config).outputs)?;
        StoredProcSink::new(
            ComponentDescriptor::try_new(request.id.clone(), vec![input_port()])?,
            config,
            outputs,
            owner,
            request.activation_credentials_bound,
        )
    }
}

impl<B: StoredProcBackend> Factory for StoredProcFactory<B> {
    /// A consumer whose inputs deliver with its configured
    /// `deliveryGuarantee` and which applies its `onPermanentFailure`.
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> Result<drasi_plugin_sdk::ComponentDescription> {
        let config = B::parse(
            &request.request.configuration,
            request.request.activation_credentials_bound,
        )?;
        let settings = B::settings(&config);
        Ok(request.consumer(settings.delivery_guarantee, settings.on_permanent_failure))
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata {
            implementation: ImplementationIdentity::try_new(B::IMPLEMENTATION, "1")
                .expect("constant implementation identity"),
            role: ComponentRole::Sink,
            configuration_version: 1,
            configuration: B::definition().schema(),
            ports: vec![input_port()],
            completion: Some(SinkCompletion::Handled),
            capabilities: Capabilities {
                binds_inputs: true,
                management: true,
                update_modes: vec![
                    ComponentUpdateMode::InPlace,
                    ComponentUpdateMode::Restart,
                    ComponentUpdateMode::Recreate,
                ],
                erases_owned_state: true,
                services: drasi_plugin_sdk::HostServices {
                    consumer: Some(ConsumerMode::External),
                    activation_credentials: true,
                    ..Default::default()
                },
                ..Capabilities::default()
            },
        }
    }

    fn configuration_details(&self) -> ConfigDetails {
        B::definition().details()
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> Result<CreatedComponent> {
        Ok(Component::Consumer(Box::new(self.build(request)?)).into())
    }

    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }

    fn activation_credentials(
        &self,
    ) -> Option<&dyn drasi_plugin_sdk::ActivationCredentialEndpoint> {
        Some(self)
    }
}

impl<B: StoredProcBackend> drasi_plugin_sdk::UpdatePlanner for StoredProcFactory<B> {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        update::assess::<B>(request)
    }
}

impl<B: StoredProcBackend> drasi_plugin_sdk::ActivationCredentialEndpoint for StoredProcFactory<B> {
    /// The configured endpoint; pure configuration inspection.
    fn activation_credential_context(
        &self,
        request: &CreateRequest,
    ) -> Result<ActivationCredentialContext> {
        let config = B::parse(&request.configuration, true)?;
        let settings = B::settings(&config);
        let context = ActivationCredentialContext {
            hostname: settings.host.to_owned(),
            port: settings.port,
        };
        context.validate()?;
        Ok(context)
    }
}

/// The stored-procedure consumer (`ConsumerMode::External`): the host
/// `DeliveryRunner` owns input progress and retention; the database commits
/// each operation's procedure call together with its destination cursor row.
pub struct StoredProcSink<B: StoredProcBackend> {
    descriptor: ComponentDescriptor,
    config: B::Config,
    outputs: SinkOutputs,
    commands: Commands,
    owner: String,
    credentials_bound: bool,
    /// The activation's delivery engine. Kept after Stop only while a
    /// discarded session's cleanup is pending.
    delivery: Option<Delivery<B::Connector>>,
    /// The last activation's login, in memory only, for Erase after Stop.
    login: Option<B::Login>,
    started: bool,
    paused: bool,
}

impl<B: StoredProcBackend> StoredProcSink<B> {
    /// Configuration-only construction: checks the routes against the
    /// incoming edges (`outputs`) and compiles every template.
    pub fn new(
        descriptor: ComponentDescriptor,
        config: B::Config,
        outputs: SinkOutputs,
        owner: String,
        credentials_bound: bool,
    ) -> Result<Self> {
        B::validate_outputs(&config, &outputs)?;
        let commands = compile::<B>(&config)?;
        Ok(Self {
            descriptor,
            config,
            outputs,
            commands,
            owner,
            credentials_bound,
            delivery: None,
            login: None,
            started: false,
            paused: false,
        })
    }

    /// The destination cursor owner of this consumer.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn config(&self) -> &B::Config {
        &self.config
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// The command for one delivery item: `None` when no template applies or
    /// its condition excluded the operation.
    pub fn render(&self, item: &DeliveryItem<'_>) -> Result<Option<Command<B>>> {
        render::<B>(&self.config, &self.outputs, &self.commands, item)
    }

    fn settings(&self) -> Settings<'_> {
        B::settings(&self.config)
    }

    fn delivery_for(&self, login: &B::Login) -> Result<Delivery<B::Connector>> {
        let settings = self.settings();
        Ok(Delivery::new(
            B::connector(&self.config, login, &self.owner)?,
            settings.max_streams,
            settings.on_permanent_failure,
        ))
    }

    /// Proves sessions discarded by an earlier activation gone.
    async fn finish_cleanup(&mut self, budget: Duration) -> Result<()> {
        if let Some(delivery) = self.delivery.as_mut() {
            if B::cleanup_pending(delivery.connector()) {
                B::retire(delivery.connector_mut(), budget).await?;
            }
        }
        Ok(())
    }

    /// Releases the held delivery engine: a session left mid-operation is
    /// discarded, an idle one closed within `budget` when `graceful`. The
    /// engine stays held while its cleanup is pending.
    async fn release(&mut self, graceful: bool, budget: Duration) -> Result<()> {
        let Some(delivery) = self.delivery.as_mut() else {
            return Ok(());
        };
        if graceful || delivery.abandoned() {
            if let Err(error) = delivery.close(budget).await {
                log::debug!("{} connection close: {error:#}", B::NAME);
            }
        }
        if B::cleanup_pending(delivery.connector()) {
            B::retire(delivery.connector_mut(), budget).await?;
        }
        self.delivery = None;
        Ok(())
    }

    async fn erase(&self, budget: Duration) -> Result<u64> {
        let login = match &self.login {
            Some(login) => login.clone(),
            None => B::login(&self.config, None, self.credentials_bound).with_context(|| {
                let statements = B::erase_statements(&self.config, &self.owner)
                    .unwrap_or_else(|error| format!("(no statement: {error:#})"));
                format!(
                    "{} cannot erase the cursor rows of owner {} without the activation \
                     credentials of a Start in this process; delete them manually: {statements}",
                    B::NAME,
                    self.owner,
                )
            })?,
        };
        let mut delivery = self.delivery_for(&login)?;
        let erased = delivery.erase().await;
        if let Err(error) = delivery.close(budget).await {
            log::warn!("{} erase connection close: {error:#}", B::NAME);
        }
        if B::cleanup_pending(delivery.connector()) {
            B::retire(delivery.connector_mut(), budget).await?;
        }
        erased
    }
}

fn render<B: StoredProcBackend>(
    config: &B::Config,
    outputs: &SinkOutputs,
    commands: &Commands,
    item: &DeliveryItem<'_>,
) -> Result<Option<Command<B>>> {
    let input = OperationContext::new(item, outputs)?;
    commands
        .render(B::template(config, &input.alias, input.operation), &input)?
        .map(B::command)
        .transpose()
}

/// `limit`, shortened to end no later than `deadline`.
pub fn bounded(limit: Duration, deadline: Option<Instant>) -> Duration {
    match deadline {
        Some(deadline) => limit.min(deadline.saturating_duration_since(Instant::now())),
        None => limit,
    }
}

/// A lifecycle operation was cancelled.
#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("the lifecycle operation was cancelled")]
pub struct Cancelled;

/// A lifecycle deadline expired: retryable.
#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("the lifecycle deadline expired")]
pub struct DeadlineExpired;

/// Runs `work` until it finishes, the token is cancelled or the deadline
/// passes. Dropping `work` drops any connection it owns.
async fn within<T>(
    cancellation: &CancellationToken,
    deadline: Option<Instant>,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    if cancellation.is_cancelled() {
        return Err(Cancelled.into());
    }
    if deadline.is_some_and(|deadline| deadline <= Instant::now()) {
        return Err(DeadlineExpired.into());
    }
    let deadline = async {
        match deadline {
            Some(deadline) => tokio::time::sleep_until(deadline).await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(Cancelled.into()),
        _ = deadline => Err(DeadlineExpired.into()),
        result = work => result,
    }
}

/// The lifecycle error for a failed step: cancelled; retryable when the
/// deadline expired or the failure is transient; otherwise as the error
/// declares (terminal by default).
fn lifecycle<B: StoredProcBackend>(error: anyhow::Error) -> LifecycleError {
    if error.chain().any(|cause| cause.is::<Cancelled>()) {
        LifecycleError::cancelled()
    } else if error.chain().any(|cause| cause.is::<DeadlineExpired>())
        || B::retryable(&error)
        || matches!(B::Session::classify(&error), ErrorClass::Transient { .. })
    {
        LifecycleError::retryable(error)
    } else {
        error.into()
    }
}

fn refused(reason: impl fmt::Display) -> ApplyError {
    ApplyError::Refused {
        now_requires: None,
        reason: reason.to_string(),
    }
}

#[async_trait]
impl<B: StoredProcBackend> PluginComponent for StoredProcSink<B> {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    /// The complete configuration, including secrets: the host persists it
    /// through secret references. Activation credentials are never included.
    fn configuration(&self) -> Result<Value> {
        Ok(serde_json::to_value(&self.config)?)
    }

    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }

    /// Templates and routes were validated and compiled at construction;
    /// nothing is opened here.
    async fn initialize(&mut self, _ctx: &InitializeContext) -> LifecycleResult {
        nothing_to_do()
    }

    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.started {
            return Err(LifecycleError::terminal(anyhow::anyhow!(
                "{} is already started",
                B::NAME
            )));
        }
        let cancellation = ctx.cancellation().clone();
        let deadline = ctx.deadline();
        let budget = bounded(self.settings().shutdown_timeout(), deadline);
        self.finish_cleanup(budget)
            .await
            .with_context(|| format!("{} requires completed cleanup before restart", B::NAME))
            .map_err(lifecycle::<B>)?;
        let login = B::login(&self.config, ctx.take_credentials(), self.credentials_bound)
            .map_err(LifecycleError::terminal)?;
        B::starting(&self.config);
        let mut delivery = self
            .delivery_for(&login)
            .map_err(LifecycleError::terminal)?;
        within(&cancellation, deadline, delivery.prepare())
            .await
            .with_context(|| format!("{} start", B::NAME))
            .map_err(lifecycle::<B>)?;
        self.delivery = Some(delivery);
        self.login = Some(login);
        self.started = true;
        self.paused = false;
        Ok(())
    }

    /// Host-driven (D-6): the runner calls no `handle` while paused and has
    /// already awaited or dropped the in-flight one.
    async fn pause(&mut self, _ctx: &PauseContext) -> LifecycleResult {
        self.paused = true;
        Ok(())
    }

    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        self.paused = false;
        Ok(())
    }

    /// `Drain` closes the idle connection gracefully; `Abort` (or a
    /// cancelled or expired close) drops it, and the database rolls back
    /// anything open. A pending session cleanup is retryable.
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        self.started = false;
        self.paused = false;
        let graceful = ctx.mode() == StopMode::Drain && !ctx.cancellation().is_cancelled();
        let budget = bounded(self.settings().shutdown_timeout(), ctx.deadline());
        self.release(graceful, budget).await.map_err(lifecycle::<B>)
    }

    /// `Erase` deletes only this consumer's cursor and dead-letter rows,
    /// idempotently (absent tables have nothing to erase); `Preserve` keeps
    /// them.
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult {
        self.started = false;
        self.paused = false;
        let budget = bounded(self.settings().shutdown_timeout(), ctx.deadline());
        self.release(true, budget).await.map_err(lifecycle::<B>)?;
        if ctx.erases_owned_state() {
            let erased = within(ctx.cancellation(), ctx.deadline(), self.erase(budget))
                .await
                .with_context(|| format!("erasing the {}'s cursor rows", B::NAME))
                .map_err(lifecycle::<B>)?;
            log::info!(
                "{} erased {erased} cursor rows of owner {} from {}",
                B::NAME,
                self.owner,
                self.settings().progress_table
            );
        }
        self.login = None;
        Ok(())
    }
}

#[async_trait]
impl<B: StoredProcBackend> PluginManagement for StoredProcSink<B> {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        update::assess::<B>(request)
    }

    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        let current = B::parse(
            &update.request.current.configuration,
            self.credentials_bound,
        )
        .map_err(refused)?;
        let proposed = B::parse(
            &update.request.proposed.configuration,
            self.credentials_bound,
        )
        .map_err(refused)?;
        if current != self.config {
            return Err(refused(
                "the sink configuration changed after the update was assessed",
            ));
        }
        let assessment = update::assess::<B>(&update.request).map_err(refused)?;
        let Some(plan) = assessment.plan() else {
            return Err(refused("the update is not supported"));
        };
        if plan != update.plan {
            return Err(ApplyError::Refused {
                now_requires: Some(plan.mode.into()),
                reason: "the update now requires a different boundary".into(),
            });
        }
        let required = UpdateBoundary::from(plan.mode);
        let boundary = ctx.boundary();
        if boundary < required {
            return Err(ApplyError::Refused {
                now_requires: Some(plan.mode.into()),
                reason: format!("the update requires the {required:?} boundary"),
            });
        }
        match boundary {
            UpdateBoundary::Pause if self.started && !self.paused => {
                return Err(refused("in-place updates require a completed pause"));
            }
            UpdateBoundary::Stop if self.started => {
                return Err(refused("restart updates require a stopped sink"));
            }
            UpdateBoundary::Replace => return Err(refused("Replace is not an instance update")),
            UpdateBoundary::Pause | UpdateBoundary::Stop => {}
        }
        let outputs = SinkOutputs::from_inputs(
            &update.request.proposed.inputs,
            B::settings(&proposed).outputs,
        )
        .map_err(refused)?;
        B::validate_outputs(&proposed, &outputs).map_err(refused)?;
        let commands = compile::<B>(&proposed).map_err(refused)?;
        if let Some(delivery) = self.delivery.as_mut() {
            delivery.set_max_streams(B::settings(&proposed).max_streams);
            if B::reconnects(&self.config, &proposed) {
                // The next operation reconnects with the new settings.
                let limit = B::settings(&self.config).shutdown_timeout();
                if let Err(error) = delivery.close(limit).await {
                    log::debug!("{} connection close: {error:#}", B::NAME);
                }
            }
            if let Some(login) = &self.login {
                B::reconfigure(delivery.connector_mut(), &proposed, login, &self.owner)
                    .map_err(refused)?;
            }
        }
        self.config = proposed;
        self.outputs = outputs;
        self.commands = commands;
        Ok(())
    }
}

#[async_trait]
impl<B: StoredProcBackend> DeliveryHandler for StoredProcSink<B> {
    fn delivery_guarantee(&self) -> DeliveryGuarantee {
        self.settings().delivery_guarantee
    }

    /// Delivers one operation in one transaction with its cursor row (see
    /// [`crate::driver`]): one attempt, classified for the graph, which
    /// retries transient failures; under `onPermanentFailure: skip` a content
    /// failure is settled as skipped.
    async fn handle(&mut self, item: DeliveryItem<'_>) -> Result<()> {
        anyhow::ensure!(item.port.as_str() == "in", "unknown {} input port", B::NAME);
        if item.position.epoch().is_some() && !self.delivery_guarantee().is_at_least_once() {
            // Internal invariant guard only: the graph refuses this pairing
            // when the edge is configured.
            return Err(drasi_contracts::Incompatibility::ProducerIdentity {
                required: DeliveryGuarantee::ExactlyOnce,
                identity: drasi_contracts::OutputIdentity::Volatile,
            }
            .into());
        }
        let position = Position::from_item(&item)?;
        let Self {
            config,
            outputs,
            commands,
            delivery,
            started,
            ..
        } = self;
        let delivery = delivery
            .as_mut()
            .filter(|_| *started)
            .with_context(|| format!("{} is not running", B::NAME))?;
        let mut render = || render::<B>(config, outputs, commands, &item);
        delivery.deliver(&position, &mut render).await.map(drop)
    }
}

impl<B: StoredProcBackend> Drop for StoredProcSink<B> {
    fn drop(&mut self) {
        if self.started {
            log::warn!("{} dropped without a Stop", B::NAME);
        } else if self
            .delivery
            .as_ref()
            .is_some_and(|delivery| B::cleanup_pending(delivery.connector()))
        {
            log::warn!("{} dropped with an unproven session cleanup", B::NAME);
        }
    }
}

#[cfg(test)]
mod tests;
