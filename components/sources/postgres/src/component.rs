// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The PostgreSQL source component: construction, lifecycle and
//! management. Replication itself runs in [`crate::worker`].

use crate::changes::ChangeEmission;
use crate::config::{Mode, PostgresSourceConfig};
use crate::management;
use crate::transactions::TransactionEmission;
use crate::worker::{decoder_resume, Emission, Worker, WorkerProgress};
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::runtime::pause::{PauseControl, PauseGate};
use drasi_plugin_sdk::contracts::sync::RwLockExt;
use drasi_plugin_sdk::contracts::{
    runtime::workers::{
        cancel_owned_worker, join_owned_worker, own_component_worker, Shutdown, StopSignal,
        WorkerCleanupError, WorkerCompletion,
    },
    ComponentDescriptor, ComponentId, GraphChangeCodec, OutputEnvelope, PipeRequirements,
    PortDescriptor, PortDirection, PortId, SourceProgressSnapshot, SourceProgressView,
    SourceSchemaReader, SourceTransactionCodec, StreamId,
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
use drasi_postgres_common::capture::changes::{
    change_checkpoint, change_live_config, change_position,
};
use drasi_postgres_common::{
    capture::{
        checkpoint, connect, drop_owned_slots, ensure_retained, ensure_slot, live_config,
        read_position, schema::describe_schema, slot_positions, source_binding, start_streaming,
        validate_retention, Connection, PostgresTransactionConfig, Transactions,
    },
    pgoutput::PgOutputDecoder,
};
use std::{
    collections::VecDeque,
    marker::PhantomData,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle, time::Instant};

/// The source's mode, with what only that mode has.
enum SourceMode {
    /// Whole commits, ordered by the commit stream itself.
    Transactions,
    /// One envelope per row change, ordered by this source's positions.
    Changes {
        positions: Arc<drasi_plugin_sdk::contracts::InputPositionPolicy>,
    },
}

impl SourceMode {
    fn mode(&self) -> Mode {
        match self {
            Self::Transactions => Mode::Transactions,
            Self::Changes { .. } => Mode::Changes,
        }
    }
}

/// The kind a [`PostgresSource`] implements.
pub trait PostgresKind: sealed::Sealed + Send + Sync + 'static {
    /// The factory mode of this kind.
    const MODE: Mode;
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::kinds::Transactions {}
    impl Sealed for super::kinds::Changes {}
}

/// The two kinds, as type parameters of [`PostgresSource`].
pub mod kinds {
    /// `drasi.source/postgres-transactions`: whole commits.
    pub enum Transactions {}
    /// `drasi.source/postgres-changes`: one envelope per row change.
    pub enum Changes {}
}

impl PostgresKind for kinds::Transactions {
    const MODE: Mode = Mode::Transactions;
}

impl PostgresKind for kinds::Changes {
    const MODE: Mode = Mode::Changes;
}

/// The `drasi.source/postgres-transactions` source: whole commits.
pub type PostgresTransactionsSource = PostgresSource<kinds::Transactions>;
/// The `drasi.source/postgres-changes` source: one envelope per row change.
pub type PostgresChangesSource = PostgresSource<kinds::Changes>;

/// Owns replication for one kind ([`PostgresTransactionsSource`] or
/// [`PostgresChangesSource`]). Upstream feedback follows the bound progress
/// owner's actual handled progress.
pub struct PostgresSource<K: PostgresKind> {
    descriptor: ComponentDescriptor,
    mode: SourceMode,
    stream: StreamId,
    /// The resolved runtime configuration (managed slot bound to this
    /// source). Its serialized form is the accepted configuration.
    config: PostgresTransactionConfig,
    /// The configuration the current activation connects with: `config`
    /// with the host's activation credentials, shared with the schema
    /// reader. Credentials never outlive the activation.
    activation: Arc<std::sync::RwLock<PostgresTransactionConfig>>,
    progress: SourceProgressView,
    coordinated_snapshot: bool,
    persistent: bool,
    receiver: Option<mpsc::Receiver<OutputEnvelope>>,
    /// Started without a subscriber's snapshot boundary: the source opens
    /// replication once a subscriber completes one ([`Self::unpark`]).
    parked: bool,
    shutdown: StopSignal,
    pause: PauseControl,
    worker: Option<JoinHandle<Result<()>>>,
    cleanup_required: bool,
    transport_sequence: Arc<AtomicU64>,
    /// `reconnectBudgetMs`, shared with the running worker so an in-place
    /// update applies to the next transport failure.
    reconnect_budget_ms: Arc<AtomicU64>,
    /// Least quiet time before a progress record.
    idle_progress: Duration,
    /// What the running worker emitted and the main slot, shared with the
    /// paired providers of the coordinator that constructed this source.
    shared: Arc<crate::live::Shared>,
    kind: PhantomData<K>,
}

