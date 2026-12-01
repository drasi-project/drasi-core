// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Catch-up for a returning subscriber, answered from CDC history.
//!
//! A subscriber that comes back behind the source asks for every change after
//! its saved position `P`. The source's coordinator opens one [`CatchUp`]
//! provider for that request. It reads the CDC change tables on its own
//! session, separately from the live worker, so the source and its other
//! subscribers are never delayed or restarted:
//!
//! 1. `prepare` connects, reads the catalog and checks that `P` is still
//!    retained under the same binding. When it is not (CDC cleanup passed it,
//!    the database was restored, or a capture instance or key changed), it
//!    returns `ResetRequired`, so only that subscriber resets or fails, as its
//!    recovery policy says.
//! 2. The snapshot takes the head `H = sys.fn_cdc_get_max_lsn()` at its start
//!    and reads bounded pages from `P` through `H`. Each change is encoded
//!    exactly as the live worker encodes it, with its CDC position; numbering
//!    continues from the subscriber's saved sequence, one per change, so it
//!    never passes the live stream's numbering of the same position.
//! 3. It completes with the watermark at `Cursor::boundary(binding, H)`. The
//!    subscriber's edge drops the live changes at or before it by the
//!    source's ordering rule.
//!
//! Stop abandons a read in flight at once and drops the session.

use super::{
    provider::CredentialSource, CdcConnector, CdcSession, CdcSettings, Change, Cursor, Poller,
};
use crate::client::Authentication;
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_contracts::{
    source_failure, BootstrapPreparation, BootstrapState, BootstrapWatermark, ChangeEnvelope,
    ComponentId, ComputationBootstrapSnapshot, SourceCatchUp, SourceFailure, SourceProgressView,
    StreamId,
};
use drasi_plugin_sdk::{DurableBootstrapProvider, QueryScope};
use std::{
    cmp::Ordering,
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

/// The session and catalog `prepare` opened.
struct Prepared {
    session: Box<dyn CdcSession>,
    poller: Poller,
}

/// The read's outcome, once it reached the head.
struct Reached {
    sequence: u64,
    head: Cursor,
}

/// Opens connectors for settings and an authentication: Tiberius in
/// production, an in-memory database in tests.
pub type ConnectorFactory =
    Arc<dyn Fn(&CdcSettings, &Authentication) -> Arc<dyn CdcConnector> + Send + Sync>;

/// One subscriber's catch-up from CDC history.
pub struct CatchUp {
    source: ComponentId,
    stream: StreamId,
    settings: CdcSettings,
    connectors: ConnectorFactory,
    credentials: CredentialSource,
    /// The subscriber's own progress reader.
    progress: SourceProgressView,
    /// The subscriber's saved checkpoint for the source.
    after: SourceCatchUp,
    prepared: tokio::sync::Mutex<Option<Prepared>>,
    reached: Arc<Mutex<Option<Reached>>>,
    stop: watch::Sender<bool>,
    scope: Option<QueryScope>,
}

impl CatchUp {
    /// A catch-up of `source`'s changes after `after`, the saved checkpoint
    /// of the subscriber that `progress` belongs to.
    pub fn new(
        source: ComponentId,
        stream: StreamId,
        settings: CdcSettings,
        connectors: ConnectorFactory,
        credentials: CredentialSource,
        progress: SourceProgressView,
        after: SourceCatchUp,
    ) -> Result<Self> {
        anyhow::ensure!(
            after.source == source,
            "a catch-up request for {} reached SQL Server source {source}",
            after.source
        );
        Ok(Self {
            source,
            stream,
            settings,
            connectors,
            credentials,
            progress,
            after,
            prepared: tokio::sync::Mutex::new(None),
            reached: Arc::default(),
            stop: watch::channel(false).0,
            scope: None,
        })
    }

    /// Serve only the subscriber `scope`. Without it any instance is
    /// accepted.
    pub fn with_scope(mut self, scope: QueryScope) -> Self {
        self.scope = Some(scope);
        self
    }

    fn stopped(&self) -> Result<()> {
        anyhow::ensure!(!*self.stop.borrow(), "the SQL Server catch-up was stopped");
        Ok(())
    }

    /// Runs `work` unless the provider is stopped first, which drops it and
    /// any query it has in flight.
    async fn until_stopped<T>(
        &self,
        work: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        let mut stop = self.stop.subscribe();
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => {
                anyhow::bail!("the SQL Server catch-up was stopped")
            }
            result = work => result,
        }
    }

    /// The saved position, or `None` when the subscriber saved none.
    fn position(&self) -> Result<Option<Cursor>> {
        self.after
            .position
            .as_deref()
            .map(Cursor::decode)
            .transpose()
    }

    /// Connects, reads the catalog and checks that the saved position is
    /// still retained. `Ok(None)` means the history is gone.
    async fn open(&self, after: &Cursor) -> Result<Option<Prepared>> {
        let authentication = (self.credentials)()?;
        let connector = (self.connectors)(&self.settings, &authentication);
        let mut session = connector.connect().await?;
        let mut poller =
            Poller::open(session.as_mut(), &self.settings, self.source.as_str()).await?;
        match poller
            .check_retained(session.as_mut(), &self.settings, after)
            .await
        {
            Ok(()) => Ok(Some(Prepared { session, poller })),
            Err(error)
                if matches!(
                    source_failure(&error),
                    Some(SourceFailure::PositionUnavailable(_) | SourceFailure::SchemaChanged(_))
                ) =>
            {
                log::warn!(
                    "SQL Server source {} cannot catch up a subscriber of {}: {error:#}",
                    self.source,
                    self.progress.component_id()
                );
                let _ =
                    tokio::time::timeout(self.settings.command_timeout(), session.close()).await;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

#[async_trait]
impl DurableBootstrapProvider for CatchUp {
    fn validate_query_scope(&self, instance: &str, graph: &str, query: &ComponentId) -> Result<()> {
        self.scope
            .clone()
            .unwrap_or_else(|| {
                QueryScope::new(
                    instance,
                    self.progress.graph_id(),
                    self.progress.component_id().clone(),
                )
            })
            .validate(instance, graph, query, "SQL Server catch-up")
    }

    fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.progress.clone())
    }

    async fn prepare(&self, _state: Option<&dyn BootstrapState>) -> Result<BootstrapPreparation> {
        self.stopped()?;
        let Some(after) = self.position()? else {
            log::warn!(
                "a subscriber of SQL Server source {} saved no CDC position to catch up from",
                self.source
            );
            return Ok(BootstrapPreparation::ResetRequired);
        };
        let opened = self.until_stopped(self.open(&after)).await?;
        let ready = opened.is_some();
        *self.prepared.lock().await = opened;
        Ok(if ready {
            BootstrapPreparation::Ready
        } else {
            BootstrapPreparation::ResetRequired
        })
    }

    fn has_pending_snapshot(&self) -> Result<bool> {
        Ok(false)
    }

    /// The source's changes after the saved position, through the head read
    /// at the start.
    async fn snapshot(
        &self,
        _state: Option<&dyn BootstrapState>,
    ) -> Result<ComputationBootstrapSnapshot> {
        self.stopped()?;
        let after = self
            .position()?
            .context("a SQL Server catch-up needs a saved CDC position")?;
        let prepared = self.prepared.lock().await.take();
        let Prepared {
            mut session,
            poller,
        } = match prepared {
            Some(prepared) => prepared,
            None => self
                .until_stopped(self.open(&after))
                .await?
                .context("the SQL Server history after the saved position is gone")?,
        };
        let head = self
            .until_stopped(poller.max_lsn(session.as_mut()))
            .await
            .map(|lsn| Cursor::boundary(poller.catalog.binding, lsn))?;
        let read = Read {
            source: self.source.clone(),
            stream: self.stream.clone(),
            settings: self.settings.clone(),
            session,
            poller,
            cursor: after,
            head,
            sequence: self.after.sequence,
            queue: VecDeque::new(),
            stop: self.stop.subscribe(),
            reached: self.reached.clone(),
        };
        let changes = futures_util::stream::try_unfold(read, |mut read| async move {
            match read.next().await? {
                Some(change) => Ok(Some((change, read))),
                None => Ok(None),
            }
        });
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(changes),
            watermarks: Vec::new(),
        })
    }

    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        self.stopped()?;
        let reached = self
            .reached
            .lock()
            .map_err(|_| anyhow::anyhow!("SQL Server catch-up state poisoned"))?
            .take()
            .context("the SQL Server catch-up has not reached its head")?;
        Ok(vec![BootstrapWatermark {
            producer: None,
            stream: self.stream.clone(),
            source_id: Some(self.source.clone()),
            sequence: reached.sequence,
            position: Some(reached.head.encode()?.into()),
        }])
    }

    fn completion_state(&self) -> Result<Option<bytes::Bytes>> {
        Ok(None)
    }

    /// Abandons a read in flight and drops the session at once.
    async fn stop(&self) -> Result<()> {
        self.stop.send_replace(true);
        if let Some(prepared) = self.prepared.lock().await.take() {
            let _ = tokio::time::timeout(self.settings.command_timeout(), prepared.session.close())
                .await;
        }
        Ok(())
    }
}

