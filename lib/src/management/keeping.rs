// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The configuration of an instance over the point at which a store on disk keeps it no
//! longer: the acceptance of the first object of the program (unit rules 47 to 49, `accept`
//! of `lib/spec/drasilib_unit.qnt`).
//!
//! Everything in the instance that reads or writes the configuration has the one
//! [`KeepingSession`], so all of it goes over to memory at the same moment.

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
    sync::{Arc, Mutex, OnceLock},
};

use anyhow::Result;
use async_trait::async_trait;
use drasi_contracts::{configuration_change::ConfigurationChange, sync::MutexExt};

use super::{
    apply_change, memory::MemoryConfigStore, put_back_of, AcceptanceReceipt,
    AcceptedComponentCreation, CommittedConfiguration, ComponentUpdateCompletion,
    ConfigurationSeed, ConfigurationSession, ConfigurationSnapshotSummary, ConfigurationStore,
    DesiredInstance, ManagementError,
};
use crate::{graph::ComponentId, status::Persistence};

/// How many snapshots of the store one read lists.
const PAGE: NonZeroUsize = NonZeroUsize::MIN.saturating_add(255);

/// The session of the host's store, and after the point the configuration in memory.
///
/// After the point the store is read only: for the journal, the snapshots and the receipts
/// from before it. One write is left, the completion of what was accepted before the point,
/// because the store has that revision. The session of the store stays open until
/// [`ConfigurationSession::close`], so no other instance opens it meanwhile.
pub(crate) struct KeepingSession {
    store: Arc<dyn ConfigurationSession>,
    is_persistent: bool,
    /// The begin of each request ID that this session makes in memory.
    own: String,
    ended: OnceLock<Ended>,
    /// Held while a switch is set, and while the keeping ends with the switches of that moment.
    switches: tokio::sync::Mutex<()>,
}

/// What there is once the keeping has ended.
struct Ended {
    memory: Arc<dyn ConfigurationSession>,
    last_on_disk: u64,
    /// The operations that were accepted before the point and not complete at it.
    unfinished: BTreeSet<String>,
    /// The snapshots of the store that were deleted since. They are still there.
    deleted: Mutex<BTreeSet<String>>,
}

/// The operations that `committed` has still to do.
fn pending(committed: &CommittedConfiguration) -> BTreeSet<String> {
    let updates = committed.pending_updates.iter();
    let updates = updates.map(|update| update.operation_id.clone());
    let directives = committed.pending_directives.iter();
    updates
        .chain(directives.map(|directive| directive.operation_id.clone()))
        .collect()
}

impl KeepingSession {
    pub(crate) fn new(store: Arc<dyn ConfigurationSession>, is_persistent: bool) -> Self {
        Self {
            store,
            is_persistent,
            own: format!("{}/", uuid::Uuid::new_v4()),
            ended: OnceLock::new(),
            switches: tokio::sync::Mutex::default(),
        }
    }

    /// Where the configuration is kept now.
    pub(crate) fn persistence(&self) -> Persistence {
        match self.ended.get() {
            Some(ended) => Persistence::Ended {
                last_on_disk: ended.last_on_disk,
            },
            None if self.is_persistent => Persistence::Kept,
            None => Persistence::Memory,
        }
    }

    /// An ID for a request that the store will not have.
    pub(crate) fn request_id_in_memory(&self) -> String {
        format!("{}{}", self.own, uuid::Uuid::new_v4())
    }

    /// Commits as [`ConfigurationSession::commit`] does, in memory, and with that ends the
    /// keeping. The store gets no write, so it has the configuration from just before. A
    /// commit that fails ends nothing.
    pub(crate) async fn commit_and_end(
        &self,
        expected_revision: u64,
        request_id: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&ConfigurationChange>,
    ) -> Result<AcceptanceReceipt> {
        let _switches = self.switches.lock().await;
        let before = self.store.load().await?;
        let memory = MemoryConfigStore::after(&before)?.open("").await?;
        let receipt = memory
            .commit(expected_revision, request_id, desired, creation, change)
            .await?;
        let ended = Ended {
            memory,
            last_on_disk: before.revision,
            unfinished: pending(&before),
            deleted: Mutex::default(),
        };
        let is_first = self.ended.set(ended).is_ok();
        anyhow::ensure!(is_first, "the configuration is in memory already");
        Ok(receipt)
    }

    /// The receipt that the store has of a request from before the point. A request that can
    /// only be a later one is not looked up, so a store that does not answer holds none back.
    async fn earlier_receipt(
        &self,
        ended: &Ended,
        request_id: &str,
    ) -> Result<Option<AcceptanceReceipt>> {
        let is_later = request_id.starts_with(&self.own)
            || put_back_of(request_id).is_some_and(|revision| revision > ended.last_on_disk);
        if is_later {
            return Ok(None);
        }
        self.store.receipt(request_id).await
    }

