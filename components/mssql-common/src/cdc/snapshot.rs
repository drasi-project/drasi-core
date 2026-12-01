// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{
    catalog::{read_catalog, read_snapshot_catalog, Table},
    element, element_size,
    markers::new_marker,
    quoted,
    session::CdcSession,
    sql_session::{properties, TiberiusConnector, TiberiusSession},
    Catalog, CdcSettings, Cursor, Work,
};
use crate::{client::Authentication, Lsn};
use anyhow::{ensure, Context, Result};
use drasi_core_types::models::SourceChange;
use futures_util::TryStreamExt;
use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{mpsc, watch, Mutex, Notify, OwnedSemaphorePermit, Semaphore};

/// The first pause between cleanup attempts against a server that did not
/// answer; it doubles per failed attempt, up to one I/O timeout, with the
/// shared jitter (`drasi_contracts::reconnect`).
const CLEANUP_BACKOFF: Duration = Duration::from_millis(100);

/// One SQL Server I/O step: a connection, then one bounded round trip.
pub fn io_timeout(settings: &CdcSettings) -> Duration {
    settings
        .connect_timeout()
        .saturating_add(settings.command_timeout())
}

/// How long a stop waits for snapshot cleanup by default: for the cleanup
/// attempt in flight when the server stopped answering to time out, then for
/// a fresh attempt. A stop past this keeps the cleanup owned for a later
/// stop, which abandons the attempt in flight and starts a fresh one at once.
pub fn stop_deadline(settings: &CdcSettings) -> Duration {
    io_timeout(settings)
        .saturating_mul(2)
        .saturating_add(CLEANUP_BACKOFF)
}

/// Runs `work` unless `retry` is notified first, which returns `None`.
async fn unless_retried<T>(retry: &Notify, work: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        biased;
        () = retry.notified() => None,
        value = work => Some(value),
    }
}

/// Resolves once the run is cancelled or retired.
async fn cancelled(cancel: &watch::Receiver<bool>) {
    let mut cancel = cancel.clone();
    let _ = cancel.wait_for(|stopped| *stopped).await;
}

struct BufferedRow {
    change: SourceChange,
    _bytes: OwnedSemaphorePermit,
}
struct Sender {
    rows: mpsc::Sender<BufferedRow>,
    bytes: Arc<Semaphore>,
    max_bytes: usize,
    cancel: watch::Receiver<bool>,
}
impl Sender {
    async fn send(&self, change: SourceChange) -> Result<()> {
        let SourceChange::Insert { element } = &change else {
            anyhow::bail!("snapshot must emit inserts")
        };
        let size = element_size(element)?;
        ensure!(
            size <= self.max_bytes,
            "one SQL Server snapshot record exceeds max_bytes; no truncation performed"
        );
        let mut cancel = self.cancel.clone();
        let permit = tokio::select! {
            biased;
            _=cancel.wait_for(|stopped|*stopped)=>anyhow::bail!("SQL Server snapshot cancelled"),
            permit=self.bytes.clone().acquire_many_owned(u32::try_from(size)?)=>permit?,
        };
        tokio::select! {
            biased;
            _=cancel.wait_for(|stopped|*stopped)=>anyhow::bail!("SQL Server snapshot cancelled"),
            result=self.rows.send(BufferedRow {change,_bytes:permit})=>result.context("SQL Server snapshot reader closed"),
        }
    }
}
#[derive(Default)]
struct Completion {
    boundary: Option<Cursor>,
    operation_error: Option<String>,
    cleanup_error: Option<String>,
}
struct Worker {
    work: Work<Completion>,
    completed: Option<Arc<Completion>>,
}
pub struct SnapshotRun {
    worker: Mutex<Worker>,
    cancel: watch::Sender<bool>,
    /// Notified by every stop: the cleanup abandons its attempt in flight.
    retry: Arc<Notify>,
    drained: AtomicBool,
    timeout: Duration,
}
impl SnapshotRun {
    fn spawn<F, Fut>(
        rows: usize,
        bytes: usize,
        timeout: Duration,
        job: F,
    ) -> Result<(Arc<Self>, SnapshotRows)>
    where
        F: FnOnce(Sender, watch::Receiver<bool>, Arc<Notify>) -> Fut + Send + 'static,
        Fut: Future<Output = Completion> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel(rows.min(64));
        let (cancel, stop) = watch::channel(false);
        let retry = Arc::new(Notify::new());
        let sender = Sender {
            rows: tx,
            bytes: Arc::new(Semaphore::new(bytes)),
            max_bytes: bytes,
            cancel: stop.clone(),
        };
        let mut work = Work::default();
        let notified = retry.clone();
        work.start(async move {
            let result = job(sender, stop, notified).await;
            if let Some(error) = &result.cleanup_error {
                log::error!("SQL Server snapshot cleanup not confirmed: {error}");
            }
            Ok(result)
        })?;
        let run = Arc::new(Self {
            worker: Mutex::new(Worker {
                work,
                completed: None,
            }),
            cancel,
            retry,
            drained: AtomicBool::new(false),
            timeout,
        });
        Ok((
            run.clone(),
            SnapshotRows {
                run,
                rows: rx,
                ended: false,
            },
        ))
    }
    pub fn cancel(&self) {
        self.cancel.send_replace(true);
    }
    async fn result(&self, timeout: Duration) -> Result<Arc<Completion>> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut worker = tokio::time::timeout_at(deadline, self.worker.lock())
            .await
            .context("SQL Server snapshot ownership wait timed out; cleanup remains retained")?;
        if let Some(result) = &worker.completed {
            return Ok(result.clone());
        }
        let completion = match worker
            .work
            .wait(deadline.saturating_duration_since(tokio::time::Instant::now()))
            .await
        {
            Ok(completion) => completion,
            Err(error) if worker.work.pending() => return Err(error),
            Err(error) => Completion {
                cleanup_error: Some(format!(
                    "snapshot worker failed without cleanup confirmation: {error:#}"
                )),
                ..Default::default()
            },
        };
        let result = Arc::new(completion);
        worker.completed = Some(result.clone());
        Ok(result)
    }
    pub async fn complete(&self) -> Result<Option<Cursor>> {
        ensure!(
            self.drained.load(Ordering::Acquire) && !*self.cancel.borrow(),
            "SQL Server snapshot has not been completely consumed or was retired"
        );
        let result = self.result(self.timeout).await?;
        ensure_success(&result)?;
        Ok(result.boundary.clone())
    }
    /// Abandons the read at once (a query blocked on an unresponsive server
    /// is dropped with its connection) and waits up to `timeout` for the
    /// owned cleanup. Each stop also makes a cleanup attempt in flight start
    /// afresh, so a later stop succeeds within one attempt once the server
    /// answers again.
    pub async fn stop(&self, timeout: Duration) -> Result<()> {
        self.cancel();
        self.retry.notify_waiters();
        let result = self.result(timeout).await?;
        if let Some(error) = &result.cleanup_error {
            anyhow::bail!("{error}");
        }
        // A data error is not a successful snapshot; cleanup can nevertheless
        // succeed after the owned worker confirms rollback/marker retirement.
        Ok(())
    }
}
impl Drop for SnapshotRun {
    fn drop(&mut self) {
        self.cancel.send_replace(true);
    }
}
fn ensure_success(result: &Completion) -> Result<()> {
    if let Some(error) = &result.cleanup_error {
        anyhow::bail!("{error}");
    }
    if let Some(error) = &result.operation_error {
        anyhow::bail!("{error}");
    }
    Ok(())
}

