// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The source's store: one redb file holding its journal and what it holds
//! of GitHub.
//!
//! - **State.** Every element the source has written (`ELEMENTS`), grouped by
//!   the object or delivery that owns it (`FRAGMENTS`: a pull request owns
//!   its node, its reviews and the checks of its head). Writing an object
//!   again replaces its fragment, and only the elements that differ become
//!   changes, so reading the same state twice changes nothing. A shared
//!   node (a user, organization, commit, label or milestone) has holders
//!   instead (`HOLDERS`), however many, and goes with the last; its content
//!   changes only for a read no older than the one that last changed it. A
//!   link fragment (the issues a pull request closes, an issue's parent) is
//!   read on its own and goes with the issue or pull request it belongs to.
//! - **Journal.** Each write that changes the graph appends one complete
//!   source transaction at the next sequence, in the same redb transaction
//!   as the state, so the journal and the state never disagree. A position
//!   is `(epoch, sequence)`: the epoch is the journal's identity, chosen when
//!   the file is created.
//! - **Deliveries.** The deliveries admitted (by `X-GitHub-Delivery`), the
//!   reads they still owe (`PENDING`), and each delivery log's cursor.
//!
//! Every write is one redb transaction with immediate durability. The
//! methods block; callers run them on a blocking thread.

use anyhow::{Context, Result};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use drasi_github_common::model::{GraphElement, ObjectFacts, Refresh, RepositoryRef};
use drasi_plugin_sdk::contracts::sync::MutexExt;
use drasi_plugin_sdk::contracts::{
    BootstrapLabels, ComponentId, InputPositionComparator, InputPositionPolicy, SourceFailure,
    SourceProgressKey, SourceProgressSnapshot, SourceTransaction, SourceTransactionBuilder,
    SourceTransactionCodec, SourceTransactionLimits,
};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::wire::Scope;
use redb::{Database, Durability, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    num::{NonZeroU64, NonZeroUsize},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak,
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

const META: TableDefinition<&str, &[u8]> = TableDefinition::new("github.meta");
const JOURNAL: TableDefinition<u64, &[u8]> = TableDefinition::new("github.journal");
const ELEMENTS: TableDefinition<&str, &[u8]> = TableDefinition::new("github.elements");
const FRAGMENTS: TableDefinition<&str, &[u8]> = TableDefinition::new("github.fragments");
const NUMBERS: TableDefinition<&str, &str> = TableDefinition::new("github.numbers");
const COMMENTS: TableDefinition<&str, ()> = TableDefinition::new("github.comments");
const HEADS: TableDefinition<&str, ()> = TableDefinition::new("github.heads");
const EXPIRY: TableDefinition<&str, ()> = TableDefinition::new("github.expiry");
const DELIVERIES: TableDefinition<&str, u64> = TableDefinition::new("github.deliveries");
const DELIVERY_AGE: TableDefinition<&str, ()> = TableDefinition::new("github.delivery-age");
const PENDING: TableDefinition<u64, &[u8]> = TableDefinition::new("github.pending");
const CURSORS: TableDefinition<&str, u64> = TableDefinition::new("github.cursors");
/// The fragments holding each shared element, keyed `{element}\0{fragment}`.
const HOLDERS: TableDefinition<&str, ()> = TableDefinition::new("github.holders");

/// The key prefixes of link fragments: what an issue or pull request names
/// that is read on its own. Link fragment `{prefix}{holder}` goes with the
/// fragment `holder`.
pub(crate) const LINKS: [&str; 2] = ["closes@", "parent@"];

/// The link fragment of kind `prefix` (one of [`LINKS`]) of `holder`.
pub(crate) fn link_key(prefix: &str, holder: &str) -> String {
    format!("{prefix}{holder}")
}

/// The fragment a link fragment belongs to.
fn link_holder(key: &str) -> Option<&str> {
    LINKS.iter().find_map(|prefix| key.strip_prefix(prefix))
}

fn holder_key(element: &str, fragment: &str) -> String {
    format!("{element}\0{fragment}")
}

/// Whether fragment kind `kind` is a comment, kept while its issue or pull
/// request is.
fn is_comment(kind: &str) -> bool {
    matches!(kind, "issue_comment" | "pull_request_review_comment")
}

/// The `COMMENTS_ON` relation from comment `comment` (its node, which is its
/// fragment's key) to `parent`.
fn comments_on(comment: &str, parent: &str) -> GraphElement {
    GraphElement::relation(
        drasi_github_common::ids::comments_on(comment),
        drasi_github_common::ids::label::COMMENTS_ON,
        comment.to_owned(),
        parent.to_owned(),
    )
}

const BINDING_VERSION: u32 = 1;
const POSITION_VERSION: u32 = 1;

/// The bounds of one journal record: changes, bytes and assembly time.
pub(crate) fn transaction_limits() -> SourceTransactionLimits {
    SourceTransactionLimits {
        max_changes: const { NonZeroUsize::new(100_000).unwrap() },
        max_bytes: const { NonZeroUsize::new(64 * 1024 * 1024).unwrap() },
        max_duration_ms: const { NonZeroU64::new(60_000).unwrap() },
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Position {
    version: u32,
    epoch: Uuid,
    sequence: u64,
}

/// A journal position, as the source writes it into its envelopes and its
/// subscribers save it.
pub(crate) fn position(epoch: Uuid, sequence: u64) -> Result<Bytes> {
    Ok(Bytes::from(serde_json::to_vec(&Position {
        version: POSITION_VERSION,
        epoch,
        sequence,
    })?))
}

/// The `(epoch, sequence)` of a saved position.
pub(crate) fn position_of(bytes: &[u8]) -> Result<(Uuid, u64)> {
    let position: Position = serde_json::from_slice(bytes).map_err(|_| {
        SourceFailure::PositionUnavailable("unreadable GitHub journal position".into())
    })?;
    anyhow::ensure!(
        position.version == POSITION_VERSION,
        SourceFailure::PositionUnavailable(format!(
            "GitHub journal position has unknown version {}",
            position.version
        ))
    );
    Ok((position.epoch, position.sequence))
}

struct PositionOrder;

impl InputPositionComparator for PositionOrder {
    fn is_after(&self, event: &[u8], handled: &[u8]) -> Result<bool> {
        let (event_epoch, event) = position_of(event)?;
        let (handled_epoch, handled) = position_of(handled)?;
        anyhow::ensure!(
            event_epoch == handled_epoch,
            "GitHub journal positions of different journals cannot be compared"
        );
        Ok(event > handled)
    }
}

/// The ordering rule of the source's positions, within one journal.
pub(crate) fn position_policy(source: &ComponentId) -> Arc<InputPositionPolicy> {
    Arc::new(InputPositionPolicy::new(
        SourceProgressKey::Source(source.clone()),
        Arc::new(PositionOrder),
    ))
}

/// The confirmed position in this journal that `snapshot` (the source's port
/// view) holds, if it holds one of this journal.
pub(crate) fn checkpoint(
    snapshot: &SourceProgressSnapshot,
    source: &ComponentId,
    epoch: Uuid,
) -> Result<Option<u64>> {
    let Some(checkpoint) = snapshot
        .checkpoints
        .get(&SourceProgressKey::Source(source.clone()))
    else {
        return Ok(None);
    };
    let Some(saved) = checkpoint.source_position.as_deref() else {
        return Ok(None);
    };
    let (saved_epoch, sequence) = position_of(saved)?;
    if saved_epoch != epoch {
        // Another journal's position: its subscriber catches up or resets on its own.
        return Ok(None);
    }
    Ok(Some(sequence))
}

/// Whether the subscriber's `labels` select `element`: a node by its node
/// labels, a relation by its relation labels. No request selects every
/// element.
fn selected(labels: Option<&BootstrapLabels>, element: &GraphElement) -> bool {
    let Some(labels) = labels else {
        return true;
    };
    element.labels.iter().any(|label| {
        if element.is_relation() {
            labels.requests_relation(label)
        } else {
            labels.requests_node(label)
        }
    })
}

/// How an object's fragment expires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Expiry {
    /// At this time (Unix milliseconds).
    At(u64),
    /// By its kind and state (`retention::closed`).
    Object,
    /// With the fragment it is a link of ([`LINKS`]); until that fragment
    /// is held, as an object without one.
    Link,
}

/// One object's or delivery's elements, replacing whatever it owned and
/// held before.
#[derive(Clone, Debug)]
pub(crate) struct Put {
    pub(crate) key: String,
    pub(crate) elements: Vec<GraphElement>,
    /// The shared elements it holds.
    pub(crate) shared: Vec<GraphElement>,
    pub(crate) facts: Option<ObjectFacts>,
    pub(crate) expiry: Expiry,
    /// When the read it came from started (Unix milliseconds): a shared
    /// element's content changes only for a read no older than the one that
    /// last changed it.
    pub(crate) read_at: u64,
}

/// A fragment to remove, with everything it owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Remove {
    /// By its key.
    Key(String),
    /// The issue (`kind` "issue") or pull request ("pull_request") with
    /// this number in this repository.
    Number {
        repository: u64,
        number: u64,
        kind: &'static str,
    },
    /// Everything of a repository, by its GitHub ID.
    Repository(u64),
}

/// A read the source still owes for an admitted delivery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PendingRefresh {
    pub(crate) refresh: Refresh,
    pub(crate) repository: RepositoryRef,
    /// Not before this time (Unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) not_before: Option<u64>,
}

