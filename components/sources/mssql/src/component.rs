// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The SQL Server source component: construction, lifecycle and
//! management. Polling runs in [`crate::worker`].

use crate::{
    config::MsSqlSourceConfig,
    credentials::{
        provider_authentication, renew_at_ms, ActivationAuthentication, ActivationIdentity,
        CredentialRenewal, RenewingConnector,
    },
    management,
    progress::CommittedProgress,
    worker::{Output, Shared, Worker},
};
use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
use drasi_mssql_common::{
    capture::{
        self, error::is_transient, markers, CdcConnector, CdcSettings, CursorComparator, Poller,
        TiberiusConnector,
    },
    client::Authentication,
};
use drasi_plugin_sdk::contracts::runtime::pause::PauseControl;
use drasi_plugin_sdk::contracts::sync::{MutexExt, RwLockExt};
use drasi_plugin_sdk::contracts::{
    runtime::workers::{
        cancel_owned_worker, join_owned_worker, join_owned_worker_gracefully, own_component_worker,
        Shutdown, StopSignal, WorkerCleanupError, WorkerCompletion,
    },
    ComponentDescriptor, ComponentId, GraphChangeCodec, InputPositionPolicy, OutputEnvelope,
    PipeRequirements, PortDescriptor, PortDirection, PortId, SourceProgressKey, SourceProgressView,
    SourceSchemaReader, StreamId,
};
use drasi_plugin_sdk::lifecycle::{
    ApplyContext, ApplyError, Assessment, DisposeContext, InitializeContext, LifecycleError,
    LifecycleResult, PauseContext, ResumeContext, StartContext, StopContext, UpdateBoundary,
};
use drasi_plugin_sdk::types::{interface::StorageDurability, schema::SourceSchema};
use drasi_plugin_sdk::update_planning::{self, InstanceBoundary};
use drasi_plugin_sdk::{
    wire::ApplyUpdateRequest, wire::UpdateRequest, Credentials, PluginComponent, PluginManagement,
    PluginSource,
};
use std::{
    collections::VecDeque,
    sync::{atomic::Ordering, Arc, Mutex, RwLock, Weak},
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle, time::Instant};

/// Opens connectors for a configuration and authentication. Production uses
/// Tiberius; tests inject an in-memory database.
pub type ConnectorFactory = drasi_mssql_common::capture::catch_up::ConnectorFactory;

/// Returns the production (Tiberius) connector factory.
pub fn tiberius_connectors() -> ConnectorFactory {
    Arc::new(|settings, authentication| {
        Arc::new(TiberiusConnector::new(settings, authentication)) as Arc<dyn CdcConnector>
    })
}

/// Bound on a graceful session close when the host gives no deadline.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// State the schema reader may use while the source exists.
struct ReaderState {
    shared: Arc<Shared>,
    connectors: ConnectorFactory,
    authentication: ActivationAuthentication,
    /// The running activation's identity, when it renews its credentials.
    identity: Mutex<Option<Arc<ActivationIdentity>>>,
    identity_bound: bool,
}

impl ReaderState {
    /// The authentication a new connection uses: the running activation's
    /// credentials, renewed first through its identity when they are due,
    /// else [`Self::authentication`].
    async fn connection_authentication(&self, settings: &CdcSettings) -> Result<Authentication> {
        let identity = self
            .identity
            .lock_checked("SQL Server activation identity")?
            .clone();
        match identity {
            Some(identity) => Ok(identity.current(settings).await?.0),
            None => self.authentication(settings),
        }
    }

    fn authentication(&self, settings: &CdcSettings) -> Result<Authentication> {
        if let Some(authentication) = self
            .authentication
            .lock_checked("SQL Server credential")?
            .clone()
        {
            return Ok(authentication);
        }
        ensure!(
            !self.identity_bound,
            "this SQL Server source authenticates with its activation identity, which is \
             available only after a start in this process"
        );
        Ok(settings.literal_authentication())
    }
}