    /// Whether the request of `receipt`, from before the point, asked for `desired`.
    async fn asked_for(
        &self,
        receipt: &AcceptanceReceipt,
        desired: &DesiredInstance,
    ) -> Result<bool> {
        let later = match self.store.configuration_changes(receipt.revision).await {
            Ok(later) => later,
            Err(error)
                if matches!(
                    error.downcast_ref(),
                    Some(ManagementError::ChangesNotRetained { .. })
                ) =>
            {
                // Its own change is all that is left to compare with.
                let change = receipt.change.as_ref();
                return Ok(change.is_none_or(|change| {
                    apply_change(desired, &change.reversed_operations()).is_ok()
                }));
            }
            Err(error) => return Err(error),
        };
        let mut configuration = self.store.load().await?.desired;
        for change in later.iter().rev() {
            configuration = apply_change(&configuration, &change.reversed_operations())?;
        }
        Ok(configuration == *desired)
    }

    /// Every snapshot of the store, by name.
    async fn snapshots_of_the_store(&self) -> Result<BTreeMap<String, u64>> {
        let mut all = BTreeMap::new();
        let mut after: Option<String> = None;
        loop {
            let found = self.store.list_snapshots(after.as_deref(), PAGE).await?;
            let is_full = found.len() == PAGE.get();
            after = found.last().map(|summary| summary.name.clone());
            all.extend(found.into_iter().map(|it| (it.name, it.revision)));
            if !is_full {
                return Ok(all);
            }
        }
    }
}

#[async_trait]
impl ConfigurationSession for KeepingSession {
    async fn load(&self) -> Result<CommittedConfiguration> {
        match self.ended.get() {
            Some(ended) => ended.memory.load().await,
            None => self.store.load().await,
        }
    }

    async fn new_request_id(&self) -> Result<String> {
        match self.ended.get() {
            Some(_) => Ok(self.request_id_in_memory()),
            None => self.store.new_request_id().await,
        }
    }

    async fn commit(
        &self,
        expected_revision: u64,
        request_id: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&ConfigurationChange>,
    ) -> Result<AcceptanceReceipt> {
        let Some(ended) = self.ended.get() else {
            let store = &self.store;
            let accepted = store.commit(expected_revision, request_id, desired, creation, change);
            return accepted.await;
        };
        if let Some(receipt) = self.earlier_receipt(ended, request_id).await? {
            anyhow::ensure!(
                receipt.creation.as_ref() == creation
                    && receipt.change.as_ref() == change
                    && self.asked_for(&receipt, desired).await?,
                ManagementError::RequestConflict
            );
            return Ok(receipt);
        }
        let memory = &ended.memory;
        let accepted = memory.commit(expected_revision, request_id, desired, creation, change);
        accepted.await
    }

    async fn configuration_changes(&self, after_revision: u64) -> Result<Vec<ConfigurationChange>> {
        let Some(ended) = self.ended.get() else {
            return self.store.configuration_changes(after_revision).await;
        };
        let last = ended.last_on_disk;
        let later = ended.memory.configuration_changes(after_revision.max(last));
        let later = later.await.map_err(|error| match error.downcast() {
            Ok(ManagementError::ChangesNotRetained { retained_after, .. }) => {
                let requested = after_revision;
                anyhow::Error::from(ManagementError::ChangesNotRetained {
                    requested,
                    retained_after,
                })
            }
            Ok(error) => error.into(),
            Err(error) => error,
        })?;
        if after_revision >= last {
            return Ok(later);
        }
        let mut changes = self.store.configuration_changes(after_revision).await?;
        changes.extend(later);
        Ok(changes)
    }

    async fn initialize_if_absent(
        &self,
        request_id: &str,
        seed: ConfigurationSeed<'_>,
    ) -> Result<Option<AcceptanceReceipt>> {
        match self.ended.get() {
            // There is a configuration: the point is one of its revisions.
            Some(_) => Ok(None),
            None => self.store.initialize_if_absent(request_id, seed).await,
        }
    }