impl PostgresTransactionsSource {
    /// Creates a whole-commit source (`drasi.source/postgres-transactions`) with
    /// query-owned progress.
    pub fn new(
        id: ComponentId,
        stream: StreamId,
        config: PostgresTransactionConfig,
        progress: SourceProgressView,
        coordinated_snapshot: bool,
    ) -> Result<Self> {
        Self::build(id, stream, config, progress, coordinated_snapshot, true)
    }

    pub(crate) fn ports() -> Vec<PortDescriptor> {
        vec![PortDescriptor::new(
            PortId::output(),
            PortDirection::Output,
            SourceTransactionCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )]
    }
}

impl PostgresChangesSource {
    /// Creates a change source (`drasi.source/postgres-changes`): one envelope per
    /// row change.
    pub fn new(
        id: ComponentId,
        stream: StreamId,
        config: PostgresTransactionConfig,
        progress: SourceProgressView,
        coordinated_snapshot: bool,
        persistent: bool,
    ) -> Result<Self> {
        Self::build(
            id,
            stream,
            config,
            progress,
            coordinated_snapshot,
            persistent,
        )
    }

    pub(crate) fn ports() -> Vec<PortDescriptor> {
        vec![PortDescriptor::new(
            PortId::output(),
            PortDirection::Output,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )]
    }
}

impl<K: PostgresKind> PostgresSource<K> {
    fn build(
        id: ComponentId,
        stream: StreamId,
        mut config: PostgresTransactionConfig,
        progress: SourceProgressView,
        coordinated_snapshot: bool,
        persistent: bool,
    ) -> Result<Self> {
        config.resolve(progress.graph_id(), &id)?;
        let source = PostgresSourceConfig {
            mode: K::MODE,
            stream: stream.as_str().to_owned(),
            coordinated_snapshot,
            persistent,
            settings: config.clone(),
        };
        source.validate()?;
        if coordinated_snapshot {
            config.validate_coordinated()?;
        } else {
            config.validate()?;
        }
        let mode = match K::MODE {
            Mode::Transactions => SourceMode::Transactions,
            Mode::Changes => SourceMode::Changes {
                positions: crate::changes::position_policy(&id)?,
            },
        };
        Ok(Self {
            descriptor: Self::describe(id)?,
            mode,
            stream,
            activation: Arc::new(std::sync::RwLock::new(config.clone())),
            progress,
            coordinated_snapshot,
            persistent,
            receiver: None,
            parked: false,
            shutdown: StopSignal::default(),
            pause: PauseControl::new(),
            worker: None,
            cleanup_required: false,
            transport_sequence: Arc::new(AtomicU64::new(0)),
            reconnect_budget_ms: Arc::new(AtomicU64::new(config.reconnect_budget_ms)),
            idle_progress: crate::worker::IDLE_PROGRESS,
            config,
            shared: Arc::default(),
            kind: PhantomData,
        })
    }

    /// Shares what the source emits with its coordinator's providers.
    pub(crate) fn with_shared(mut self, shared: Arc<crate::live::Shared>) -> Self {
        self.shared = shared;
        self
    }

    /// The source's activation settings, shared with its paired bootstrap
    /// providers so they connect with the same activation credentials.
    pub(crate) fn activation_handle(&self) -> Arc<std::sync::RwLock<PostgresTransactionConfig>> {
        self.activation.clone()
    }

    /// Returns the descriptor of this kind's source with `id`.
    ///
    /// # Errors
    ///
    /// Returns an error if the descriptor is invalid.
    pub fn describe(id: ComponentId) -> Result<ComponentDescriptor> {
        let ports = match K::MODE {
            Mode::Transactions => PostgresTransactionsSource::ports(),
            Mode::Changes => PostgresChangesSource::ports(),
        };
        Ok(ComponentDescriptor::try_new(id, ports)?)
    }

