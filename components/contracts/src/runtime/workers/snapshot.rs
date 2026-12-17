// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The owned worker of a standalone snapshot.

use crate::sync::MutexExt;
use std::{
    future::Future,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use tokio::{
    sync::{Notify, RwLock},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use super::{
    join_owned_worker_gracefully, spawn_owned_scoped_blocking_worker, spawn_owned_scoped_worker,
    WorkerCompletion,
};

/// The worker of a standalone snapshot provider, which reads its source
/// outside the provider's operations and hands rows to the snapshot stream.
///
/// At most one run is owned at a time: a run starts only after the previous
/// worker was joined. Each run has its own [`CancellationToken`], which the
/// work observes and the snapshot stream cancels when it is dropped, so a
/// stale stream never stops a later run. The worker runs in the initiating
/// telemetry context, and a failed run is logged under the snapshot's name.
/// Joins wait gracefully, retaining the worker after a timeout. A provider's
/// stop uses [`Self::stop`], which returns only a failure of stopping, never
/// the run's own; [`Self::join`] returns the run's result, for the snapshot
/// stream. Dropping the owner cancels the run and aborts a worker that was
/// never joined.
///
/// Work whose cleanup retries against an external system (for example
/// retiring sessions on a server that stopped answering) waits on
/// [`Self::cleanup_retries`]: every [`Self::cancel`] notifies it, so a later
/// stop makes an attempt in flight start afresh.
pub struct SnapshotWorker<T> {
    name: &'static str,
    worker: RwLock<Option<JoinHandle<anyhow::Result<T>>>>,
    run: Mutex<Option<SnapshotRun>>,
    runs: AtomicU64,
    timeout: Duration,
    retries: Arc<Notify>,
}

/// One run of a [`SnapshotWorker`]: its cancellation, which the snapshot
/// stream holds.
#[derive(Clone, Debug)]
pub struct SnapshotRun {
    id: u64,
    cancellation: CancellationToken,
}

impl std::ops::Deref for SnapshotRun {
    type Target = CancellationToken;

    fn deref(&self) -> &CancellationToken {
        &self.cancellation
    }
}

impl<T: Send + 'static> SnapshotWorker<T> {
    /// Returns a worker named `name` in log lines and errors (for example `"SQLite
    /// file snapshot"`), whose joins wait at most `timeout`.
    pub fn new(name: &'static str, timeout: Duration) -> Self {
        Self {
            name,
            worker: RwLock::new(None),
            run: Mutex::new(None),
            runs: AtomicU64::new(0),
            timeout,
            retries: Arc::new(Notify::new()),
        }
    }

    /// Notified by every [`Self::cancel`]: owned cleanup abandons the attempt
    /// in flight and starts again.
    pub fn cleanup_retries(&self) -> Arc<Notify> {
        self.retries.clone()
    }

    /// Returns whether a worker is owned: running, or finished but not yet joined.
    pub async fn is_owned(&self) -> bool {
        self.worker.read().await.is_some()
    }

    /// Returns whether the owned worker has exited and awaits its join.
    pub async fn is_finished(&self) -> bool {
        self.worker
            .read()
            .await
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
    }

    /// Starts `work` with a new run's cancellation, which is returned.
    /// Refused while a previous worker is owned.
    pub async fn spawn<F, W>(&self, work: W) -> anyhow::Result<SnapshotRun>
    where
        W: FnOnce(CancellationToken) -> F,
        F: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let run = self.next_run();
        let name = self.name;
        let work = work(run.cancellation.clone());
        spawn_owned_scoped_worker(&self.worker, async move { logged(name, work.await) })
            .await
            .map_err(|error| anyhow::Error::new(error).context(format!("{name} is still owned")))?;
        self.set_run(Some(run.clone()));
        Ok(run)
    }

    /// [`Self::spawn`] for blocking work, which polls
    /// [`CancellationToken::is_cancelled`].
    pub async fn spawn_blocking<W>(&self, work: W) -> anyhow::Result<SnapshotRun>
    where
        W: FnOnce(CancellationToken) -> anyhow::Result<T> + Send + 'static,
    {
        let run = self.next_run();
        let name = self.name;
        let cancellation = run.cancellation.clone();
        spawn_owned_scoped_blocking_worker(&self.worker, move || logged(name, work(cancellation)))
            .await
            .map_err(|error| anyhow::Error::new(error).context(format!("{name} is still owned")))?;
        self.set_run(Some(run.clone()));
        Ok(run)
    }

    /// Returns whether `run` is the current, uncancelled run.
    pub fn is_current(&self, run: &SnapshotRun) -> bool {
        !run.is_cancelled()
            && self
                .run
                .lock_recover()
                .as_ref()
                .is_some_and(|current| current.id == run.id)
    }

    fn next_run(&self) -> SnapshotRun {
        SnapshotRun {
            id: self.runs.fetch_add(1, Ordering::Relaxed),
            cancellation: CancellationToken::new(),
        }
    }

    /// Cancels the current run, if any, and notifies
    /// [`Self::cleanup_retries`].
    pub fn cancel(&self) {
        if let Some(run) = self.run.lock_recover().as_ref() {
            run.cancel();
        }
        self.retries.notify_waiters();
    }

    /// Waits for the worker within the configured timeout. `None` when no
    /// worker is owned.
    pub async fn join(&self) -> anyhow::Result<Option<T>> {
        self.join_within(self.timeout).await
    }

    /// [`Self::join`] within `timeout`. A worker that does not exit in time
    /// stays owned for another join.
    pub async fn join_within(&self, timeout: Duration) -> anyhow::Result<Option<T>> {
        let mut worker = self.worker.write().await;
        let result = join_owned_worker_gracefully(&mut worker, timeout).await;
        if worker.is_none() {
            self.set_run(None);
        }
        match result? {
            WorkerCompletion::Completed(result) => result.map(Some),
            WorkerCompletion::Absent => Ok(None),
            WorkerCompletion::Cancelled => anyhow::bail!("{} worker was cancelled", self.name),
        }
    }

    /// Cancels the current run and joins its worker within the configured
    /// timeout, for a provider's stop. Returns only a failure of stopping:
    /// a worker still running at the timeout, which stays owned so a later
    /// stop joins it. The run's own failure or panic was reported when it
    /// happened (logged here, and returned to the snapshot stream), so stop
    /// logs it at debug and succeeds.
    pub async fn stop(&self) -> anyhow::Result<()> {
        self.stop_within(self.timeout).await
    }

    /// [`Self::stop`] within `timeout`.
    pub async fn stop_within(&self, timeout: Duration) -> anyhow::Result<()> {
        self.cancel();
        let mut worker = self.worker.write().await;
        let result = join_owned_worker_gracefully(&mut worker, timeout).await;
        if worker.is_none() {
            self.set_run(None);
        }
        match result {
            Ok(WorkerCompletion::Completed(Err(error))) => {
                log::debug!("{} failure seen again at stop: {error:#}", self.name);
                Ok(())
            }
            Ok(_) => Ok(()),
            Err(super::WorkerCleanupError::Join(error)) => {
                log::debug!("{} failure seen again at stop: {error}", self.name);
                Ok(())
            }
            Err(error) => Err(anyhow::Error::new(error).context(format!(
                "{} is still running at the stop deadline",
                self.name
            ))),
        }
    }

    fn set_run(&self, run: Option<SnapshotRun>) {
        *self.run.lock_recover() = run;
    }
}