pub struct SnapshotRows {
    run: Arc<SnapshotRun>,
    rows: mpsc::Receiver<BufferedRow>,
    ended: bool,
}
impl SnapshotRows {
    pub async fn next(&mut self) -> Result<Option<SourceChange>> {
        if self.ended {
            return Ok(None);
        }
        if *self.run.cancel.borrow() {
            self.ended = true;
            anyhow::bail!("SQL Server snapshot stream is retired");
        }
        let mut cancel = self.run.cancel.subscribe();
        let received = tokio::select! {
            biased;
            _=cancel.wait_for(|stopped|*stopped)=>{
                self.ended=true;
                anyhow::bail!("SQL Server snapshot stream is retired");
            }
            next=tokio::time::timeout(self.run.timeout,self.rows.recv())=>next,
        };
        let next = match received {
            Ok(next) => next,
            Err(error) => {
                self.run.cancel();
                self.rows.close();
                self.ended = true;
                return Err(anyhow::Error::from(error).context(
                    "SQL Server snapshot read timed out; owned cleanup is still required",
                ));
            }
        };
        if *self.run.cancel.borrow() {
            self.ended = true;
            anyhow::bail!("SQL Server snapshot stream is retired");
        }
        match next {
            Some(row) => Ok(Some(row.change)),
            None => {
                let result = match self.run.result(self.run.timeout).await {
                    Ok(result) => result,
                    Err(error) => {
                        self.run.cancel();
                        self.ended = true;
                        return Err(error);
                    }
                };
                if let Err(error) = ensure_success(&result) {
                    self.run.cancel();
                    self.ended = true;
                    return Err(error);
                }
                ensure!(
                    !*self.run.cancel.borrow(),
                    "SQL Server snapshot stream is retired"
                );
                self.ended = true;
                self.run.drained.store(true, Ordering::Release);
                Ok(None)
            }
        }
    }
}
impl Drop for SnapshotRows {
    fn drop(&mut self) {
        if !self.run.drained.load(Ordering::Acquire) {
            self.run.cancel();
        }
    }
}

