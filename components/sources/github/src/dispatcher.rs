// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Runs the reads the source owes, in order per object.
//!
//! - Reads of one object never overlap, and each starts after the delivery
//!   that asked for it was admitted, so the last state applied is at least
//!   as new as every delivery about it: a late or repeated delivery cannot
//!   move an object backwards.
//! - Reads of different objects run concurrently, up to `readConcurrency`.
//! - Reads queued for an object that has not started yet are merged; a read
//!   asked for later (a pull request's closing references, read again a
//!   moment after it opens) waits its turn and merges with none.
//! - A state listed by a whole-repository read is applied only when no read
//!   of the object that started later was applied first.
//! - A transient failure is retried with jittered backoff (or when GitHub
//!   says, within an hour); a refusal drops the read, logged.
//! - A Pause lets the reads in flight finish and their journal writes commit
//!   before it is acknowledged. A Stop drops them: each stays owed in the
//!   journal until it is applied, and the next activation runs it.

use crate::{
    engine::Engine,
    store::{Batch, PendingRefresh},
};
use drasi_github_common::model::{Refresh, RepositoryRef};
use drasi_plugin_sdk::contracts::runtime::{
    reconnect,
    workers::{spawn_scoped_worker, StopRequest},
};
use drasi_plugin_sdk::lifecycle::{LifecycleError, PauseGate};
use futures::stream::{FuturesUnordered, StreamExt};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, oneshot},
    task::{JoinError, JoinHandle},
};

/// The first retry delay after a transient failure.
const FIRST_RETRY: Duration = Duration::from_secs(1);
/// The longest retry delay.
const LONGEST_RETRY: Duration = Duration::from_secs(300);
/// How long the start of an applied read is remembered.
const REMEMBER_READS: Duration = Duration::from_secs(3600);
/// The longest wait GitHub's `Retry-After` (or a rate limit's reset) is
/// followed for; GitHub's rate limits reset within the hour.
const LONGEST_REQUESTED: Duration = Duration::from_secs(3600);

/// What a job reads or writes, for ordering.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum JobKey {
    /// An issue or pull request, by kind prefix, repository ID and number.
    Numbered(String, u64, u64),
    /// A comment, by ID.
    Comment(u64),
    /// A review comment, by ID.
    ReviewComment(u64),
    /// A workflow run, by ID.
    Run(u64),
    /// The pull requests with a head commit.
    Head(u64, String),
    /// A repository, by ID.
    Repository(u64),
    /// A release, by ID.
    Release(u64),
    /// A milestone, by repository ID and number.
    Milestone(u64, u64),
    /// The issues a pull request closes, by repository ID and its number.
    Closing(u64, u64),
    /// An issue's parent, by repository ID and its number.
    Parent(u64, u64),
}

impl JobKey {
    /// The key of issue or pull request (`kind`) `number`.
    pub(crate) fn of(kind: &str, repository: &RepositoryRef, number: u64) -> Self {
        Self::Numbered(kind.to_owned(), repository.id, number)
    }

    fn of_pending(pending: &PendingRefresh) -> Self {
        let repository = pending.repository.id;
        match &pending.refresh {
            Refresh::Issue { number, .. } => Self::Numbered("issue".into(), repository, *number),
            Refresh::PullRequest { number, .. } => {
                Self::Numbered("pull_request".into(), repository, *number)
            }
            Refresh::IssueComment { id, .. } => Self::Comment(*id),
            Refresh::WorkflowRun { id, .. } => Self::Run(*id),
            Refresh::Head { sha, .. } => Self::Head(repository, sha.clone()),
            Refresh::Repository { .. } => Self::Repository(repository),
            Refresh::ReviewComment { id, .. } => Self::ReviewComment(*id),
            Refresh::Release { id, .. } => Self::Release(*id),
            Refresh::Milestone { number, .. } => Self::Milestone(repository, *number),
            Refresh::ClosingIssues { number, .. } => Self::Closing(repository, *number),
            Refresh::Parent { number, .. } => Self::Parent(repository, *number),
        }
    }
}

/// One job.
pub(crate) enum Job {
    /// Queued reads (their pending IDs) of one object.
    Read {
        ids: Vec<u64>,
        pending: PendingRefresh,
    },
    /// The write of an object as a whole-repository read listed it, read at
    /// `started`.
    Listed {
        key: JobKey,
        batch: Box<Batch>,
        started: Instant,
        done: oneshot::Sender<()>,
    },
}

struct Queued {
    key: JobKey,
    job: Job,
    not_before: Option<Instant>,
}

enum Outcome {
    /// Applied, with the read's start.
    Applied(Instant),
    /// Skipped: a newer read was applied.
    Skipped,
    /// Retry later.
    Retry(Job, Duration),
    /// Dropped.
    Dropped,
}

