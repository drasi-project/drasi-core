// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What one activation of the source does with GitHub: admits deliveries,
//! reads objects' current state and the links GraphQL gives (the issues a
//! pull request closes, an issue's parent), reads whole repositories,
//! recovers failed deliveries from the delivery logs, and ends retention. The workers that
//! drive it are in [`crate::dispatcher`] and [`crate::component`].

use crate::{
    config::{DeliveryLog, GitHubSourceConfig},
    dispatcher::{Job, JobKey},
    store::{
        link_key, Applied, Batch, Expiry, PendingRefresh, Put, Remove, Retention, Store, LINKS,
    },
};
use anyhow::{Context, Result};
use drasi_github_common::{
    ids::{self, ObjectKind},
    model::{self, Delivery, GraphElement, ObjectRead, Refresh, RepositoryRef},
    reader::Reader,
    GitHubError, TokenScope,
};
use drasi_plugin_sdk::contracts::sync::MutexExt;
use drasi_plugin_sdk::lifecycle::LifecycleError;
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ops::ControlFlow,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};

/// How long a commit with no open pull request is remembered, so check
/// deliveries on other branches cost one lookup each.
const NO_PULLS_TTL: Duration = Duration::from_secs(600);
/// Objects applied in one write when a repository is read whole.
const READ_BATCH: usize = 50;

/// The outcome of admitting a delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    /// Committed to the journal.
    Admitted,
    /// Handled before: nothing changed.
    Duplicate,
    /// About a repository the source does not serve, or none: ignored.
    Ignored,
}

/// The source's work on its store, run on the blocking pool. Such work runs
/// to its end, holding the store, even when the future awaiting it is
/// dropped, as a stopping worker drops its own; the lifecycle waits for it.
#[derive(Clone)]
pub(crate) struct StoreWork(Arc<watch::Sender<usize>>);

impl Default for StoreWork {
    fn default() -> Self {
        Self(Arc::new(watch::channel(0).0))
    }
}

impl StoreWork {
    /// Runs `work` on the blocking pool.
    ///
    /// # Errors
    ///
    /// Returns `work`'s error, or an error if it panicked.
    pub(crate) async fn run<T, W>(&self, work: W) -> Result<T>
    where
        W: FnOnce() -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let running = Running::new(&self.0);
        tokio::task::spawn_blocking(move || {
            let _running = running;
            // `work` drops what it holds before `_running` ends the count.
            work()
        })
        .await
        .context("the GitHub journal's work did not finish")?
    }

    /// Waits until no work runs.
    pub(crate) async fn idle(&self) {
        // `self` holds the sender, so the wait ends only when the count does.
        let _ = self.0.subscribe().wait_for(|running| *running == 0).await;
    }
}

/// Counts one piece of [`StoreWork`] while it lives.
struct Running(Arc<watch::Sender<usize>>);

impl Running {
    fn new(count: &Arc<watch::Sender<usize>>) -> Self {
        count.send_modify(|running| *running += 1);
        Self(count.clone())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.send_modify(|running| *running -= 1);
    }
}

/// One activation's link to GitHub and its store.
pub(crate) struct Engine {
    pub(crate) store: Arc<Store>,
    pub(crate) config: GitHubSourceConfig,
    pub(crate) reader: Reader,
    /// The source's store work, which this engine's runs on.
    pub(crate) work: StoreWork,
    /// The journal head after each write.
    appended: watch::Sender<u64>,
    /// Jobs for the dispatcher.
    jobs: mpsc::UnboundedSender<Job>,
    no_pulls: Mutex<HashMap<String, Instant>>,
    /// The repositories read since the activation started, by ID: the first
    /// delivery about another reads it.
    repositories_read: Mutex<HashSet<u64>>,
    /// Serializes whole-repository reads.
    reading: tokio::sync::Mutex<()>,
    /// Whole-repository reads completed so far.
    reads_done: watch::Sender<u64>,
    closed: AtomicBool,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// An engine writing to `store` through `work` and reading GitHub
    /// through `reader`; dispatcher jobs go to `jobs`.
    pub(crate) fn new(
        store: Arc<Store>,
        config: GitHubSourceConfig,
        reader: Reader,
        jobs: mpsc::UnboundedSender<Job>,
        work: StoreWork,
    ) -> Self {
        let head = store.bounds().head;
        Self {
            store,
            config,
            reader,
            work,
            appended: watch::channel(head).0,
            jobs,
            no_pulls: Mutex::new(HashMap::new()),
            repositories_read: Mutex::new(HashSet::new()),
            reading: tokio::sync::Mutex::new(()),
            reads_done: watch::channel(0).0,
            closed: AtomicBool::new(false),
        }
    }

