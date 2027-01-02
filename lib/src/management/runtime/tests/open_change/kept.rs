// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A persistent configuration store that a test can break, and that the next program opens.

use std::sync::{Mutex as StdMutex, MutexGuard};

use super::super::super::*;
use crate::management::StoredConfiguration;

/// What a store does with the next calls.
#[derive(Default)]
struct Faults {
    lost_answers: usize,
    refused_commits: usize,
    refused_completions: usize,
    refused_ends: usize,
    lost_ends: usize,
    unread_after_it: usize,
    unread: usize,
    unread_receipts: usize,
}

#[derive(Clone)]
pub(in super::super) struct Kept(Arc<Parts>);

struct Parts {
    is_persistent: bool,
    stored: StdMutex<StoredConfiguration>,
    snapshots: StdMutex<BTreeMap<String, CommittedConfiguration>>,
    faults: StdMutex<Faults>,
    /// Held while a store that has the end of a change does not answer.
    ends: Arc<tokio::sync::Mutex<()>>,
    has_ended: tokio::sync::Notify,
}

impl Kept {
    pub(in super::super) fn new() -> Self {
        Self::with(StoredConfiguration::new(None, true))
    }

    /// A store that says that it ends with the process.
    pub(super) fn not_persistent() -> Self {
        Self::holding(StoredConfiguration::new(None, false), false)
    }

    pub(super) fn with(stored: StoredConfiguration) -> Self {
        Self::holding(stored, true)
    }

    fn holding(stored: StoredConfiguration, is_persistent: bool) -> Self {
        Self(Arc::new(Parts {
            is_persistent,
            stored: StdMutex::new(stored),
            snapshots: StdMutex::default(),
            faults: StdMutex::default(),
            ends: Arc::default(),
            has_ended: tokio::sync::Notify::new(),
        }))
    }

    pub(in super::super) fn stored(&self) -> MutexGuard<'_, StoredConfiguration> {
        self.0.stored.lock().unwrap()
    }

    pub(super) fn journal(&self) -> Vec<ConfigurationChange> {
        self.stored().configuration_changes(0).unwrap()
    }

    /// The revision of the change that is open in the store.
    pub(super) fn open(&self) -> Option<u64> {
        let stored = self.stored().load().unwrap();
        stored.open_change().map(|open| open.revision)
    }

    /// The stored snapshot `name` has this change, as one of another program could.
    pub(in super::super) fn edits_the_snapshot(
        &self,
        name: &str,
        edit: impl FnOnce(&mut DesiredInstance),
    ) {
        let mut snapshots = self.0.snapshots.lock().unwrap();
        edit(&mut snapshots.get_mut(name).unwrap().desired);
    }

    /// The next commit is stored, its answer is lost, and the store cannot be read for the
    /// next `unread` times then.
    pub(super) fn lose_an_answer(&self, unread: usize) {
        let mut faults = self.0.faults.lock().unwrap();
        (faults.lost_answers, faults.unread_after_it) = (1, unread);
    }

    /// The store does not take the next commits.
    pub(super) fn refuse_commits(&self, count: usize) {
        self.0.faults.lock().unwrap().refused_commits = count;
    }

    /// The store does not take the next `count` records of completed work.
    pub(super) fn refuse_completions(&self, count: usize) {
        self.0.faults.lock().unwrap().refused_completions = count;
    }

    /// The store cannot look up a receipt for the next `count` times.
    pub(super) fn refuse_receipts(&self, count: usize) {
        self.0.faults.lock().unwrap().unread_receipts = count;
    }

    /// The store does not take the end of a change for the next `count` times.
    pub(super) fn refuse_ends(&self, count: usize) {
        self.0.faults.lock().unwrap().refused_ends = count;
    }

    /// The next end of a change is stored, its answer is lost, and the store cannot be read
    /// for the next `unread` times then.
    pub(super) fn lose_the_answer_of_an_end(&self, unread: usize) {
        let mut faults = self.0.faults.lock().unwrap();
        (faults.lost_ends, faults.unread_after_it) = (1, unread);
    }

    /// The store takes the end of a change, and answers only when the guard is dropped.
    pub(super) async fn hold_the_answer_of_an_end(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.0.ends.clone().lock_owned().await
    }

    /// Waits until the store has the end of a change.
    pub(super) async fn has_an_end(&self) {
        self.0.has_ended.notified().await;
    }

    fn fails(&self, fault: impl Fn(&mut Faults) -> &mut usize) -> bool {
        let mut faults = self.0.faults.lock().unwrap();
        let left = fault(&mut faults);
        let fails = *left > 0;
        *left = left.saturating_sub(1);
        fails
    }
}