/// What the dispatcher keeps about the reads it runs.
#[derive(Default)]
struct Ledger {
    queue: VecDeque<Queued>,
    running: HashSet<JobKey>,
    applied: HashMap<JobKey, Instant>,
    attempts: HashMap<JobKey, u32>,
}

impl Ledger {
    /// Settles a finished read: records an applied one, and queues a retry
    /// with jittered backoff.
    fn settle(&mut self, joined: Result<(JobKey, Outcome), JoinError>) -> anyhow::Result<()> {
        let (key, outcome) = match joined {
            Ok(joined) => joined,
            Err(error) if error.is_cancelled() => return Ok(()),
            // The same retryable failure the SDK reports for the panic,
            // whichever the graph observes first.
            Err(error) => {
                return Err(LifecycleError::retryable(anyhow::anyhow!(
                    "a GitHub read panicked: {error}"
                ))
                .into())
            }
        };
        self.running.remove(&key);
        match outcome {
            Outcome::Applied(started) => {
                self.attempts.remove(&key);
                self.applied.retain(|_, at| at.elapsed() < REMEMBER_READS);
                self.applied.insert(key, started);
            }
            Outcome::Skipped | Outcome::Dropped => {
                self.attempts.remove(&key);
            }
            Outcome::Retry(job, requested) => {
                let attempt = self.attempts.entry(key.clone()).or_default();
                let delay = reconnect::delay(
                    FIRST_RETRY,
                    LONGEST_RETRY,
                    *attempt,
                    Some(requested.min(LONGEST_REQUESTED)),
                );
                *attempt = attempt.saturating_add(1);
                // A retry goes first: it is older than what was queued since.
                self.queue.push_front(Queued {
                    key,
                    job,
                    not_before: Instant::now().checked_add(delay),
                });
            }
        }
        Ok(())
    }
}