/// One atomic write.
#[derive(Clone, Debug, Default)]
pub(crate) struct Batch {
    pub(crate) puts: Vec<Put>,
    pub(crate) removes: Vec<Remove>,
    /// The delivery this batch admits, by ID. When it was already handled,
    /// nothing of the batch is applied.
    pub(crate) delivery: Option<String>,
    /// Reads to queue.
    pub(crate) pending: Vec<PendingRefresh>,
    /// Queued reads now done.
    pub(crate) done: Vec<u64>,
    /// Delivery log cursors.
    pub(crate) cursors: Vec<(String, u64)>,
}

impl Batch {
    fn is_empty(&self) -> bool {
        self.puts.is_empty()
            && self.removes.is_empty()
            && self.delivery.is_none()
            && self.pending.is_empty()
            && self.done.is_empty()
            && self.cursors.is_empty()
    }
}

/// What a write did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Applied {
    /// The journal record it appended, if the graph changed.
    pub(crate) sequence: Option<u64>,
    /// The IDs of the reads it queued, in order.
    pub(crate) pending: Vec<u64>,
    /// The batch admitted a delivery already handled, and applied nothing.
    pub(crate) duplicate: bool,
}

/// One retained journal record.
pub(crate) struct JournalRecord {
    pub(crate) sequence: u64,
    pub(crate) timestamp: DateTime<Utc>,
    pub(crate) transaction: SourceTransaction,
}

/// The journal's retained range: records `retired + 1 ..= head` of `epoch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bounds {
    pub(crate) epoch: Uuid,
    pub(crate) retired: u64,
    pub(crate) head: u64,
    pub(crate) bytes: u64,
}

/// How retained history may be released.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Release {
    /// No running subscriber holds the history: a full journal releases its
    /// oldest records instead of refusing a write.
    pub(crate) unheld: bool,
    /// Records after this one are not released: the live replay has not sent
    /// them, or a catch-up still reads them.
    pub(crate) cap: u64,
}

/// Retention settings, in milliseconds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Retention {
    pub(crate) closed_ms: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ElementRecord {
    element: GraphElement,
    owners: Vec<String>,
    /// The number of fragments holding it as a shared element.
    #[serde(default, skip_serializing_if = "is_zero")]
    holders: u64,
    /// When the element last changed (Unix milliseconds): the effective time
    /// of that change, which the snapshot gives the element too.
    changed_at: u64,
    /// When the newest read that wrote it started (Unix milliseconds).
    #[serde(default, skip_serializing_if = "is_zero")]
    read_at: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FragmentRecord {
    elements: Vec<String>,
    /// The shared elements it holds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    shared: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    facts: Option<ObjectFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    version: u32,
    source: String,
    instance: String,
    graph: String,
}

impl Binding {
    fn new(source: &ComponentId, scope: &Scope) -> Self {
        Self {
            version: BINDING_VERSION,
            source: source.as_str().to_owned(),
            instance: scope.instance_id.clone(),
            graph: scope.graph_id.clone(),
        }
    }
}

/// Stores open in this process, by file, so a source and its coordinator
/// share one database. A store keeps its entry until its database has
/// closed; `closed` wakes whoever waits for that.
struct Registry {
    stores: Mutex<HashMap<PathBuf, Weak<Store>>>,
    closed: Condvar,
}

fn registry() -> &'static Registry {
    static REGISTRY: std::sync::OnceLock<Registry> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| Registry {
        stores: Mutex::new(HashMap::new()),
        closed: Condvar::new(),
    })
}

/// How long opening a journal waits for this process's last store of it to
/// close, and erasing it for that store's holders to let go: their late
/// work and closing the database take moments.
pub(crate) const CLOSE_WAIT: Duration = Duration::from_secs(10);

/// A store's entry in the [`Registry`], removed once the store's database
/// has closed: the store's last field, so it drops after the database.
struct Registered(PathBuf);

impl Drop for Registered {
    fn drop(&mut self) {
        let registry = registry();
        let mut stores = registry.stores.lock_recover();
        if stores
            .get(&self.0)
            .is_some_and(|store| store.strong_count() == 0)
        {
            stores.remove(&self.0);
        }
        drop(stores);
        registry.closed.notify_all();
    }
}

