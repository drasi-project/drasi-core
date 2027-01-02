// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![deny(missing_docs, clippy::unwrap_used, clippy::expect_used)]

//! External configuration-store ownership, acceptance and snapshot contracts.

use std::{collections::BTreeSet, sync::Arc};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use drasi_contracts::configuration_change::ConfigurationChange;

use super::{
    AcceptedComponentUpdate, AcceptedDirective, ComponentUpdateCompletion, DesiredInstance,
};

/// A durably accepted desired definition, and nothing of the running objects.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedConfiguration {
    /// Revision of the durably accepted desired configuration.
    pub revision: u64,
    /// Desired definitions, not the state of running components.
    pub desired: DesiredInstance,
    /// Accepted component updates not yet durably confirmed complete, by
    /// component. A store keeps no separate list of them: they are the
    /// planned component updates of its journal ([`ConfigurationChange`])
    /// that no completion has marked ([`ConfigurationSession::complete_updates`])
    /// and no later change has replaced: at most one for each component, and while a
    /// change is open one more of that change, which replaces the other when it ends.
    /// The updates of an open change are marked together, and that says only that its apply
    /// has begun.
    /// Restoration must retain these exact descriptions, plans and identities.
    pub pending_updates: Vec<AcceptedComponentUpdate>,
    /// Accepted directives not yet confirmed complete, by component. Like
    /// the updates, they are the journal's own records less the operations a
    /// completion marked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_directives: Vec<AcceptedDirective>,
    /// The all-or-nothing change that has not ended yet
    /// ([`Self::open_change`]). A store keeps only its revision: the rest is
    /// derived from its journal entry ([`super::journal::open_change`]). It is
    /// boxed because it holds a second configuration and is rarely there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<Box<OpenChange>>,
    /// The components whose switch the user has off ([`crate::DrasiLib::set_flow`]), by ID: every
    /// other one is on. They are no part of the definition, so no revision, no snapshot and no
    /// export has them ([`ConfigurationSession::set_switch`]). A component that was removed stays
    /// here, and has its switch when it comes back under its ID.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub switched_off: BTreeSet<crate::graph::ComponentId>,
}

impl CommittedConfiguration {
    /// The all-or-nothing change that was accepted and is neither applied
    /// ([`ConfigurationSession::end_change`]) nor put back. It is the change of
    /// this revision.
    pub fn open_change(&self) -> Option<&OpenChange> {
        self.open.as_deref()
    }

    /// The configuration that the driver gives the graph to run: while a change is open, the
    /// one from before it. The graph has the change beside it and applies it in one step, so
    /// from then until the end it runs with the settings of the change, and with what the
    /// change removes. The driver gives it no configuration meanwhile.
    pub(crate) fn for_the_graph(&self) -> &DesiredInstance {
        self.open_change()
            .map_or(&self.desired, |open| &open.previous)
    }
}

/// An all-or-nothing change that has not ended yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenChange {
    /// The revision of its journal entry.
    pub revision: u64,
    /// The desired configuration before it, which a put-back stores again.
    pub previous: DesiredInstance,
}

/// Idempotent acceptance of one desired-configuration request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceReceipt {
    /// Request identity used to resolve retries.
    pub request_id: String,
    /// Accepted desired-configuration revision.
    pub revision: u64,
    /// Whether acceptance has the store's promised durability.
    pub durable: bool,
    /// Complete assignments and request digest for an accepted authoring operation.
    /// Stored atomically with the definition and receipt, including after deletion.
    pub creation: Option<AcceptedComponentCreation>,
    /// The configuration change the request produced, with the component
    /// updates it accepted, retained after completion or deletion so a retry
    /// never becomes a new operation. None when the request changed nothing
    /// and carried no directive, so it was not journaled.
    pub change: Option<ConfigurationChange>,
}

impl AcceptanceReceipt {
    /// The component updates the request accepted: each planned component
    /// update of its change.
    ///
    /// # Errors
    ///
    /// Returns an error when a planned update's images do not describe a
    /// component type component.
    pub fn updates(&self) -> anyhow::Result<Vec<AcceptedComponentUpdate>> {
        self.change
            .as_ref()
            .map_or_else(|| Ok(Vec::new()), super::journal::accepted_updates)
    }
}

/// Identity assignment retained by the existing idempotency receipt owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptedComponentCreation {
    /// All components added by the accepted request.
    pub components: Vec<AcceptedComponentIdentity>,
    /// Ordered allocator transcript, retained even after component deletion.
    pub allocations: Vec<ComponentIdAllocation>,
    /// SHA-256 binding the authoring operation to its complete prepared definition.
    pub request_digest: [u8; 32],
}

