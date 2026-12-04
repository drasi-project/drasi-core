// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The MySQL replication engine shared by the source plugin
//! and the in-process wrapper.
//!
//! One activation owns one replication connection and one worker task. The
//! worker decodes binlog events, assembles transactions (or rows), emits
//! them through a bounded channel and validates the host's committed
//! progress. It also implements:
//!
//! - **pause** at a transaction boundary: nothing is decoded or emitted; the
//!   socket keeps being drained into a bounded buffer (heartbeats discarded)
//!   so the server does not time the dump thread out, and the connection is
//!   closed deliberately if the buffer fills;
//! - **reconnection** after transport failures (including a dead peer
//!   detected by the heartbeat watchdog), resuming at the end of the last
//!   transaction it emitted, with jittered exponential backoff bounded by
//!   `reconnectBudgetMs`; permanent [`SourceFailure`]s never reconnect;
//! - the **DDL policy** of [`super::ddl`]: schema statements on selected
//!   tables make the worker re-read their catalog, and only a change to the
//!   facts the cursor is bound to fences the source.

use super::{
    binlog::{Binlog, HistoryMode, Position, Start},
    catalog::{self, field, Profile, Tables},
    connection::Connection,
    errors::{self, SourceFailure},
    MySqlConfig, MySqlOutput, MySqlRetention, MySqlStartPosition,
};
use anyhow::{Context, Result};
use bytes::Bytes;
use drasi_contracts::{
    component::lifecycle::{run_within, CancellationToken, Interrupted, StopMode},
    runtime::pause::{PauseControl, PauseGate, PauseState},
    runtime::reconnect::{reconnect_loop, Reconnect, ReconnectStatus, Reconnection},
    runtime::workers::{
        cancel_owned_worker, join_owned_worker, own_component_worker, Shutdown, StopSignal,
        WorkerCleanupError, WorkerCompletion,
    },
    ComponentDescriptor, ComponentId, GraphChangeCodec, OperationFailures, OutputEnvelope,
    PipeRequirements, PortDescriptor, PortDirection, PortId, SourceProgressKey,
    SourceProgressSnapshot, SourceProgressUpdates, SourceProgressView, SourceTransactionCodec,
    SourceTransactionError, StreamId,
};
use drasi_core_types::interface::StorageDurability;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle, time::Instant};

mod catch_up;
mod checkpoint;
mod lifecycle;
mod prepare;
mod worker;

pub use catch_up::MySqlCatchUp;
use checkpoint::binding;
pub use checkpoint::{checkpoint, source_binding, SourceError};
use prepare::*;
use worker::*;

/// Missed heartbeats after which the peer is presumed dead.
const DEAD_PEER_HEARTBEATS: u32 = 3;
/// `HEARTBEAT_EVENT`, discarded while paused.
const HEARTBEAT_EVENT: u8 = 27;

/// Readiness changes reported to the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceStatus {
    /// Replication is connected and streaming (or paused while connected).
    Ready,
    /// A transport failure interrupted replication; reconnecting.
    Reconnecting(String),
    /// Replication stopped with a failure that `next` reports.
    Failed(String),
}

/// Receives [`SourceStatus`] changes; the plugin forwards them to its
/// `ControlSender`.
pub type StatusSink = Arc<dyn Fn(SourceStatus) + Send + Sync>;

/// Per-activation inputs from the host.
#[derive(Default)]
pub struct Activation<'a> {
    /// Cancels the start.
    pub cancellation: Option<&'a CancellationToken>,
    /// Overall start deadline. Readiness waits (which may include a
    /// coordinated snapshot) are bounded only by it; connection setup is
    /// additionally bounded by `ioTimeoutMs`.
    pub deadline: Option<Instant>,
    /// Host-supplied `(user, password)` replacing the configured ones.
    pub credentials: Option<(String, String)>,
}

/// The binding scope a cursor is bound to: the graph of the progress that
/// keeps it and the source, if the source has progress. The source's port
/// view keeps one cursor for all its subscribers, and a snapshot binds its
/// handover for whichever subscriber it serves, so the scope names the
/// source, never the subscriber.
#[derive(Clone, Debug)]
struct Scope(Option<(String, String)>);