/// The SQL Server CDC source (`drasi.source/mssql-changes`).
pub struct MsSqlSource {
    descriptor: ComponentDescriptor,
    stream: StreamId,
    graph: String,
    /// The source's port view: the oldest position its subscribers saved and
    /// the reserved number floor.
    progress: SourceProgressView,
    state: Arc<ReaderState>,
    schema_reader: Arc<SchemaReader>,
    /// The source's ordering rule over its CDC positions: subscribers drop
    /// repeats and skip changes a snapshot or catch-up covered by it.
    positions: Arc<InputPositionPolicy>,
    /// Least time between idle progress records.
    idle_progress: Duration,
    receiver: Option<mpsc::Receiver<OutputEnvelope>>,
    shutdown: StopSignal,
    pause: PauseControl,
    worker: Option<JoinHandle<Result<()>>>,
    cleanup_required: bool,
    /// The bound identity's on-demand credentials, which renew an
    /// identity-bound activation's credentials when it reconnects.
    renewal: Option<Arc<dyn CredentialRenewal>>,
}

impl MsSqlSource {
    pub(crate) fn ports() -> Vec<PortDescriptor> {
        vec![PortDescriptor::new(
            PortId::output(),
            PortDirection::Output,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )]
    }

    /// Returns the descriptor of a source with `id`.
    ///
    /// # Errors
    ///
    /// Returns an error if the descriptor is invalid.
    pub fn describe(id: ComponentId) -> Result<ComponentDescriptor> {
        Ok(ComponentDescriptor::try_new(id, Self::ports())?)
    }

    /// Creates the source from its configuration alone; no I/O.
    pub fn new(
        id: ComponentId,
        config: MsSqlSourceConfig,
        progress: SourceProgressView,
        identity_bound: bool,
        connectors: ConnectorFactory,
    ) -> Result<Self> {
        config.validate()?;
        config.settings.validate_credentials(identity_bound)?;
        let state = Arc::new(ReaderState {
            shared: Arc::new(Shared {
                settings: RwLock::new(config.settings),
                sequence: Default::default(),
            }),
            connectors,
            authentication: Arc::new(Mutex::new(None)),
            identity: Mutex::new(None),
            identity_bound,
        });
        let positions = Arc::new(InputPositionPolicy::new(
            SourceProgressKey::Source(id.clone()),
            Arc::new(CursorComparator),
        ));
        Ok(Self {
            positions,
            descriptor: Self::describe(id)?,
            stream: StreamId::try_new(config.stream)?,
            graph: progress.graph_id().to_owned(),
            progress,
            schema_reader: Arc::new(SchemaReader(Arc::downgrade(&state))),
            state,
            idle_progress: crate::worker::IDLE_PROGRESS,
            receiver: None,
            shutdown: StopSignal::default(),
            pause: PauseControl::new(),
            worker: None,
            cleanup_required: false,
            renewal: None,
        })
    }

    /// Renews the credentials of an identity-bound activation through
    /// `renewal`, the bound identity's on-demand credentials, before each
    /// reconnection (`crate::credentials`).
    #[must_use]
    pub fn with_credential_renewal(mut self, renewal: Arc<dyn CredentialRenewal>) -> Self {
        self.renewal = Some(renewal);
        self
    }

    fn settings(&self) -> Result<CdcSettings> {
        self.state.shared.settings()
    }

    /// The credentials the source's current activation connects with, for
    /// its paired bootstrap providers: the activation identity's when one is
    /// bound (never falling back to literals), renewed first when they are
    /// due, else the literal credentials.
    pub(crate) fn credential_source(
        &self,
    ) -> drasi_mssql_common::capture::provider::CredentialSource {
        let state = self.state.clone();
        Arc::new(move || {
            let state = state.clone();
            Box::pin(async move {
                let settings = state.shared.settings()?;
                state.connection_authentication(&settings).await
            })
        })
    }