/// The source's store.
pub(crate) struct Store {
    db: Database,
    path: PathBuf,
    source: ComponentId,
    binding: Binding,
    epoch: Uuid,
    max_bytes: u64,
    bounds: Mutex<Bounds>,
    /// Held by each write that changes the bounds (appending, retiring,
    /// releasing) from reading them until publishing the new ones. redb
    /// serializes the transactions, but a write commits before it publishes:
    /// without this, the next write could read the bounds of the one before,
    /// number its record the same, or publish an older head after a newer.
    /// Taken before `holds`.
    writing: Mutex<()>,
    release: Mutex<Release>,
    /// The records catch-ups still read: each holds the records after its
    /// position. Retiring and releasing take this lock and keep it until
    /// their new bounds are published, so a hold never misses one in flight.
    holds: Mutex<BTreeMap<u64, u64>>,
    next_hold: AtomicU64,
    /// Last, so the entry goes after `db` has closed.
    _registered: Registered,
}

/// Keeps the journal's records after a position until dropped.
pub(crate) struct Hold {
    store: Arc<Store>,
    id: u64,
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.store.holds.lock_recover().remove(&self.id);
    }
}

/// The last record the holds let go: every record after the oldest held
/// position stays.
fn held_cap(holds: &MutexGuard<'_, BTreeMap<u64, u64>>) -> u64 {
    holds.values().min().copied().unwrap_or(u64::MAX)
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("path", &self.path)
            .field("epoch", &self.epoch)
            .finish_non_exhaustive()
    }
}

fn now_ms() -> u64 {
    u64::try_from(Utc::now().timestamp_millis()).unwrap_or_default()
}

fn get_u64(table: &impl ReadableTable<&'static str, &'static [u8]>, key: &str) -> Result<u64> {
    Ok(match table.get(key)? {
        Some(value) => u64::from_be_bytes(
            value
                .value()
                .try_into()
                .context("GitHub store counter is damaged")?,
        ),
        None => 0,
    })
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8], what: &str) -> Result<T> {
    serde_json::from_slice(bytes).with_context(|| format!("GitHub store {what} is damaged"))
}

fn expiry_key(at: u64, key: &str) -> String {
    format!("{at:020}|{key}")
}

fn number_key(repository: u64, number: u64) -> String {
    format!("{repository}#{number}")
}

fn comment_prefix(repository: u64, number: u64) -> String {
    format!("{repository}#{number}#")
}

fn head_prefix(repository: u64, sha: &str) -> String {
    format!("{repository}@{sha}@")
}

/// The keys of `table` that start with `prefix`.
fn keys_with_prefix(
    table: &impl ReadableTable<&'static str, ()>,
    prefix: &str,
) -> Result<Vec<String>> {
    let mut keys = Vec::new();
    for entry in table.range(prefix..)? {
        let (key, _) = entry?;
        let key = key.value();
        if !key.starts_with(prefix) {
            break;
        }
        keys.push(key.to_owned());
    }
    Ok(keys)
}

impl Store {
    /// Opens (creating it if needed) the store at `path` for `source`, or
    /// returns the one this process already has open there. A store there
    /// whose last holder let go may still be closing its database, which no
    /// other can open until it has: this waits for it, up to [`CLOSE_WAIT`].
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be opened, belongs to another
    /// source, or is damaged.
    pub(crate) fn open(
        path: &Path,
        source: &ComponentId,
        scope: &Scope,
        max_bytes: u64,
    ) -> Result<Arc<Self>> {
        let path = absolute(path)?;
        let registry = registry();
        let until = Instant::now() + CLOSE_WAIT;
        let mut stores = registry.stores.lock_recover();
        loop {
            let found = stores.get(&path).map(Weak::upgrade);
            match found {
                None => break,
                Some(Some(store)) => {
                    // A store must not drop while the registry is locked.
                    drop(stores);
                    anyhow::ensure!(
                        store.binding == Binding::new(source, scope),
                        SourceFailure::Unsupported(format!(
                            "GitHub journal {} belongs to another instance, graph or source ({})",
                            path.display(),
                            store.source
                        ))
                    );
                    return Ok(store);
                }
                Some(None) => {
                    let left = until.saturating_duration_since(Instant::now());
                    anyhow::ensure!(
                        !left.is_zero(),
                        "the GitHub journal {} is still closing",
                        path.display()
                    );
                    stores = registry
                        .closed
                        .wait_timeout(stores, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
            }
        }
        let store = Arc::new(Self::create(path.clone(), source, scope, max_bytes)?);
        stores.insert(path, Arc::downgrade(&store));
        Ok(store)
    }

    fn create(path: PathBuf, source: &ComponentId, scope: &Scope, max_bytes: u64) -> Result<Self> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            anyhow::ensure!(
                parent.is_dir(),
                "the GitHub journal's directory {} does not exist",
                parent.display()
            );
        }
        let db = Database::create(&path)
            .with_context(|| format!("cannot open the GitHub journal {}", path.display()))?;
        let mut transaction = db.begin_write()?;
        transaction.set_durability(Durability::Immediate);
        let bounds = {
            for table in [ELEMENTS, FRAGMENTS] {
                transaction.open_table(table)?;
            }
            transaction.open_table(JOURNAL)?;
            transaction.open_table(NUMBERS)?;
            for table in [COMMENTS, HEADS, EXPIRY, DELIVERY_AGE] {
                transaction.open_table(table)?;
            }
            transaction.open_table(DELIVERIES)?;
            transaction.open_table(PENDING)?;
            transaction.open_table(CURSORS)?;
            transaction.open_table(HOLDERS)?;
            let mut meta = transaction.open_table(META)?;
            let binding = Binding::new(source, scope);
            let recorded = meta
                .get("binding")?
                .map(|value| decode::<Binding>(value.value(), "binding"))
                .transpose()?;
            match recorded {
                Some(recorded) => {
                    anyhow::ensure!(
                        recorded.version == BINDING_VERSION,
                        SourceFailure::Unsupported(format!(
                            "GitHub journal {} has unknown version {}",
                            path.display(),
                            recorded.version
                        ))
                    );
                    anyhow::ensure!(
                        recorded == binding,
                        SourceFailure::Unsupported(format!(
                            "GitHub journal {} belongs to another instance, graph or source ({})",
                            path.display(),
                            recorded.source
                        ))
                    );
                }
                None => {
                    meta.insert("binding", serde_json::to_vec(&binding)?.as_slice())?;
                    meta.insert("epoch", Uuid::new_v4().as_bytes().as_slice())?;
                }
            }
            let epoch = Uuid::from_slice(
                meta.get("epoch")?
                    .context("GitHub journal has no epoch")?
                    .value(),
            )?;
            Bounds {
                epoch,
                retired: get_u64(&meta, "retired")?,
                head: get_u64(&meta, "head")?,
                bytes: get_u64(&meta, "bytes")?,
            }
        };
        transaction.commit()?;
        anyhow::ensure!(
            bounds.retired <= bounds.head,
            "GitHub journal bounds are damaged"
        );
        Ok(Self {
            db,
            path: path.clone(),
            source: source.clone(),
            binding: Binding::new(source, scope),
            epoch: bounds.epoch,
            max_bytes,
            bounds: Mutex::new(bounds),
            writing: Mutex::new(()),
            release: Mutex::new(Release::default()),
            holds: Mutex::new(BTreeMap::new()),
            next_hold: AtomicU64::new(0),
            _registered: Registered(path),
        })
    }