/// Runs jobs until the activation stops. `initial` are the reads queued
/// before this activation.
pub(crate) async fn run(
    engine: Arc<Engine>,
    mut jobs: mpsc::UnboundedReceiver<Job>,
    mut gate: PauseGate,
    mut stop: StopRequest,
    initial: Vec<(u64, PendingRefresh)>,
) -> anyhow::Result<()> {
    let concurrency = usize::try_from(engine.config.read_concurrency)
        .unwrap_or(1)
        .max(1);
    let mut ledger = Ledger::default();
    for (id, pending) in initial {
        enqueue(
            &mut ledger.queue,
            Job::Read {
                ids: vec![id],
                pending,
            },
        );
    }
    let mut tasks: FuturesUnordered<JoinHandle<(JobKey, Outcome)>> = FuturesUnordered::new();
    let result = loop {
        if gate.is_pause_requested() {
            // Nothing reads GitHub or writes the journal while paused: the
            // reads in flight finish, and their writes commit, first.
            let drained = tokio::select! {
                _ = stop.requested() => break Ok(()),
                drained = async {
                    while let Some(joined) = tasks.next().await {
                        ledger.settle(joined)?;
                    }
                    engine.work.idle().await;
                    anyhow::Ok(())
                } => drained,
            };
            if let Err(error) = drained {
                break Err(error);
            }
        }
        if !gate.wait_running().await {
            break Ok(());
        }
        let now = Instant::now();
        let mut index = 0;
        while tasks.len() < concurrency && index < ledger.queue.len() {
            let ready = !ledger.running.contains(&ledger.queue[index].key)
                && ledger.queue[index].not_before.is_none_or(|at| at <= now);
            if !ready {
                index += 1;
                continue;
            }
            let Some(queued) = ledger.queue.remove(index) else {
                break;
            };
            ledger.running.insert(queued.key.clone());
            let newer = ledger.applied.get(&queued.key).copied();
            let engine = engine.clone();
            let key = queued.key;
            tasks.push(spawn_scoped_worker(async move {
                let outcome = execute(&engine, queued.job, newer).await;
                (key, outcome)
            }));
        }
        let wake = ledger
            .queue
            .iter()
            .filter(|queued| !ledger.running.contains(&queued.key))
            .filter_map(|queued| queued.not_before)
            .min();
        tokio::select! {
            biased;
            _ = stop.requested() => break Ok(()),
            job = jobs.recv() => match job {
                Some(job) => enqueue(&mut ledger.queue, job),
                None => break Ok(()),
            },
            Some(joined) = tasks.next(), if !tasks.is_empty() => {
                if let Err(error) = ledger.settle(joined) {
                    break Err(error);
                }
            }
            _ = sleep_until(wake), if wake.is_some() => {}
            _ = gate.pause_requested() => {}
        }
    };
    for task in tasks.iter() {
        task.abort();
    }
    while tasks.next().await.is_some() {}
    result
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

/// Queues `job`, merging a read due now with a queued read of the same
/// object that is due now too. A read asked for later waits until then.
fn enqueue(queue: &mut VecDeque<Queued>, job: Job) {
    let key = match &job {
        Job::Read { pending, .. } => JobKey::of_pending(pending),
        Job::Listed { key, .. } => key.clone(),
    };
    let not_before = match &job {
        Job::Read { pending, .. } => pending.not_before.and_then(due),
        Job::Listed { .. } => None,
    };
    if let (Job::Read { ids, .. }, None) = (&job, not_before) {
        if let Some(Queued {
            job: Job::Read { ids: queued, .. },
            not_before: None,
            ..
        }) = queue.iter_mut().find(|queued| {
            queued.key == key
                && matches!(queued.job, Job::Read { .. })
                && queued.not_before.is_none()
        }) {
            queued.extend(ids.iter().copied());
            return;
        }
    }
    queue.push_back(Queued {
        key,
        job,
        not_before,
    });
}

/// When a read asked for at `at` (Unix milliseconds) is due, unless it is
/// due already.
fn due(at: u64) -> Option<Instant> {
    let now = crate::store::now();
    (at > now)
        .then(|| Instant::now().checked_add(Duration::from_millis(at - now).min(REMEMBER_READS)))
        .flatten()
}

async fn execute(engine: &Arc<Engine>, job: Job, newer: Option<Instant>) -> Outcome {
    match job {
        Job::Listed {
            batch,
            started,
            done,
            key,
        } => {
            if newer.is_some_and(|applied| applied > started) {
                let _ = done.send(());
                return Outcome::Skipped;
            }
            let outcome = match engine.apply(*batch.clone()).await {
                Ok(_) => Outcome::Applied(started),
                Err(error) => {
                    log::warn!("GitHub: the state of {key:?} was not written: {error:#}");
                    return Outcome::Retry(
                        Job::Listed {
                            key,
                            batch,
                            started,
                            done,
                        },
                        FIRST_RETRY,
                    );
                }
            };
            let _ = done.send(());
            outcome
        }
        Job::Read { ids, pending } => {
            let started = Instant::now();
            let read = engine.read(&pending, crate::store::now()).await;
            match read {
                Ok(mut batch) => {
                    batch.done = ids.clone();
                    match engine.apply(batch).await {
                        Ok(_) => Outcome::Applied(started),
                        Err(error) => {
                            log::warn!(
                                "GitHub: the read of {:?} was not written: {error:#}",
                                pending.refresh
                            );
                            Outcome::Retry(Job::Read { ids, pending }, FIRST_RETRY)
                        }
                    }
                }
                Err(error) if error.transient => {
                    log::debug!(
                        "GitHub: reading {:?} failed, will retry: {error}",
                        pending.refresh
                    );
                    Outcome::Retry(
                        Job::Read { ids, pending },
                        error.retry_after.unwrap_or(FIRST_RETRY),
                    )
                }
                Err(error) => {
                    log::warn!("GitHub: reading {:?} was refused: {error}", pending.refresh);
                    match engine
                        .apply(Batch {
                            done: ids.clone(),
                            ..Batch::default()
                        })
                        .await
                    {
                        Ok(_) => Outcome::Dropped,
                        Err(_) => Outcome::Retry(Job::Read { ids, pending }, FIRST_RETRY),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(id: u64, not_before: Option<u64>) -> Job {
        Job::Read {
            ids: vec![id],
            pending: PendingRefresh {
                refresh: Refresh::ClosingIssues {
                    repository: "acme/widgets".into(),
                    number: 5,
                },
                repository: RepositoryRef {
                    id: 1,
                    full_name: "acme/widgets".into(),
                },
                not_before,
            },
        }
    }

    #[test]
    fn a_read_asked_for_later_waits_and_merges_with_none() {
        let now = crate::store::now();
        let mut queue = VecDeque::new();
        enqueue(&mut queue, read(1, None));
        enqueue(&mut queue, read(2, Some(now + 30_000)));
        enqueue(&mut queue, read(3, None));
        enqueue(&mut queue, read(4, Some(now + 30_000)));
        assert_eq!(queue.len(), 3, "reads due now merge; later ones stay apart");
        assert!(queue[0].not_before.is_none());
        assert!(queue[1].not_before.is_some_and(|at| at > Instant::now()));
        assert!(matches!(&queue[0].job, Job::Read { ids, .. } if *ids == vec![1, 3]));
        // A read asked for a time already past is due now.
        assert!(due(now.saturating_sub(1)).is_none());
    }
}