    fn is_changes(&self) -> bool {
        matches!(self.mode, SourceMode::Changes { .. })
    }

    /// Returns the configuration this activation connects with.
    fn activation_config(&self) -> PostgresTransactionConfig {
        self.activation.read_recover().clone()
    }

    /// Binds the configuration an activation or erasure connects with:
    /// host-supplied credentials replace the configured user and password.
    fn activate(&self, credentials: Option<Credentials>) -> Result<()> {
        let config = match credentials
            .map(Credentials::try_into_auth_pair)
            .transpose()?
        {
            Some((user, password)) => self.config.with_credentials(user, password),
            None => self.config.clone(),
        };
        *self.activation.write_recover() = config;
        Ok(())
    }

    /// Sets the least quiet time before a progress record. The default is
    /// 30 seconds; tests shorten it.
    pub fn set_idle_progress(&mut self, interval: Duration) {
        self.idle_progress = interval;
    }

    fn source_config(&self) -> PostgresSourceConfig {
        PostgresSourceConfig {
            mode: self.mode.mode(),
            stream: self.stream.as_str().to_owned(),
            coordinated_snapshot: self.coordinated_snapshot,
            persistent: self.persistent,
            settings: self.config.clone(),
        }
    }

    fn pause_gate(&self) -> PauseGate {
        self.pause.gate()
    }

    fn transactions(
        &self,
        config: &PostgresTransactionConfig,
        keys: drasi_postgres_common::capture::TableKeys,
        binding: [u8; 32],
        managed_slot: Option<String>,
        resume: u64,
    ) -> Transactions {
        Transactions::new(
            PgOutputDecoder::strict(config.max_protocol_bytes),
            keys,
            self.descriptor.id().clone(),
            binding,
            managed_slot,
            resume,
            !config.tables.is_empty(),
        )
    }

    fn worker(
        &self,
        connection: Connection,
        config: PostgresTransactionConfig,
        transactions: Transactions,
        progress: WorkerProgress,
        confirmed: u64,
        emission: Emission,
    ) -> Worker {
        Worker {
            connection: Some(connection),
            stream: self.stream.clone(),
            transactions,
            progress,
            confirmed,
            next_feedback: Instant::now(),
            emission,
            queue: VecDeque::new(),
            last_emission: Instant::now(),
            idle_progress: self.idle_progress,
            pause: self.pause_gate(),
            reconnect_budget_ms: self.reconnect_budget_ms.clone(),
            config,
            wal_end: 0,
            released: 0,
        }
    }

