// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The configuration store of a program: what it has stays when the instance is closed, and
//! the next program that opens the instance finds it.

use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard, OnceLock,
    },
};

use async_trait::async_trait;
use drasi_contracts::configuration_change::ConfigurationChange;
use drasi_lib::{graph::ComponentId, management::*};
use tokio::sync::{OwnedRwLockWriteGuard, RwLock};

type Told = Box<dyn Fn(&StoredConfiguration) + Send + Sync>;

#[derive(Clone)]
pub struct KeptStore {
    stored: Arc<Mutex<StoredConfiguration>>,
    snapshots: Arc<Mutex<BTreeMap<String, CommittedConfiguration>>>,
    receipts: Arc<RwLock<()>>,
    completions: Arc<RwLock<()>>,
    ends: Arc<RwLock<()>>,
    refused: Arc<AtomicUsize>,
    reads_no_snapshot: Arc<AtomicBool>,
    refused_switches: Arc<AtomicUsize>,
    told: Arc<OnceLock<Told>>,
}

impl Default for KeptStore {
    fn default() -> Self {
        Self::of(StoredConfiguration::new(None, true))
    }
}

impl KeptStore {
    /// A store that has this already.
    pub fn of(stored: StoredConfiguration) -> Self {
        Self {
            stored: Arc::new(Mutex::new(stored)),
            snapshots: Arc::default(),
            receipts: Arc::default(),
            completions: Arc::default(),
            ends: Arc::default(),
            refused: Arc::default(),
            reads_no_snapshot: Arc::default(),
            refused_switches: Arc::default(),
            told: Arc::default(),
        }
    }

    /// The store gives no receipt until the answer is dropped.
    pub async fn hold_receipts(&self) -> OwnedRwLockWriteGuard<()> {
        self.receipts.clone().write_owned().await
    }

    /// The store takes no record of completed work until the answer is dropped.
    pub async fn hold_completions(&self) -> OwnedRwLockWriteGuard<()> {
        self.completions.clone().write_owned().await
    }

    /// The store has the end of a change, and says so when the answer is dropped.
    pub async fn hold_ends(&self) -> OwnedRwLockWriteGuard<()> {
        self.ends.clone().write_owned().await
    }

    /// The store refuses the next `count` commits.
    pub fn refuse_commits(&self, count: usize) {
        self.refused.store(count, Ordering::SeqCst);
    }

    /// The store has its snapshots, and cannot read them.
    pub fn reads_no_snapshot(&self) {
        self.reads_no_snapshot.store(true, Ordering::SeqCst);
    }

    /// The store refuses the next `count` switches.
    pub fn refuse_switches(&self, count: usize) {
        self.refused_switches.store(count, Ordering::SeqCst);
    }

    /// Calls `told` with what the store has after each write that it took, and before it
    /// answers.
    pub fn after_each_write(&self, told: impl Fn(&StoredConfiguration) + Send + Sync + 'static) {
        let is_the_first = self.told.set(Box::new(told)).is_ok();
        assert!(is_the_first, "somebody else is told of the writes");
    }

    fn write<T>(
        &self,
        write: impl FnOnce(&mut StoredConfiguration) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let mut stored = self.stored();
        let answer = write(&mut stored)?;
        if let Some(told) = self.told.get() {
            told(&stored);
        }
        Ok(answer)
    }

    /// All that the store has: the configuration, the journal and the receipts.
    pub fn stored(&self) -> MutexGuard<'_, StoredConfiguration> {
        self.stored.lock().expect("the stored configuration")
    }
}

/// Refuses while there are refusals left, and takes one of them.
fn has_room(refused: &AtomicUsize) -> anyhow::Result<()> {
    let left = refused.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |it| it.checked_sub(1));
    anyhow::ensure!(left.is_err(), "the disk is full");
    Ok(())
}

#[async_trait]
impl ConfigurationStore for KeptStore {
    fn is_persistent(&self) -> bool {
        true
    }
    async fn open(&self, _: &str) -> anyhow::Result<Arc<dyn ConfigurationSession>> {
        Ok(Arc::new(self.clone()))
    }
}