    /// Follows the journal head.
    pub(crate) fn appended(&self) -> watch::Receiver<u64> {
        self.appended.subscribe()
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    pub(crate) fn retention(&self) -> Retention {
        Retention {
            closed_ms: self.config.closed_retention_ms,
        }
    }

    /// Applies `batch` on a blocking thread, then wakes the emitter and
    /// hands any reads it queued to the dispatcher. Both happen with the
    /// write, so a caller that stops waiting loses neither.
    pub(crate) async fn apply(self: &Arc<Self>, batch: Batch) -> Result<Applied> {
        let queued: Vec<PendingRefresh> = batch.pending.clone();
        let engine = self.clone();
        let now = crate::store::now();
        self.work
            .run(move || {
                anyhow::ensure!(
                    !engine.closed.load(Ordering::Acquire),
                    LifecycleError::cancelled()
                );
                let applied = engine.store.apply(batch, now, engine.retention())?;
                if let Some(sequence) = applied.sequence {
                    engine.appended.send_replace(sequence);
                }
                // A stopped dispatcher restores these durable pending rows at Start.
                for (id, pending) in applied.pending.iter().zip(queued) {
                    let _ = engine.jobs.send(Job::Read {
                        ids: vec![*id],
                        pending,
                    });
                }
                Ok(applied)
            })
            .await
    }

    /// Admits a delivery: its event node, that it was handled, and the reads
    /// it calls for, in one durable write.
    ///
    /// # Errors
    ///
    /// Returns an error when the write fails; nothing was admitted then.
    pub(crate) async fn admit(self: &Arc<Self>, delivery: Delivery) -> Result<Admission> {
        let Some(repository) = delivery.repository() else {
            return Ok(Admission::Ignored);
        };
        let Ok(name) = repository.name() else {
            return Ok(Admission::Ignored);
        };
        if !self.config.serves(&name) {
            return Ok(Admission::Ignored);
        }
        let now = crate::store::now();
        let mut batch = Batch {
            delivery: Some(delivery.id.clone()),
            ..Batch::default()
        };
        if let Some(event) = model::event(&delivery) {
            batch.puts.push(Put {
                key: ids::event(&delivery.id),
                elements: event.elements,
                shared: event.shared,
                facts: None,
                expiry: Expiry::At(now.saturating_add(self.config.event_retention_ms)),
                read_at: now,
            });
        }
        let pending = |refresh: Refresh, not_before: Option<u64>| {
            // A sub-issue is read in its own repository, if the source serves it.
            let repository = refresh
                .own_repository()
                .unwrap_or_else(|| repository.clone());
            let served = repository
                .name()
                .is_ok_and(|name| self.config.serves(&name));
            served.then_some(PendingRefresh {
                refresh,
                repository,
                not_before,
            })
        };
        batch.pending = model::refreshes(&delivery.event, &delivery.payload)
            .into_iter()
            .filter_map(|refresh| pending(refresh, None))
            .collect();
        let later =
            now.saturating_add(u64::try_from(model::LATER_REFRESH.as_millis()).unwrap_or(u64::MAX));
        batch.pending.extend(
            model::later_refreshes(&delivery.event, &delivery.payload)
                .into_iter()
                .filter_map(|refresh| pending(refresh, Some(later))),
        );
        let first = !self
            .repositories_read
            .lock_recover()
            .contains(&repository.id);
        if first {
            batch.pending.push(PendingRefresh {
                refresh: Refresh::Repository {
                    repository: repository.full_name.clone(),
                },
                repository: repository.clone(),
                not_before: None,
            });
        }
        let applied = self.apply(batch).await?;
        if applied.duplicate {
            return Ok(Admission::Duplicate);
        }
        if first {
            self.repositories_read.lock_recover().insert(repository.id);
        }
        Ok(Admission::Admitted)
    }

    /// Reads what `pending` names from GitHub and returns the write that
    /// makes the store match it.
    ///
    /// # Errors
    ///
    /// Returns the read's [`GitHubError`].
    pub(crate) async fn read(
        &self,
        pending: &PendingRefresh,
        read_at: u64,
    ) -> Result<Batch, GitHubError> {
        let repository = &pending.repository;
        let mut batch = Batch::default();
        match &pending.refresh {
            Refresh::Issue { number, .. } => match self.reader.issue(repository, *number).await? {
                Some(read) => batch.puts.push(put(read, read_at)),
                None => batch.removes.push(Remove::Number {
                    repository: repository.id,
                    number: *number,
                    kind: ObjectKind::Issue.prefix(),
                }),
            },
            Refresh::PullRequest { number, .. } => {
                self.read_pull_request(repository, *number, read_at, &mut batch)
                    .await?;
            }
            Refresh::IssueComment { id, .. } => {
                match self.reader.issue_comment(repository, *id).await? {
                    Some(read) => batch.puts.push(put(read, read_at)),
                    None => batch
                        .removes
                        .push(Remove::Key(ObjectKind::IssueComment.element_id(*id))),
                }
            }
            Refresh::WorkflowRun { id, .. } => {
                match self.reader.workflow_run(repository, *id).await? {
                    Some(read) => batch.puts.push(put(read, read_at)),
                    None => batch
                        .removes
                        .push(Remove::Key(ObjectKind::WorkflowRun.element_id(*id))),
                }
            }
            Refresh::Repository { .. } => {
                let read = match repository.name() {
                    Ok(name) => self.reader.repository_read(&name).await?,
                    Err(_) => None,
                };
                match read {
                    // Renamed or transferred out of the configured set, or
                    // another repository by the same name: no longer served.
                    Some(read)
                        if read.facts.repository.id == repository.id
                            && read
                                .facts
                                .repository
                                .name()
                                .is_ok_and(|name| self.config.serves(&name)) =>
                    {
                        batch.puts.push(put(read, read_at));
                    }
                    _ => batch.removes.push(Remove::Repository(repository.id)),
                }
            }
            Refresh::ReviewComment { id, .. } => {
                match self.reader.review_comment(repository, *id).await? {
                    Some(read) => batch.puts.push(put(read, read_at)),
                    None => batch.removes.push(Remove::Key(
                        ObjectKind::PullRequestReviewComment.element_id(*id),
                    )),
                }
            }
            Refresh::Release { id, .. } => match self.reader.release(repository, *id).await? {
                Some(read) => batch.puts.push(put(read, read_at)),
                None => batch
                    .removes
                    .push(Remove::Key(ObjectKind::Release.element_id(*id))),
            },
            Refresh::Milestone { number, id, .. } => {
                match self.reader.milestone(repository, *number).await? {
                    Some(read) => batch.puts.push(put(read, read_at)),
                    None => batch
                        .removes
                        .push(Remove::Key(ObjectKind::Milestone.element_id(*id))),
                }
            }
            // A pull request that is gone takes its links with it.
            Refresh::ClosingIssues { number, .. } => {
                if let Some(closing) = self.reader.closing_issues(repository, *number).await? {
                    link(
                        &mut batch,
                        LINKS[0],
                        &ObjectKind::PullRequest.element_id(closing.pull_request),
                        model::closes(closing.pull_request, &closing.issues),
                        read_at,
                    );
                }
            }
            Refresh::Parent { number, id, .. } => {
                let parent = self.reader.parent(repository, *number).await?;
                link(
                    &mut batch,
                    LINKS[1],
                    &ObjectKind::Issue.element_id(*id),
                    parent
                        .map(|parent| model::sub_issue_of(*id, parent))
                        .into_iter()
                        .collect(),
                    read_at,
                );
            }
            // The pull requests are read as reads of their own, queued in the
            // write that completes this one, so they stay in order with every
            // other read of them.
            Refresh::Head {
                sha,
                repository: name,
            } => {
                for number in self.pull_requests_with_head(repository, sha).await? {
                    batch.pending.push(PendingRefresh {
                        refresh: Refresh::PullRequest {
                            repository: name.clone(),
                            number,
                        },
                        repository: repository.clone(),
                        not_before: None,
                    });
                }
            }
        }
        Ok(batch)
    }

    async fn read_pull_request(
        &self,
        repository: &RepositoryRef,
        number: u64,
        read_at: u64,
        batch: &mut Batch,
    ) -> Result<(), GitHubError> {
        match self.reader.pull_request(repository, number).await? {
            Some(read) => batch.puts.push(put(read, read_at)),
            None => batch.removes.push(Remove::Number {
                repository: repository.id,
                number,
                kind: ObjectKind::PullRequest.prefix(),
            }),
        }
        Ok(())
    }

    /// The open pull requests with head `sha`: those the store holds, else
    /// GitHub's answer (remembered for a while when there are none).
    async fn pull_requests_with_head(
        &self,
        repository: &RepositoryRef,
        sha: &str,
    ) -> Result<Vec<u64>, GitHubError> {
        let store = self.store.clone();
        let (id, commit) = (repository.id, sha.to_owned());
        let held = self
            .work
            .run(move || store.pull_requests_with_head(id, &commit))
            .await
            .map_err(|error| GitHubError::transport(format!("{error:#}")))?;
        if !held.is_empty() {
            return Ok(held);
        }
        let key = format!("{}@{sha}", repository.id);
        {
            let mut no_pulls = self.no_pulls.lock_recover();
            no_pulls.retain(|_, at| at.elapsed() < NO_PULLS_TTL);
            if no_pulls.contains_key(&key) {
                return Ok(Vec::new());
            }
        }
        let numbers = self.reader.pull_requests_with_head(repository, sha).await?;
        if numbers.is_empty() {
            self.no_pulls.lock_recover().insert(key, Instant::now());
        }
        Ok(numbers)
    }

    /// Reads every served repository, with its owner, its open issues, pull
    /// requests (with their reviews and checks) and milestones, the issues the
    /// open pull requests close, the open issues' parents, its latest release
    /// and, with `readComments`, the comments of its open issues and pull
    /// requests, and makes the store match them. An object the store holds
    /// open that is no longer listed is read on its own: it closed, moved or
    /// was deleted.
    ///
    /// Each write goes through the dispatcher, which applies a listed state
    /// only when no newer read of the object was applied, so a delivery
    /// during the read is never undone.
    ///
    /// # Errors
    ///
    /// Returns the first failed request's error.
    pub(crate) async fn read_repositories(self: &Arc<Self>) -> Result<()> {
        let _reading = self.reading.lock().await;
        let mut waits = Vec::new();
        let mut repositories = BTreeSet::new();
        for selector in &self.config.repositories {
            let started = Instant::now();
            let read_at = crate::store::now();
            for read in self.reader.repository_reads(selector).await? {
                let repository = read.facts.repository.clone();
                if repositories.insert(repository.id) {
                    self.repositories_read.lock_recover().insert(repository.id);
                    waits.push(self.listed(
                        JobKey::Repository(repository.id),
                        Batch {
                            puts: vec![put(read, read_at)],
                            ..Batch::default()
                        },
                        started,
                    )?);
                    waits.extend(self.read_repository(&repository).await?);
                }
            }
        }
        for wait in waits {
            wait.await
                .context("the GitHub read dispatcher stopped before applying a listed state")?;
        }
        self.reads_done.send_modify(|done| *done += 1);
        log::info!(
            "GitHub: read the current state of {} repositories",
            repositories.len()
        );
        Ok(())
    }

    /// Queues the write of what a whole read listed, read at `started`, and
    /// returns what tells when it was applied or skipped.
    fn listed(&self, key: JobKey, batch: Batch, started: Instant) -> Result<oneshot::Receiver<()>> {
        let (done, wait) = oneshot::channel();
        self.jobs
            .send(Job::Listed {
                key,
                batch: Box::new(batch),
                started,
                done,
            })
            .map_err(|_| anyhow::anyhow!("the GitHub read dispatcher stopped"))?;
        Ok(wait)
    }

    async fn read_repository(
        self: &Arc<Self>,
        repository: &RepositoryRef,
    ) -> Result<Vec<oneshot::Receiver<()>>> {
        let started = Instant::now();
        let read_at = crate::store::now();
        let single = |read: ObjectRead| Batch {
            puts: vec![put(read, read_at)],
            ..Batch::default()
        };
        let mut listed = BTreeSet::new();
        let mut waits = Vec::new();
        let listing = self.reader.open_issue_listing(repository).await?;
        let mut reads: Vec<ObjectRead> = listing.issues;
        reads.extend(self.reader.open_pull_requests(repository).await?);
        for read in reads {
            let Some(number) = read.facts.number else {
                continue;
            };
            listed.insert((read.facts.kind.clone(), number));
            let key = JobKey::of(&read.facts.kind, repository, number);
            waits.push(self.listed(key, single(read), started)?);
        }
        for read in self.reader.open_milestones(repository).await? {
            let number = read.facts.number.unwrap_or_default();
            waits.push(self.listed(
                JobKey::Milestone(repository.id, number),
                single(read),
                started,
            )?);
        }
        if let Some(read) = self.reader.latest_release(repository).await? {
            waits.push(self.listed(JobKey::Release(read.facts.id), single(read), started)?);
        }
        let links = self.reader.open_pull_request_links(repository).await?;
        for pull in &links {
            let mut batch = Batch::default();
            link(
                &mut batch,
                LINKS[0],
                &ObjectKind::PullRequest.element_id(pull.closing.pull_request),
                model::closes(pull.closing.pull_request, &pull.closing.issues),
                read_at,
            );
            waits.push(self.listed(JobKey::Closing(repository.id, pull.number), batch, started)?);
        }
        for issue in self.reader.open_issue_parents(repository).await? {
            let mut batch = Batch::default();
            link(
                &mut batch,
                LINKS[1],
                &ObjectKind::Issue.element_id(issue.id),
                issue
                    .parent
                    .map(|parent| model::sub_issue_of(issue.id, parent))
                    .into_iter()
                    .collect(),
                read_at,
            );
            waits.push(self.listed(JobKey::Parent(repository.id, issue.number), batch, started)?);
        }
        let mut missing: Vec<PendingRefresh> = Vec::new();
        if self.config.read_comments {
            let threads: HashMap<u64, u64> = links
                .iter()
                .map(|pull| (pull.number, pull.review_threads))
                .collect();
            let mut comments: Vec<(JobKey, ObjectRead)> = Vec::new();
            for (number, count) in &listing.comments {
                if *count > 0 {
                    for read in self.reader.issue_comments(repository, *number).await? {
                        comments.push((JobKey::Comment(read.facts.id), read));
                    }
                }
                if threads.get(number).is_some_and(|threads| *threads > 0) {
                    for read in self.reader.review_comments(repository, *number).await? {
                        comments.push((JobKey::ReviewComment(read.facts.id), read));
                    }
                }
            }
            let seen: HashSet<String> = comments
                .iter()
                .map(|(_, read)| read.facts.element_id())
                .collect();
            for (key, read) in comments {
                waits.push(self.listed(key, single(read), started)?);
            }
            // A comment held but no longer listed is read on its own: it was
            // deleted.
            let store = self.store.clone();
            let (id, numbers): (u64, Vec<u64>) =
                (repository.id, listing.comments.keys().copied().collect());
            let held = self
                .work
                .run(move || {
                    let mut held = Vec::new();
                    for number in numbers {
                        held.extend(store.held_comments(id, number)?);
                    }
                    Ok(held)
                })
                .await?;
            for key in held.into_iter().filter(|key| !seen.contains(key)) {
                let refresh = match ObjectKind::parse(&key) {
                    Some((ObjectKind::IssueComment, id)) => Refresh::IssueComment {
                        repository: repository.full_name.clone(),
                        id,
                    },
                    Some((ObjectKind::PullRequestReviewComment, id)) => Refresh::ReviewComment {
                        repository: repository.full_name.clone(),
                        id,
                    },
                    _ => continue,
                };
                missing.push(PendingRefresh {
                    refresh,
                    repository: repository.clone(),
                    not_before: None,
                });
            }
        }
        let store = self.store.clone();
        let id = repository.id;
        let held = self.work.run(move || store.held_open(id)).await?;
        missing.extend(
            held.into_iter()
                .filter(|held| !listed.contains(held))
                .filter_map(|(kind, number)| {
                    let refresh = match kind.as_str() {
                        "issue" => Refresh::Issue {
                            repository: repository.full_name.clone(),
                            number,
                        },
                        "pull_request" => Refresh::PullRequest {
                            repository: repository.full_name.clone(),
                            number,
                        },
                        _ => return None,
                    };
                    Some(PendingRefresh {
                        refresh,
                        repository: repository.clone(),
                        not_before: None,
                    })
                }),
        );
        if !missing.is_empty() {
            self.apply(Batch {
                pending: missing,
                ..Batch::default()
            })
            .await?;
        }
        Ok(waits)
    }

    /// Makes the store current with GitHub: joins a whole read already under
    /// way, or reads every served repository.
    ///
    /// # Errors
    ///
    /// Returns the read's error.
    pub(crate) async fn read_fresh(self: &Arc<Self>) -> Result<()> {
        let before = *self.reads_done.borrow();
        if self.reading.try_lock().is_err() {
            drop(self.reading.lock().await);
            if *self.reads_done.borrow() > before {
                return Ok(());
            }
        }
        self.read_repositories().await
    }

    /// Reads delivery log `log` back to the last entry examined, and admits
    /// every delivery GitHub failed to deliver that the source has not
    /// handled. The first read only marks where the log stands: what came
    /// before is covered by reading the repositories. Returns whether the log
    /// no longer reaches its cursor, so a whole read is needed.
    ///
    /// # Errors
    ///
    /// Returns the first failed request's error; the cursor stays, and the
    /// next check reads the same entries again.
    pub(crate) async fn check_delivery_log(self: &Arc<Self>, log: &DeliveryLog) -> Result<bool> {
        let key = log.key();
        let scope = match (&log.repository, &log.organization) {
            (Some(repository), _) => TokenScope::Repository(repository.clone()),
            (_, Some(organization)) => TokenScope::Owner(organization.clone()),
            _ => TokenScope::App,
        };
        let store = self.store.clone();
        let cursor = {
            let key = key.clone();
            self.work.run(move || store.cursor(&key)).await?
        };
        let mut entries: Vec<Value> = Vec::new();
        let mut reached = false;
        let listed = self
            .reader
            .client()
            .list_pages(&scope, &log.path(), |page| {
                for entry in page {
                    let id = entry["id"].as_u64().unwrap_or_default();
                    if cursor.is_some_and(|cursor| id <= cursor) {
                        reached = true;
                        return ControlFlow::Break(());
                    }
                    entries.push(entry);
                    if cursor.is_none() {
                        return ControlFlow::Break(());
                    }
                }
                ControlFlow::Continue(())
            })
            .await;
        // Why the log no longer reaches the cursor, when it is the page limit.
        let (gap, limited) = match listed {
            Ok(()) => (cursor.is_some() && !reached, None),
            Err(error) if !error.transient && !entries.is_empty() => (true, Some(error)),
            Err(error) => return Err(error.into()),
        };
        let newest = entries
            .iter()
            .filter_map(|entry| entry["id"].as_u64())
            .max()
            .or(cursor);
        if cursor.is_some() {
            // Oldest first, as GitHub delivered them.
            for entry in entries.iter().rev() {
                self.recover(&scope, log, entry).await?;
            }
        }
        if let Some(newest) = newest.filter(|newest| Some(*newest) != cursor) {
            self.apply(Batch {
                cursors: vec![(key.clone(), newest)],
                ..Batch::default()
            })
            .await?;
        }
        if gap {
            let limited = limited.map_or_else(String::new, |error| {
                format!(" (it is longer than the page limit: {error})")
            });
            log::warn!(
                "GitHub: delivery log {key} no longer reaches the last delivery the source \
                 saw{limited}; reading the repositories again"
            );
        }
        Ok(gap)
    }

    /// Admits one failed delivery from its log entry, unless it was handled.
    async fn recover(
        self: &Arc<Self>,
        scope: &TokenScope,
        log: &DeliveryLog,
        entry: &Value,
    ) -> Result<()> {
        let succeeded = entry["status_code"]
            .as_u64()
            .is_some_and(|status| (200..300).contains(&status));
        let (Some(id), Some(guid)) = (entry["id"].as_u64(), entry["guid"].as_str()) else {
            return Ok(());
        };
        if succeeded || !drasi_github_common::webhook::valid_delivery_id(guid) {
            return Ok(());
        }
        let store = self.store.clone();
        let handled = {
            let guid = guid.to_owned();
            self.work.run(move || store.handled(&guid)).await?
        };
        if handled {
            return Ok(());
        }
        let detail = self
            .reader
            .client()
            .get(scope, &format!("{}/{id}", log.path()))
            .await?;
        let event = detail["event"]
            .as_str()
            .or_else(|| entry["event"].as_str())
            .unwrap_or_default()
            .to_owned();
        let delivered_at = entry["delivered_at"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
        let admission = self
            .admit(Delivery {
                id: guid.to_owned(),
                event: event.clone(),
                delivered_at,
                payload: detail["request"]["payload"].clone(),
            })
            .await?;
        if admission == Admission::Admitted {
            log::info!("GitHub: recovered failed {event} delivery {guid} from its log");
        }
        Ok(())
    }

    /// Removes the fragments whose retention ended, and forgets deliveries
    /// handled longer ago than they can be redelivered.
    ///
    /// # Errors
    ///
    /// Returns an error if a write fails.
    pub(crate) async fn end_retention(self: &Arc<Self>) -> Result<()> {
        let now = crate::store::now();
        let store = self.store.clone();
        let expired = self.work.run(move || store.expired(now)).await?;
        for chunk in expired.chunks(READ_BATCH) {
            self.apply(Batch {
                removes: chunk.iter().cloned().map(Remove::Key).collect(),
                ..Batch::default()
            })
            .await?;
        }
        let store = self.store.clone();
        let before = now.saturating_sub(self.config.delivery_retention_ms);
        self.work
            .run(move || store.forget_deliveries(before))
            .await?;
        Ok(())
    }
}

/// The write of one object as read, by a read that started at `read_at`.
pub(crate) fn put(read: ObjectRead, read_at: u64) -> Put {
    Put {
        key: read.facts.element_id(),
        elements: read.elements,
        shared: read.shared,
        facts: Some(read.facts),
        expiry: Expiry::Object,
        read_at,
    }
}

/// Adds to `batch` the write of `holder`'s link fragment of kind `prefix`
/// ([`LINKS`]) holding `relations`, or its removal when there are none.
fn link(batch: &mut Batch, prefix: &str, holder: &str, relations: Vec<GraphElement>, read_at: u64) {
    let key = link_key(prefix, holder);
    if relations.is_empty() {
        batch.removes.push(Remove::Key(key));
    } else {
        batch.puts.push(Put {
            key,
            elements: relations,
            shared: Vec::new(),
            facts: None,
            expiry: Expiry::Link,
            read_at,
        });
    }
}