/// Starts a snapshot of the selected tables on an owned worker.
///
/// `marker_prefix` selects a coordinated snapshot: it requires
/// `barrierTable`, and the marker it writes carries this prefix (see
/// [`super::markers`]) so the paired source's erasing removal can find an
/// orphan. Without it, the snapshot is read-only and returns no CDC cut.
pub fn start_snapshot(
    settings: CdcSettings,
    authentication: Authentication,
    source: String,
    labels: Vec<String>,
    requested: Option<drasi_contracts::BootstrapLabels>,
    marker_prefix: Option<String>,
) -> Result<(Arc<SnapshotRun>, SnapshotRows)> {
    settings.validate()?;
    ensure!(
        marker_prefix.is_some() == settings.barrier_table.is_some(),
        "SQL Server snapshot mode and barrierTable disagree"
    );
    SnapshotRun::spawn(
        settings.max_rows,
        settings.max_bytes,
        settings.command_timeout(),
        move |sender, cancel, retry| {
            database_snapshot(
                settings,
                authentication,
                source,
                TableSelection {
                    configured: labels,
                    requested,
                },
                marker_prefix,
                sender,
                cancel,
                retry,
            )
        },
    )
}
/// The tables one snapshot reads: the configured label list is the upper
/// bound and the query's declared labels narrow it.
struct TableSelection {
    configured: Vec<String>,
    requested: Option<drasi_contracts::BootstrapLabels>,
}

impl TableSelection {
    fn reads(&self, table: &Table) -> bool {
        let configured = self.configured.is_empty()
            || self.configured.iter().any(|label| {
                label.eq_ignore_ascii_case(&table.name)
                    || label.eq_ignore_ascii_case(&table.canonical())
            });
        // A row's label is its table's name.
        configured && table_selected(self.requested.as_ref(), &table.name)
    }
}

/// Whether a table is read for a query declaring `labels` (`None` reads
/// every selected table).
pub fn table_selected(labels: Option<&drasi_contracts::BootstrapLabels>, table: &str) -> bool {
    labels.is_none_or(|labels| labels.requests_node(table))
}

fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<()> {
    ensure!(!*cancel.borrow(), "SQL Server snapshot cancelled");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn database_snapshot(
    settings: CdcSettings,
    authentication: Authentication,
    source: String,
    selection: TableSelection,
    marker_prefix: Option<String>,
    sender: Sender,
    cancel: watch::Receiver<bool>,
    retry: Arc<Notify>,
) -> Completion {
    let failed = |error: anyhow::Error| Completion {
        operation_error: Some(format!("{error:#}")),
        ..Default::default()
    };
    let connector = TiberiusConnector::new(&settings, &authentication);
    let mut session = match connector.client().await {
        Ok(client) => TiberiusSession::new(client),
        Err(error) => return failed(error),
    };
    let coordinated = marker_prefix.is_some();
    let mut marker = if coordinated {
        match connector.client().await {
            Ok(client) => Some(TiberiusSession::new(client)),
            Err(error) => return failed(error),
        }
    } else {
        None
    };
    let token = match marker_prefix.as_deref().map(new_marker).transpose() {
        Ok(token) => token,
        Err(error) => return failed(error),
    };
    let mut marker_table: Option<String> = None;
    let mut marker_attempted = false;
    // A cancelled run abandons the statement in flight at once: a query
    // blocked on an unresponsive server is dropped, and its connection with
    // it, instead of being waited for. SQL Server ends a dropped session's
    // transaction (and its cursor and table locks) when it reads the closed
    // connection.
    let mut abandoned = false;
    let operation = async {
        check_cancel(&cancel)?;
        ensure_snapshot_isolation(&mut session).await?;
        let catalog = if coordinated {
            Some(read_catalog(&mut session, &settings, false).await?)
        } else {
            None
        };
        let lock_timeout = i32::try_from(settings.command_timeout_ms)?;
        // The coordinated cut: the marker session locks every selected table
        // (waiting for in-flight writers), the reader establishes its
        // SNAPSHOT view while no selected-table write can commit, and the
        // marker's insert commits in the same transaction that releases the
        // locks. The view therefore holds exactly the changes committed
        // before the marker's LSN. Writers wait only for that short window,
        // never for the scan, the CDC capture or downstream backpressure.
        if let (Some(marker), Some(catalog)) = (marker.as_mut(), catalog.as_ref()) {
            marker
                .client_mut()
                .simple_query(format!(
                    "SET LOCK_TIMEOUT {lock_timeout}; \
                     SET TRANSACTION ISOLATION LEVEL READ COMMITTED; BEGIN TRANSACTION"
                ))
                .await?
                .into_results()
                .await?;
            for table in &catalog.tables {
                check_cancel(&cancel)?;
                marker
                    .client_mut()
                    .simple_query(format!(
                        "SELECT TOP (1) 1 AS locked FROM {} WITH (TABLOCK, HOLDLOCK)",
                        table.sql()
                    ))
                    .await?
                    .into_results()
                    .await?;
            }
        }
        session
            .client_mut()
            .simple_query(format!(
                "SET LOCK_TIMEOUT {lock_timeout}; \
                 SET TRANSACTION ISOLATION LEVEL SNAPSHOT; BEGIN TRANSACTION"
            ))
            .await?
            .into_results()
            .await?;
        let catalog = match catalog {
            Some(catalog) => catalog,
            None => read_snapshot_catalog(&mut session, &settings).await?,
        };
        // A SNAPSHOT transaction's view starts at its first data access.
        for table in &catalog.tables {
            check_cancel(&cancel)?;
            session
                .client_mut()
                .simple_query(format!("SELECT TOP (1) 1 AS seen FROM {}", table.sql()))
                .await?
                .into_results()
                .await?;
        }
        let boundary = if let (Some(marker), Some(token)) = (marker.as_mut(), token.as_deref()) {
            let barrier = settings.barrier()?.context("barrierTable missing")?;
            marker_table = Some(barrier.sql());
            let captures = marker
                .capture_instances()
                .await?
                .into_iter()
                .filter(|capture| barrier.matches(&capture.schema, &capture.table))
                .collect::<Vec<_>>();
            ensure!(
                captures.len() == 1,
                "the SQL Server barrier table must have exactly one CDC capture instance"
            );
            let change_table = format!("cdc.{}", quoted(&format!("{}_CT", captures[0].capture)));
            check_cancel(&cancel)?;
            marker_attempted = true;
            marker
                .client_mut()
                .execute(
                    format!(
                        "INSERT INTO {} (token) VALUES (CONVERT(uniqueidentifier, @P1))",
                        barrier.sql()
                    ),
                    &[&token],
                )
                .await?;
            marker
                .client_mut()
                .simple_query("COMMIT TRANSACTION")
                .await?
                .into_results()
                .await?;
            let deadline = tokio::time::Instant::now() + settings.command_timeout();
            let boundary = loop {
                check_cancel(&cancel)?;
                let rows = marker
                    .client_mut()
                    .query(
                        format!(
                            "SELECT __$start_lsn FROM {change_table} \
                             WHERE token = CONVERT(uniqueidentifier, @P1) AND __$operation = 2"
                        ),
                        &[&token],
                    )
                    .await?
                    .into_first_result()
                    .await?;
                if let Some(row) = rows.first() {
                    break *Lsn::from_bytes(
                        row.try_get::<&[u8], _>(0)?.context("barrier LSN missing")?,
                    )?
                    .as_bytes();
                }
                ensure!(
                    tokio::time::Instant::now() < deadline,
                    "SQL Server CDC barrier capture timed out; check that the capture job runs"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            };
            Some(Cursor::boundary(catalog.binding, boundary))
        } else {
            None
        };
        stream_tables(
            &mut session,
            &settings,
            &source,
            &selection,
            &catalog,
            &sender,
            &cancel,
        )
        .await?;
        let verified = if coordinated {
            read_catalog(&mut session, &settings, false).await?
        } else {
            read_snapshot_catalog(&mut session, &settings).await?
        };
        ensure!(
            verified.binding == catalog.binding,
            "SQL Server schema changed during the snapshot"
        );
        if let Some(boundary) = &boundary {
            let captures: Vec<&str> = catalog.tables.iter().map(|t| t.capture.as_str()).collect();
            for min in session.min_lsns(&captures).await? {
                ensure!(
                    min != [0; 10] && min <= boundary.lsn,
                    "SQL Server snapshot CDC boundary expired before completion"
                );
            }
        }
        check_cancel(&cancel)?;
        session
            .client_mut()
            .simple_query("COMMIT TRANSACTION")
            .await?
            .into_results()
            .await?;
        Ok::<_, anyhow::Error>(boundary)
    };
    let result = match unless_cancelled(&cancel, operation).await {
        Some(result) => result,
        None => {
            abandoned = true;
            Err(anyhow::anyhow!("SQL Server snapshot cancelled"))
        }
    };
    let io = io_timeout(&settings);
    // The reader holds no persistent state: its transaction and cursor end
    // with its session. Roll back on a connection that is still in step;
    // otherwise (or when that does not answer within one I/O timeout, or a
    // stop arrives) drop the connection, which ends the session.
    if abandoned {
        drop(session);
    } else {
        release(
            session,
            "IF CURSOR_STATUS('global','drasi_cdc_snapshot')>=0 CLOSE drasi_cdc_snapshot;
            IF CURSOR_STATUS('global','drasi_cdc_snapshot')>=-1 DEALLOCATE drasi_cdc_snapshot;
            IF @@TRANCOUNT>0 ROLLBACK TRANSACTION",
            io,
            &retry,
        )
        .await;
    }
    // A failure inside the cut leaves the marker session's table locks held;
    // release them before anything else. An abandoned marker session is
    // dropped: SQL Server rolls its transaction back and frees the locks.
    let marker = match marker {
        Some(session) if !abandoned => release_locks(session, io, &retry).await,
        _ => None,
    };
    // The marker is the snapshot's only persistent state. Delete it,
    // retrying on fresh connections until the server answers.
    let cleanup = match (marker_attempted, marker_table.as_deref()) {
        (true, Some(table)) => match i32::try_from(settings.command_timeout_ms) {
            Ok(lock_timeout) => {
                let mut cleanup = MarkerCleanup {
                    connector: &connector,
                    marker,
                    table,
                    token: token.as_deref().unwrap_or_default(),
                    lock_timeout,
                };
                retry_cleanup(&mut cleanup, io, &retry, &cancel).await
            }
            Err(error) => Err(error.into()),
        },
        (true, None) => Err(anyhow::anyhow!("owned marker table lost")),
        (false, _) => Ok(()),
    };
    let cleanup_error = cleanup.err().map(|error| {
        format!(
            "SQL Server snapshot cleanup not confirmed for marker {token:?}: {error:#}; the \
             source's erasing removal deletes orphaned markers"
        )
    });
    match result {
        Ok(boundary) => Completion {
            boundary,
            operation_error: None,
            cleanup_error,
        },
        Err(error) => Completion {
            boundary: None,
            operation_error: Some(format!("{error:#}")),
            cleanup_error,
        },
    }
}

/// Runs `statement` on `session` within one I/O timeout, unless a stop
/// arrives first, then drops the connection. A session that did not answer
/// is simply dropped, which ends it on the server.
async fn release(mut session: TiberiusSession, statement: &str, io: Duration, retry: &Notify) {
    let attempt = async {
        session
            .client_mut()
            .simple_query(statement)
            .await?
            .into_results()
            .await?;
        Ok::<_, anyhow::Error>(())
    };
    match unless_retried(retry, tokio::time::timeout(io, attempt)).await {
        Some(Ok(Ok(()))) => {}
        Some(Ok(Err(error))) => {
            log::debug!("SQL Server snapshot session release failed; dropping it: {error:#}")
        }
        Some(Err(_)) => log::debug!("SQL Server snapshot session release timed out; dropping it"),
        None => log::debug!("SQL Server snapshot session release abandoned by a stop"),
    }
}

/// Rolls back the marker session's open transaction, releasing its table
/// locks. Returns the session when it is still in step, or `None` after
/// dropping a session that did not answer.
async fn release_locks(
    mut session: TiberiusSession,
    io: Duration,
    retry: &Notify,
) -> Option<TiberiusSession> {
    let attempt = async {
        session
            .client_mut()
            .simple_query("IF @@TRANCOUNT>0 ROLLBACK TRANSACTION")
            .await?
            .into_results()
            .await?;
        Ok::<_, anyhow::Error>(())
    };
    match unless_retried(retry, tokio::time::timeout(io, attempt)).await {
        Some(Ok(Ok(()))) => Some(session),
        outcome => {
            log::warn!(
                "SQL Server snapshot marker session did not release its locks ({}); dropping it",
                match outcome {
                    Some(Ok(Err(error))) => format!("{error:#}"),
                    Some(Err(_)) => "timed out".into(),
                    _ => "abandoned by a stop".into(),
                }
            );
            None
        }
    }
}

/// One owned cleanup, retried until the server answers.
#[async_trait::async_trait]
trait Cleanup: Send {
    /// One attempt. It may reuse a connection that is still in step.
    async fn attempt(&mut self) -> Result<()>;
    /// Drops the connection an abandoned or failed attempt used.
    fn abandon(&mut self);
}

/// Runs `cleanup` until it succeeds. Each attempt is bounded by `io`, and a
/// stop (`retry`) abandons the attempt in flight and starts a fresh one at
/// once. Transport failures and timeouts are logged and retried with backoff;
/// any other failure, or the run's retirement, is returned.
async fn retry_cleanup(
    cleanup: &mut dyn Cleanup,
    io: Duration,
    retry: &Notify,
    cancel: &watch::Receiver<bool>,
) -> Result<()> {
    let mut failures = 0u32;
    loop {
        let failure = match unless_retried(retry, tokio::time::timeout(io, cleanup.attempt())).await
        {
            Some(Ok(Ok(()))) => return Ok(()),
            None => {
                log::info!("SQL Server snapshot cleanup restarted by a stop");
                cleanup.abandon();
                continue;
            }
            Some(Ok(Err(error))) if !super::error::is_transient(&error) => return Err(error),
            Some(Ok(Err(error))) => error,
            Some(Err(elapsed)) => anyhow::Error::from(elapsed)
                .context("the SQL Server cleanup did not answer within one I/O timeout"),
        };
        log::error!("SQL Server snapshot cleanup pending: {failure:#}");
        cleanup.abandon();
        anyhow::ensure!(
            cancel.has_changed().is_ok(),
            "the SQL Server snapshot was retired before its cleanup finished: {failure:#}"
        );
        let delay = drasi_contracts::reconnect::delay(CLEANUP_BACKOFF, io, failures, None);
        failures = failures.saturating_add(1);
        unless_retried(retry, tokio::time::sleep(delay)).await;
    }
}

/// Deletes the snapshot's barrier marker: on the marker session while it is
/// in step, else on a fresh connection.
struct MarkerCleanup<'a> {
    connector: &'a TiberiusConnector,
    marker: Option<TiberiusSession>,
    table: &'a str,
    token: &'a str,
    lock_timeout: i32,
}

#[async_trait::async_trait]
impl Cleanup for MarkerCleanup<'_> {
    async fn attempt(&mut self) -> Result<()> {
        let session = match &mut self.marker {
            Some(session) => session,
            None => {
                let mut session = TiberiusSession::new(self.connector.client().await?);
                session
                    .client_mut()
                    .simple_query(format!("SET LOCK_TIMEOUT {}", self.lock_timeout))
                    .await?
                    .into_results()
                    .await?;
                self.marker.insert(session)
            }
        };
        session
            .client_mut()
            .execute(
                format!(
                    "DELETE FROM {} WHERE token = CONVERT(uniqueidentifier, @P1)",
                    self.table
                ),
                &[&self.token],
            )
            .await?;
        Ok(())
    }
    fn abandon(&mut self) {
        self.marker = None;
    }
}