    async fn complete_updates(
        &self,
        expected_revision: u64,
        updates: &[ComponentUpdateCompletion],
    ) -> Result<CommittedConfiguration> {
        let Some(ended) = self.ended.get() else {
            return self
                .store
                .complete_updates(expected_revision, updates)
                .await;
        };
        // One that a later change replaced is not done, and the store has it still to do.
        let open = pending(&ended.memory.load().await?);
        let confirmed = ended.memory.complete_updates(expected_revision, updates);
        let confirmed = confirmed.await?;
        let from_before = updates.iter().filter(|update| {
            let operation = &update.operation_id;
            ended.unfinished.contains(operation) && open.contains(operation)
        });
        let from_before: Vec<_> = from_before.cloned().collect();
        if !from_before.is_empty() {
            let last = ended.last_on_disk;
            if let Err(error) = self.store.complete_updates(last, &from_before).await {
                log::warn!(
                    "The configuration store does not record that an update of revision {last} \
                     or before is complete, so the next instance does it again: {}",
                    drasi_contracts::ErrorChain(&error)
                );
            }
        }
        Ok(confirmed)
    }

    async fn end_change(&self, revision: u64) -> Result<CommittedConfiguration> {
        match self.ended.get() {
            Some(ended) => ended.memory.end_change(revision).await,
            None => self.store.end_change(revision).await,
        }
    }

    async fn set_switch(
        &self,
        component: &ComponentId,
        is_on: bool,
    ) -> Result<CommittedConfiguration> {
        let _switches = self.switches.lock().await;
        match self.ended.get() {
            Some(ended) => ended.memory.set_switch(component, is_on).await,
            None => self.store.set_switch(component, is_on).await,
        }
    }

    async fn receipt(&self, request_id: &str) -> Result<Option<AcceptanceReceipt>> {
        let Some(ended) = self.ended.get() else {
            if request_id.starts_with(&self.own) {
                return Ok(None);
            }
            return self.store.receipt(request_id).await;
        };
        match ended.memory.receipt(request_id).await? {
            Some(receipt) => Ok(Some(receipt)),
            None => self.earlier_receipt(ended, request_id).await,
        }
    }

    async fn snapshot(&self, name: &str) -> Result<CommittedConfiguration> {
        let Some(ended) = self.ended.get() else {
            return self.store.snapshot(name).await;
        };
        anyhow::ensure!(
            self.load_snapshot(name).await?.is_none(),
            ManagementError::SnapshotExists(name.into())
        );
        ended.memory.snapshot(name).await
    }

    async fn load_snapshot(&self, name: &str) -> Result<Option<CommittedConfiguration>> {
        let Some(ended) = self.ended.get() else {
            return self.store.load_snapshot(name).await;
        };
        if let Some(snapshot) = ended.memory.load_snapshot(name).await? {
            return Ok(Some(snapshot));
        }
        if ended
            .deleted
            .lock_checked("deleted snapshots")?
            .contains(name)
        {
            return Ok(None);
        }
        self.store.load_snapshot(name).await
    }

    async fn list_snapshots(
        &self,
        after: Option<&str>,
        limit: NonZeroUsize,
    ) -> Result<Vec<ConfigurationSnapshotSummary>> {
        let Some(ended) = self.ended.get() else {
            return self.store.list_snapshots(after, limit).await;
        };
        let mut all = self.snapshots_of_the_store().await?;
        {
            let deleted = ended.deleted.lock_checked("deleted snapshots")?;
            all.retain(|name, _| !deleted.contains(name));
        }
        let later = ended.memory.list_snapshots(None, NonZeroUsize::MAX).await?;
        all.extend(later.into_iter().map(|it| (it.name, it.revision)));
        let listed = all.into_iter();
        let listed = listed.filter(|(name, _)| after.is_none_or(|after| name.as_str() > after));
        let listed = listed.take(limit.get());
        Ok(listed
            .map(|(name, revision)| ConfigurationSnapshotSummary { name, revision })
            .collect())
    }

    async fn delete_snapshot(&self, name: &str, expected_revision: u64) -> Result<bool> {
        let Some(ended) = self.ended.get() else {
            return self.store.delete_snapshot(name, expected_revision).await;
        };
        if ended.memory.load_snapshot(name).await?.is_some() {
            return ended.memory.delete_snapshot(name, expected_revision).await;
        }
        let Some(snapshot) = self.load_snapshot(name).await? else {
            return Ok(false);
        };
        anyhow::ensure!(
            snapshot.revision == expected_revision,
            ManagementError::RevisionConflict {
                expected: expected_revision,
                actual: snapshot.revision
            }
        );
        let mut deleted = ended.deleted.lock_checked("deleted snapshots")?;
        deleted.insert(name.to_owned());
        Ok(true)
    }

    async fn close(&self) -> Result<()> {
        self.store.close().await?;
        match self.ended.get() {
            Some(ended) => ended.memory.close().await,
            None => Ok(()),
        }
    }
}