impl Scope {
    fn binding(
        &self,
        config: &MySqlConfig,
        server: &str,
        tables: &Tables,
        source: &ComponentId,
        stream: &StreamId,
        positional: bool,
    ) -> Result<[u8; 32]> {
        let binding = binding(
            config,
            server,
            tables,
            source,
            stream,
            (
                "mysql-replication-v2",
                self.0
                    .as_ref()
                    .map(|(graph, owner)| (graph.as_str(), owner.as_str())),
            ),
            positional,
        )?;
        Ok(if positional {
            Sha256::digest(serde_json::to_vec(&("mysql-positional-rows-v2", binding))?).into()
        } else {
            binding
        })
    }
}

/// Where a replication connection starts reading.
#[derive(Clone, Debug)]
enum StartPoint {
    /// A file offset; `anchor` is the transaction re-read and compared there.
    Binlog {
        file: String,
        offset: u32,
        anchor: Option<Position>,
    },
    /// After a GTID set (before the first transaction is decoded).
    Gtid(String),
    /// A coordinated snapshot boundary whose file prefix is re-hashed.
    History {
        file: String,
        boundary: u32,
        digest: [u8; 32],
        confirmed: u64,
    },
}

/// Raised inside the worker when a paused connection was closed
/// deliberately and must be reopened on resume.
#[derive(Debug)]
struct PausedClose;

impl std::fmt::Display for PausedClose {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MySQL replication connection was closed while paused")
    }
}

impl std::error::Error for PausedClose {}

/// The binlog change-capture engine a MySQL source wraps: it owns the
/// replication connection and emits the binary log's changes as envelopes.
pub struct MySqlBinlogCapture {
    descriptor: ComponentDescriptor,
    stream: StreamId,
    config: MySqlConfig,
    credentials: Option<(String, String)>,
    progress: Option<SourceProgressView>,
    receiver: Option<mpsc::Receiver<OutputEnvelope>>,
    shutdown: StopSignal,
    pause: PauseControl,
    worker: Option<JoinHandle<Result<()>>>,
    cleanup_required: bool,
    sequence: Arc<AtomicU64>,
    reconnect_budget_ms: Arc<AtomicU64>,
    status: Option<StatusSink>,
    snapshot: Option<Arc<super::MySqlSnapshot>>,
    published_snapshot: bool,
    schema: Arc<super::schema::Publication>,
    positional: bool,
    disposed: bool,
    /// Started without replication: no running subscriber has a boundary
    /// the source can stream from. `next` opens replication once one has.
    parked: bool,
}

impl MySqlBinlogCapture {
    pub fn with_positional_metadata(mut self) -> Result<Self> {
        anyhow::ensure!(
            !self.cleanup_required
                && self.config.output == MySqlOutput::Changes
                && !matches!(self.config.start, MySqlStartPosition::Snapshot { .. })
                && self.progress.is_none()
                && !self.config.table_keys.is_empty(),
            "positional MySQL requires plain rows, explicit @N keys and no coordinated snapshot"
        );
        for keys in &self.config.table_keys {
            catalog::positional_keys(&self.config, &keys.table, 4096)?;
        }
        for table in &self.config.tables {
            catalog::positional_keys(&self.config, table, 4096)?;
        }
        self.positional = true;
        Ok(self)
    }

    /// Independent plugin libraries share the query's committed cursor, not a
    /// Rust bootstrap object across the ABI. Rust paired constructors stay strict.
    pub fn with_published_bootstrap(
        id: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: SourceProgressView,
    ) -> Result<Self> {
        anyhow::ensure!(
            matches!(config.start, MySqlStartPosition::Snapshot { .. }),
            "published MySQL bootstrap requires explicit snapshot mode"
        );
        let mut source = Self::build(id, stream, config, Some(progress), None)?;
        source.published_snapshot = true;
        Ok(source)
    }

    pub fn new(
        id: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: Option<SourceProgressView>,
    ) -> Result<Self> {
        Self::new_with_progress_reader(id, stream, config, progress)
    }

    pub fn new_with_progress_reader(
        id: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: Option<SourceProgressView>,
    ) -> Result<Self> {
        anyhow::ensure!(
            !matches!(config.start, MySqlStartPosition::Snapshot { .. }),
            "MySQL snapshot mode requires its paired bootstrap provider"
        );
        Self::build(id, stream, config, progress, None)
    }

    pub fn coordinated(
        id: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: SourceProgressView,
    ) -> Result<(Self, Arc<super::MySqlSnapshot>)> {
        let snapshot = Arc::new(super::MySqlSnapshot::new(
            id.clone(),
            stream.clone(),
            config.clone(),
            progress.clone(),
        )?);
        let source = Self::with_snapshot(id, stream, config, progress, snapshot.clone())?;
        Ok((source, snapshot))
    }