    fn source_config(&self) -> Result<MsSqlSourceConfig> {
        Ok(MsSqlSourceConfig {
            stream: self.stream.as_str().to_owned(),
            settings: self.settings()?,
        })
    }

    /// The authentication for an activation: provider credentials when an
    /// identity is bound (never falling back to literals), else the literal
    /// SQL credentials. A token is a Microsoft Entra ID access token.
    fn authentication(
        &self,
        settings: &CdcSettings,
        credentials: Option<Credentials>,
    ) -> Result<Authentication> {
        match credentials {
            Some(credentials) => {
                ensure!(
                    self.state.identity_bound,
                    "SQL Server activation credentials were not bound by the host"
                );
                provider_authentication(credentials)
            }
            None => {
                ensure!(
                    !self.state.identity_bound,
                    "a provider-bound SQL Server source cannot fall back to literal credentials"
                );
                Ok(settings.literal_authentication())
            }
        }
    }

    /// Waits for the progress owner, connects, reads the catalog, checks the
    /// owner's committed cursor and builds the worker. Bounded by the caller.
    async fn open(
        &mut self,
        settings: CdcSettings,
        authentication: &Authentication,
        identity: Option<Arc<ActivationIdentity>>,
    ) -> Result<Worker> {
        let snapshot = self.progress.wait_ready().await?;
        let progress = self.progress.subscribe()?;
        let mut committed_progress =
            CommittedProgress::new(self.descriptor.id().clone(), self.stream.clone());
        let reading = committed_progress.observe(&snapshot)?;
        self.state
            .shared
            .sequence
            .fetch_max(reading.sequence, Ordering::AcqRel);
        let mut connector = (self.state.connectors)(&settings, authentication);
        let mut session = connector.connect().await?;
        if let Some(identity) = identity {
            connector = Arc::new(RenewingConnector::new(
                settings.clone(),
                self.state.connectors.clone(),
                identity,
                connector,
            ));
        }
        let poller =
            Poller::open(session.as_mut(), &settings, self.descriptor.id().as_str()).await?;
        // The source resumes at the owner's committed cursor. An owner without
        // one resolves an origin: `current` is committed by the owner before
        // any change is published, while `beginning` is the retained minimum
        // and needs no record.
        let (cursor, origin) = match reading.committed {
            Some(committed) => {
                poller.check_binding(&committed)?;
                (Some(committed), None)
            }
            None => {
                let origin = poller.origin(session.as_mut(), &settings).await?;
                (origin.clone(), origin)
            }
        };
        let mut queue = VecDeque::new();
        if let Some(origin) = origin {
            queue.push_back(Output::Progress(origin));
        }
        Ok(Worker {
            source: self.descriptor.id().clone(),
            stream: self.stream.clone(),
            connector,
            session: Some(session),
            poller,
            shared: self.state.shared.clone(),
            progress,
            committed_progress,
            holding: !queue.is_empty(),
            emitted: cursor.clone(),
            cursor,
            queue,
            last_emission: Instant::now(),
            idle_progress: self.idle_progress,
            pause: self.pause.gate(),
            shutdown: self.shutdown.arm(),
            port: PortId::try_new("out")?,
        })
    }

