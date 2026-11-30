// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Pairs a journal source with its subscribers' coordinated bootstrap
//! providers, and retires the source/provider binding together.
//!
//! - The first subscriber's snapshot creates the journal before the source
//!   admits live writes.
//! - A later subscriber's snapshot is read at the journal head: by the
//!   running source's worker, or directly from the file while the source is
//!   not running. Siblings are untouched.
//! - A returning subscriber catches up from the journal after its saved
//!   position, separately from the live replay. When those changes are no
//!   longer retained, only that subscriber resets or fails, as its recovery
//!   policy says. A stopped subscriber holds no history.

use crate::{
    component::{Progress, SqliteSource},
    config::{Mode, SourceConfig},
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use bytes::Bytes;
use drasi_contracts::{
    BootstrapLabels, BootstrapPreparation, BootstrapProtocol, BootstrapState, BootstrapWatermark,
    ChangeEnvelope, ComponentId, ComputationBootstrapSnapshot, SourceCatchUp, SourceProgressView,
    StreamId,
};
use drasi_plugin_sdk::{
    Component, ControlSender, CreateRequest, CreatedComponent, DurableBootstrapProvider,
    PluginSourceBootstrapCoordinator, SourceBootstrapLiveProgress, SourceBootstrapProgress,
};
use drasi_sqlite_common::execution::{snapshot::SqliteSnapshot, subscribers::LiveJournal};
use std::{
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
};
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

/// Set once the coordinator stops; every member then refuses work.
#[derive(Clone, Default)]
struct Retired(Arc<AtomicBool>);

impl Retired {
    fn ensure_active(&self) -> Result<()> {
        anyhow::ensure!(
            !self.0.load(Ordering::Acquire),
            "SQLite source/bootstrap binding is retired"
        );
        Ok(())
    }

    fn retire(&self) {
        self.0.store(true, Ordering::Release);
    }
}

pub(crate) struct SourceBinding {
    snapshot: Arc<SqliteSnapshot>,
    pub owner: Arc<OwnedSemaphorePermit>,
    retired: Retired,
}

impl SourceBinding {
    pub fn ensure_active(&self) -> Result<()> {
        self.retired.ensure_active()
    }

    /// The live source's exclusive lease on the database file.
    pub async fn live_boundary(&self) -> Result<OwnedMutexGuard<()>> {
        self.ensure_active()?;
        let lease = self.snapshot.live_boundary().await?;
        self.ensure_active()?;
        Ok(lease)
    }

    /// The lane the live source publishes for its subscribers' reads.
    pub fn live(&self) -> Arc<LiveJournal> {
        self.snapshot.live()
    }
}

pub(crate) struct Coordinator {
    request: CreateRequest,
    config: SourceConfig,
    owner: SourceProgressView,
    snapshot: Arc<SqliteSnapshot>,
    source_owner: Arc<Semaphore>,
    current_source: Arc<Mutex<Weak<OwnedSemaphorePermit>>>,
    retired: Retired,
    /// Every subscriber's session, stopped with the coordinator.
    sessions: Mutex<Vec<Weak<SqliteSnapshot>>>,
}

impl Coordinator {
    /// `config` is the request's configuration, already parsed and validated
    /// by the factory.
    pub fn new(
        request: &CreateRequest,
        config: SourceConfig,
        progress: SourceBootstrapProgress,
    ) -> Result<Self> {
        anyhow::ensure!(
            config.coordinated_snapshot,
            "SQLite coordination must be explicitly configured"
        );
        let scope = request
            .scope
            .as_ref()
            .context("SQLite coordination requires graph scope")?;
        let stream = StreamId::try_new(config.stream.clone())?;
        let engine = config.sqlite()?;
        let SourceBootstrapProgress::Single(owner) = progress;
        anyhow::ensure!(
            owner.graph_id() == scope.graph_id,
            "SQLite coordinator progress belongs to another graph"
        );
        anyhow::ensure!(
            config.mode == Mode::Replay,
            "SQLite coordination requires the replay factory"
        );
        let snapshot = SqliteSnapshot::new_with_options(
            request.id.clone(),
            stream,
            engine,
            config.connection(),
            owner.clone(),
        )?;
        Ok(Self {
            request: request.clone(),
            config,
            owner,
            snapshot: Arc::new(snapshot),
            source_owner: Arc::new(Semaphore::new(1)),
            current_source: Arc::new(Mutex::new(Weak::new())),
            retired: Retired::default(),
            sessions: Mutex::new(Vec::new()),
        })
    }

    /// One subscriber's provider: a snapshot, or with `after` a catch-up.
    fn provider(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        labels: Option<&BootstrapLabels>,
        after: Option<SourceCatchUp>,
    ) -> Result<Arc<dyn DurableBootstrapProvider>> {
        self.ensure_active()?;
        anyhow::ensure!(
            self.owner.serves(&self.request.id, query, &progress),
            "SQLite bootstrap requires the actual progress of a subscriber of the source"
        );
        let session = Arc::new(self.snapshot.session());
        {
            let mut sessions = self
                .sessions
                .lock()
                .map_err(|_| anyhow::anyhow!("SQLite subscriber sessions poisoned"))?;
            sessions.retain(|session| session.strong_count() > 0);
            sessions.push(Arc::downgrade(&session));
        }
        self.ensure_active()?;
        Ok(Arc::new(Provider {
            snapshot: session,
            labels: labels.cloned(),
            progress,
            after,
            retired: self.retired.clone(),
            instance: self
                .request
                .scope
                .as_ref()
                .context("SQLite scope is missing")?
                .instance_id
                .clone(),
            source: self.current_source.clone(),
        }))
    }

    fn ensure_active(&self) -> Result<()> {
        self.retired.ensure_active()
    }

    /// The coordinated source, bound to this coordinator.
    pub(crate) fn source(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        live: SourceBootstrapLiveProgress,
    ) -> Result<SqliteSource> {
        self.validate_request(request)?;
        let scope = request
            .scope
            .as_ref()
            .context("SQLite source scope is missing")?;
        let SourceBootstrapLiveProgress::Single(reader) = live;
        anyhow::ensure!(
            reader.graph_id() == scope.graph_id
                && reader.component_id() == self.owner.component_id(),
            "SQLite live progress does not match the coordinator owner"
        );
        let progress = Progress::Single(reader);
        self.snapshot.ensure_idle()?;
        let owner =
            Arc::new(self.source_owner.clone().try_acquire_owned().context(
                "SQLite coordinator still belongs to another source or unfinished worker",
            )?);
        self.snapshot.bind_client(&owner)?;
        *self
            .current_source
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite source lease poisoned"))? = Arc::downgrade(&owner);
        let source = SqliteSource::build(request.id.clone(), self.config.clone(), progress)?
            .with_control(control)
            .with_coordinator(SourceBinding {
                snapshot: self.snapshot.clone(),
                owner,
                retired: self.retired.clone(),
            });
        self.ensure_active()?;
        Ok(source)
    }

    fn validate_request(&self, request: &CreateRequest) -> Result<()> {
        self.ensure_active()?;
        let expected = self
            .request
            .scope
            .as_ref()
            .context("SQLite coordinator scope is missing")?;
        let actual = request
            .scope
            .as_ref()
            .context("SQLite source scope is missing")?;
        anyhow::ensure!(
            request.id == self.request.id
                && request.implementation == self.request.implementation
                && request.configuration_version == self.request.configuration_version
                && request.configuration == self.request.configuration
                && actual.instance_id == expected.instance_id
                && actual.graph_id == expected.graph_id,
            "SQLite source does not match its actual coordinator binding"
        );
        Ok(())
    }
}

#[async_trait]
impl PluginSourceBootstrapCoordinator for Coordinator {
    fn protocol(&self) -> BootstrapProtocol {
        drasi_sqlite_common::execution::coordination_protocol()
    }

    fn create_source(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        live: SourceBootstrapLiveProgress,
    ) -> Result<CreatedComponent> {
        let source = self.source(request, control, live)?;
        Ok(Component::Source(Box::new(source)).into())
    }

    fn open(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        labels: Option<&BootstrapLabels>,
    ) -> Result<Arc<dyn DurableBootstrapProvider>> {
        self.provider(query, progress, labels, None)
    }

    fn catches_up(&self) -> bool {
        true
    }

    fn open_catch_up(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        labels: Option<&BootstrapLabels>,
        after: &SourceCatchUp,
    ) -> Result<Arc<dyn DurableBootstrapProvider>> {
        self.provider(query, progress, labels, Some(after.clone()))
    }

    async fn stop(&self) -> Result<()> {
        self.retired.retire();
        let sessions: Vec<_> = self
            .sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite subscriber sessions poisoned"))?
            .drain(..)
            .filter_map(|session| session.upgrade())
            .collect();
        for session in sessions {
            session.stop().await?;
        }
        self.snapshot.stop().await?;
        self.snapshot.ensure_idle()
    }
}

struct Provider {
    snapshot: Arc<SqliteSnapshot>,
    /// The query's declared labels: only the captured tables it reads are
    /// snapshotted.
    labels: Option<BootstrapLabels>,
    progress: SourceProgressView,
    /// A returning subscriber's saved position: this provider answers its
    /// catch-up instead of a snapshot.
    after: Option<SourceCatchUp>,
    retired: Retired,
    instance: String,
    source: Arc<Mutex<Weak<OwnedSemaphorePermit>>>,
}

impl Provider {
    fn ensure_active(&self) -> Result<()> {
        self.retired.ensure_active()
    }

    fn ensure_source_owner(&self) -> Result<()> {
        self.ensure_active()?;
        anyhow::ensure!(
            self.source
                .lock()
                .map_err(|_| anyhow::anyhow!("SQLite source lease poisoned"))?
                .upgrade()
                .is_some(),
            "SQLite paired bootstrap has no actual source owner"
        );
        Ok(())
    }
}

#[async_trait]
impl DurableBootstrapProvider for Provider {
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.progress.clone())
    }
    fn validate_query_scope(&self, instance: &str, graph: &str, query: &ComponentId) -> Result<()> {
        self.ensure_active()?;
        anyhow::ensure!(
            instance == self.instance
                && graph == self.progress.graph_id()
                && query == self.progress.component_id(),
            "SQLite paired bootstrap belongs to another query"
        );
        Ok(())
    }
    async fn prepare(&self, state: Option<&dyn BootstrapState>) -> Result<BootstrapPreparation> {
        self.ensure_active()?;
        let state =
            state.context("SQLite paired bootstrap requires its actual query-owned state")?;
        match &self.after {
            Some(after) => {
                self.snapshot
                    .prepare_catch_up(state, &self.progress, after)
                    .await
            }
            None => self.snapshot.prepare_for(state, &self.progress).await,
        }
    }
    fn has_pending_snapshot(&self) -> Result<bool> {
        Ok(false)
    }
    async fn snapshot(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> Result<ComputationBootstrapSnapshot> {
        let state =
            state.context("SQLite paired bootstrap requires its actual query-owned state")?;
        self.ensure_source_owner()?;
        if self.after.is_some() {
            let reader = self.snapshot.catch_up();
            let changes: Pin<Box<dyn futures::Stream<Item = Result<ChangeEnvelope>> + Send>> =
                Box::pin(futures::stream::try_unfold(
                    reader,
                    |mut reader| async move { Ok(reader.next().await?.map(|change| (change, reader))) },
                ));
            return Ok(ComputationBootstrapSnapshot {
                changes,
                watermarks: Vec::new(),
            });
        }
        let labels = self.labels.clone();
        let reader = self.snapshot.snapshot_with_labels(state, labels).await?;
        let changes: Pin<Box<dyn futures::Stream<Item = Result<ChangeEnvelope>> + Send>> = Box::pin(
            futures::stream::try_unfold(reader, |mut reader| async move {
                Ok(reader.next().await?.map(|change| (change, reader)))
            }),
        );
        Ok(ComputationBootstrapSnapshot {
            changes,
            watermarks: Vec::new(),
        })
    }
    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        self.ensure_active()?;
        self.snapshot.complete_snapshot().await
    }
    fn completion_state(&self) -> Result<Option<Bytes>> {
        self.ensure_active()?;
        self.snapshot.completion_state()
    }
    async fn stop(&self) -> Result<()> {
        self.snapshot.stop().await
    }
}