    /// Holds the records after `after` until the returned guard is dropped,
    /// or `None` when they are no longer all retained.
    pub(crate) fn hold(self: &Arc<Self>, after: u64) -> Option<Hold> {
        let mut holds = self.holds.lock_recover();
        let bounds = self.bounds();
        if after < bounds.retired || after > bounds.head {
            return None;
        }
        let id = self.next_hold.fetch_add(1, Ordering::Relaxed);
        holds.insert(id, after);
        Some(Hold {
            store: self.clone(),
            id,
        })
    }

    /// The journal's epoch.
    pub(crate) fn epoch(&self) -> Uuid {
        self.epoch
    }

    /// The journal's current bounds.
    pub(crate) fn bounds(&self) -> Bounds {
        *self.bounds.lock_recover()
    }

    /// Sets how retained history may be released.
    pub(crate) fn set_release(&self, release: Release) {
        *self.release.lock_recover() = release;
    }

    /// Applies `batch` atomically, at `now` (Unix milliseconds).
    ///
    /// # Errors
    ///
    /// Returns an error when the journal is full and its history is held, or
    /// storage fails; nothing is written then.
    pub(crate) fn apply(&self, batch: Batch, now: u64, retention: Retention) -> Result<Applied> {
        if batch.is_empty() {
            return Ok(Applied::default());
        }
        let _writing = self.writing.lock_recover();
        let mut transaction = self.db.begin_write()?;
        transaction.set_durability(Durability::Immediate);
        let mut applied = Applied::default();
        let mut bounds = self.bounds();
        // Taken only to release history, and kept until the bounds are published.
        let mut holds = None;
        let mut changes = Changes::default();
        if let Some(delivery) = &batch.delivery {
            let mut deliveries = transaction.open_table(DELIVERIES)?;
            if deliveries.get(delivery.as_str())?.is_some() {
                drop(deliveries);
                transaction.abort()?;
                return Ok(Applied {
                    duplicate: true,
                    ..Applied::default()
                });
            }
            deliveries.insert(delivery.as_str(), now)?;
            let mut ages = transaction.open_table(DELIVERY_AGE)?;
            ages.insert(expiry_key(now, delivery).as_str(), ())?;
        }
        {
            let mut writer = Writer::open(&transaction, retention, now)?;
            for put in batch.puts {
                writer.put(put, &mut changes)?;
            }
            for remove in batch.removes {
                writer.remove_target(&remove, &mut changes)?;
            }
            let mut meta = transaction.open_table(META)?;
            let mut pending = transaction.open_table(PENDING)?;
            let mut next = get_u64(&meta, "pending")?;
            for refresh in batch.pending {
                next += 1;
                pending.insert(next, serde_json::to_vec(&refresh)?.as_slice())?;
                applied.pending.push(next);
            }
            meta.insert("pending", next.to_be_bytes().as_slice())?;
            for done in batch.done {
                pending.remove(done)?;
            }
            let mut cursors = transaction.open_table(CURSORS)?;
            for (log, cursor) in batch.cursors {
                cursors.insert(log.as_str(), cursor)?;
            }
            let ordered = changes.ordered(&self.source, now);
            if !ordered.is_empty() {
                let sequence = bounds.head + 1;
                let position = position(self.epoch, sequence)?;
                let mut builder =
                    SourceTransactionBuilder::new(&self.source, transaction_limits())?;
                for change in ordered {
                    builder.push(change)?;
                }
                let prepared = builder.prepare(position.clone(), position)?;
                let encoded = prepared.encode()?;
                let mut record = Vec::with_capacity(8 + encoded.len());
                record.extend_from_slice(&now.to_be_bytes());
                record.extend_from_slice(&encoded);
                let mut journal = transaction.open_table(JOURNAL)?;
                let size = record.len() as u64;
                if bounds.bytes + size > self.max_bytes {
                    let release = *self.release.lock_recover();
                    if release.unheld {
                        let held = self.holds.lock_recover();
                        let target = self.max_bytes.saturating_sub(size);
                        let cap = release.cap.min(held_cap(&held));
                        release_oldest(&mut journal, &mut bounds, target, cap)?;
                        holds = Some(held);
                    }
                }
                anyhow::ensure!(
                    bounds.bytes + size <= self.max_bytes,
                    "the GitHub journal is full ({} bytes retained); its subscribers have not handled them",
                    bounds.bytes
                );
                journal.insert(sequence, record.as_slice())?;
                bounds.head = sequence;
                bounds.bytes += size;
                meta.insert("head", sequence.to_be_bytes().as_slice())?;
                meta.insert("bytes", bounds.bytes.to_be_bytes().as_slice())?;
                meta.insert("retired", bounds.retired.to_be_bytes().as_slice())?;
                applied.sequence = Some(sequence);
            }
        }
        transaction.commit()?;
        *self.bounds.lock_recover() = bounds;
        drop(holds);
        Ok(applied)
    }

    /// Retires every record through `through` (every subscriber that holds
    /// the history handled them).
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    pub(crate) fn retire(&self, through: u64) -> Result<()> {
        let _writing = self.writing.lock_recover();
        let holds = self.holds.lock_recover();
        let bounds = self.bounds();
        let through = through.min(bounds.head).min(held_cap(&holds));
        if through <= bounds.retired {
            return Ok(());
        }
        let mut transaction = self.db.begin_write()?;
        transaction.set_durability(Durability::Immediate);
        let mut bounds = bounds;
        {
            let mut journal = transaction.open_table(JOURNAL)?;
            let mut freed = 0;
            for sequence in bounds.retired + 1..=through {
                if let Some(record) = journal.remove(sequence)? {
                    freed += record.value().len() as u64;
                }
            }
            bounds.retired = through;
            bounds.bytes = bounds.bytes.saturating_sub(freed);
            let mut meta = transaction.open_table(META)?;
            meta.insert("retired", through.to_be_bytes().as_slice())?;
            meta.insert("bytes", bounds.bytes.to_be_bytes().as_slice())?;
        }
        transaction.commit()?;
        *self.bounds.lock_recover() = bounds;
        drop(holds);
        Ok(())
    }

