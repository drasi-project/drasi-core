// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The stored-procedure reaction, implemented once over a database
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
    ComponentDescriptor, ComponentUpdateMode, DeliveryGuarantee, DeliveryHandler, DeliveryItem,
    GraphChangeCodec, OutputAliases, PermanentFailurePolicy, PipeRequirements, PortDescriptor,
    PortDirection, PortId, ReactionCompletion, ReactionOutputs,
};
use drasi_plugin_sdk::{
    config::Schema,
    lifecycle::{
        nothing_to_do, ApplyContext, ApplyError, Assessment, DisposeContext, InitializeContext,
        LifecycleError, LifecycleResult, PauseContext, ResumeContext, StartContext, StopContext,
        StopMode, UpdateBoundary,
    },
    update_planning::{self, BoundaryPlanner},
    wire::ApplyUpdateRequest,
    wire::CreateRequest,
    wire::UpdateRequest,
    ActivationCredentialContext, Capabilities, Component, ControlSender, CreatedComponent,
    Credentials, DeliveryReactionMode, Factory, FactoryMetadata, PluginComponent, PluginManagement,
};
use drasi_reaction_common::OperationType;
use drasi_template_common::{BoundCommand, Placeholder};
use serde::Serialize;
use serde_json::Value;
use std::{marker::PhantomData, time::Duration};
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

/// What one database contributes to the stored-procedure reaction.
#[async_trait]
pub trait StoredProcBackend: Send + Sync + Sized + 'static {
    /// The parsed and validated configuration.
    type Config: Clone + PartialEq + Serialize + Send + Sync + 'static;
    /// The account of one activation: the configured one or host activation
    /// credentials. Kept in memory only, for Erase after Stop.
    type Login: Clone + Send + Sync + 'static;
    type Session: Session + Sync + 'static;
    type Connector: Connector<Session = Self::Session> + Sync + 'static;

    /// The reaction's name in messages, such as `PostgreSQL reaction`.
    const NAME: &'static str;
    /// The implementation type, such as `drasi.postgres/storedproc`.
    const IMPLEMENTATION: &'static str;
    /// How rendered commands write bound values.
    const PLACEHOLDER: Placeholder;

    /// The published configuration fields.
    fn definition() -> Schema;
    /// Deserializes and validates everything that does not depend on the
    /// incoming edges. `credentials_bound` tells whether the host binds
    /// activation credentials.
    fn parse(value: &Value, credentials_bound: bool) -> Result<Self::Config>;
    fn settings(config: &Self::Config) -> Settings<'_>;
    /// Checks that depend on the incoming edges (every route names an
    /// output).
    fn validate_outputs(config: &Self::Config, outputs: &ReactionOutputs) -> Result<()>;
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
        credentials: Option<Credentials>,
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
    /// cursor rows when the reaction cannot (no activation login).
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

/// The reaction's single input port.
pub fn input_port() -> PortDescriptor {
    PortDescriptor::new(
        PortId::input(),
        PortDirection::Input,
        GraphChangeCodec::schema().descriptor().clone(),
        PipeRequirements::default(),
    )
}

/// The update rules of every stored-procedure reaction, then the backend's own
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

/// The factory of a stored-procedure reaction.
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
    /// Constructs the reaction for a creation request without I/O.
    pub fn build(&self, request: &CreateRequest) -> Result<StoredProcReaction<B>> {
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
        let outputs = ReactionOutputs::from_inputs(&request.inputs, B::settings(&config).outputs)?;
        StoredProcReaction::new(
            ComponentDescriptor::try_new(request.id.clone(), vec![input_port()])?,
            config,
            outputs,
            owner,
            request.activation_credentials_bound,
        )
    }
}