/// One component's immutable assignment and creation-time display name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptedComponentIdentity {
    /// UUID assigned or explicitly accepted for this new component.
    pub id: crate::graph::ComponentId,
    /// The name at acceptance. A later rename does not rewrite old receipts.
    pub name: crate::graph::ComponentName,
}

/// One allocation step: which ID a component got. The record lets nobody use that ID again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentIdAllocation {
    /// The caller's optional ID, checked against the immutable instance policy.
    pub requested: Option<crate::graph::ComponentId>,
    /// The generated UUID, or the exact opted-in requested UUID.
    pub assigned: crate::graph::ComponentId,
}

/// Name and immutable revision of a saved configuration snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigurationSnapshotSummary {
    /// Snapshot name within the instance's configuration session.
    pub name: String,
    /// Revision captured when the snapshot was created.
    pub revision: u64,
}

/// Explicit configuration ownership, acceptance and snapshot failures.
#[derive(Debug, thiserror::Error)]
pub enum ManagementError {
    /// A possibly accepted write must be reconciled before authoritative reads.
    #[error("configuration state could not be confirmed; reconcile before reading authoritative desired state")]
    ConfigurationUnconfirmed,
    /// The caller's expected revision is no longer current.
    #[error("configuration revision conflict: expected {expected}, current {actual}")]
    RevisionConflict {
        /// Revision supplied by the caller.
        expected: u64,
        /// Revision currently owned by the store.
        actual: u64,
    },
    /// An all-or-nothing change is open, so nothing but the entry that puts it
    /// back is accepted.
    #[error("the all-or-nothing change of revision {revision} is in progress; it must be applied or put back before another request is accepted")]
    ChangeInProgress {
        /// The revision of the open change.
        revision: u64,
    },
    /// The named revision is not the open all-or-nothing change.
    #[error("revision {revision} is not an open all-or-nothing change")]
    ChangeNotOpen {
        /// The revision that was named.
        revision: u64,
    },
    /// A request ID was reused for a different desired definition.
    #[error("request ID was already used for a different desired configuration")]
    RequestConflict,
    /// The retry identity expired and cannot be submitted as new work.
    #[error("configuration request has expired; inspect current configuration before creating a new request")]
    RequestExpired,
    /// The store requires an ID generated through its current request batch.
    #[error("this store requires a request ID it generated; send the request without an ID and DrasiLib obtains one from the store")]
    GeneratedRequestIdRequired,
    /// The journal no longer holds every change after the requested revision.
    #[error("configuration changes after revision {requested} are no longer retained; the journal holds every change after revision {retained_after}")]
    ChangesNotRetained {
        /// The revision the caller asked for the changes after.
        requested: u64,
        /// The oldest revision after which every change is retained.
        retained_after: u64,
    },
    /// The current request batch cannot admit another new operation.
    #[error(
        "configuration request batch is full; obtain a new request ID before submitting new work"
    )]
    RequestBatchFull,
    /// The provider does not implement the named optional operation.
    #[error("configuration store does not support {0}")]
    UnsupportedOperation(&'static str),
    /// Another session already owns the named instance.
    #[error("instance {0} already has a configuration owner")]
    AlreadyOwned(String),
    /// This configuration session no longer admits operations.
    #[error("configuration store session is closed")]
    Closed,
    /// The program supplies the object of this component, and the store cannot keep it.
    #[error("the program supplies the object of '{0}', which the configuration store cannot keep")]
    WouldEndPersistence(String),
    /// The program supplied the object of these components, and a snapshot holds none.
    #[error("the program supplied the object of {}, which no snapshot can hold", .0.join(", "))]
    HoldsSuppliedObject(Vec<String>),
    /// An immutable snapshot already uses the requested name.
    #[error("configuration snapshot {0} already exists")]
    SnapshotExists(String),
}

/// The first configuration of an instance, with the identities its request
/// assigned and the change it makes to an empty configuration.
#[derive(Debug, Clone)]
pub struct InitialConfiguration {
    /// The desired state to store.
    pub desired: DesiredInstance,
    /// The components the request added and the IDs it allocated, kept in the
    /// receipt as a commit keeps them.
    pub creation: Option<AcceptedComponentCreation>,
    /// The change from an empty configuration to `desired`; None when
    /// `desired` is empty.
    pub change: Option<ConfigurationChange>,
}