    async fn start_activation(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.cleanup_required || self.worker.is_some() {
            return Err(anyhow::anyhow!(
                "SQL Server source requires a completed stop before it starts again"
            )
            .into());
        }
        let settings = self.settings()?;
        let credentials = ctx.take_credentials();
        let identity = match (&self.renewal, &credentials) {
            (Some(renewal), Some(credentials)) => Some(Arc::new(ActivationIdentity::new(
                renewal.clone(),
                self.state.authentication.clone(),
                renew_at_ms(credentials),
            ))),
            _ => None,
        };
        let authentication = self.authentication(&settings, credentials)?;
        settings
            .connection()
            .warn_about_transport("SQL Server source");
        // A failed start keeps this guard: the host stops the component
        // before another start, as for any partial activation.
        self.cleanup_required = true;
        let opened = ctx
            .scope()
            .run(self.open(settings.clone(), &authentication, identity.clone()))
            .await;
        let mut worker = opened.map_err(lifecycle_error)?;
        *self
            .state
            .authentication
            .lock_checked("SQL Server credential")
            .map_err(anyhow::Error::from)? = Some(authentication);
        *self
            .state
            .identity
            .lock_checked("SQL Server activation identity")
            .map_err(anyhow::Error::from)? = identity;
        let (sender, receiver) = mpsc::channel(1);
        self.receiver = Some(receiver);
        self.pause.resume();
        let close_timeout = settings.command_timeout().min(CLOSE_TIMEOUT);
        own_component_worker(&mut self.worker, async move {
            let result = worker.run(sender).await;
            match &result {
                Ok(()) => worker.close(close_timeout).await,
                Err(error) => log::error!("SQL Server source stopped: {error:#}"),
            }
            result
        })
        .map_err(anyhow::Error::from)?;
        Ok(())
    }

    async fn pause_activation(&mut self, ctx: &PauseContext) -> LifecycleResult {
        if self.worker.is_none() {
            return Ok(());
        }
        self.pause
            .pause(ctx.deadline(), ctx.cancellation())
            .await
            .map_err(|error| {
                if error.is_retryable() {
                    LifecycleError::retryable(error.into_source().context(
                        "SQL Server could not finish its in-flight page before the pause deadline",
                    ))
                } else {
                    error
                }
            })
    }

    async fn stop_activation(&mut self, ctx: &StopContext) -> LifecycleResult {
        let mode = self.shutdown.stop(ctx.mode());
        let timeout = ctx.deadline().map_or(
            self.settings()?.command_timeout().saturating_mul(2),
            |deadline| deadline.saturating_duration_since(Instant::now()),
        );
        let joined = if mode == Shutdown::Abort {
            cancel_owned_worker(&mut self.worker, timeout).await
        } else {
            join_owned_worker_gracefully(&mut self.worker, timeout).await
        };
        match joined {
            // A polling failure was already reported through `next`.
            Ok(WorkerCompletion::Completed(Err(error))) => {
                log::debug!("SQL Server worker had already failed: {error:#}");
            }
            Ok(_) => {}
            Err(error @ WorkerCleanupError::TimedOut { .. }) => {
                return Err(anyhow::Error::new(error)
                    .context(
                        "the SQL Server worker did not stop within the deadline; its in-flight \
                         query is still owned and a later stop completes it",
                    )
                    .into())
            }
            // The SDK reported the panic to the graph when it happened.
            Err(WorkerCleanupError::Join(error)) if error.is_panic() => {
                log::debug!("SQL Server worker had already panicked: {error}");
            }
            Err(error) => return Err(anyhow::Error::from(error).into()),
        }
        self.receiver = None;
        self.cleanup_required = false;
        // The on-demand service closes with the activation; later
        // connections reuse its last credentials.
        *self
            .state
            .identity
            .lock_checked("SQL Server activation identity")
            .map_err(anyhow::Error::from)? = None;
        Ok(())
    }