/// The kind's four lists. Every instance owns rows in the destination's
/// progress table keyed by its graph and component ID, so it requires
/// `stableComponentIds`. Its inputs require `exactlyOnceDelivery` or a
/// volatile `outputIdentity`, as `deliveryGuarantee` selects; under
/// `exactlyOnce` the destination commits each effect with its cursor row,
/// so it provides `exactlyOnceDelivery` to its destination. An instance
/// with a bound identity requires `identity`.
pub fn kind_capabilities() -> drasi_contracts::KindCapabilities {
    use drasi_contracts::{Capability, Claim};
    drasi_plugin_sdk::wire::kind_lists::delivery_reaction()
        .with_requires(Claim::component(Capability::StableComponentIds))
        .with_may_require(Claim::component(Capability::Identity))
        .with_may_provide(Claim::component(Capability::ExactlyOnceDelivery))
}

impl<B: StoredProcBackend> Factory for StoredProcFactory<B> {
    /// Declares the reaction ([`kind_capabilities`]) after the rules
    /// `create` applies: the configuration as parsed with the identity
    /// binding, and every route naming an incoming output.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        use drasi_plugin_sdk::contracts::{Capability, Claim, RefusesSetting};
        // Bound at configuration and at construction alike: the Host passes
        // every bound slot to `declare`.
        let identity = request.bound("identity");
        let config = B::parse(&request.request.configuration, identity)?;
        let settings = B::settings(&config);
        let outputs = ReactionOutputs::from_inputs(&request.request.inputs, settings.outputs)
            .at_setting("outputs")?;
        B::validate_outputs(&config, &outputs)?;
        let mut declaration = request
            .delivery_reaction(settings.delivery_guarantee, settings.on_permanent_failure)
            .requiring(Claim::component(Capability::StableComponentIds));
        if settings.delivery_guarantee == DeliveryGuarantee::ExactlyOnce {
            declaration = declaration.providing(Claim::component(Capability::ExactlyOnceDelivery));
        }
        if identity {
            declaration = declaration.requiring(Claim::component(Capability::Identity));
        }
        Ok(declaration)
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            B::IMPLEMENTATION,
            &B::definition(),
            ReactionCompletion::Handled,
        )
        .with_capabilities(Capabilities {
            binds_inputs: true,
            management: true,
            update_modes: vec![
                ComponentUpdateMode::InPlace,
                ComponentUpdateMode::Restart,
                ComponentUpdateMode::Recreate,
            ],
            erases_owned_state: true,
            owned_state_inventory: true,
            services: drasi_plugin_sdk::HostServices {
                delivery_reaction: Some(DeliveryReactionMode::External),
                activation_credentials: true,
                ..Default::default()
            },
            ..Capabilities::default()
        })
        .with_kind_capabilities(kind_capabilities())
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        B::definition()
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> Result<CreatedComponent> {
        Ok(Component::DeliveryReaction(Box::new(self.build(request)?)).into())
    }

    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }

    fn activation_credentials(
        &self,
    ) -> Option<&dyn drasi_plugin_sdk::ActivationCredentialEndpoint> {
        Some(self)
    }

    fn owned_state_inventory(&self) -> Option<&dyn drasi_plugin_sdk::OwnedStateInventory> {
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
        ActivationCredentialContext::new(settings.host, settings.port)
    }
}