    /// While no running subscriber holds the history, releases the oldest
    /// records through at most `cap` until at most `limit` bytes remain.
    /// Returns the records released.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    pub(crate) fn release_to(&self, limit: u64, cap: u64) -> Result<u64> {
        let _writing = self.writing.lock_recover();
        let holds = self.holds.lock_recover();
        let cap = cap.min(held_cap(&holds));
        let bounds = self.bounds();
        if bounds.bytes <= limit {
            return Ok(0);
        }
        let mut transaction = self.db.begin_write()?;
        transaction.set_durability(Durability::Immediate);
        let mut bounds = bounds;
        let released = {
            let mut journal = transaction.open_table(JOURNAL)?;
            let before = bounds.retired;
            release_oldest(&mut journal, &mut bounds, limit, cap)?;
            let mut meta = transaction.open_table(META)?;
            meta.insert("retired", bounds.retired.to_be_bytes().as_slice())?;
            meta.insert("bytes", bounds.bytes.to_be_bytes().as_slice())?;
            bounds.retired - before
        };
        transaction.commit()?;
        *self.bounds.lock_recover() = bounds;
        drop(holds);
        Ok(released)
    }

    /// Up to `limit` retained records after `after`, through `through`, in
    /// order.
    ///
    /// # Errors
    ///
    /// Returns [`SourceFailure::PositionUnavailable`] if a needed record is
    /// no longer retained, or an error if a record is damaged.
    pub(crate) fn records(
        &self,
        after: u64,
        through: u64,
        limit: usize,
    ) -> Result<Vec<JournalRecord>> {
        let transaction = self.db.begin_read()?;
        let journal = transaction.open_table(JOURNAL)?;
        let mut records = Vec::new();
        let first = after + 1;
        if first > through {
            return Ok(records);
        }
        for (expected, entry) in (first..).zip(journal.range(first..=through)?) {
            let (sequence, value) = entry?;
            let sequence = sequence.value();
            anyhow::ensure!(
                sequence == expected,
                SourceFailure::PositionUnavailable(format!(
                    "the GitHub journal no longer retains record {expected}"
                ))
            );
            let bytes = value.value();
            anyhow::ensure!(
                bytes.len() >= 8,
                "GitHub journal record {sequence} is damaged"
            );
            let (time, payload) = bytes.split_at(8);
            let millis = u64::from_be_bytes(time.try_into()?);
            let transaction =
                SourceTransactionCodec::decode_committed(payload, transaction_limits())?;
            records.push(JournalRecord {
                sequence,
                timestamp: DateTime::from_timestamp_millis(i64::try_from(millis)?)
                    .context("GitHub journal time is damaged")?,
                transaction,
            });
            if records.len() == limit {
                break;
            }
        }
        anyhow::ensure!(
            !records.is_empty(),
            SourceFailure::PositionUnavailable(format!(
                "the GitHub journal no longer retains record {}",
                after + 1
            ))
        );
        Ok(records)
    }

    /// Streams the state at the journal head, in one read transaction:
    /// `on_head` gets the head first, then `each` every node the subscriber's
    /// labels select, then every relation (so a relation never precedes its
    /// nodes), each with when it last changed. `each` answers whether to go
    /// on. Answers whether every selected element was given.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    pub(crate) fn snapshot_each(
        &self,
        labels: Option<&BootstrapLabels>,
        on_head: impl FnOnce(u64),
        mut each: impl FnMut(GraphElement, u64) -> bool,
    ) -> Result<bool> {
        let transaction = self.db.begin_read()?;
        on_head(get_u64(&transaction.open_table(META)?, "head")?);
        let elements = transaction.open_table(ELEMENTS)?;
        for relations in [false, true] {
            for entry in elements.iter()? {
                let (_, value) = entry?;
                let record: ElementRecord = decode(value.value(), "element")?;
                if record.element.is_relation() != relations || !selected(labels, &record.element) {
                    continue;
                }
                if !each(record.element, record.changed_at) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// The state at the journal head, collected: the head, then the nodes
    /// and relations [`Self::snapshot_each`] gives.
    #[cfg(test)]
    pub(crate) fn snapshot(
        &self,
        labels: Option<&BootstrapLabels>,
    ) -> Result<(u64, Vec<(GraphElement, u64)>)> {
        let mut head = 0;
        let mut elements = Vec::new();
        self.snapshot_each(
            labels,
            |at| head = at,
            |element, changed_at| {
                elements.push((element, changed_at));
                true
            },
        )?;
        Ok((head, elements))
    }

    /// Whether delivery `id` was handled.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    pub(crate) fn handled(&self, id: &str) -> Result<bool> {
        let transaction = self.db.begin_read()?;
        Ok(transaction.open_table(DELIVERIES)?.get(id)?.is_some())
    }

    /// Forgets deliveries handled before `before` (Unix milliseconds).
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    pub(crate) fn forget_deliveries(&self, before: u64) -> Result<usize> {
        let mut transaction = self.db.begin_write()?;
        transaction.set_durability(Durability::Immediate);
        let forgotten = {
            let mut ages = transaction.open_table(DELIVERY_AGE)?;
            let mut deliveries = transaction.open_table(DELIVERIES)?;
            let bound = expiry_key(before, "");
            let old: Vec<String> = ages
                .range(..bound.as_str())?
                .map(|entry| entry.map(|(key, _)| key.value().to_owned()))
                .collect::<std::result::Result<_, _>>()?;
            for key in &old {
                ages.remove(key.as_str())?;
                if let Some((_, id)) = key.split_once('|') {
                    deliveries.remove(id)?;
                }
            }
            old.len()
        };
        transaction.commit()?;
        Ok(forgotten)
    }

    /// The queued reads, in order.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails or a record is damaged.
    pub(crate) fn pending(&self) -> Result<Vec<(u64, PendingRefresh)>> {
        let transaction = self.db.begin_read()?;
        let table = transaction.open_table(PENDING)?;
        let mut pending = Vec::new();
        for entry in table.iter()? {
            let (id, value) = entry?;
            pending.push((id.value(), decode(value.value(), "pending read")?));
        }
        Ok(pending)
    }

    /// Delivery log `log`'s cursor: the newest entry examined.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    pub(crate) fn cursor(&self, log: &str) -> Result<Option<u64>> {
        let transaction = self.db.begin_read()?;
        Ok(transaction
            .open_table(CURSORS)?
            .get(log)?
            .map(|value| value.value()))
    }

    /// The numbers of the open pull requests of `repository` held with head
    /// commit `sha`.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    pub(crate) fn pull_requests_with_head(&self, repository: u64, sha: &str) -> Result<Vec<u64>> {
        let transaction = self.db.begin_read()?;
        let heads = transaction.open_table(HEADS)?;
        let fragments = transaction.open_table(FRAGMENTS)?;
        let mut numbers = Vec::new();
        let prefix = head_prefix(repository, sha);
        for key in keys_with_prefix(&heads, &prefix)? {
            let fragment = &key[prefix.len()..];
            if let Some(record) = fragments.get(fragment)? {
                let record: FragmentRecord = decode(record.value(), "fragment")?;
                if let Some(number) = record.facts.and_then(|facts| facts.number) {
                    numbers.push(number);
                }
            }
        }
        Ok(numbers)
    }

    /// The issues and pull requests of `repository` held open, by kind
    /// prefix and number.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails or a record is damaged.
    pub(crate) fn held_open(&self, repository: u64) -> Result<Vec<(String, u64)>> {
        let transaction = self.db.begin_read()?;
        let fragments = transaction.open_table(FRAGMENTS)?;
        let mut held = Vec::new();
        for entry in fragments.iter()? {
            let (_, value) = entry?;
            let record: FragmentRecord = decode(value.value(), "fragment")?;
            if let Some(facts) = record.facts {
                if facts.repository.id == repository
                    && facts.open
                    && matches!(facts.kind.as_str(), "issue" | "pull_request")
                {
                    if let Some(number) = facts.number {
                        held.push((facts.kind, number));
                    }
                }
            }
        }
        Ok(held)
    }

    /// The comments (issue and review comments) of issue or pull request
    /// `number` of `repository` the store holds, by fragment key.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    pub(crate) fn held_comments(&self, repository: u64, number: u64) -> Result<Vec<String>> {
        let transaction = self.db.begin_read()?;
        let comments = transaction.open_table(COMMENTS)?;
        let prefix = comment_prefix(repository, number);
        Ok(keys_with_prefix(&comments, &prefix)?
            .into_iter()
            .map(|key| key[prefix.len()..].to_owned())
            .collect())
    }

    /// The fragments whose retention ended by `now`.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    pub(crate) fn expired(&self, now: u64) -> Result<Vec<String>> {
        let transaction = self.db.begin_read()?;
        let expiry = transaction.open_table(EXPIRY)?;
        let bound = expiry_key(now, "~");
        expiry
            .range(..bound.as_str())?
            .map(|entry| {
                entry.map_err(anyhow::Error::from).and_then(|(key, _)| {
                    key.value()
                        .split_once('|')
                        .map(|(_, fragment)| fragment.to_owned())
                        .context("GitHub expiry index is damaged")
                })
            })
            .collect()
    }

    /// The number of elements held, for tests.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails.
    #[cfg(test)]
    pub(crate) fn element_count(&self) -> Result<u64> {
        use redb::ReadableTableMetadata;
        let transaction = self.db.begin_read()?;
        Ok(transaction.open_table(ELEMENTS)?.len()?)
    }

    /// One held element, for tests.
    ///
    /// # Errors
    ///
    /// Returns an error if storage fails or the record is damaged.
    #[cfg(test)]
    pub(crate) fn element(&self, id: &str) -> Result<Option<GraphElement>> {
        let transaction = self.db.begin_read()?;
        let elements = transaction.open_table(ELEMENTS)?;
        elements
            .get(id)?
            .map(|value| {
                decode::<ElementRecord>(value.value(), "element").map(|record| record.element)
            })
            .transpose()
    }
}