    async fn prepare(&self, snapshot: Arc<SourceProgressSnapshot>) -> Result<Worker> {
        let base = self.activation_config();
        let committed = if self.is_changes() {
            change_position(&snapshot, self.descriptor.id())?.map(|position| position.managed_slot)
        } else {
            read_position(&snapshot, self.descriptor.id())?.map(|position| position.managed_slot)
        };
        let config = if self.coordinated_snapshot {
            if self.is_changes() {
                change_live_config(&base, &snapshot, self.descriptor.id())?
            } else {
                live_config(&base, &snapshot, self.descriptor.id())?
            }
        } else {
            anyhow::ensure!(
                committed.as_ref().is_none_or(Option::is_none),
                "managed PostgreSQL progress requires coordinated snapshot mode"
            );
            base
        };
        let progress = self.progress.subscribe()?;
        let mut connection = connect(&config).await?;
        ensure_slot(&mut connection, &config, committed.is_none()).await?;
        validate_retention(&mut connection, &config).await?;
        let (keys, binding) =
            source_binding(&mut connection, &config, self.descriptor.id(), &self.stream).await?;
        let change_resume = if self.is_changes() {
            change_checkpoint(&snapshot, self.descriptor.id(), binding)?
        } else {
            None
        };
        self.transport_sequence.fetch_max(
            snapshot
                .transport_sequences
                .get(&self.stream)
                .copied()
                .unwrap_or(0),
            Ordering::Relaxed,
        );
        let (retained, confirmed) = slot_positions(&mut connection, &config).await?;
        // The slot's confirmed position (or startLsn) is server-side state,
        // so a fresh single owner's origin is durable without a record.
        let initial = config.start_lsn()?.unwrap_or(confirmed);
        let viewed = if self.is_changes() {
            change_resume.as_ref().map(|position| position.commit_lsn)
        } else {
            checkpoint(&snapshot, self.descriptor.id(), binding)?
        };
        let resume = viewed.unwrap_or(initial);
        let floor = change_resume
            .as_ref()
            .map_or(resume, |position| position.resume_floor());
        // A slot confirmed beyond the port view released that history while
        // every subscriber was stopped. The slot records the release: the
        // source resumes there, and each subscriber that returns behind it
        // learns its history is gone when its catch-up opens a copy of the
        // slot, so only that subscriber takes a new snapshot or fails.
        let (change_resume, resume, floor) =
            if viewed.is_some() && confirmed > floor && retained <= confirmed {
                log::warn!(
                    "PostgreSQL: the slot confirmed {} beyond the port view's {}; \
                     that history was released while every subscriber was stopped, and \
                     replication resumes there",
                    drasi_postgres_common::connection::format_lsn(confirmed),
                    drasi_postgres_common::connection::format_lsn(floor)
                );
                (None, confirmed, confirmed)
            } else {
                (change_resume, resume, floor)
            };
        ensure_retained(retained, confirmed, resume, floor)?;
        // Partial rows replayed from here report at least what the slot
        // already confirmed, below their commit.
        let feedback = change_resume
            .as_ref()
            .map_or(resume, |position| position.feedback_lsn())
            .max(confirmed.min(floor));
        start_streaming(&mut connection, &config, resume).await?;
        let partial = change_resume
            .as_ref()
            .is_some_and(|position| !position.complete());
        let managed_slot = self
            .coordinated_snapshot
            .then(|| config.slot_name().to_owned());
        let transactions = self.transactions(
            &config,
            keys,
            binding,
            managed_slot,
            decoder_resume(resume, partial)?,
        );
        if self.coordinated_snapshot {
            let mut main = self.shared.main.lock().await;
            if main.is_none() {
                *main = Some(config.slot_name().to_owned());
            }
        }
        let resumed = change_resume.clone();
        let emission = if self.is_changes() {
            Emission::Changes(
                ChangeEmission::new(
                    self.stream.clone(),
                    change_resume,
                    snapshot
                        .checkpoints
                        .get(&drasi_plugin_sdk::contracts::SourceProgressKey::Stream(
                            self.stream.clone(),
                        ))
                        .map_or(0, |reserved| reserved.sequence)
                        .max(
                            snapshot
                                .transport_sequences
                                .get(&self.stream)
                                .copied()
                                .unwrap_or(0),
                        ),
                    feedback,
                    self.transport_sequence.clone(),
                    config.transactions(),
                )
                .with_live(self.shared.clone()),
            )
        } else {
            Emission::Transactions(
                TransactionEmission::new(
                    self.descriptor.id().clone(),
                    self.stream.clone(),
                    config.transactions(),
                    self.transport_sequence.clone(),
                )
                .with_live(self.shared.clone()),
            )
        };
        match &emission {
            Emission::Changes(rows) => self.shared.start(resumed, resume, rows.sequence()),
            Emission::Transactions(_) => self.shared.start(None, resume, resume),
        }
        let progress = WorkerProgress {
            updates: progress,
            generation: snapshot.reset_generation,
        };
        Ok(self.worker(
            connection,
            config,
            transactions,
            progress,
            feedback,
            emission,
        ))
    }

    /// Reads the source's progress, then opens replication. A coordinated
    /// source starts at a subscriber's snapshot handover, so it waits for the
    /// first completed snapshot; afterwards its progress records one. Once
    /// no subscriber holds its history (every one stopped or failed), none
    /// may ever complete a snapshot, so the start does not wait for one: it
    /// returns `None`, and the source opens replication when a subscriber
    /// completes one ([`Self::unpark`]). Only the connection phase is bounded
    /// by `ioTimeoutMs`: the wait can include a long coordinated snapshot,
    /// bounded only by the host's deadline.
    async fn open(&self) -> Result<Option<Worker>> {
        let io = self.config.timeout();
        let coordinated = self.coordinated_snapshot;
        let snapshot = self
            .progress
            .wait_for(|snapshot| {
                snapshot.ready
                    && (!coordinated || snapshot.bootstrap_complete || snapshot.history_unheld)
            })
            .await?;
        if coordinated && !snapshot.bootstrap_complete {
            return Ok(None);
        }
        Ok(Some(within(io, self.prepare(snapshot)).await?))
    }