#[async_trait::async_trait]
impl ConfigurationStore for Kept {
    fn is_persistent(&self) -> bool {
        self.0.is_persistent
    }

    async fn open(&self, _: &str) -> Result<Arc<dyn ConfigurationSession>> {
        Ok(Arc::new(self.clone()))
    }
}

#[async_trait::async_trait]
impl ConfigurationSession for Kept {
    async fn load(&self) -> Result<CommittedConfiguration> {
        anyhow::ensure!(!self.fails(|faults| &mut faults.unread), "the disk is away");
        self.stored().load()
    }

    async fn commit(
        &self,
        expected: u64,
        request: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&ConfigurationChange>,
    ) -> Result<AcceptanceReceipt> {
        let is_refused = self.fails(|faults| &mut faults.refused_commits);
        anyhow::ensure!(!is_refused, "the disk is full");
        let mut stored = self.stored();
        let receipt = stored.commit(expected, request, desired, creation, change)?;
        let is_lost = self.fails(|faults| &mut faults.lost_answers);
        if is_lost {
            let mut faults = self.0.faults.lock().unwrap();
            faults.unread = faults.unread_after_it;
            anyhow::bail!("the answer is lost");
        }
        Ok(receipt)
    }

    async fn configuration_changes(&self, after: u64) -> Result<Vec<ConfigurationChange>> {
        self.stored().configuration_changes(after)
    }

    async fn initialize_if_absent(
        &self,
        request: &str,
        seed: crate::management::ConfigurationSeed<'_>,
    ) -> Result<Option<AcceptanceReceipt>> {
        let mut stored = self.stored();
        if stored.is_configured() {
            return Ok(None);
        }
        let first = seed()?;
        let (creation, change) = (first.creation.as_ref(), first.change.as_ref());
        let receipt = stored.commit(0, request, &first.desired, creation, change);
        receipt.map(Some)
    }

    async fn complete_updates(
        &self,
        expected: u64,
        updates: &[ComponentUpdateCompletion],
    ) -> Result<CommittedConfiguration> {
        let is_refused = self.fails(|faults| &mut faults.refused_completions);
        anyhow::ensure!(!is_refused, "the disk is full");
        self.stored().complete_updates(expected, updates)
    }

    async fn end_change(&self, revision: u64) -> Result<CommittedConfiguration> {
        let is_refused = self.fails(|faults| &mut faults.refused_ends);
        anyhow::ensure!(!is_refused, "the disk is full");
        let ended = self.stored().end_change(revision)?;
        self.0.has_ended.notify_one();
        let _answered = self.0.ends.lock().await;
        if self.fails(|faults| &mut faults.lost_ends) {
            let mut faults = self.0.faults.lock().unwrap();
            faults.unread = faults.unread_after_it;
            anyhow::bail!("the answer is lost");
        }
        Ok(ended)
    }

    async fn set_switch(
        &self,
        component: &ComponentId,
        is_on: bool,
    ) -> Result<CommittedConfiguration> {
        self.stored().set_switch(component, is_on)
    }

    async fn receipt(&self, request: &str) -> Result<Option<AcceptanceReceipt>> {
        let is_refused = self.fails(|faults| &mut faults.unread_receipts);
        anyhow::ensure!(!is_refused, "the disk is away");
        Ok(self.stored().receipt(request))
    }

    async fn snapshot(&self, name: &str) -> Result<CommittedConfiguration> {
        let snapshot = self.stored().snapshot()?;
        let mut snapshots = self.0.snapshots.lock().unwrap();
        snapshots.insert(name.to_owned(), snapshot.clone());
        Ok(snapshot)
    }

    async fn load_snapshot(&self, name: &str) -> Result<Option<CommittedConfiguration>> {
        Ok(self.0.snapshots.lock().unwrap().get(name).cloned())
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }
}
