// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Handled-branch timing: the time from a source event to the reactions
//! handling the query outputs it caused. The Host owns tracker instances and
//! completion; this module installs no instrumentation and does not enable the
//! metric.

use super::{Result, TelemetryError};
use crate::sync::MutexExt;
use std::{
    collections::BTreeMap,
    fmt,
    mem::size_of,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::time::Instant;

/// The identity of one timing lease.
///
/// Opaque: never an address, clock value, event field, or metric label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct HandledBranchToken {
    /// The issuing tracker's random identity.
    pub owner: [u8; 16],
    /// The lease number within the tracker.
    pub lease: u64,
}

/// A library-local lease on a timing token.
///
/// Implementations acquire and release through negotiated host callbacks, not pass this trait object.
pub trait HandledBranchLease: fmt::Debug + Send + Sync {
    /// Returns the token this lease holds.
    fn token(&self) -> HandledBranchToken;
    /// Acquires a new lease on another token of the same tracker.
    ///
    /// # Errors
    ///
    /// The default returns [`TelemetryError::Unsupported`].
    fn acquire(&self, _token: HandledBranchToken) -> Result<HandledBranchContext> {
        Err(TelemetryError::Unsupported("timing lease acquisition"))
    }
    /// Acquires a distinct lease on a token, for transfer to another owner.
    ///
    /// # Errors
    ///
    /// The default returns [`TelemetryError::Unsupported`].
    fn retain_token(&self, _token: HandledBranchToken) -> Result<HandledBranchToken> {
        Err(TelemetryError::Unsupported("timing lease transfer"))
    }
    /// Releases a lease acquired with `retain_token`.
    ///
    /// # Errors
    ///
    /// The default returns [`TelemetryError::Unsupported`].
    fn release_token(&self, _token: HandledBranchToken) -> Result<()> {
        Err(TelemetryError::Unsupported("timing lease release"))
    }
    /// Returns the transport that carries this lease across the plugin boundary,
    /// if any.
    fn transport(&self) -> Option<Arc<dyn HandledBranchTransport>> {
        None
    }
}

/// Carries timing leases across the plugin boundary through negotiated Host
/// callbacks.
pub trait HandledBranchTransport: fmt::Debug + Send + Sync {
    /// Acquires a lease on a token received from the other side.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for an unknown or foreign token.
    fn acquire(&self, token: HandledBranchToken) -> Result<HandledBranchContext>;
    /// Keeps the leases of a reply's contexts until the other side imports them.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] when the leases cannot be kept.
    fn keep_reply(&self, _contexts: &[super::ExecutionContext]) -> Result<()> {
        Ok(())
    }
    /// Acquires a distinct lease on a token, for transfer.
    ///
    /// # Errors
    ///
    /// The default returns [`TelemetryError::Unsupported`].
    fn retain_token(&self, _token: HandledBranchToken) -> Result<HandledBranchToken> {
        Err(TelemetryError::Unsupported("timing lease transfer"))
    }
    /// Releases a lease acquired with `retain_token`.
    ///
    /// # Errors
    ///
    /// The default returns [`TelemetryError::Unsupported`].
    fn release_token(&self, _token: HandledBranchToken) -> Result<()> {
        Err(TelemetryError::Unsupported("timing lease release"))
    }
}

/// Why an event carries no timing origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum HandledBranchUnavailable {
    /// The tracker was at capacity.
    Capacity,
    /// The path does not support timing.
    Unsupported,
    /// The event has several possible origins.
    Ambiguous,
    /// The event is replayed history.
    Replay,
    /// The event is bootstrap data.
    Bootstrap,
    /// The event comes from scheduled work.
    Scheduled,
    /// The tracker was retired.
    Retired,
}

/// The timing origin an event carries, or why it carries none.
///
/// Explicit unavailability prevents an ambient context from restoring a timing
/// origin that was intentionally suppressed or lost.
#[derive(Debug, Clone)]
pub enum HandledBranchContext {
    /// A tracked origin, held by a lease.
    Tracked(Arc<dyn HandledBranchLease>),
    /// No origin, for a known reason.
    Unavailable(HandledBranchUnavailable),
}

/// The query output a handled branch belongs to.
///
/// Runtime-only attribution selected at the query output boundary. It is not
/// persisted with the event and must never be inferred from a batch trace parent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandledBranchOutput {
    /// The query that produced the output.
    pub query_id: Arc<str>,
    /// The query output's producer epoch.
    pub producer_epoch: [u8; 16],
    /// The output's logical sequence.
    pub sequence: u64,
    /// The number of rows a reaction must handle for the branch to complete.
    pub required_rows: usize,
}