impl InitialConfiguration {
    /// The first configuration `desired`, seeded by request `request_id`,
    /// with its change computed as every request's is
    /// ([`super::configuration_change`]). Pass `desired` in normal form
    /// ([`DesiredInstance::normalized`]), as a store stores it.
    ///
    /// # Errors
    ///
    /// Returns an error when `desired` cannot be split into records.
    pub fn new(
        request_id: &str,
        desired: DesiredInstance,
        creation: Option<AcceptedComponentCreation>,
    ) -> anyhow::Result<Self> {
        let change = super::configuration_change(
            &CommittedConfiguration::default(),
            &desired,
            request_id,
            &[],
            Vec::new(),
        )?;
        Ok(Self {
            desired,
            creation,
            change,
        })
    }
}

/// Builds an instance's first configuration. A store calls it only when it
/// holds no configuration for the instance.
pub type ConfigurationSeed<'a> =
    Box<dyn FnOnce() -> anyhow::Result<InitialConfiguration> + Send + 'a>;

/// External provider for authoritative configuration. Core has no database or
/// dynamic-library dependency. Implementations must protect credential-bearing
/// records, including journals, receipts and snapshots, at rest.
#[async_trait]
pub trait ConfigurationStore: Send + Sync {
    /// Whether the accepted configuration, the allocated IDs and the change history survive a
    /// restart of the process. Immutable, also when the instance keeps its configuration
    /// no longer. A persistent store holds only components and resources that the
    /// configuration can build again. So when a request brings an object of the program
    /// ([`super::ChangeRequest::ending_persistence`]), the store keeps what it has, with
    /// the configuration from before that request, and the session stays open: DrasiLib
    /// reads it, and writes only the completion of an update that the store has already.
    fn is_persistent(&self) -> bool;

    /// Acquire exclusive management ownership for this instance. Different
    /// instance IDs may share the same physical database.
    async fn open(&self, instance_id: &str) -> anyhow::Result<Arc<dyn ConfigurationSession>>;
}

/// Owned store session. All calls must be safe on a current-thread runtime.
/// Commit and receipt storage are atomic, even if the caller cancels. Callers can
/// resolve by request ID until an explicitly configured retry window expires.
/// [`super::StoredConfiguration`] does these operations for a store that keeps
/// one document.
#[async_trait]
pub trait ConfigurationSession: Send + Sync {
    /// Read the last confirmed committed configuration.
    async fn load(&self) -> anyhow::Result<CommittedConfiguration>;

    /// Generate an ID for a new operation, never for a retry. Expiring stores
    /// may advance their persisted batch and expire old IDs when the batch is full.
    /// A generated but unused ID may also expire. Expiry does not prove whether
    /// an old operation committed; inspect current state instead of reapplying it.
    async fn new_request_id(&self) -> anyhow::Result<String> {
        self.load().await?;
        Ok(uuid::Uuid::new_v4().to_string())
    }

    /// Atomically check the revision, store desired state, the optional creation
    /// assignment, the request's configuration change as an immutable journal
    /// entry and its idempotency receipt, and wait for durable completion.
    /// Preserve `creation` and `change` exactly in the receipt, including after
    /// component deletion. Identical request IDs, definitions, assignments and
    /// changes return the original receipt even if expected_revision is old.
    /// Changed payload under an existing request ID must fail. Without a
    /// `change`, `desired` must equal the current desired state: the request
    /// keeps the revision, writes no journal entry and still records its
    /// receipt. A change is from `expected_revision` to the next revision,
    /// under `request_id`
    /// ([`super::journal::committed_revision`]).
    ///
    /// A `change` that changes a component whose earlier update is incomplete
    /// is accepted, and closes that update in the same write: it is not in
    /// [`CommittedConfiguration::pending_updates`] any more, and no process
    /// carries it out. Such a change gives the component other settings, plans an
    /// update of it or deletes it; a new name alone closes nothing. The journal
    /// entry of the closed update stays as it is. A commit that fails closes
    /// nothing. An all-or-nothing change closes such an update when it ends
    /// ([`Self::end_change`]), and an entry that reverses one closes none.
    ///
    /// The mode of the request is that of its `change`. An all-or-nothing
    /// change is open from this write on ([`CommittedConfiguration::open_change`]),
    /// and an entry that reverses it ends it in the write of that entry, with
    /// the operations of the reversed entry void. While a change is open, every
    /// other new request fails with [`ManagementError::ChangeInProgress`].
    ///
    /// The default contract retains receipts indefinitely. An explicitly opted-in
    /// expiry mode must require generated, persisted-batch-scoped IDs and reject
    /// expired IDs in both commit and receipt lookup, never treat them as new.
    async fn commit(
        &self,
        expected_revision: u64,
        request_id: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&ConfigurationChange>,
    ) -> anyhow::Result<AcceptanceReceipt>;