    /// Opens replication for a parked source once a subscriber's snapshot
    /// gives its port view a boundary. Nothing is emitted before it.
    async fn unpark(&mut self) -> Result<()> {
        let snapshot = self
            .progress
            .wait_for(|snapshot| snapshot.ready && snapshot.bootstrap_complete)
            .await?;
        let worker = within(self.config.timeout(), self.prepare(snapshot)).await?;
        self.parked = false;
        log::info!("PostgreSQL source opens replication from a subscriber's snapshot");
        self.launch(worker)
    }

    async fn start_activation(&mut self, ctx: &mut StartContext) -> Result<()> {
        anyhow::ensure!(
            !self.cleanup_required,
            "PostgreSQL source requires awaited cleanup before restart"
        );
        self.activate(ctx.take_credentials())?;
        self.cleanup_required = true;
        let opened = ctx.scope().run(self.open()).await;
        // A failed start keeps the cleanup guard: the host stops the
        // component before another start, as for any partial activation.
        let opened = opened?;
        self.pause.resume();
        match opened {
            Some(worker) => self.launch(worker),
            None => {
                // Its subscribers fail or reset on their own; the source
                // streams once one of them completes a new snapshot.
                log::warn!(
                    "PostgreSQL source has no subscriber holding its history; it starts and \
                     waits for a subscriber's new snapshot"
                );
                self.parked = true;
                Ok(())
            }
        }
    }

    /// Spawns the replication worker of a started activation.
    fn launch(&mut self, mut worker: Worker) -> Result<()> {
        let (sender, receiver) = mpsc::channel(1);
        self.receiver = Some(receiver);
        let mut shutdown = self.shutdown.arm();
        own_component_worker(&mut self.worker, async move {
            let stopped = tokio::select! {
                biased;
                mode = shutdown.requested() => Ok(mode == Shutdown::Drain),
                result = worker.run(sender) => Err(result),
            };
            let result = match stopped {
                Ok(drain) => {
                    if drain {
                        worker.drain().await;
                    }
                    Ok(())
                }
                Err(result) => result,
            };
            // The worker's pause gate drops with it, so a pending pause
            // settles: nothing is read or emitted after exit.
            drop(worker);
            if let Err(error) = &result {
                log::error!("PostgreSQL replication stopped: {error:#}");
            }
            result
        })?;
        Ok(())
    }

    async fn stop_activation(&mut self, ctx: &StopContext) -> Result<()> {
        let mode = self.shutdown.stop(ctx.mode());
        let timeout = ctx.deadline().map_or(self.config.timeout(), |deadline| {
            deadline.saturating_duration_since(Instant::now())
        });
        let joined = if mode == Shutdown::Abort {
            cancel_owned_worker(&mut self.worker, timeout).await
        } else {
            join_owned_worker(&mut self.worker, timeout).await
        };
        match joined {
            // An earlier replication failure was already reported through
            // `next`; stopping after it succeeds.
            Ok(WorkerCompletion::Completed(Err(error))) => {
                log::debug!("PostgreSQL worker had already failed: {error:#}");
            }
            Ok(_) => {}
            Err(error @ WorkerCleanupError::TimedOut { .. }) => {
                return Err(anyhow::Error::new(error)
                    .context("PostgreSQL replication did not stop within its deadline"))
            }
            // The SDK reported the panic to the graph when it happened.
            Err(WorkerCleanupError::Join(error)) if error.is_panic() => {
                log::debug!("PostgreSQL worker had already panicked: {error}");
            }
            Err(error) => return Err(error.into()),
        }
        self.receiver = None;
        self.parked = false;
        self.cleanup_required = false;
        self.shared.stop();
        // The activation's credentials end with it.
        self.activate(None)
    }

