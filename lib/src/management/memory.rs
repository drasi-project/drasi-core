// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::sync::MutexExt;
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{Arc, Mutex, MutexGuard},
};

use async_trait::async_trait;

use drasi_contracts::configuration_change::ConfigurationChange;

use super::{
    AcceptanceReceipt, AcceptedComponentCreation, CommittedConfiguration,
    ComponentUpdateCompletion, ConfigurationSeed, ConfigurationSession,
    ConfigurationSnapshotSummary, ConfigurationStore, DesiredInstance, ManagementError,
    StoredConfiguration,
};
use crate::graph::ComponentId;

/// The most journal entries the memory store keeps. An entry with an
/// incomplete component update is kept beyond it until the update
/// completes, and a change that was put back until its reversal goes too.
pub(crate) const MEMORY_JOURNAL_RETENTION: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1023);

/// One private storage owner per DrasiLib. This holds records, not runtime objects.
pub(crate) struct MemoryConfigStore {
    state: Arc<Mutex<State>>,
}

impl Default for MemoryConfigStore {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                stored: StoredConfiguration::new(Some(MEMORY_JOURNAL_RETENTION), false),
                snapshots: BTreeMap::new(),
                owner: None,
                next_owner: 0,
            })),
        }
    }
}

impl MemoryConfigStore {
    /// A store that goes on in memory after `committed`, which another store has.
    ///
    /// # Errors
    ///
    /// As for [`StoredConfiguration::after`].
    pub(crate) fn after(committed: &CommittedConfiguration) -> anyhow::Result<Self> {
        let stored = StoredConfiguration::after(committed, MEMORY_JOURNAL_RETENTION)?;
        Ok(Self {
            state: Arc::new(Mutex::new(State {
                stored,
                snapshots: BTreeMap::new(),
                owner: None,
                next_owner: 0,
            })),
        })
    }
}

struct State {
    stored: StoredConfiguration,
    snapshots: BTreeMap<String, CommittedConfiguration>,
    owner: Option<u64>,
    next_owner: u64,
}

struct Session {
    state: Arc<Mutex<State>>,
    owner: u64,
}

impl Session {
    fn state(&self) -> anyhow::Result<MutexGuard<'_, State>> {
        let state = self
            .state
            .lock_checked("memory configuration storage ownership")?;
        anyhow::ensure!(state.owner == Some(self.owner), ManagementError::Closed);
        Ok(state)
    }
}

#[async_trait]
impl ConfigurationStore for MemoryConfigStore {
    fn is_persistent(&self) -> bool {
        false
    }

    async fn open(&self, instance_id: &str) -> anyhow::Result<Arc<dyn ConfigurationSession>> {
        let mut state = self
            .state
            .lock_checked("memory configuration storage ownership")?;
        anyhow::ensure!(
            state.owner.is_none(),
            ManagementError::AlreadyOwned(instance_id.into())
        );
        let owner = state
            .next_owner
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("memory configuration owner generation exhausted"))?;
        state.next_owner = owner;
        state.owner = Some(owner);
        Ok(Arc::new(Session {
            state: self.state.clone(),
            owner,
        }))
    }
}

#[async_trait]
impl ConfigurationSession for Session {
    async fn load(&self) -> anyhow::Result<CommittedConfiguration> {
        self.state()?.stored.load()
    }

    async fn commit(
        &self,
        expected_revision: u64,
        request_id: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&ConfigurationChange>,
    ) -> anyhow::Result<AcceptanceReceipt> {
        self.state()?
            .stored
            .commit(expected_revision, request_id, desired, creation, change)
    }

    async fn configuration_changes(
        &self,
        after_revision: u64,
    ) -> anyhow::Result<Vec<ConfigurationChange>> {
        self.state()?.stored.configuration_changes(after_revision)
    }

    async fn initialize_if_absent(
        &self,
        request_id: &str,
        seed: ConfigurationSeed<'_>,
    ) -> anyhow::Result<Option<AcceptanceReceipt>> {
        // The session owns the instance, so nothing commits between the check
        // and the commit.
        if self.state()?.stored.is_configured() {
            return Ok(None);
        }
        let initial = seed()?;
        self.commit(
            0,
            request_id,
            &initial.desired,
            initial.creation.as_ref(),
            initial.change.as_ref(),
        )
        .await
        .map(Some)
    }

    async fn complete_updates(
        &self,
        expected_revision: u64,
        updates: &[ComponentUpdateCompletion],
    ) -> anyhow::Result<CommittedConfiguration> {
        self.state()?
            .stored
            .complete_updates(expected_revision, updates)
    }

    async fn end_change(&self, revision: u64) -> anyhow::Result<CommittedConfiguration> {
        self.state()?.stored.end_change(revision)
    }

    async fn set_switch(
        &self,
        component: &ComponentId,
        is_on: bool,
    ) -> anyhow::Result<CommittedConfiguration> {
        self.state()?.stored.set_switch(component, is_on)
    }

    async fn receipt(&self, request_id: &str) -> anyhow::Result<Option<AcceptanceReceipt>> {
        Ok(self.state()?.stored.receipt(request_id))
    }

    async fn snapshot(&self, name: &str) -> anyhow::Result<CommittedConfiguration> {
        let mut state = self.state()?;
        anyhow::ensure!(
            !state.snapshots.contains_key(name),
            ManagementError::SnapshotExists(name.into())
        );
        let current = state.stored.snapshot()?;
        state.snapshots.insert(name.into(), current.clone());
        Ok(current)
    }

    async fn load_snapshot(&self, name: &str) -> anyhow::Result<Option<CommittedConfiguration>> {
        Ok(self.state()?.snapshots.get(name).cloned())
    }

    async fn list_snapshots(
        &self,
        after: Option<&str>,
        limit: NonZeroUsize,
    ) -> anyhow::Result<Vec<ConfigurationSnapshotSummary>> {
        Ok(self
            .state()?
            .snapshots
            .iter()
            .filter(|(name, _)| after.is_none_or(|after| name.as_str() > after))
            .take(limit.get())
            .map(|(name, snapshot)| ConfigurationSnapshotSummary {
                name: name.clone(),
                revision: snapshot.revision,
            })
            .collect())
    }

    async fn delete_snapshot(&self, name: &str, expected_revision: u64) -> anyhow::Result<bool> {
        let mut state = self.state()?;
        let Some(snapshot) = state.snapshots.get(name) else {
            return Ok(false);
        };
        anyhow::ensure!(
            snapshot.revision == expected_revision,
            ManagementError::RevisionConflict {
                expected: expected_revision,
                actual: snapshot.revision
            }
        );
        state.snapshots.remove(name);
        Ok(true)
    }

    async fn close(&self) -> anyhow::Result<()> {
        let mut state = self
            .state
            .lock_checked("memory configuration storage ownership")?;
        if state.owner == Some(self.owner) {
            state.owner = None;
        }
        Ok(())
    }
}