impl<T> Drop for SnapshotWorker<T> {
    fn drop(&mut self) {
        if let Some(run) = self.run.get_mut_recover().as_ref() {
            run.cancel();
        }
        if let Some(worker) = self.worker.get_mut() {
            worker.abort();
            log::warn!("{} dropped without awaited cleanup", self.name);
        }
    }
}

fn logged<T>(name: &str, result: anyhow::Result<T>) -> anyhow::Result<T> {
    if let Err(error) = &result {
        log::error!("{name} failed: {error:#}");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn one_run_at_a_time_and_each_run_cancels_only_itself() {
        let worker = SnapshotWorker::<bool>::new("test snapshot", Duration::from_secs(5));
        let first = worker
            .spawn(|run| async move {
                run.cancelled().await;
                Ok(false)
            })
            .await
            .expect("first run");
        assert!(worker.is_owned().await && worker.is_current(&first));
        assert!(
            worker.spawn(|_| async { Ok(true) }).await.is_err(),
            "a second run waits for the join"
        );
        worker.cancel();
        assert!(!worker.is_current(&first));
        assert_eq!(worker.join().await.expect("joined"), Some(false));
        assert_eq!(worker.join().await.expect("absent"), None);

        let second = worker
            .spawn_blocking(|run| Ok(!run.is_cancelled()))
            .await
            .expect("second run");
        first.cancel();
        assert!(
            !second.is_cancelled(),
            "a stale stream stops only its own run"
        );
        assert_eq!(worker.join().await.expect("joined"), Some(true));
        worker
            .spawn(|_| async { anyhow::bail!("unreadable") })
            .await
            .expect("third run");
        assert!(worker.join().await.is_err());
    }

    #[tokio::test]
    async fn stop_returns_only_a_failure_of_stopping() {
        let worker = SnapshotWorker::<()>::new("test snapshot", Duration::from_secs(5));
        worker
            .spawn(|_| async { anyhow::bail!("unreadable") })
            .await
            .expect("failing run");
        worker
            .stop()
            .await
            .expect("the run's own failure was reported when it happened");
        assert!(!worker.is_owned().await);

        let (release, released) = tokio::sync::oneshot::channel::<()>();
        worker
            .spawn(|_| async move {
                let _ = released.await;
                Ok(())
            })
            .await
            .expect("run that ignores cancellation");
        let error = worker
            .stop_within(Duration::from_millis(10))
            .await
            .expect_err("a worker still running at the deadline fails stop");
        assert!(format!("{error:#}").contains("still running"), "{error:#}");
        assert!(worker.is_owned().await, "the worker stays owned");
        let _ = release.send(());
        worker.stop().await.expect("a later stop joins it");
        assert!(!worker.is_owned().await);
    }

    #[tokio::test]
    async fn dropping_the_owner_cancels_and_aborts_the_worker() {
        // Some copies only warned on drop and left the task running.
        let worker = SnapshotWorker::<()>::new("test snapshot", Duration::from_secs(5));
        let dropped = Arc::new(tokio::sync::Notify::new());
        let guard = dropped.clone();
        let run = worker
            .spawn(|_| async move {
                struct Signal(Arc<tokio::sync::Notify>);
                impl Drop for Signal {
                    fn drop(&mut self) {
                        self.0.notify_one();
                    }
                }
                let _signal = Signal(guard);
                std::future::pending::<anyhow::Result<()>>().await
            })
            .await
            .expect("run");
        tokio::task::yield_now().await;
        drop(worker);
        assert!(run.is_cancelled());
        tokio::time::timeout(Duration::from_secs(5), dropped.notified())
            .await
            .expect("the aborted worker's future was dropped");
    }
}