/// Runs `operation` unless the run is cancelled first, which drops it (and
/// any connection it holds) and returns `None`.
async fn unless_cancelled<T>(
    cancel: &watch::Receiver<bool>,
    operation: impl Future<Output = Result<T>>,
) -> Option<Result<T>> {
    tokio::select! {
        biased;
        () = cancelled(cancel) => None,
        result = operation => Some(result),
    }
}

/// Both snapshot modes read under SNAPSHOT isolation, which the database
/// must allow; refuse with the fix instead of SQL Server's generic error.
async fn ensure_snapshot_isolation(session: &mut TiberiusSession) -> Result<()> {
    let rows = session
        .client_mut()
        .simple_query(
            "SELECT snapshot_isolation_state, DB_NAME() FROM sys.databases WHERE database_id = DB_ID()",
        )
        .await?
        .into_first_result()
        .await?;
    let row = rows
        .first()
        .context("SQL Server database metadata missing")?;
    let state = row
        .try_get::<u8, _>(0)?
        .context("snapshot isolation state missing")?;
    let database = row.try_get::<&str, _>(1)?.unwrap_or_default();
    ensure!(
        state == 1,
        "SQL Server initial loading reads under SNAPSHOT isolation, which database {database} \
         does not allow; run ALTER DATABASE {} SET ALLOW_SNAPSHOT_ISOLATION ON",
        quoted(database)
    );
    Ok(())
}