/// The catch-up read, page by page from the saved position to the head.
struct Read {
    source: ComponentId,
    stream: StreamId,
    settings: CdcSettings,
    session: Box<dyn CdcSession>,
    poller: Poller,
    cursor: Cursor,
    head: Cursor,
    sequence: u64,
    queue: VecDeque<Change>,
    stop: watch::Receiver<bool>,
    reached: Arc<Mutex<Option<Reached>>>,
}

impl Read {
    async fn next(&mut self) -> Result<Option<ChangeEnvelope>> {
        loop {
            if let Some(change) = self.queue.pop_front() {
                self.sequence = self
                    .sequence
                    .checked_add(1)
                    .context("SQL Server catch-up sequence exhausted")?;
                return change
                    .encode(&self.source, &self.stream, self.sequence)
                    .map(Some);
            }
            if self.cursor.compare(&self.head)? != Ordering::Less {
                *self
                    .reached
                    .lock()
                    .map_err(|_| anyhow::anyhow!("SQL Server catch-up state poisoned"))? =
                    Some(Reached {
                        sequence: self.sequence,
                        head: self.head.clone(),
                    });
                return Ok(None);
            }
            let page = tokio::select! {
                biased;
                _ = self.stop.wait_for(|stopped| *stopped) => {
                    anyhow::bail!("the SQL Server catch-up was stopped")
                }
                page = self.poller.poll_through(
                    self.session.as_mut(),
                    &self.settings,
                    &self.cursor,
                    self.head.lsn,
                ) => page?,
            };
            anyhow::ensure!(
                page.boundary.compare(&self.cursor)? == Ordering::Greater,
                "the SQL Server catch-up made no progress"
            );
            self.queue.extend(page.changes);
            self.cursor = page.boundary;
        }
    }
}

/// The next record of a catch-up or snapshot stream (tests).
#[cfg(any(test, feature = "test-support"))]
pub async fn next_record(
    snapshot: &mut ComputationBootstrapSnapshot,
) -> Option<Result<ChangeEnvelope>> {
    use futures_util::StreamExt;
    snapshot.changes.next().await
}

#[cfg(test)]
#[path = "catch_up_tests.rs"]
mod tests;