/// The stored-procedure reaction (`DeliveryReactionMode::External`): the host
/// `DeliveryRunner` owns input progress and retention; the database commits
/// each operation's procedure call together with its destination cursor row.
pub struct StoredProcReaction<B: StoredProcBackend> {
    descriptor: ComponentDescriptor,
    config: B::Config,
    outputs: ReactionOutputs,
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

impl<B: StoredProcBackend> StoredProcReaction<B> {
    /// Creates the reaction from its configuration alone: checks the routes against the
    /// incoming edges (`outputs`) and compiles every template.
    pub fn new(
        descriptor: ComponentDescriptor,
        config: B::Config,
        outputs: ReactionOutputs,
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

    /// Returns the destination cursor owner of this reaction.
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
        erase_owner::<B>(&self.config, &login, &self.owner, budget).await
    }
}

/// Deletes `owner`'s cursor and dead-letter rows with `login`: the erase of
/// a deleted reaction, and of a removed one orphan pruning finds.
async fn erase_owner<B: StoredProcBackend>(
    config: &B::Config,
    login: &B::Login,
    owner: &str,
    budget: Duration,
) -> Result<u64> {
    let settings = B::settings(config);
    let mut delivery = Delivery::new(
        B::connector(config, login, owner)?,
        settings.max_streams,
        settings.on_permanent_failure,
    );
    let erased = delivery.erase().await;
    if let Err(error) = delivery.close(budget).await {
        log::warn!("{} erase connection close: {error:#}", B::NAME);
    }
    if B::cleanup_pending(delivery.connector()) {
        B::retire(delivery.connector_mut(), budget).await?;
    }
    erased
}

/// Counts `owner`'s cursor and dead-letter rows with `login`.
async fn count_owned<B: StoredProcBackend>(
    config: &B::Config,
    login: &B::Login,
    owner: &str,
    budget: Duration,
) -> Result<u64> {
    let settings = B::settings(config);
    let mut delivery = Delivery::new(
        B::connector(config, login, owner)?,
        settings.max_streams,
        settings.on_permanent_failure,
    );
    let counted = delivery.count_owned().await;
    if let Err(error) = delivery.close(budget).await {
        log::warn!("{} count connection close: {error:#}", B::NAME);
    }
    if B::cleanup_pending(delivery.connector()) {
        B::retire(delivery.connector_mut(), budget).await?;
    }
    counted
}

/// The graph of a creation request, which names its cursor owner.
fn graph_of<B: StoredProcBackend>(request: &CreateRequest) -> Result<&str> {
    Ok(&request
        .scope
        .as_ref()
        .with_context(|| {
            format!(
                "{} requires its construction scope: the graph identity names the destination \
                 cursor owner",
                B::NAME
            )
        })?
        .graph_id)
}

/// Orphan pruning: the cursor rows of removed reactions of this kind. A
/// cursor owner is a digest of its graph and reaction, which cannot be read
/// back, so the inventory asks the destination, with the live reaction's
/// login, for the rows of each removed reaction DrasiLib names
/// (`query.candidates`), and lists those that kept rows.
#[async_trait]
impl<B: StoredProcBackend> drasi_plugin_sdk::OwnedStateInventory for StoredProcFactory<B> {
    async fn list(
        &self,
        component: &CreateRequest,
        query: &drasi_contracts::OwnedStateQuery,
    ) -> Result<Vec<drasi_contracts::OwnedStateEntry>> {
        let graph = graph_of::<B>(component)?;
        let removed: Vec<_> = query
            .candidates
            .iter()
            .filter(|candidate| !query.live.contains(candidate))
            .collect();
        if removed.is_empty() {
            return Ok(Vec::new());
        }
        let config = B::parse(&component.configuration, false)?;
        let login = B::login(&config, None, false)?;
        let budget = B::settings(&config).shutdown_timeout();
        let mut entries = Vec::new();
        for candidate in removed {
            let owner = crate::owner(graph, candidate.as_str());
            if count_owned::<B>(&config, &login, &owner, budget).await? > 0 {
                entries.push(drasi_contracts::OwnedStateEntry::owned(
                    owner,
                    candidate.clone(),
                ));
            }
        }
        Ok(entries)
    }