#[async_trait]
impl ConfigurationSession for KeptStore {
    async fn load(&self) -> anyhow::Result<CommittedConfiguration> {
        self.stored().load()
    }
    async fn commit(
        &self,
        expected: u64,
        request: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&ConfigurationChange>,
    ) -> anyhow::Result<AcceptanceReceipt> {
        has_room(&self.refused)?;
        self.write(|stored| stored.commit(expected, request, desired, creation, change))
    }
    async fn configuration_changes(&self, after: u64) -> anyhow::Result<Vec<ConfigurationChange>> {
        self.stored().configuration_changes(after)
    }
    async fn initialize_if_absent(
        &self,
        request: &str,
        seed: ConfigurationSeed<'_>,
    ) -> anyhow::Result<Option<AcceptanceReceipt>> {
        if self.stored().is_configured() {
            return Ok(None);
        }
        let first = seed()?;
        let (creation, change) = (first.creation.as_ref(), first.change.as_ref());
        let receipt = self.commit(0, request, &first.desired, creation, change);
        receipt.await.map(Some)
    }
    async fn complete_updates(
        &self,
        expected: u64,
        updates: &[ComponentUpdateCompletion],
    ) -> anyhow::Result<CommittedConfiguration> {
        let _taken = self.completions.read().await;
        self.write(|stored| stored.complete_updates(expected, updates))
    }
    async fn end_change(&self, revision: u64) -> anyhow::Result<CommittedConfiguration> {
        let ended = self.write(|stored| stored.end_change(revision));
        let _said = self.ends.read().await;
        ended
    }
    async fn set_switch(
        &self,
        component: &ComponentId,
        is_on: bool,
    ) -> anyhow::Result<CommittedConfiguration> {
        has_room(&self.refused_switches)?;
        self.write(|stored| stored.set_switch(component, is_on))
    }
    async fn receipt(&self, request: &str) -> anyhow::Result<Option<AcceptanceReceipt>> {
        let _given = self.receipts.read().await;
        Ok(self.stored().receipt(request))
    }
    async fn snapshot(&self, name: &str) -> anyhow::Result<CommittedConfiguration> {
        let current = self.stored().snapshot()?;
        let mut snapshots = self.snapshots.lock().expect("the snapshots");
        snapshots.insert(name.to_owned(), current.clone());
        Ok(current)
    }
    async fn load_snapshot(&self, name: &str) -> anyhow::Result<Option<CommittedConfiguration>> {
        let cannot_read = self.reads_no_snapshot.load(Ordering::SeqCst);
        anyhow::ensure!(!cannot_read, "the disk cannot be read");
        let snapshots = self.snapshots.lock().expect("the snapshots");
        Ok(snapshots.get(name).cloned())
    }
    async fn list_snapshots(
        &self,
        after: Option<&str>,
        limit: NonZeroUsize,
    ) -> anyhow::Result<Vec<ConfigurationSnapshotSummary>> {
        let snapshots = self.snapshots.lock().expect("the snapshots");
        let later = snapshots.iter();
        let later = later.filter(|(name, _)| after.is_none_or(|after| name.as_str() > after));
        let listed = later.take(limit.get());
        let listed = listed.map(|(name, snapshot)| ConfigurationSnapshotSummary {
            name: name.clone(),
            revision: snapshot.revision,
        });
        Ok(listed.collect())
    }
    async fn delete_snapshot(&self, name: &str, expected: u64) -> anyhow::Result<bool> {
        let mut snapshots = self.snapshots.lock().expect("the snapshots");
        let Some(snapshot) = snapshots.get(name) else {
            return Ok(false);
        };
        let actual = snapshot.revision;
        anyhow::ensure!(
            actual == expected,
            ManagementError::RevisionConflict { expected, actual }
        );
        snapshots.remove(name);
        Ok(true)
    }
    async fn close(&self) -> anyhow::Result<()> {
        Ok(())
    }
}