impl HandledBranchContext {
    /// Returns the token of a tracked context.
    pub fn token(&self) -> Option<HandledBranchToken> {
        match self {
            Self::Tracked(lease) => Some(lease.token()),
            Self::Unavailable(_) => None,
        }
    }
}

impl PartialEq for HandledBranchContext {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Tracked(one), Self::Tracked(two)) => one.token() == two.token(),
            (Self::Unavailable(one), Self::Unavailable(two)) => one == two,
            _ => false,
        }
    }
}
impl Eq for HandledBranchContext {}

/// Bounds of a [`HandledBranchTracker`].
///
/// Record-data bytes include row bitsets and retained key data. Map/allocator
/// overhead is separately bounded by `max_records`, not claimed as byte-exact RSS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct HandledBranchLimits {
    /// The most tracked records (origins, leases, branches).
    pub max_records: usize,
    /// The most bytes of tracked record data.
    pub max_bytes: usize,
}

impl Default for HandledBranchLimits {
    fn default() -> Self {
        Self {
            max_records: 16_384,
            max_bytes: 8 * 1024 * 1024,
        }
    }
}

impl HandledBranchLimits {
    /// Returns the limits if they fit at least one origin and its first lease.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] otherwise.
    pub fn validate(self) -> Result<Self> {
        if self.max_records < 2 || self.max_bytes < ORIGIN_BYTES + LEASE_BYTES {
            return Err(TelemetryError::Invalid(
                "handled-branch limits must accommodate an origin and its initial lease".into(),
            ));
        }
        Ok(self)
    }
}

/// Counters of a [`HandledBranchTracker`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HandledBranchDiagnostics {
    /// The records tracked now.
    pub records: usize,
    /// The record bytes tracked now.
    pub record_bytes: usize,
    /// Requests refused for capacity.
    pub capacity_rejections: u64,
    /// Invalid requests.
    pub invalid_requests: u64,
    /// Requests after retirement.
    pub retired_requests: u64,
    /// Requests against a sealed origin.
    pub sealed_requests: u64,
    /// Completions of an already completed branch.
    pub duplicate_completions: u64,
    /// Branches completed.
    pub completed_branches: u64,
    /// Outputs without a timing origin.
    pub missing_origins: u64,
    /// Outputs from paths that do not support timing.
    pub unsupported_origins: u64,
    /// Outputs with several possible origins.
    pub ambiguous_origins: u64,
    /// Outputs of replayed history.
    pub replay_origins: u64,
    /// Outputs of bootstrap or scheduled work, which are excluded.
    pub excluded_origins: u64,
}

/// The identity of one branch: a query output handled by one reaction.
///
/// Use the validated query producer's epoch and logical output sequence, not a
/// transport retry sequence. Reaction generation authorizes the caller separately;
/// replacing a reaction must not create another success for the same live branch.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HandledBranchKey {
    /// The query output's producer epoch.
    pub producer_epoch: [u8; 16],
    /// The output's logical sequence.
    pub output_sequence: u64,
    /// The handling reaction.
    pub reaction: Arc<str>,
}

#[derive(Debug)]
struct Branch {
    rows: Box<[u64]>,
    required: usize,
    remaining: usize,
    completed: bool,
}

#[derive(Debug)]
struct Origin {
    started: Instant,
    leases: usize,
    sealed: bool,
    branches: BTreeMap<HandledBranchKey, Branch>,
}

#[derive(Debug)]
struct State {
    active: bool,
    next: u64,
    origins: BTreeMap<u64, Origin>,
    leases: BTreeMap<u64, u64>,
    diagnostics: HandledBranchDiagnostics,
}

const ORIGIN_BYTES: usize = size_of::<Origin>() + size_of::<u64>();
const LEASE_BYTES: usize = 2 * size_of::<u64>();
const BRANCH_BYTES: usize = size_of::<HandledBranchKey>() + size_of::<Branch>();
const MAX_REACTION_BYTES: usize = 1024;

/// Tracks timing origins, their leases and the branches they reach.
///
/// The owning Host graph instantiates and retains it. Plugins transport leases; they must not instantiate a replacement
/// tracker or measure an origin with their own clock.
#[derive(Debug)]
pub struct HandledBranchTracker {
    owner: [u8; 16],
    limits: HandledBranchLimits,
    state: Mutex<State>,
}