    async fn pause_activation(&mut self, ctx: &PauseContext) -> LifecycleResult {
        if self.worker.is_none() {
            return Ok(());
        }
        let deadline = ctx
            .deadline()
            .unwrap_or_else(|| Instant::now() + self.config.timeout());
        self.pause
            .pause(Some(deadline), ctx.cancellation())
            .await
            .map_err(|error| {
                if error.is_retryable() {
                    LifecycleError::retryable(error.into_source().context(
                        "PostgreSQL could not reach a transaction boundary before the pause deadline",
                    ))
                } else {
                    error
                }
            })
    }

    /// Returns whether the host's progress shows no committed cursor for this source.
    fn uncommitted(&self) -> bool {
        self.progress.snapshot().is_ok_and(|snapshot| {
            if self.is_changes() {
                change_position(&snapshot, self.descriptor.id()).is_ok_and(|p| p.is_none())
            } else {
                read_position(&snapshot, self.descriptor.id()).is_ok_and(|p| p.is_none())
            }
        })
    }

    fn live_assessment(&self, request: &UpdateRequest) -> Result<Assessment> {
        let (current, proposed) = management::configurations(self.mode.mode(), request)?;
        Ok(management::plan(&current, &proposed, self.uncommitted()))
    }
}

/// Bounds connection setup by `ioTimeoutMs`.
async fn within(
    io: std::time::Duration,
    future: impl std::future::Future<Output = Result<Worker>>,
) -> Result<Worker> {
    tokio::time::timeout(io, future)
        .await
        .context("PostgreSQL connection setup exceeded ioTimeoutMs")?
}