/// Releases the oldest records, through at most `cap`, until at most
/// `limit` bytes remain.
fn release_oldest(
    journal: &mut redb::Table<'_, u64, &[u8]>,
    bounds: &mut Bounds,
    limit: u64,
    cap: u64,
) -> Result<()> {
    let first = bounds.retired + 1;
    let mut released = None;
    while bounds.bytes > limit && bounds.retired < cap.min(bounds.head) {
        let sequence = bounds.retired + 1;
        if let Some(record) = journal.remove(sequence)? {
            bounds.bytes = bounds.bytes.saturating_sub(record.value().len() as u64);
        }
        bounds.retired = sequence;
        released = Some(sequence);
    }
    if let Some(through) = released {
        log::warn!(
            "GitHub: every subscriber is stopped and the journal reached its limit; released \
             records {first} through {through}. A subscriber that returns behind them takes a new \
             snapshot or fails"
        );
    }
    Ok(())
}

/// The element changes of one write, by kind of change.
#[derive(Default)]
struct Changes {
    upserted_nodes: BTreeMap<String, (GraphElement, bool)>,
    upserted_relations: BTreeMap<String, (GraphElement, bool)>,
    deleted_relations: BTreeMap<String, GraphElement>,
    deleted_nodes: BTreeMap<String, GraphElement>,
}

impl Changes {
    /// Records that `element` was written; `existed` when it replaced one.
    fn upsert(&mut self, element: GraphElement, existed: bool) {
        let id = element.id.clone();
        let deleted = if element.is_relation() {
            self.deleted_relations.remove(&id)
        } else {
            self.deleted_nodes.remove(&id)
        };
        let existed = existed || deleted.is_some();
        let target = if element.is_relation() {
            &mut self.upserted_relations
        } else {
            &mut self.upserted_nodes
        };
        let existed = target.get(&id).map_or(existed, |(_, earlier)| *earlier);
        target.insert(id, (element, existed));
    }

    /// Records that `element` was deleted.
    fn delete(&mut self, element: GraphElement) {
        let id = element.id.clone();
        let (upserted, deleted) = if element.is_relation() {
            (&mut self.upserted_relations, &mut self.deleted_relations)
        } else {
            (&mut self.upserted_nodes, &mut self.deleted_nodes)
        };
        match upserted.remove(&id) {
            // Inserted and deleted in the same write: nothing happened.
            Some((_, false)) => {}
            _ => {
                deleted.insert(id, element);
            }
        }
    }

    /// The changes in an order every element's endpoints satisfy: relations
    /// are deleted before nodes, and nodes written before relations.
    fn ordered(self, source: &ComponentId, now: u64) -> Vec<SourceChange> {
        let namespace = source.as_str();
        let write = |(element, existed): (GraphElement, bool)| {
            let element = element.to_element(namespace, now);
            if existed {
                SourceChange::Replace { element }
            } else {
                SourceChange::Insert { element }
            }
        };
        self.deleted_relations
            .into_values()
            .chain(self.deleted_nodes.into_values())
            .map(|element| element.delete(namespace, now))
            .chain(self.upserted_nodes.into_values().map(write))
            .chain(self.upserted_relations.into_values().map(write))
            .collect()
    }
}

/// The tables of one write transaction.
struct Writer<'t> {
    elements: redb::Table<'t, &'static str, &'static [u8]>,
    fragments: redb::Table<'t, &'static str, &'static [u8]>,
    numbers: redb::Table<'t, &'static str, &'static str>,
    comments: redb::Table<'t, &'static str, ()>,
    heads: redb::Table<'t, &'static str, ()>,
    expiry: redb::Table<'t, &'static str, ()>,
    holders: redb::Table<'t, &'static str, ()>,
    retention: Retention,
    now: u64,
}

impl<'t> Writer<'t> {
    fn open(
        transaction: &'t redb::WriteTransaction,
        retention: Retention,
        now: u64,
    ) -> Result<Self> {
        Ok(Self {
            elements: transaction.open_table(ELEMENTS)?,
            fragments: transaction.open_table(FRAGMENTS)?,
            numbers: transaction.open_table(NUMBERS)?,
            comments: transaction.open_table(COMMENTS)?,
            heads: transaction.open_table(HEADS)?,
            expiry: transaction.open_table(EXPIRY)?,
            holders: transaction.open_table(HOLDERS)?,
            retention,
            now,
        })
    }

    fn fragment(&self, key: &str) -> Result<Option<FragmentRecord>> {
        self.fragments
            .get(key)?
            .map(|value| decode(value.value(), "fragment"))
            .transpose()
    }

    fn element(&self, id: &str) -> Result<Option<ElementRecord>> {
        self.elements
            .get(id)?
            .map(|value| decode(value.value(), "element"))
            .transpose()
    }