impl HandledBranchTracker {
    /// Returns a tracker with a fresh random owner identity.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] for invalid limits.
    pub fn new(limits: HandledBranchLimits) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            owner: *uuid::Uuid::new_v4().as_bytes(),
            limits: limits.validate()?,
            state: Mutex::new(State {
                active: true,
                next: 1,
                origins: BTreeMap::new(),
                leases: BTreeMap::new(),
                diagnostics: Default::default(),
            }),
        }))
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.state
            .lock_checked("handled-branch telemetry")
            .map_err(TelemetryError::from)
    }

    fn active(state: &mut State) -> Result<()> {
        if !state.active {
            state.diagnostics.retired_requests =
                state.diagnostics.retired_requests.saturating_add(1);
            return Err(TelemetryError::Retired);
        }
        Ok(())
    }

    fn invalid(state: &mut State, message: &'static str) -> TelemetryError {
        state.diagnostics.invalid_requests = state.diagnostics.invalid_requests.saturating_add(1);
        TelemetryError::Invalid(message.into())
    }

    fn origin(&self, state: &mut State, token: HandledBranchToken) -> Result<u64> {
        if token.owner == self.owner {
            if let Some(origin) = state.leases.get(&token.lease) {
                return Ok(*origin);
            }
        }
        Err(Self::invalid(state, "unknown or foreign timing lease"))
    }

    fn reserve(&self, state: &mut State, records: usize, bytes: usize) -> Result<()> {
        let current = &mut state.diagnostics;
        if records > self.limits.max_records - current.records
            || bytes > self.limits.max_bytes - current.record_bytes
        {
            current.capacity_rejections = current.capacity_rejections.saturating_add(1);
            return Err(TelemetryError::Capacity("handled-branch tracking"));
        }
        current.records += records;
        current.record_bytes += bytes;
        Ok(())
    }

    fn next(state: &mut State) -> Result<u64> {
        let id = state.next;
        state.next = id
            .checked_add(1)
            .ok_or(TelemetryError::Capacity("handled-branch lease identities"))?;
        Ok(id)
    }

    /// Starts a new timing origin now and returns its first lease.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Retired`] after retirement or
    /// [`TelemetryError::Capacity`] when the limits are reached.
    pub fn start(self: &Arc<Self>) -> Result<HandledBranchContext> {
        let mut state = self.lock()?;
        Self::active(&mut state)?;
        let id = Self::next(&mut state)?;
        self.reserve(&mut state, 2, ORIGIN_BYTES + LEASE_BYTES)?;
        state.origins.insert(
            id,
            Origin {
                started: Instant::now(),
                leases: 1,
                sealed: false,
                branches: BTreeMap::new(),
            },
        );
        state.leases.insert(id, id);
        Ok(self.owned(HandledBranchToken {
            owner: self.owner,
            lease: id,
        }))
    }

    fn owned(self: &Arc<Self>, token: HandledBranchToken) -> HandledBranchContext {
        HandledBranchContext::Tracked(Arc::new(LocalLease {
            tracker: self.clone(),
            token,
        }))
    }

    /// Acquires a new local lease on a token of this tracker.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for an unknown or foreign token, after
    /// retirement, or at capacity.
    pub fn acquire(self: &Arc<Self>, token: HandledBranchToken) -> Result<HandledBranchContext> {
        Ok(self.owned(self.retain_token(token)?))
    }

    // INVARIANT: live origin
    #[allow(clippy::expect_used)]
    /// Acquires a distinct lease on a token, for transfer to a negotiated owner.
    ///
    /// Every successful acquisition is eventually paired with `release_token`,
    /// including after failed decoding. The callback context's lifetime is a
    /// separate ownership obligation.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for an unknown or foreign token, after
    /// retirement, or at capacity.
    pub fn retain_token(&self, token: HandledBranchToken) -> Result<HandledBranchToken> {
        let mut state = self.lock()?;
        Self::active(&mut state)?;
        let origin = self.origin(&mut state, token)?;
        let id = Self::next(&mut state)?;
        if let Err(error) = self.reserve(&mut state, 1, LEASE_BYTES) {
            state.origins.get_mut(&origin).expect("live origin").sealed = true;
            return Err(error);
        }
        state.leases.insert(id, origin);
        state.origins.get_mut(&origin).expect("live origin").leases += 1;
        Ok(HandledBranchToken {
            owner: self.owner,
            lease: id,
        })
    }

    // INVARIANT: live origin; last origin
    #[allow(clippy::expect_used)]
    /// Releases a lease.
    ///
    /// Release remains available after retirement. No token number is reused
    /// by this tracker.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] for an unknown or already released
    /// lease.
    pub fn release_token(&self, token: HandledBranchToken) -> Result<()> {
        let mut state = self.lock()?;
        let origin = self.origin(&mut state, token)?;
        state.leases.remove(&token.lease);
        state.diagnostics.records -= 1;
        state.diagnostics.record_bytes -= LEASE_BYTES;
        let entry = state.origins.get_mut(&origin).expect("live origin");
        entry.leases -= 1;
        if entry.leases == 0 {
            let origin = state.origins.remove(&origin).expect("last origin");
            state.diagnostics.records -= 1 + origin.branches.len();
            state.diagnostics.record_bytes -= ORIGIN_BYTES
                + origin
                    .branches
                    .iter()
                    .map(|(key, branch)| {
                        BRANCH_BYTES + key.reaction.len() + branch.rows.len() * size_of::<u64>()
                    })
                    .sum::<usize>();
        }
        Ok(())
    }

    /// Reserves a branch before the reaction does its work.
    ///
    /// The required non-Noop row set must remain unchanged across splitting,
    /// filtering, retries, and duplicate reports.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for an invalid key or row count, a
    /// conflicting earlier reservation, a sealed origin, or at capacity.
    pub fn prepare(
        &self,
        token: HandledBranchToken,
        key: &HandledBranchKey,
        required_rows: usize,
    ) -> Result<()> {
        let mut state = self.lock()?;
        Self::active(&mut state)?;
        let origin = self.origin(&mut state, token)?;
        if required_rows == 0
            || key.reaction.is_empty()
            || key.reaction.len() > MAX_REACTION_BYTES
            || key.producer_epoch == [0; 16]
        {
            return Err(Self::invalid(
                &mut state,
                "invalid handled-branch identity or rows",
            ));
        }
        // INVARIANT: live origin
        #[allow(clippy::expect_used)]
        let entry = state.origins.get(&origin).expect("live origin");
        if let Some(branch) = entry.branches.get(key) {
            return if branch.required == required_rows {
                Ok(())
            } else {
                Err(Self::invalid(
                    &mut state,
                    "handled-branch required rows changed",
                ))
            };
        }
        if entry.sealed {
            state.diagnostics.sealed_requests = state.diagnostics.sealed_requests.saturating_add(1);
            return Err(TelemetryError::Capacity("sealed handled-branch origin"));
        }
        let words = required_rows.div_ceil(64);
        let bytes = words
            .checked_mul(size_of::<u64>())
            .and_then(|bytes| bytes.checked_add(BRANCH_BYTES + key.reaction.len()));
        let admission = match bytes {
            Some(bytes) => self.reserve(&mut state, 1, bytes),
            None => {
                state.diagnostics.capacity_rejections =
                    state.diagnostics.capacity_rejections.saturating_add(1);
                Err(TelemetryError::Capacity("handled-branch row storage"))
            }
        };
        if let Err(error) = admission {
            // INVARIANT: live origin
            #[allow(clippy::expect_used)]
            let live = state.origins.get_mut(&origin).expect("live origin");
            live.sealed = true;
            return Err(error);
        }
        // INVARIANT: live origin
        #[allow(clippy::expect_used)]
        state
            .origins
            .get_mut(&origin)
            .expect("live origin")
            .branches
            .insert(
                key.clone(),
                Branch {
                    rows: vec![0; words].into_boxed_slice(),
                    required: required_rows,
                    remaining: required_rows,
                    completed: false,
                },
            );
        Ok(())
    }

    /// Records that a reaction handled some of a branch's rows; returns the
    /// origin's elapsed time when the branch completes.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for a branch that was not prepared, rows
    /// outside it, or an invalid token.
    pub fn handled_rows(
        &self,
        token: HandledBranchToken,
        key: &HandledBranchKey,
        rows: &[usize],
    ) -> Result<Option<Duration>> {
        self.complete(token, key, Some(rows))
    }

    /// Records that a reaction handled a whole output; returns the origin's
    /// elapsed time when the branch completes.
    ///
    /// Report positive success only, never enqueueing or acknowledgement.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for a branch that was not prepared or an
    /// invalid token.
    pub fn handled_all(
        &self,
        token: HandledBranchToken,
        key: &HandledBranchKey,
    ) -> Result<Option<Duration>> {
        self.complete(token, key, None)
    }

    // INVARIANT: live origin
    #[allow(clippy::expect_used)]
    fn complete(
        &self,
        token: HandledBranchToken,
        key: &HandledBranchKey,
        rows: Option<&[usize]>,
    ) -> Result<Option<Duration>> {
        let mut state = self.lock()?;
        Self::active(&mut state)?;
        let origin = self.origin(&mut state, token)?;
        let entry = state.origins.get_mut(&origin).expect("live origin");
        let Some(branch) = entry.branches.get_mut(key) else {
            return Err(Self::invalid(&mut state, "handled-branch was not admitted"));
        };
        if rows.is_some_and(|rows| rows.iter().any(|row| *row >= branch.required)) {
            return Err(Self::invalid(
                &mut state,
                "handled-branch row is out of bounds",
            ));
        }
        if branch.completed {
            state.diagnostics.duplicate_completions =
                state.diagnostics.duplicate_completions.saturating_add(1);
            return Ok(None);
        }
        match rows {
            Some(rows) => {
                for &row in rows {
                    let bit = 1u64 << (row % 64);
                    let word = &mut branch.rows[row / 64];
                    if *word & bit == 0 {
                        *word |= bit;
                        branch.remaining -= 1;
                    }
                }
            }
            None => branch.remaining = 0,
        }
        if branch.remaining != 0 {
            return Ok(None);
        }
        let elapsed = entry.started.elapsed();
        branch.completed = true;
        state.diagnostics.completed_branches =
            state.diagnostics.completed_branches.saturating_add(1);
        Ok(Some(elapsed))
    }

    /// Retires the tracker; later requests other than releases fail.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Poisoned`] if the tracker's lock was poisoned.
    pub fn retire(&self) -> Result<()> {
        self.lock()?.active = false;
        Ok(())
    }

    /// Returns the tracker's counters.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Poisoned`] if the tracker's lock was poisoned.
    pub fn diagnostics(&self) -> Result<HandledBranchDiagnostics> {
        Ok(self.lock()?.diagnostics)
    }
    /// Counts an output that has no timing origin, by reason.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Poisoned`] if the tracker's lock was poisoned.
    pub fn unavailable(&self, reason: Option<HandledBranchUnavailable>) -> Result<()> {
        let mut state = self.lock()?;
        let counter = match reason {
            None => &mut state.diagnostics.missing_origins,
            Some(HandledBranchUnavailable::Unsupported) => {
                &mut state.diagnostics.unsupported_origins
            }
            Some(HandledBranchUnavailable::Ambiguous) => &mut state.diagnostics.ambiguous_origins,
            Some(HandledBranchUnavailable::Replay) => &mut state.diagnostics.replay_origins,
            Some(HandledBranchUnavailable::Bootstrap | HandledBranchUnavailable::Scheduled) => {
                &mut state.diagnostics.excluded_origins
            }
            Some(HandledBranchUnavailable::Capacity | HandledBranchUnavailable::Retired) => {
                return Ok(())
            }
        };
        *counter = counter.saturating_add(1);
        Ok(())
    }
}