    pub fn with_snapshot(
        id: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: SourceProgressView,
        snapshot: Arc<super::MySqlSnapshot>,
    ) -> Result<Self> {
        snapshot.validate_source(&id, &stream, &config, &progress)?;
        Self::build(id, stream, config, Some(progress), Some(snapshot))
    }

    fn build(
        id: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: Option<SourceProgressView>,
        snapshot: Option<Arc<super::MySqlSnapshot>>,
    ) -> Result<Self> {
        config.validate()?;
        anyhow::ensure!(
            config.replay.is_some() == progress.is_some(),
            "MySQL replay and its query progress must be configured together"
        );
        let descriptor = Self::describe(id, config.output)?;
        let reconnect_budget_ms = Arc::new(AtomicU64::new(config.reconnect_budget_ms));
        Ok(Self {
            descriptor,
            stream,
            config,
            progress,
            receiver: None,
            shutdown: StopSignal::default(),
            pause: PauseControl::new(),
            worker: None,
            cleanup_required: false,
            sequence: Arc::new(AtomicU64::new(0)),
            reconnect_budget_ms,
            credentials: None,
            status: None,
            disposed: false,
            snapshot,
            schema: Arc::new(super::schema::Publication::default()),
            published_snapshot: false,
            positional: false,
            parked: false,
        })
    }

    pub fn ports(output: MySqlOutput) -> Vec<PortDescriptor> {
        let schema = match output {
            MySqlOutput::Changes => GraphChangeCodec::schema(),
            MySqlOutput::Transactions => SourceTransactionCodec::schema(),
        };
        vec![PortDescriptor::new(
            PortId::output(),
            PortDirection::Output,
            schema.descriptor().clone(),
            PipeRequirements::default(),
        )]
    }

    pub fn describe(id: ComponentId, output: MySqlOutput) -> Result<ComponentDescriptor> {
        Ok(ComponentDescriptor::try_new(id, Self::ports(output))?)
    }

    /// The configuration this activation connects with.
    fn activation_config(&self) -> MySqlConfig {
        match &self.credentials {
            Some((user, password)) => self.config.with_credentials(user.clone(), password.clone()),
            None => self.config.clone(),
        }
    }

    fn scope(&self) -> Scope {
        Scope(self.progress.as_ref().map(|owner| {
            (
                owner.graph_id().to_owned(),
                self.descriptor.id().as_str().to_owned(),
            )
        }))
    }

    fn profile(&self) -> Profile {
        if self.positional {
            Profile::Positional
        } else if self.config.output == MySqlOutput::Changes {
            Profile::Rows
        } else {
            Profile::Transactional
        }
    }
}

impl Drop for MySqlBinlogCapture {
    fn drop(&mut self) {
        self.schema.retire();
        self.shutdown.stop(Shutdown::Abort);
        if let Some(worker) = &self.worker {
            worker.abort();
            log::warn!("MySQL source dropped without awaited worker cleanup");
        }
    }
}

#[cfg(test)]
mod stop_tests {
    use super::*;

    /// A worker that outlives the stop deadline, even its abort (it blocks
    /// its thread), stays owned and the stop is retryable, so a later stop
    /// joins it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_past_its_deadline_keeps_the_worker_and_is_retryable() -> Result<()> {
        let mut source = MySqlBinlogCapture::new(
            ComponentId::try_new("7a4cd0f1-5c2e-4b7d-8e9f-0a1b2c3d4e5f")?,
            StreamId::try_new("items/out")?,
            super::super::tests::config(3306, MySqlOutput::Changes),
            None,
        )?;
        let (release, held) = std::sync::mpsc::channel::<()>();
        own_component_worker(&mut source.worker, async move {
            let _ = held.recv();
            Ok(())
        })?;
        let error = source
            .stop_with(
                StopMode::Drain,
                Some(Instant::now() + Duration::from_millis(50)),
            )
            .await
            .expect_err("the held worker outlives the deadline");
        assert_eq!(
            drasi_contracts::component::lifecycle::LifecycleError::from(error).kind(),
            drasi_contracts::FailureKind::Transient
        );
        assert!(source.worker.is_some(), "the worker stays owned");
        let _ = release.send(());
        source
            .stop_with(
                StopMode::Drain,
                Some(Instant::now() + Duration::from_secs(5)),
            )
            .await?;
        assert!(source.worker.is_none());
        Ok(())
    }
}