    /// Writes `element` for fragment `owner`: as one of its owners, or
    /// (`shared`) one of its holders. A shared element's content changes only
    /// for a read that started no earlier than the one that last changed it
    /// (`read_at`), so an older read of another object never moves it back;
    /// a newest read stamped in the future means the clock went back, and
    /// does not hold changes up.
    fn write_element(
        &mut self,
        owner: &str,
        element: GraphElement,
        shared: bool,
        read_at: u64,
        changes: &mut Changes,
    ) -> Result<()> {
        let id = element.id.clone();
        let mut record = match self.element(&id)? {
            Some(mut record) => {
                let fresh = !shared || read_at >= record.read_at || record.read_at > self.now;
                if record.element != element && fresh {
                    changes.upsert(element.clone(), true);
                    record.element = element;
                    record.changed_at = self.now;
                }
                record.read_at = record.read_at.max(read_at);
                record
            }
            None => {
                changes.upsert(element.clone(), false);
                ElementRecord {
                    element,
                    owners: Vec::new(),
                    holders: 0,
                    changed_at: self.now,
                    read_at,
                }
            }
        };
        if shared {
            let key = holder_key(&id, owner);
            if self.holders.get(key.as_str())?.is_none() {
                self.holders.insert(key.as_str(), ())?;
                record.holders += 1;
            }
        } else if !record.owners.iter().any(|held| held == owner) {
            record.owners.push(owner.to_owned());
        }
        self.elements
            .insert(id.as_str(), serde_json::to_vec(&record)?.as_slice())?;
        Ok(())
    }

    /// Releases fragment `owner`'s hold on element `id` (as a holder when
    /// `shared`), deleting it when no one owns or holds it.
    fn release_element(
        &mut self,
        owner: &str,
        id: &str,
        shared: bool,
        changes: &mut Changes,
    ) -> Result<()> {
        let Some(mut record) = self.element(id)? else {
            return Ok(());
        };
        if shared {
            if self
                .holders
                .remove(holder_key(id, owner).as_str())?
                .is_none()
            {
                return Ok(());
            }
            record.holders = record.holders.saturating_sub(1);
        } else {
            record.owners.retain(|held| held != owner);
        }
        if record.owners.is_empty() && record.holders == 0 {
            self.elements.remove(id)?;
            changes.delete(record.element);
        } else {
            self.elements
                .insert(id, serde_json::to_vec(&record)?.as_slice())?;
        }
        Ok(())
    }

    fn put(&mut self, mut put: Put, changes: &mut Changes) -> Result<()> {
        let old = self.fragment(&put.key)?;
        let (expires_at, parent) = self.expiry_of(&put, old.as_ref())?;
        // A comment names its issue or pull request once the source holds it.
        if let (Some(parent), Some(facts)) = (&parent, &put.facts) {
            if is_comment(&facts.kind) {
                put.elements.push(comments_on(&put.key, parent));
            }
        }
        let owned: BTreeSet<String> = put
            .elements
            .iter()
            .map(|element| element.id.clone())
            .collect();
        let shared: BTreeSet<String> = put
            .shared
            .iter()
            .map(|element| element.id.clone())
            .collect();
        if let Some(old) = &old {
            for id in old.elements.iter().filter(|id| !owned.contains(*id)) {
                self.release_element(&put.key, id, false, changes)?;
            }
            for id in old.shared.iter().filter(|id| !shared.contains(*id)) {
                self.release_element(&put.key, id, true, changes)?;
            }
            self.unindex(&put.key, old)?;
        }
        for element in put.elements {
            self.write_element(&put.key, element, false, put.read_at, changes)?;
        }
        for element in put.shared {
            self.write_element(&put.key, element, true, put.read_at, changes)?;
        }
        let record = FragmentRecord {
            elements: owned.into_iter().collect(),
            shared: shared.into_iter().collect(),
            facts: put.facts,
            expires_at,
            parent,
        };
        self.index(&put.key, &record)?;
        self.fragments
            .insert(put.key.as_str(), serde_json::to_vec(&record)?.as_slice())?;
        if let Some(facts) = &record.facts {
            if matches!(facts.kind.as_str(), "issue" | "pull_request") {
                if let Some(number) = facts.number {
                    self.adopt_comments(facts.repository.id, number, &put.key, changes)?;
                }
                self.adopt_links(&put.key)?;
            }
        }
        Ok(())
    }

    /// When the fragment expires, and the fragment it belongs to (a
    /// comment's issue or pull request, a link's holder).
    fn expiry_of(
        &self,
        put: &Put,
        old: Option<&FragmentRecord>,
    ) -> Result<(Option<u64>, Option<String>)> {
        let closed = self.now.saturating_add(self.retention.closed_ms);
        Ok(match (put.expiry, &put.facts) {
            (Expiry::At(at), _) => (Some(at), None),
            (Expiry::Link, _) => match link_holder(&put.key) {
                Some(holder) if self.fragment(holder)?.is_some() => (None, Some(holder.to_owned())),
                _ => (Some(closed), None),
            },
            (Expiry::Object, None) => (None, None),
            (Expiry::Object, Some(facts)) => match facts.kind.as_str() {
                "repository" => (None, None),
                "issue" | "pull_request" | "milestone" if facts.open => (None, None),
                "issue" | "pull_request" | "milestone" => {
                    // Closed: the retention runs from when it was first seen closed.
                    let already = old
                        .filter(|old| old.facts.as_ref().is_some_and(|facts| !facts.open))
                        .and_then(|old| old.expires_at);
                    (Some(already.unwrap_or(closed)), None)
                }
                kind if is_comment(kind) => {
                    let parent = match facts.number {
                        Some(number) => self
                            .numbers
                            .get(number_key(facts.repository.id, number).as_str())?
                            .map(|key| key.value().to_owned()),
                        None => None,
                    }
                    // A review comment belongs to a pull request.
                    .filter(|parent| {
                        kind == "issue_comment" || parent.starts_with("pull_request:")
                    });
                    match parent {
                        Some(parent) => (None, Some(parent)),
                        None => (Some(closed), None),
                    }
                }
                _ => (Some(closed), None),
            },
        })
    }

    fn index(&mut self, key: &str, record: &FragmentRecord) -> Result<()> {
        if let Some(at) = record.expires_at {
            self.expiry.insert(expiry_key(at, key).as_str(), ())?;
        }
        let Some(facts) = &record.facts else {
            return Ok(());
        };
        let repository = facts.repository.id;
        match (facts.kind.as_str(), facts.number) {
            ("issue" | "pull_request", Some(number)) => {
                self.numbers
                    .insert(number_key(repository, number).as_str(), key)?;
            }
            (kind, Some(number)) if is_comment(kind) => {
                self.comments.insert(
                    format!("{}{key}", comment_prefix(repository, number)).as_str(),
                    (),
                )?;
            }
            _ => {}
        }
        if facts.kind == "pull_request" && facts.open {
            if let Some(sha) = &facts.head_sha {
                self.heads.insert(
                    format!("{}{key}", head_prefix(repository, sha)).as_str(),
                    (),
                )?;
            }
        }
        Ok(())
    }