struct LocalLease {
    tracker: Arc<HandledBranchTracker>,
    token: HandledBranchToken,
}

impl fmt::Debug for LocalLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("HandledBranchLease")
            .field(&self.token)
            .finish()
    }
}

impl HandledBranchLease for LocalLease {
    fn token(&self) -> HandledBranchToken {
        self.token
    }
    fn acquire(&self, token: HandledBranchToken) -> Result<HandledBranchContext> {
        self.tracker.acquire(token)
    }
    fn retain_token(&self, token: HandledBranchToken) -> Result<HandledBranchToken> {
        self.tracker.retain_token(token)
    }
    fn release_token(&self, token: HandledBranchToken) -> Result<()> {
        self.tracker.release_token(token)
    }
    fn transport(&self) -> Option<Arc<dyn HandledBranchTransport>> {
        Some(Arc::new(Resolver(self.tracker.clone())))
    }
}

#[derive(Debug)]
struct Resolver(Arc<HandledBranchTracker>);
impl HandledBranchTransport for Resolver {
    fn acquire(&self, token: HandledBranchToken) -> Result<HandledBranchContext> {
        self.0.acquire(token)
    }
    fn retain_token(&self, token: HandledBranchToken) -> Result<HandledBranchToken> {
        self.0.retain_token(token)
    }
    fn release_token(&self, token: HandledBranchToken) -> Result<()> {
        self.0.release_token(token)
    }
}

impl Drop for LocalLease {
    fn drop(&mut self) {
        if let Err(error) = self.tracker.release_token(self.token) {
            log::error!("Failed to release handled-branch timing lease: {error}");
        }
    }
}

#[cfg(test)]
mod tests;