async fn stream_tables(
    session: &mut TiberiusSession,
    settings: &CdcSettings,
    source: &str,
    selection: &TableSelection,
    catalog: &Catalog,
    sender: &Sender,
    cancel: &watch::Receiver<bool>,
) -> Result<()> {
    let batch = settings.max_rows.min(64);
    let fetch = "FETCH NEXT FROM drasi_cdc_snapshot;".repeat(batch);
    let timestamp = u64::try_from(chrono::Utc::now().timestamp_millis())?;
    let client = session.client_mut();
    for table in &catalog.tables {
        if !selection.reads(table) {
            continue;
        }
        check_cancel(cancel)?;
        // GLOBAL is scoped to this dedicated SQL session, so it survives TDS
        // batches. It is never shared with application or another provider work.
        client
            .simple_query(format!(
                "DECLARE drasi_cdc_snapshot CURSOR GLOBAL FAST_FORWARD FOR SELECT {} FROM {};
            OPEN drasi_cdc_snapshot;",
                table.selection(),
                table.sql()
            ))
            .await?
            .into_results()
            .await?;
        loop {
            check_cancel(cancel)?;
            let mut rows = client.simple_query(&fetch).await?.into_row_stream();
            let mut count = 0;
            while let Some(row) = rows.try_next().await? {
                check_cancel(cancel)?;
                let node = element(source, table, properties(table, &row, 0)?, timestamp)?;
                drop(row);
                sender.send(SourceChange::Insert { element: node }).await?;
                count += 1;
            }
            if count < batch {
                break;
            }
        }
        client
            .simple_query("CLOSE drasi_cdc_snapshot; DEALLOCATE drasi_cdc_snapshot;")
            .await?
            .into_results()
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_core_types::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue,
    };
    fn row() -> SourceChange {
        let mut properties = ElementPropertyMap::new();
        properties.insert("text", ElementValue::String(Arc::from("Unicode 雪")));
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("s", "1"),
                    labels: Arc::from([Arc::from("Items")]),
                    effective_from: 1,
                },
                properties,
            },
        }
    }
    async fn bounded() -> Result<()> {
        let SourceChange::Insert { element } = row() else {
            panic!("row")
        };
        let size = element_size(&element)?;
        let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = sent.clone();
        let (run, mut rows) = SnapshotRun::spawn(
            1,
            size,
            Duration::from_secs(2),
            move |sender, _, _| async move {
                for _ in 0..1000 {
                    if let Err(error) = sender.send(row()).await {
                        return Completion {
                            operation_error: Some(error.to_string()),
                            ..Default::default()
                        };
                    }
                    count.fetch_add(1, Ordering::Release);
                }
                Completion {
                    boundary: Some(Cursor::boundary([1; 32], [7; 10])),
                    ..Default::default()
                }
            },
        )?;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(sent.load(Ordering::Acquire), 1);
        assert!(run.complete().await.is_err());
        let mut count = 0;
        while rows.next().await?.is_some() {
            count += 1;
        }
        assert_eq!(count, 1000);
        assert_eq!(run.complete().await?.expect("cut").lsn, [7; 10]);
        run.stop(Duration::from_secs(1)).await?;
        Ok(())
    }
    #[tokio::test]
    async fn large_stream_with_one_row_and_exact_byte_credit_current_thread() -> Result<()> {
        bounded().await
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn large_stream_with_one_row_and_exact_byte_credit_multi_thread() -> Result<()> {
        bounded().await
    }
    #[tokio::test]
    async fn oversized_record_fails_without_a_cut_and_cleanup_failure_never_becomes_success(
    ) -> Result<()> {
        let SourceChange::Insert { element } = row() else {
            panic!("row")
        };
        let bytes = element_size(&element)? - 1;
        let (run, mut rows) = SnapshotRun::spawn(
            1,
            bytes,
            Duration::from_secs(1),
            |sender, _, _| async move {
                let error = sender.send(row()).await.expect_err("oversized row");
                Completion {
                    operation_error: Some(error.to_string()),
                    cleanup_error: Some("rollback not confirmed".into()),
                    boundary: None,
                }
            },
        )?;
        assert!(rows.next().await.is_err());
        assert!(run.complete().await.is_err());
        assert!(run.stop(Duration::from_secs(1)).await.is_err());
        assert!(run.stop(Duration::from_secs(1)).await.is_err());
        Ok(())
    }
    #[tokio::test]
    async fn cancellation_retains_worker_until_cleanup_and_does_not_deadlock_on_full_queue(
    ) -> Result<()> {
        let (release, cleanup) = tokio::sync::oneshot::channel::<()>();
        let (run, rows) =
            SnapshotRun::spawn(1, 4096, Duration::from_secs(1), |sender, _, _| async move {
                sender.send(row()).await.expect("first");
                let failed = sender.send(row()).await.is_err();
                cleanup.await.expect("cleanup release");
                Completion {
                    operation_error: failed.then(|| "cancelled".into()),
                    ..Default::default()
                }
            })?;
        tokio::time::sleep(Duration::from_millis(10)).await;
        drop(rows);
        assert!(run.stop(Duration::from_millis(1)).await.is_err());
        release.send(()).expect("release");
        run.stop(Duration::from_secs(1)).await?;
        assert!(run.complete().await.is_err());
        Ok(())
    }
    #[tokio::test]
    async fn cancelling_an_eof_wait_never_publishes_a_cut_before_cleanup() -> Result<()> {
        let (release, cleanup) = tokio::sync::oneshot::channel::<()>();
        let (run, mut rows) =
            SnapshotRun::spawn(1, 4096, Duration::from_secs(2), |sender, _, _| async move {
                drop(sender);
                cleanup.await.expect("cleanup gate");
                Completion {
                    boundary: Some(Cursor::boundary([1; 32], [8; 10])),
                    ..Default::default()
                }
            })?;
        {
            let mut next = Box::pin(rows.next());
            tokio::select! {
                result=&mut next=>panic!("EOF before cleanup: {result:?}"),
                _=tokio::time::sleep(Duration::from_millis(5))=>{}
            }
        }
        assert!(run.complete().await.is_err());
        release.send(()).expect("release");
        assert!(rows.next().await?.is_none());
        assert!(run.complete().await?.is_some());
        run.stop(Duration::from_secs(1)).await?;
        Ok(())
    }
    #[tokio::test]
    async fn stop_timeout_includes_waiting_for_an_owned_eof_reader() -> Result<()> {
        let (release, cleanup) = tokio::sync::oneshot::channel::<()>();
        let (run, mut rows) =
            SnapshotRun::spawn(1, 4096, Duration::from_secs(2), |sender, _, _| async move {
                drop(sender);
                cleanup.await.expect("cleanup gate");
                Completion::default()
            })?;
        let mut pending = Box::pin(rows.next());
        tokio::select! {
            result=&mut pending=>panic!("unexpected completion: {result:?}"),
            _=tokio::time::sleep(Duration::from_millis(5))=>{}
        }
        assert!(tokio::time::timeout(
            Duration::from_millis(50),
            run.stop(Duration::from_millis(1))
        )
        .await?
        .is_err());
        release.send(()).expect("release");
        assert!(pending.await.is_err());
        run.stop(Duration::from_secs(1)).await?;
        assert!(run.complete().await.is_err());
        Ok(())
    }

    /// A stop abandons a query blocked on an unresponsive server at once and
    /// drops the connection it holds, instead of waiting for the query.
    async fn abandons_a_blocked_query() -> Result<()> {
        let connection = Arc::new(());
        let held = connection.clone();
        let (run, _rows) = SnapshotRun::spawn(
            1,
            4096,
            Duration::from_secs(3600),
            move |_sender, cancel, _retry| async move {
                let outcome = unless_cancelled(&cancel, async move {
                    let _connection = held;
                    std::future::pending::<Result<()>>().await
                })
                .await;
                Completion {
                    operation_error: outcome.is_none().then(|| "cancelled".into()),
                    ..Default::default()
                }
            },
        )?;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(Arc::strong_count(&connection), 2, "the query holds it");
        tokio::time::timeout(Duration::from_secs(1), run.stop(Duration::from_secs(3600)))
            .await
            .expect("the stop does not wait for the blocked query")?;
        assert_eq!(
            Arc::strong_count(&connection),
            1,
            "the connection is dropped"
        );
        assert!(run.complete().await.is_err());
        Ok(())
    }
    #[tokio::test]
    async fn a_stop_abandons_a_blocked_query_at_once_current_thread() -> Result<()> {
        abandons_a_blocked_query().await
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_abandons_a_blocked_query_at_once_multi_thread() -> Result<()> {
        abandons_a_blocked_query().await
    }

    /// A cleanup whose attempts stall while the server does not answer, and
    /// keep stalling after it answers again (the request was lost), as the
    /// MySQL `standalone_cleanup` case showed.
    struct Stalling {
        answering: Arc<AtomicBool>,
        attempts: Arc<std::sync::atomic::AtomicUsize>,
        abandoned: Arc<std::sync::atomic::AtomicUsize>,
        transient_failures: usize,
    }
    #[async_trait::async_trait]
    impl Cleanup for Stalling {
        async fn attempt(&mut self) -> Result<()> {
            self.attempts.fetch_add(1, Ordering::AcqRel);
            if self.transient_failures > 0 {
                self.transient_failures -= 1;
                return Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset).into());
            }
            if !self.answering.load(Ordering::Acquire) {
                std::future::pending::<()>().await;
            }
            Ok(())
        }
        fn abandon(&mut self) {
            self.abandoned.fetch_add(1, Ordering::AcqRel);
        }
    }

    #[tokio::test]
    async fn a_later_stop_restarts_cleanup_that_stalled_on_an_unresponsive_server() -> Result<()> {
        let answering = Arc::new(AtomicBool::new(false));
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let abandoned = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut cleanup = Stalling {
            answering: answering.clone(),
            attempts: attempts.clone(),
            abandoned: abandoned.clone(),
            transient_failures: 0,
        };
        let (run, _rows) = SnapshotRun::spawn(
            1,
            4096,
            Duration::from_secs(3600),
            move |_sender, cancel, retry| async move {
                // An I/O timeout longer than the test: only a stop restarts
                // a stalled attempt.
                let cleanup =
                    retry_cleanup(&mut cleanup, Duration::from_secs(3600), &retry, &cancel).await;
                Completion {
                    cleanup_error: cleanup.err().map(|error| format!("{error:#}")),
                    ..Default::default()
                }
            },
        )?;
        while attempts.load(Ordering::Acquire) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // The server does not answer: the stop gives up, keeping the cleanup
        // owned. It restarted the stalled attempt, which stalls again.
        assert!(run.stop(Duration::from_millis(50)).await.is_err());
        assert_eq!(attempts.load(Ordering::Acquire), 2);
        answering.store(true, Ordering::Release);
        // The server answers again, but the attempt in flight never will: a
        // later stop starts a fresh one at once and succeeds.
        tokio::time::timeout(Duration::from_secs(1), run.stop(Duration::from_secs(3600)))
            .await
            .expect("a fresh attempt runs at once")?;
        assert_eq!(attempts.load(Ordering::Acquire), 3);
        assert_eq!(abandoned.load(Ordering::Acquire), 2);
        Ok(())
    }

    #[tokio::test]
    async fn cleanup_retries_transport_failures_and_reports_other_failures() -> Result<()> {
        let (_cancel, stop) = watch::channel(false);
        let retry = Notify::new();
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut flaky = Stalling {
            answering: Arc::new(AtomicBool::new(true)),
            attempts: attempts.clone(),
            abandoned: Arc::default(),
            transient_failures: 2,
        };
        retry_cleanup(&mut flaky, Duration::from_secs(5), &retry, &stop).await?;
        assert_eq!(attempts.load(Ordering::Acquire), 3);
        struct Denied;
        #[async_trait::async_trait]
        impl Cleanup for Denied {
            async fn attempt(&mut self) -> Result<()> {
                anyhow::bail!("DELETE permission denied")
            }
            fn abandon(&mut self) {}
        }
        let error = retry_cleanup(&mut Denied, Duration::from_secs(5), &retry, &stop)
            .await
            .expect_err("a permanent failure is not retried");
        assert!(format!("{error:#}").contains("permission"));
        // A retired run stops retrying and reports the pending cleanup.
        let (cancel, retired) = watch::channel(false);
        drop(cancel);
        let mut failing = Stalling {
            answering: Arc::new(AtomicBool::new(true)),
            attempts: Arc::default(),
            abandoned: Arc::default(),
            transient_failures: usize::MAX,
        };
        let error = retry_cleanup(&mut failing, Duration::from_secs(5), &retry, &retired)
            .await
            .expect_err("a retired run gives up");
        assert!(format!("{error:#}").contains("retired"), "{error:#}");
        Ok(())
    }
}