    fn unindex(&mut self, key: &str, record: &FragmentRecord) -> Result<()> {
        if let Some(at) = record.expires_at {
            self.expiry.remove(expiry_key(at, key).as_str())?;
        }
        let Some(facts) = &record.facts else {
            return Ok(());
        };
        let repository = facts.repository.id;
        match (facts.kind.as_str(), facts.number) {
            ("issue" | "pull_request", Some(number)) => {
                let number = number_key(repository, number);
                let mapped = self
                    .numbers
                    .get(number.as_str())?
                    .is_some_and(|mapped| mapped.value() == key);
                if mapped {
                    self.numbers.remove(number.as_str())?;
                }
            }
            (kind, Some(number)) if is_comment(kind) => {
                self.comments
                    .remove(format!("{}{key}", comment_prefix(repository, number)).as_str())?;
            }
            _ => {}
        }
        if let Some(sha) = &facts.head_sha {
            self.heads
                .remove(format!("{}{key}", head_prefix(repository, sha)).as_str())?;
        }
        Ok(())
    }

    /// Comments on `number` now belong to `parent`: they stay while it does,
    /// and name it.
    fn adopt_comments(
        &mut self,
        repository: u64,
        number: u64,
        parent: &str,
        changes: &mut Changes,
    ) -> Result<()> {
        let prefix = comment_prefix(repository, number);
        for entry in keys_with_prefix(&self.comments, &prefix)? {
            let key = &entry[prefix.len()..];
            let Some(mut record) = self.fragment(key)? else {
                continue;
            };
            let review_comment = record
                .facts
                .as_ref()
                .is_some_and(|facts| facts.kind == "pull_request_review_comment");
            if record.parent.as_deref() == Some(parent)
                || (review_comment && !parent.starts_with("pull_request:"))
            {
                continue;
            }
            if let Some(at) = record.expires_at.take() {
                self.expiry.remove(expiry_key(at, key).as_str())?;
            }
            record.parent = Some(parent.to_owned());
            let relation = comments_on(key, parent);
            if !record.elements.contains(&relation.id) {
                record.elements.push(relation.id.clone());
            }
            self.write_element(key, relation, false, self.now, changes)?;
            self.fragments
                .insert(key, serde_json::to_vec(&record)?.as_slice())?;
        }
        Ok(())
    }

    /// The links of `holder` written before it was held now go with it.
    fn adopt_links(&mut self, holder: &str) -> Result<()> {
        for prefix in LINKS {
            let key = link_key(prefix, holder);
            let Some(mut record) = self.fragment(&key)? else {
                continue;
            };
            if record.parent.as_deref() == Some(holder) {
                continue;
            }
            if let Some(at) = record.expires_at.take() {
                self.expiry.remove(expiry_key(at, &key).as_str())?;
            }
            record.parent = Some(holder.to_owned());
            self.fragments
                .insert(key.as_str(), serde_json::to_vec(&record)?.as_slice())?;
        }
        Ok(())
    }

    fn remove_target(&mut self, remove: &Remove, changes: &mut Changes) -> Result<()> {
        let key = match remove {
            Remove::Key(key) => Some(key.clone()),
            Remove::Number {
                repository,
                number,
                kind,
            } => self
                .numbers
                .get(number_key(*repository, *number).as_str())?
                .map(|key| key.value().to_owned())
                .filter(|key| key.starts_with(&format!("{kind}:"))),
            Remove::Repository(repository) => {
                let mut keys = Vec::new();
                for entry in self.fragments.iter()? {
                    let (key, value) = entry?;
                    let record: FragmentRecord = decode(value.value(), "fragment")?;
                    if record
                        .facts
                        .is_some_and(|facts| facts.repository.id == *repository)
                    {
                        keys.push(key.value().to_owned());
                    }
                }
                for key in keys {
                    self.remove(&key, changes)?;
                }
                None
            }
        };
        match key {
            Some(key) => self.remove(&key, changes),
            None => Ok(()),
        }
    }

    /// Removes a fragment with every element only it owns or holds, and the
    /// comments and links of an issue or pull request.
    fn remove(&mut self, key: &str, changes: &mut Changes) -> Result<()> {
        let Some(record) = self.fragment(key)? else {
            return Ok(());
        };
        for id in &record.elements {
            self.release_element(key, id, false, changes)?;
        }
        for id in &record.shared {
            self.release_element(key, id, true, changes)?;
        }
        self.unindex(key, &record)?;
        self.fragments.remove(key)?;
        if let Some(facts) = &record.facts {
            if matches!(facts.kind.as_str(), "issue" | "pull_request") {
                for prefix in LINKS {
                    self.remove(&link_key(prefix, key), changes)?;
                }
                if let Some(number) = facts.number {
                    let prefix = comment_prefix(facts.repository.id, number);
                    for entry in keys_with_prefix(&self.comments, &prefix)? {
                        let comment = entry[prefix.len()..].to_owned();
                        self.remove(&comment, changes)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// The absolute form of `path`, so one file has one key.
fn absolute(path: &Path) -> Result<PathBuf> {
    Ok(if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    })
}

/// Deletes the store's file, unless it belongs to another source. Waits up
/// to `wait` for this process's store of it to close; the file stays if it
/// does not. Returns whether it was deleted.
///
/// # Errors
///
/// Returns an error if the store is still open after `wait`, or the file
/// exists but cannot be read or deleted.
pub(crate) fn erase(
    path: &Path,
    source: &ComponentId,
    scope: &Scope,
    wait: Duration,
) -> Result<bool> {
    let path = absolute(path)?;
    if !path.exists() {
        return Ok(false);
    }
    let registry = registry();
    let mut stores = registry.stores.lock_recover();
    if let Some(active) = stores.get(&path).and_then(Weak::upgrade) {
        let owned = active.binding == Binding::new(source, scope);
        // Dropping the last store can take this lock to unregister it.
        drop(stores);
        drop(active);
        if !owned {
            return Ok(false);
        }
        stores = registry.stores.lock_recover();
    }
    // Kept locked to the end, so no store opens the file meanwhile.
    let (stores, _) = registry
        .closed
        .wait_timeout_while(stores, wait, |stores| stores.contains_key(&path))
        .unwrap_or_else(PoisonError::into_inner);
    anyhow::ensure!(
        !stores.contains_key(&path),
        "the GitHub journal {} is still open",
        path.display()
    );
    let owned = {
        let db = Database::open(&path)
            .with_context(|| format!("cannot open the GitHub journal {}", path.display()))?;
        let transaction = db.begin_read()?;
        match transaction.open_table(META) {
            Ok(meta) => meta
                .get("binding")?
                .map(|value| decode::<Binding>(value.value(), "binding"))
                .transpose()?
                .is_some_and(|binding| binding == Binding::new(source, scope)),
            Err(redb::TableError::TableDoesNotExist(_)) => false,
            Err(error) => return Err(error.into()),
        }
    };
    if owned {
        std::fs::remove_file(&path)
            .with_context(|| format!("cannot delete the GitHub journal {}", path.display()))?;
    }
    Ok(owned)
}

/// The current time, Unix milliseconds.
pub(crate) fn now() -> u64 {
    now_ms()
}

#[cfg(test)]
mod tests;