    async fn erase(&mut self, ctx: &DisposeContext) -> Result<()> {
        let settings = self.settings()?;
        let Some(barrier) = settings.barrier()? else {
            log::debug!("SQL Server source owns no barrier markers; nothing to erase");
            return Ok(());
        };
        // The host resolves credentials anew for an erasing dispose, so a
        // source reconstructed after a restart erases without starting.
        let authentication = match ctx.credentials().cloned() {
            Some(credentials) => self.authentication(&settings, Some(credentials)),
            None => self.state.authentication(&settings),
        }
        .with_context(|| {
            format!(
                "erasing this source's barrier markers needs credentials; delete them manually \
                 with DELETE FROM {} WHERE UPPER(LEFT(CONVERT(char(36), token), 18)) = '{}'",
                barrier.sql(),
                markers::marker_prefix(&self.graph, self.descriptor.id().as_str())
            )
        })?;
        let prefix = markers::marker_prefix(&self.graph, self.descriptor.id().as_str());
        let connector = (self.state.connectors)(&settings, &authentication);
        let erased = ctx
            .scope()
            .run(async {
                let mut session = connector.connect().await?;
                let erased = session.erase_markers(&barrier, &prefix).await?;
                let _ = tokio::time::timeout(CLOSE_TIMEOUT, session.close()).await;
                anyhow::Ok(erased)
            })
            .await?;
        log::info!(
            "SQL Server source erased {erased} orphaned barrier marker(s) from {}",
            barrier.sql()
        );
        Ok(())
    }

    fn live_assessment(&self, request: &UpdateRequest) -> Result<Assessment> {
        let (current, proposed) = management::configurations(request)?;
        Ok(management::plan(&current, &proposed))
    }

    #[cfg(test)]
    pub(crate) fn set_idle_progress(&mut self, interval: Duration) {
        self.idle_progress = interval;
    }

    #[cfg(test)]
    pub(crate) fn sequence(&self) -> u64 {
        self.state.shared.sequence.load(Ordering::Acquire)
    }
}

/// Classifies a start failure: cancelled or past the deadline
/// ([`drasi_plugin_sdk::contracts::component::lifecycle::Interrupted`]) as
/// classified; retryable when transient; otherwise terminal.
fn lifecycle_error(error: anyhow::Error) -> LifecycleError {
    if is_transient(&error) {
        LifecycleError::retryable(error)
    } else {
        error.into()
    }
}

#[async_trait]
impl PluginComponent for MsSqlSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        self.source_config()?.to_value()
    }
    fn input_position_policy(&self) -> Option<Arc<InputPositionPolicy>> {
        Some(self.positions.clone())
    }
    /// Does nothing: construction validated the configuration, and no
    /// connection is opened.
    async fn initialize(&mut self, _ctx: &InitializeContext) -> LifecycleResult {
        Ok(())
    }
    /// Waits for the progress owner, connects, reads and checks the catalog
    /// and the committed cursor, then starts the worker, all within the
    /// host's deadline and abandoned on cancellation.
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        self.start_activation(ctx).await
    }
    /// Stops at the next page boundary: an in-flight query finishes, queued
    /// changes are held, nothing more is read or emitted. Returns once the
    /// worker acknowledges, within the deadline.
    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        self.pause_activation(ctx).await
    }
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        self.pause.resume();
        Ok(())
    }
    /// Abandons a query in flight at once and drops its connection; `Drain`
    /// closes an idle session gracefully, `Abort` cancels the worker. Both
    /// honour the deadline and keep ownership of an unfinished worker, so a
    /// later stop completes it.
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        self.stop_activation(ctx).await
    }
    /// Under `Erase`, deletes this source's orphaned barrier markers,
    /// idempotently; without `barrierTable` it owns nothing and succeeds.
    /// Connects with the dispose's freshly resolved activation credentials when
    /// the host supplies them, so a source that never started in this process
    /// can still erase.
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult {
        if ctx.erases_owned_state() {
            self.erase(ctx).await.map_err(lifecycle_error)?;
        }
        Ok(())
    }
}