    /// Erases with the live reaction's configured login and settings.
    async fn erase(
        &self,
        component: &CreateRequest,
        entry: &drasi_contracts::OwnedStateEntry,
    ) -> Result<()> {
        let graph = graph_of::<B>(component)?;
        let removed = entry
            .owner
            .as_ref()
            .context("a cursor-row entry names its reaction")?;
        anyhow::ensure!(
            crate::owner(graph, removed.as_str()) == entry.key,
            "{} is not the cursor owner of {removed}",
            entry.key
        );
        let config = B::parse(&component.configuration, false)?;
        let login = B::login(&config, None, false)?;
        let budget = B::settings(&config).shutdown_timeout();
        let erased = erase_owner::<B>(&config, &login, &entry.key, budget).await?;
        log::info!(
            "{} pruned {erased} cursor rows of removed reaction {removed}",
            B::NAME
        );
        Ok(())
    }
}

fn render<B: StoredProcBackend>(
    config: &B::Config,
    outputs: &ReactionOutputs,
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

/// The lifecycle error for a failed step: cancelled; retryable when the
/// deadline expired or the failure is transient; otherwise as the error
/// declares (terminal by default).
fn lifecycle<B: StoredProcBackend>(error: anyhow::Error) -> LifecycleError {
    if error
        .chain()
        .any(|cause| cause.is::<drasi_contracts::component::lifecycle::Interrupted>())
    {
        // Cancelled, or retryable after the deadline.
        error.into()
    } else if B::retryable(&error)
        || matches!(B::Session::classify(&error), ErrorClass::Transient { .. })
    {
        LifecycleError::retryable(error)
    } else {
        error.into()
    }
}

#[async_trait]
impl<B: StoredProcBackend> PluginComponent for StoredProcReaction<B> {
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
        let scope = ctx.scope().clone();
        let budget = bounded(self.settings().shutdown_timeout(), scope.deadline());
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
        scope
            .run(delivery.prepare())
            .await
            .with_context(|| format!("{} start", B::NAME))
            .map_err(lifecycle::<B>)?;
        self.delivery = Some(delivery);
        self.login = Some(login);
        self.started = true;
        self.paused = false;
        Ok(())
    }

    /// Marks the in-place update boundary; the runner calls no `handle` while
    /// paused and has already awaited or dropped the in-flight one.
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

    /// Under `Erase`, deletes only this reaction's cursor and dead-letter rows,
    /// idempotently (absent tables have nothing to erase); `Preserve` keeps
    /// them. The SDK disposes only a stopped reaction, whose Stop already
    /// released its connection.
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult {
        let budget = bounded(self.settings().shutdown_timeout(), ctx.deadline());
        if ctx.erases_owned_state() {
            let erased = ctx
                .scope()
                .run(self.erase(budget))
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
impl<B: StoredProcBackend> PluginManagement for StoredProcReaction<B> {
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
        .map_err(ApplyError::refused)?;
        let proposed = B::parse(
            &update.request.proposed.configuration,
            self.credentials_bound,
        )
        .map_err(ApplyError::refused)?;
        update_planning::confirm_update(update, "reaction", current == self.config, || {
            update::assess::<B>(&update.request).map_err(ApplyError::refused)
        })?;
        update_planning::ensure_plan_boundary(&update.plan, ctx.boundary())?;
        update_planning::instance_boundary(ctx.boundary(), "reaction", self.started, self.paused)?;
        let outputs = ReactionOutputs::from_inputs(
            &update.request.proposed.inputs,
            B::settings(&proposed).outputs,
        )
        .map_err(ApplyError::refused)?;
        B::validate_outputs(&proposed, &outputs).map_err(ApplyError::refused)?;
        let commands = compile::<B>(&proposed).map_err(ApplyError::refused)?;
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
                    .map_err(ApplyError::refused)?;
            }
        }
        self.config = proposed;
        self.outputs = outputs;
        self.commands = commands;
        Ok(())
    }
}

#[async_trait]
impl<B: StoredProcBackend> DeliveryHandler for StoredProcReaction<B> {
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
            return Err(drasi_contracts::Incompatibility::ProducerOutput {
                required: drasi_contracts::Capability::OutputIdentity(
                    drasi_contracts::IdentityGrade::Durable,
                ),
                provided: "`outputIdentity(volatile)`".into(),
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

impl<B: StoredProcBackend> Drop for StoredProcReaction<B> {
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