#[async_trait]
impl<K: PostgresKind> PluginComponent for PostgresSource<K> {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        self.source_config().to_value()
    }
    /// Returns the changes kind's ordering rule; whole transactions declare none.
    fn input_position_policy(
        &self,
    ) -> Option<Arc<drasi_plugin_sdk::contracts::InputPositionPolicy>> {
        match &self.mode {
            SourceMode::Transactions => None,
            SourceMode::Changes { positions } => Some(positions.clone()),
        }
    }
    /// Does nothing: construction validated the configuration, and no
    /// connection is opened.
    async fn initialize(&mut self, _ctx: &InitializeContext) -> LifecycleResult {
        Ok(())
    }
    /// Opens replication within the deadline and the configured I/O timeout,
    /// honouring cancellation. Host-supplied activation credentials replace
    /// the configured user and password for this activation.
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        Ok(self.start_activation(ctx).await?)
    }
    /// Stops reading and emitting at the next transaction boundary while
    /// standby feedback continues, so the server keeps the connection. An
    /// open transaction is assembled first; it is held, not emitted.
    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        self.pause_activation(ctx).await
    }
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        self.pause.resume();
        Ok(())
    }
    /// `Drain` sends final feedback at the committed cursor and closes the
    /// replication protocol; `Abort` drops the connection. Both honour the
    /// deadline and keep ownership on timeout.
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        Ok(self.stop_activation(ctx).await?)
    }
    /// Under `Erase`, drops every slot this source owns (managed ownership
    /// only): its live slot and any coordinated snapshot slots. External
    /// slots are never touched. Idempotent; refuses while an owned slot is
    /// active. Connects with the dispose's activation credentials, so a
    /// source reconstructed after a restart erases without starting, and
    /// honours the dispose's deadline and cancellation.
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult {
        if ctx.erases_owned_state() {
            let config = match ctx.credentials().cloned() {
                Some(credentials) => {
                    let (user, password) = credentials.try_into_auth_pair()?;
                    self.config.with_credentials(user, password)
                }
                None => self.config.clone(),
            };
            let dropped = ctx
                .scope()
                .run(async {
                    tokio::time::timeout(
                        config.timeout().saturating_mul(2),
                        drop_owned_slots(&config),
                    )
                    .await
                    .context("PostgreSQL slot removal timed out")?
                })
                .await?;
            if !dropped.is_empty() {
                log::info!("Erased PostgreSQL slots {}", dropped.join(", "));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl<K: PostgresKind> PluginManagement for PostgresSource<K> {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        self.live_assessment(request)
    }

    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        let (current, proposed) = management::configurations(self.mode.mode(), &update.request)
            .map_err(ApplyError::refused)?;
        let unchanged = current.to_value().map_err(ApplyError::refused)?
            == self
                .source_config()
                .to_value()
                .map_err(ApplyError::refused)?;
        let assessment = update_planning::confirm_update(update, "source", unchanged, || {
            self.live_assessment(&update.request)
                .map_err(ApplyError::refused)
        })?;
        let mut settings = proposed.settings;
        // The proposed settings name managed slots of the instance the
        // source runs in, as at creation.
        let instance = update
            .request
            .proposed
            .scope
            .as_ref()
            .map(|scope| scope.instance_id.as_str())
            .ok_or_else(|| ApplyError::refused("PostgreSQL sources require graph scope"))?;
        settings
            .bind_instance(instance)
            .map_err(ApplyError::refused)?;
        settings
            .resolve(self.progress.graph_id(), self.descriptor.id())
            .map_err(ApplyError::refused)?;
        settings.validate().map_err(ApplyError::refused)?;
        match update_planning::instance_boundary(
            ctx.boundary(),
            "source",
            self.worker.is_some(),
            self.pause.is_paused(),
        )? {
            InstanceBoundary::Pause => {
                if !assessment.preserves_at(UpdateBoundary::Pause) {
                    return Err(ApplyError::refused(
                        "only reconnectBudgetMs can change in place",
                    ));
                }
                self.reconnect_budget_ms
                    .store(settings.reconnect_budget_ms, Ordering::Relaxed);
            }
            InstanceBoundary::Stop => {
                self.reconnect_budget_ms
                    .store(settings.reconnect_budget_ms, Ordering::Relaxed);
            }
        }
        self.config = settings;
        if self.worker.is_none() {
            self.activate(None).map_err(ApplyError::refused)?;
        }
        Ok(())
    }
}

#[async_trait]
impl<K: PostgresKind> PluginSource for PostgresSource<K> {
    fn source_schema_reader(&self) -> Option<Arc<dyn SourceSchemaReader>> {
        Some(Arc::new(SchemaReader(self.activation.clone())))
    }
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.progress.clone())
    }
    fn replay_retention(&self) -> Option<(StorageDurability, ComponentId)> {
        if self.is_changes() && !self.persistent {
            return None;
        }
        Some((
            StorageDurability::LOCAL_PROCESS_RESTART,
            self.progress.component_id().clone(),
        ))
    }
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        if self.parked {
            self.unpark().await?;
        }
        let receiver = self
            .receiver
            .as_mut()
            .context("PostgreSQL source is not running")?;
        if let Some(envelope) = receiver.recv().await {
            return Ok(Some(envelope));
        }
        match join_owned_worker(&mut self.worker, self.config.timeout()).await {
            Ok(WorkerCompletion::Completed(Err(error))) => Err(error),
            // The same retryable activation failure the SDK reports for the
            // panic, whichever the graph observes first.
            Err(WorkerCleanupError::Join(error)) if error.is_panic() => Err(
                drasi_plugin_sdk::lifecycle::LifecycleError::retryable(anyhow::anyhow!(
                    "PostgreSQL replication worker panicked: {error}"
                ))
                .into(),
            ),
            Err(error) => Err(error.into()),
            Ok(_) => anyhow::bail!("PostgreSQL replication ended; stop and restart the source"),
        }
    }
}

/// Describes the selected publication tables on demand, with the current
/// activation's configuration (schema reads run only while started).
struct SchemaReader(Arc<std::sync::RwLock<PostgresTransactionConfig>>);

#[async_trait]
impl SourceSchemaReader for SchemaReader {
    async fn describe_schema(&self) -> Result<Option<SourceSchema>> {
        let config = self.0.read_recover().clone();
        let timeout = config.timeout().saturating_mul(2);
        Ok(Some(
            tokio::time::timeout(timeout, describe_schema(&config))
                .await
                .context("PostgreSQL schema discovery timed out")??,
        ))
    }
}

impl<K: PostgresKind> Drop for PostgresSource<K> {
    fn drop(&mut self) {
        self.shutdown.stop(Shutdown::Abort);
        if let Some(worker) = &self.worker {
            worker.abort();
            log::warn!("PostgreSQL source dropped without awaited worker cleanup");
        }
    }
}

#[cfg(test)]
mod tests;