#[async_trait]
impl PluginManagement for MsSqlSource {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        self.live_assessment(request)
    }

    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        let (current, proposed) =
            management::configurations(&update.request).map_err(ApplyError::refused)?;
        let assessment = update_planning::confirm_update(
            update,
            "source",
            current == self.source_config().map_err(ApplyError::refused)?,
            || {
                self.live_assessment(&update.request)
                    .map_err(ApplyError::refused)
            },
        )?;
        proposed.validate().map_err(ApplyError::refused)?;
        proposed
            .settings
            .validate_credentials(self.state.identity_bound)
            .map_err(ApplyError::refused)?;
        match update_planning::instance_boundary(
            ctx.boundary(),
            "source",
            self.worker.is_some(),
            self.pause.is_paused(),
        )? {
            InstanceBoundary::Pause => {
                if !assessment.preserves_at(UpdateBoundary::Pause) {
                    return Err(ApplyError::refused(
                        "only pollIntervalMs, maxRows, maxBytes and reconnectBudgetMs change in place",
                    ));
                }
            }
            InstanceBoundary::Stop => {}
        }
        *self
            .state
            .shared
            .settings
            .write_checked("SQL Server settings")
            .map_err(|poisoned| ApplyError::refused(poisoned.to_string()))? = proposed.settings;
        Ok(())
    }
}

#[async_trait]
impl PluginSource for MsSqlSource {
    fn source_schema_reader(&self) -> Option<Arc<dyn SourceSchemaReader>> {
        Some(self.schema_reader.clone())
    }
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.progress.clone())
    }
    /// Returns the replay retention the source claims: across a process restart
    /// only. CDC
    /// change tables survive power loss, but the cleanup job purges them by
    /// age, so the source cannot promise a stronger replay. A fresh owner's
    /// origin is committed before any change is published.
    fn replay_retention(&self) -> Option<(StorageDurability, ComponentId)> {
        Some((
            StorageDurability::LOCAL_PROCESS_RESTART,
            self.progress.component_id().clone(),
        ))
    }
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        let receiver = self
            .receiver
            .as_mut()
            .context("SQL Server source is not running")?;
        if let Some(envelope) = receiver.recv().await {
            return Ok(Some(envelope));
        }
        let timeout = self.settings()?.command_timeout();
        match join_owned_worker(&mut self.worker, timeout).await {
            Ok(WorkerCompletion::Completed(Err(error))) => Err(error),
            // The same retryable activation failure the SDK reports for the
            // panic, whichever the graph observes first.
            Err(WorkerCleanupError::Join(error)) if error.is_panic() => {
                Err(LifecycleError::retryable(anyhow::anyhow!(
                    "SQL Server polling worker panicked: {error}"
                ))
                .into())
            }
            Err(error) => Err(error.into()),
            Ok(_) => bail!("SQL Server polling ended; stop and restart the source"),
        }
    }
}

/// Describes the selected tables on demand, with the source's current
/// settings and credentials. Fenced once the source is dropped.
struct SchemaReader(Weak<ReaderState>);

#[async_trait]
impl SourceSchemaReader for SchemaReader {
    async fn describe_schema(&self) -> Result<Option<SourceSchema>> {
        let state = self
            .0
            .upgrade()
            .context("SQL Server schema reader belongs to a retired source")?;
        let settings = state.shared.settings()?;
        let authentication = state.connection_authentication(&settings).await?;
        let connector = (state.connectors)(&settings, &authentication);
        drop(state);
        let timeout = settings
            .connect_timeout()
            .saturating_add(settings.command_timeout().saturating_mul(4));
        let schema = tokio::time::timeout(timeout, async {
            let mut session = connector.connect().await?;
            let schema = capture::describe_schema(session.as_mut(), &settings).await?;
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, session.close()).await;
            Ok::<_, anyhow::Error>(schema)
        })
        .await
        .map_err(|_| anyhow::anyhow!("SQL Server schema discovery timed out"))??;
        Ok(Some(schema))
    }
}

impl Drop for MsSqlSource {
    fn drop(&mut self) {
        self.shutdown.stop(Shutdown::Abort);
        if let Some(worker) = &self.worker {
            worker.abort();
            log::warn!("SQL Server source dropped without awaited worker cleanup");
        }
    }
}

#[cfg(test)]
mod tests;