    /// The journaled changes after `after_revision`, oldest first. Entries
    /// are never rewritten. Fails with
    /// [`ManagementError::ChangesNotRetained`] when the store no longer holds
    /// every change after that revision.
    async fn configuration_changes(
        &self,
        after_revision: u64,
    ) -> anyhow::Result<Vec<ConfigurationChange>>;

    /// Seeds an instance that has no configuration: when no commit was ever
    /// accepted for it, including an accepted empty definition, calls `seed`
    /// and commits what it returns, with its change, at revision zero under
    /// `request_id`, as [`Self::commit`] does. Otherwise leaves the stored
    /// configuration unchanged and never calls `seed`, so a stale seed can neither replace
    /// nor prevent loading it. Returns the receipt when the instance was
    /// seeded, `None` when it already had a configuration.
    async fn initialize_if_absent(
        &self,
        request_id: &str,
        seed: ConfigurationSeed<'_>,
    ) -> anyhow::Result<Option<AcceptanceReceipt>>;

    /// Atomically acknowledge exact accepted executions before graph processing
    /// resumes, by marking their operations complete: accepted component
    /// updates and accepted directives ([`CommittedConfiguration::pending_directives`]).
    /// Do not advance the
    /// desired revision or change definitions, journal entries, receipts or
    /// snapshots. Check the revision and reject a different pending
    /// operation for the same component. Repeating an already completed operation
    /// is harmless. Return the confirmed record; an uncertain result must never
    /// be interpreted by Core as permission to resume.
    async fn complete_updates(
        &self,
        expected_revision: u64,
        updates: &[ComponentUpdateCompletion],
    ) -> anyhow::Result<CommittedConfiguration>;

    /// Durably end the open change of `revision` as applied: it is not put back
    /// any more. The same write closes the earlier updates that a best-effort change
    /// closes in [`Self::commit`]. The revision, the journal and
    /// the other pending operations stay as they are, so the erasures of the change are
    /// still pending. Repeating it
    /// while that change is the last one is harmless. Fails with
    /// [`ManagementError::ChangeNotOpen`] for any other revision.
    async fn end_change(&self, revision: u64) -> anyhow::Result<CommittedConfiguration>;

    /// Durably keep the switch of a component ([`CommittedConfiguration::switched_off`]): the next
    /// instance on this store begins with it. The revision, the journal and everything else stay.
    /// The component does not have to be in the configuration. Repeating it is harmless, and of
    /// two calls for one component the last one counts. It can come while another write goes on,
    /// a commit for example. An error says that the switch is as it was.
    async fn set_switch(
        &self,
        component: &crate::graph::ComponentId,
        is_on: bool,
    ) -> anyhow::Result<CommittedConfiguration>;

    /// Resolve a request without reapplying it; expired identities remain errors.
    async fn receipt(&self, request_id: &str) -> anyhow::Result<Option<AcceptanceReceipt>>;

    /// Store an immutable snapshot of the current committed revision atomically
    /// with reading it. Snapshots are privileged configuration, not data backups.
    /// A snapshot has no open change, no switches, and no beginning of the data of a component
    /// ([`super::StoredConfiguration::snapshot`]).
    async fn snapshot(&self, name: &str) -> anyhow::Result<CommittedConfiguration>;
    /// Read a named configuration snapshot without changing live desired state.
    async fn load_snapshot(&self, name: &str) -> anyhow::Result<Option<CommittedConfiguration>>;

    /// Bounded metadata listing. `after` is the last returned name, used as a
    /// provider-order cursor, not a cross-call snapshot.
    async fn list_snapshots(
        &self,
        _after: Option<&str>,
        _limit: std::num::NonZeroUsize,
    ) -> anyhow::Result<Vec<ConfigurationSnapshotSummary>> {
        Err(ManagementError::UnsupportedOperation("snapshot listing").into())
    }

    /// Delete only the named immutable snapshot at the expected snapshot revision.
    /// Missing snapshots return false; a different revision is a conflict.
    /// Does not change current configuration or processing state.
    async fn delete_snapshot(&self, _name: &str, _expected_revision: u64) -> anyhow::Result<bool> {
        Err(ManagementError::UnsupportedOperation("snapshot deletion").into())
    }

    /// Reject new calls, finish any admitted storage work, then release ownership.
    async fn close(&self) -> anyhow::Result<()>;
}
