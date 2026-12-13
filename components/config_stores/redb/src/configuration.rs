// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::sync::{MutexExt, RwLockExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, RwLock,
    },
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use chacha20poly1305::{
    aead::{Aead, AeadCore, KeyInit, OsRng, Payload},
    XChaCha20Poly1305, XNonce,
};
use drasi_contracts::configuration_change::ConfigurationChange;
use drasi_lib::management::{
    journal, AcceptanceReceipt, AcceptedComponentCreation, AcceptedComponentUpdate,
    AcceptedDirective, CommittedConfiguration, ComponentUpdateCompletion, ConfigurationSeed,
    ConfigurationSession, ConfigurationSnapshotSummary, ConfigurationStore, DesiredInstance,
    InitialConfiguration, ManagementError,
};
use redb::{Database, Durability, ReadableTable, TableDefinition};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use uuid::Uuid;

const CURRENT: TableDefinition<&str, &[u8]> = TableDefinition::new("drasi.configuration.current");
const REQUESTS: TableDefinition<&str, &[u8]> = TableDefinition::new("drasi.configuration.requests");
const SNAPSHOTS: TableDefinition<&str, &[u8]> =
    TableDefinition::new("drasi.configuration.snapshots");
const METADATA: TableDefinition<&str, &[u8]> = TableDefinition::new("drasi.configuration.metadata");
/// The journal: each instance's configuration changes, by revision. Every
/// change is kept.
const CHANGES: TableDefinition<&str, &[u8]> = TableDefinition::new("drasi.configuration.changes");
/// The metadata record, per instance, of the incarnation the graph assigned
/// its configuration journal's change output.
const JOURNAL_INCARNATION: &str = "journal-incarnation";
const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;
// Formats 11 and 12 store desired instances with a journal of their
// changes; databases in other formats are refused.
const UUID_CONFIGURATION_FORMAT: u32 = 11;
const UUID_EXPIRING_CONFIGURATION_FORMAT: u32 = 12;

mod housekeeping;
pub use housekeeping::ConfigurationStoreOptions;

struct DatabaseOwner {
    database: Database,
    cipher: RwLock<XChaCha20Poly1305>,
    leases: Mutex<BTreeMap<String, Uuid>>,
    options: ConfigurationStoreOptions,
    rotating: AtomicBool,
    key_unconfirmed: AtomicBool,
    /// Fails the next commit after it wrote the state and receipt and before
    /// it wrote the journal entry.
    #[cfg(test)]
    fail_before_journal: AtomicBool,
}

/// Encrypted authoritative graph configuration, separate from processing state.
/// Clone one provider to host multiple instance IDs in one redb database. redb
/// excludes other processes from opening the database concurrently.
///
/// The 32-byte key must come from outside this database. Keep it available across
/// restart; losing it makes stored definitions, receipts and snapshots unreadable.
/// Record keys (instance/request/snapshot names) are not encrypted.
#[derive(Clone)]
pub struct RedbConfigurationStore {
    owner: Arc<DatabaseOwner>,
}

impl RedbConfigurationStore {
    /// Returns the IDs with an accepted configuration, including accepted empty definitions.
    /// Used for identity discovery before a host opens an instance session.
    pub async fn configured_instance_ids(&self) -> Result<Vec<String>> {
        let owner = self.owner.clone();
        tokio::task::spawn_blocking(move || {
            let transaction = owner.database.begin_read()?;
            let table = transaction.open_table(CURRENT)?;
            table
                .iter()?
                .map(|entry| {
                    let (id, _) = entry?;
                    Ok(id.value().to_owned())
                })
                .collect()
        })
        .await
        .context("configuration identity discovery worker failed")?
    }

    /// Seeds a previously unconfigured instance without replacing accepted state,
    /// including an explicitly accepted empty definition at revision zero.
    /// The exclusive session spans the existence check and the ordinary atomic
    /// definition/receipt commit. No component construction occurs here.
    /// Returns whether the instance was seeded.
    pub async fn initialize_if_absent(
        &self,
        instance: &str,
        request_id: &str,
        desired: &DesiredInstance,
    ) -> Result<bool> {
        self.initialize_if_absent_with(instance, request_id, || Ok(desired.clone()))
            .await
    }

    /// Seeds a previously unconfigured instance like
    /// [`Self::initialize_if_absent`], invoking the host's `seed` (and its
    /// validation) only when no accepted definition exists, so a stale startup
    /// seed can neither override nor prevent loading stored state. Returns
    /// whether the instance was seeded. A session's
    /// [`ConfigurationSession::initialize_if_absent`] does the same.
    pub async fn initialize_if_absent_with(
        &self,
        instance: &str,
        request_id: &str,
        seed: impl FnOnce() -> Result<DesiredInstance> + Send,
    ) -> Result<bool> {
        let session = self.open(instance).await?;
        let result = session
            .initialize_if_absent(
                request_id,
                Box::new(|| InitialConfiguration::new(request_id, seed()?.normalized()?, None)),
            )
            .await
            .map(|receipt| receipt.is_some());
        session.close().await?;
        result
    }

    /// Opens or creates the store at `path` with the default options.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be opened, is in a format this
    /// release does not read, or does not open with `key`.
    pub fn new(path: impl AsRef<Path>, key: [u8; 32]) -> Result<Self> {
        Self::new_with_options(path, key, ConfigurationStoreOptions::default())
    }

    /// Opens or creates the store at `path` with `options`.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be opened, is in a format this
    /// release does not read, or does not open with `key`.
    pub fn new_with_options(
        path: impl AsRef<Path>,
        key: [u8; 32],
        options: ConfigurationStoreOptions,
    ) -> Result<Self> {
        let database =
            Database::create(path.as_ref()).context("open graph configuration database")?;
        let owner = Arc::new(DatabaseOwner {
            database,
            cipher: RwLock::new(XChaCha20Poly1305::new((&key).into())),
            leases: Mutex::new(BTreeMap::new()),
            options,
            rotating: AtomicBool::new(false),
            key_unconfirmed: AtomicBool::new(false),
            #[cfg(test)]
            fail_before_journal: AtomicBool::new(false),
        });
        let mut transaction = owner.database.begin_write()?;
        transaction.set_durability(Durability::Immediate);
        transaction.open_table(CURRENT)?;
        transaction.open_table(REQUESTS)?;
        transaction.open_table(SNAPSHOTS)?;
        transaction.open_table(CHANGES)?;
        let version = {
            let mut metadata = transaction.open_table(METADATA)?;
            let existing = metadata
                .get("key-check")?
                .map(|value| value.value().to_vec());
            if let Some(bytes) = existing {
                let version: u32 = unseal(&owner, "drasi.configuration.key-check", &bytes)?;
                anyhow::ensure!(
                    matches!(
                        version,
                        UUID_CONFIGURATION_FORMAT | UUID_EXPIRING_CONFIGURATION_FORMAT
                    ),
                    "unsupported configuration database format {version}; this release reads formats {UUID_CONFIGURATION_FORMAT} and {UUID_EXPIRING_CONFIGURATION_FORMAT}. Databases written by earlier releases, including their source and reaction records, are not migrated: use a fresh database"
                );
                version
            } else {
                let bytes = seal(
                    &owner,
                    "drasi.configuration.key-check",
                    &UUID_CONFIGURATION_FORMAT,
                )?;
                metadata.insert("key-check", bytes.as_slice())?;
                UUID_CONFIGURATION_FORMAT
            }
        };
        housekeeping::initialize_policy(&owner, &transaction, version)?;
        transaction.commit()?;
        #[cfg(unix)]
        {
            let parent = path
                .as_ref()
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            std::fs::File::open(parent)?
                .sync_all()
                .context("sync configuration database directory")?;
        }
        Ok(Self { owner })
    }
}

struct Lease {
    owner: Arc<DatabaseOwner>,
    instance: String,
    token: Uuid,
    closed: Arc<tokio::sync::Mutex<bool>>,
}

impl Lease {
    fn release(&self) {
        let mut leases = self.owner.leases.lock_recover();
        if leases.get(&self.instance) == Some(&self.token) {
            leases.remove(&self.instance);
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.release();
    }
}

struct Session(Arc<Lease>);

impl Session {
    async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Lease) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let lease = self.0.clone();
        let guard = lease.closed.clone().lock_owned().await;
        if *guard {
            return Err(ManagementError::Closed.into());
        }
        // The owned guard and lease stay with blocking I/O if the caller cancels.
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            operation(&lease)
        })
        .await
        .context("configuration storage worker failed")?
    }
}

fn key(instance: &str, name: &str) -> Result<String> {
    anyhow::ensure!(
        !name.is_empty() && name.len() <= 1024,
        "invalid configuration record name"
    );
    Ok(serde_json::to_string(&(instance, name))?)
}

fn seal<T: Serialize>(owner: &DatabaseOwner, context: &str, value: &T) -> Result<Vec<u8>> {
    let plaintext = serde_json::to_vec(value)?;
    let cipher = owner.cipher.read_checked("configuration encryption")?;
    seal_bytes(&cipher, context, &plaintext)
}

fn seal_bytes(cipher: &XChaCha20Poly1305, context: &str, plaintext: &[u8]) -> Result<Vec<u8>> {
    anyhow::ensure!(
        plaintext.len() <= MAX_RECORD_BYTES,
        "configuration record exceeds 64 MiB"
    );
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: context.as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("configuration encryption failed"))?;
    let mut bytes = Vec::with_capacity(1 + nonce.len() + ciphertext.len());
    bytes.push(1);
    bytes.extend_from_slice(&nonce);
    bytes.extend_from_slice(&ciphertext);
    Ok(bytes)
}

fn unseal<T: DeserializeOwned>(owner: &DatabaseOwner, context: &str, bytes: &[u8]) -> Result<T> {
    let cipher = owner.cipher.read_checked("configuration encryption")?;
    let plaintext = unseal_bytes(&cipher, context, bytes)?;
    serde_json::from_slice(&plaintext).context("invalid stored configuration")
}

fn unseal_bytes(cipher: &XChaCha20Poly1305, context: &str, bytes: &[u8]) -> Result<Vec<u8>> {
    anyhow::ensure!(
        bytes.len() >= 41 && bytes.len() <= MAX_RECORD_BYTES + 41 && bytes[0] == 1,
        "invalid encrypted configuration record"
    );
    cipher
        .decrypt(
            &XNonce::from(<[u8; 24]>::try_from(&bytes[1..25])?),
            Payload {
                msg: &bytes[25..],
                aad: context.as_bytes(),
            },
        )
        .map_err(|_| {
            anyhow::anyhow!("configuration authentication failed: wrong key or damaged record")
        })
}

/// An instance's committed state as stored. Its incomplete component updates
/// and erasures are not lists of their own: they are the planned updates and
/// erasures of the journal entries `open` names, less the operations marked
/// complete there.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CurrentRecord {
    revision: u64,
    desired: DesiredInstance,
    /// For each journal entry with an incomplete component update or
    /// erasure, by revision, the operations of it that completed.
    open: BTreeMap<u64, BTreeSet<String>>,
}

fn stored(
    owner: &DatabaseOwner,
    table: &impl ReadableTable<&'static str, &'static [u8]>,
    id: &str,
) -> Result<CurrentRecord> {
    match table.get(id)? {
        Some(value) => unseal(owner, &format!("current:{id}"), value.value()),
        None => Ok(CurrentRecord::default()),
    }
}

fn change_key(instance: &str, revision: u64) -> Result<String> {
    key(instance, &format!("{revision:020}"))
}

fn change(
    owner: &DatabaseOwner,
    changes: &impl ReadableTable<&'static str, &'static [u8]>,
    instance: &str,
    revision: u64,
) -> Result<ConfigurationChange> {
    let name = change_key(instance, revision)?;
    let value = changes
        .get(name.as_str())?
        .with_context(|| format!("the journal has no change for revision {revision}"))?;
    unseal(owner, &format!("change:{name}"), value.value())
}

/// The incomplete component updates of `record`, by component.
fn incomplete(
    owner: &DatabaseOwner,
    changes: &impl ReadableTable<&'static str, &'static [u8]>,
    instance: &str,
    record: &CurrentRecord,
) -> Result<Vec<AcceptedComponentUpdate>> {
    let mut incomplete = Vec::new();
    for (revision, completed) in &record.open {
        let entry = change(owner, changes, instance, *revision)?;
        incomplete.extend(
            journal::accepted_updates(&entry)?
                .into_iter()
                .filter(|update| !completed.contains(&update.operation_id)),
        );
    }
    incomplete.sort_by(|left, right| left.component_id.cmp(&right.component_id));
    Ok(incomplete)
}

/// The incomplete erasures of `record`, by component.
fn incomplete_directives(
    owner: &DatabaseOwner,
    changes: &impl ReadableTable<&'static str, &'static [u8]>,
    instance: &str,
    record: &CurrentRecord,
) -> Result<Vec<AcceptedDirective>> {
    let mut incomplete = Vec::new();
    for (revision, completed) in &record.open {
        let entry = change(owner, changes, instance, *revision)?;
        incomplete.extend(
            journal::accepted_directives(&entry)
                .into_iter()
                .filter(|erasure| !completed.contains(&erasure.operation_id)),
        );
    }
    incomplete.sort_by(|left, right| left.component_id.cmp(&right.component_id));
    Ok(incomplete)
}

fn committed(
    owner: &DatabaseOwner,
    changes: &impl ReadableTable<&'static str, &'static [u8]>,
    instance: &str,
    record: CurrentRecord,
) -> Result<CommittedConfiguration> {
    let pending_updates = incomplete(owner, changes, instance, &record)?;
    let pending_directives = incomplete_directives(owner, changes, instance, &record)?;
    Ok(CommittedConfiguration {
        revision: record.revision,
        desired: record.desired,
        pending_updates,
        pending_directives,
    })
}

fn current(
    owner: &DatabaseOwner,
    table: &impl ReadableTable<&'static str, &'static [u8]>,
    changes: &impl ReadableTable<&'static str, &'static [u8]>,
    id: &str,
) -> Result<CommittedConfiguration> {
    let record = stored(owner, table, id)?;
    committed(owner, changes, id, record)
}

#[derive(Serialize, Deserialize)]
struct RequestRecord {
    receipt: AcceptanceReceipt,
    desired: DesiredInstance,
}

#[async_trait]
impl ConfigurationStore for RedbConfigurationStore {
    /// The store keeps accepted configuration across a process restart: it
    /// provides `configurationPersistence`.
    fn capabilities(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::management::persistent_configuration_claims()
    }

    async fn open(&self, instance_id: &str) -> Result<Arc<dyn ConfigurationSession>> {
        drasi_lib::graph::validate_identifier("instance", instance_id)?;
        let session = {
            let mut leases = self.owner.leases.lock_checked("configuration ownership")?;
            anyhow::ensure!(
                !self.owner.rotating.load(Ordering::Acquire),
                "configuration encryption key rotation is in progress"
            );
            anyhow::ensure!(
                !self.owner.key_unconfirmed.load(Ordering::Acquire),
                "configuration encryption key is unconfirmed; reopen the database"
            );
            if leases.contains_key(instance_id) {
                return Err(ManagementError::AlreadyOwned(instance_id.to_owned()).into());
            }
            let token = Uuid::new_v4();
            leases.insert(instance_id.to_owned(), token);
            Arc::new(Session(Arc::new(Lease {
                owner: self.owner.clone(),
                instance: instance_id.to_owned(),
                token,
                closed: Arc::new(tokio::sync::Mutex::new(false)),
            })))
        };
        if self.owner.options.receipt_batch_capacity.is_some() {
            session.run(housekeeping::validate_window).await?;
        }
        Ok(session)
    }
}

#[async_trait]
impl ConfigurationSession for Session {
    async fn new_request_id(&self) -> Result<String> {
        self.run(housekeeping::new_request_id).await
    }

    async fn load(&self) -> Result<CommittedConfiguration> {
        self.run(|lease| {
            let transaction = lease.owner.database.begin_read()?;
            current(
                &lease.owner,
                &transaction.open_table(CURRENT)?,
                &transaction.open_table(CHANGES)?,
                &lease.instance,
            )
        })
        .await
    }

    async fn configuration_changes(&self, after_revision: u64) -> Result<Vec<ConfigurationChange>> {
        self.run(move |lease| {
            let transaction = lease.owner.database.begin_read()?;
            let changes = transaction.open_table(CHANGES)?;
            let Some(first) = after_revision.checked_add(1) else {
                return Ok(Vec::new());
            };
            let start = change_key(&lease.instance, first)?;
            let prefix = housekeeping::instance_prefix(&lease.instance)?;
            let mut result = Vec::new();
            for row in changes.range(start.as_str()..)? {
                let (name, value) = row?;
                if !name.value().starts_with(&prefix) {
                    break;
                }
                let entry: ConfigurationChange = unseal(
                    &lease.owner,
                    &format!("change:{}", name.value()),
                    value.value(),
                )?;
                anyhow::ensure!(
                    entry.revision >= first
                        && name.value() == change_key(&lease.instance, entry.revision)?,
                    "the journal entry {} disagrees with its key",
                    name.value()
                );
                result.push(entry);
            }
            Ok(result)
        })
        .await
    }

    async fn initialize_if_absent(
        &self,
        request_id: &str,
        seed: ConfigurationSeed<'_>,
    ) -> Result<Option<AcceptanceReceipt>> {
        // The session owns the instance, so nothing commits between the check
        // and the commit.
        let configured = self
            .run(|lease| {
                let transaction = lease.owner.database.begin_read()?;
                let table = transaction.open_table(CURRENT)?;
                Ok(table.get(lease.instance.as_str())?.is_some())
            })
            .await?;
        if configured {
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

    async fn commit(
        &self,
        expected_revision: u64,
        request_id: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&ConfigurationChange>,
    ) -> Result<AcceptanceReceipt> {
        let request_id = request_id.to_owned();
        let desired = desired.clone();
        let creation = creation.cloned();
        let change = change.cloned();
        self.run(move |lease| {
            let record_key = key(&lease.instance, &request_id)?;
            let mut transaction = lease.owner.database.begin_write()?;
            transaction.set_durability(Durability::Immediate);
            let receipt;
            {
                let mut window = housekeeping::check_request(
                    lease,
                    &transaction.open_table(METADATA)?,
                    &request_id,
                )?;
                let mut requests = transaction.open_table(REQUESTS)?;
                if let Some(value) = requests.get(record_key.as_str())? {
                    let prior: RequestRecord = unseal(
                        &lease.owner,
                        &format!("request:{record_key}"),
                        value.value(),
                    )?;
                    if prior.desired != desired
                        || prior.receipt.creation != creation
                        || prior.receipt.change != change
                    {
                        return Err(ManagementError::RequestConflict.into());
                    }
                    return Ok(prior.receipt);
                }
                if let Some(window) = &mut window {
                    window.accept(lease.owner.options)?;
                }
                let mut configurations = transaction.open_table(CURRENT)?;
                let mut changes = transaction.open_table(CHANGES)?;
                let old = stored(&lease.owner, &configurations, &lease.instance)?;
                if old.revision != expected_revision {
                    return Err(ManagementError::RevisionConflict {
                        expected: expected_revision,
                        actual: old.revision,
                    }
                    .into());
                }
                let revision = journal::committed_revision(
                    old.revision,
                    &old.desired,
                    &request_id,
                    &desired,
                    change.as_ref(),
                )?;
                let mut open = BTreeMap::new();
                if let Some(change) = &change {
                    let incomplete = incomplete(&lease.owner, &changes, &lease.instance, &old)?;
                    if journal::new_work(&incomplete, change)? {
                        open.insert(change.revision, BTreeSet::new());
                    }
                }
                let mut open_entries = old.open;
                open_entries.append(&mut open);
                receipt = AcceptanceReceipt {
                    request_id,
                    revision,
                    durable: true,
                    creation,
                    change: change.clone(),
                };
                let bytes = seal(
                    &lease.owner,
                    &format!("current:{}", lease.instance),
                    &CurrentRecord {
                        revision,
                        desired: desired.clone(),
                        open: open_entries,
                    },
                )?;
                configurations.insert(lease.instance.as_str(), bytes.as_slice())?;
                let bytes = seal(
                    &lease.owner,
                    &format!("request:{record_key}"),
                    &RequestRecord {
                        receipt: receipt.clone(),
                        desired,
                    },
                )?;
                requests.insert(record_key.as_str(), bytes.as_slice())?;
                #[cfg(test)]
                anyhow::ensure!(
                    !lease
                        .owner
                        .fail_before_journal
                        .swap(false, Ordering::AcqRel),
                    "injected failure between the configuration and its journal entry"
                );
                if let Some(change) = &change {
                    let name = change_key(&lease.instance, change.revision)?;
                    let bytes = seal(&lease.owner, &format!("change:{name}"), change)?;
                    changes.insert(name.as_str(), bytes.as_slice())?;
                }
                if let Some(window) = window {
                    window.save(lease, &transaction)?;
                }
            }
            transaction
                .commit()
                .context("commit graph configuration; resolve request ID before retrying")?;
            Ok(receipt)
        })
        .await
    }

    async fn complete_updates(
        &self,
        expected_revision: u64,
        updates: &[ComponentUpdateCompletion],
    ) -> Result<CommittedConfiguration> {
        let updates = updates.to_vec();
        self.run(move |lease| {
            let mut transaction = lease.owner.database.begin_write()?;
            transaction.set_durability(Durability::Immediate);
            let configuration;
            {
                let mut table = transaction.open_table(CURRENT)?;
                let changes = transaction.open_table(CHANGES)?;
                let mut record = stored(&lease.owner, &table, &lease.instance)?;
                anyhow::ensure!(
                    record.revision == expected_revision,
                    ManagementError::RevisionConflict {
                        expected: expected_revision,
                        actual: record.revision
                    }
                );
                let completed = journal::completed_operations(
                    &incomplete(&lease.owner, &changes, &lease.instance, &record)?,
                    &incomplete_directives(&lease.owner, &changes, &lease.instance, &record)?,
                    &updates,
                )?;
                if !completed.is_empty() {
                    let mut settled = Vec::new();
                    for (revision, marks) in &mut record.open {
                        let entry = change(&lease.owner, &changes, &lease.instance, *revision)?;
                        let operations = journal::accepted_operations(&entry)?;
                        marks.extend(
                            operations
                                .iter()
                                .filter(|operation| completed.contains(*operation))
                                .cloned(),
                        );
                        if operations.iter().all(|operation| marks.contains(operation)) {
                            settled.push(*revision);
                        }
                    }
                    for revision in settled {
                        record.open.remove(&revision);
                    }
                    let bytes = seal(
                        &lease.owner,
                        &format!("current:{}", lease.instance),
                        &record,
                    )?;
                    table.insert(lease.instance.as_str(), bytes.as_slice())?;
                }
                configuration = committed(&lease.owner, &changes, &lease.instance, record)?;
            }
            transaction.commit().context(
                "confirm component update completion; reload before resuming graph processing",
            )?;
            Ok(configuration)
        })
        .await
    }

    async fn receipt(&self, request_id: &str) -> Result<Option<AcceptanceReceipt>> {
        let request_id = request_id.to_owned();
        self.run(move |lease| {
            let record_key = key(&lease.instance, &request_id)?;
            let transaction = lease.owner.database.begin_read()?;
            housekeeping::check_request(lease, &transaction.open_table(METADATA)?, &request_id)?;
            let table = transaction.open_table(REQUESTS)?;
            let value = table.get(record_key.as_str())?;
            value
                .map(|value| {
                    unseal::<RequestRecord>(
                        &lease.owner,
                        &format!("request:{record_key}"),
                        value.value(),
                    )
                    .map(|request| request.receipt)
                })
                .transpose()
        })
        .await
    }

    async fn snapshot(&self, name: &str) -> Result<CommittedConfiguration> {
        let name = name.to_owned();
        self.run(move |lease| {
            let record_key = key(&lease.instance, &name)?;
            let mut transaction = lease.owner.database.begin_write()?;
            transaction.set_durability(Durability::Immediate);
            let configuration;
            {
                let mut snapshots = transaction.open_table(SNAPSHOTS)?;
                if snapshots.get(record_key.as_str())?.is_some() {
                    return Err(ManagementError::SnapshotExists(name).into());
                }
                configuration = current(
                    &lease.owner,
                    &transaction.open_table(CURRENT)?,
                    &transaction.open_table(CHANGES)?,
                    &lease.instance,
                )?;
                let bytes = seal(
                    &lease.owner,
                    &format!("snapshot:{record_key}"),
                    &configuration,
                )?;
                snapshots.insert(record_key.as_str(), bytes.as_slice())?;
            }
            transaction.commit()?;
            Ok(configuration)
        })
        .await
    }

    async fn load_snapshot(&self, name: &str) -> Result<Option<CommittedConfiguration>> {
        let name = name.to_owned();
        self.run(move |lease| {
            let record_key = key(&lease.instance, &name)?;
            let transaction = lease.owner.database.begin_read()?;
            let table = transaction.open_table(SNAPSHOTS)?;
            let value = table.get(record_key.as_str())?;
            value
                .map(|value| {
                    unseal(
                        &lease.owner,
                        &format!("snapshot:{record_key}"),
                        value.value(),
                    )
                })
                .transpose()
        })
        .await
    }

    async fn list_snapshots(
        &self,
        after: Option<&str>,
        limit: std::num::NonZeroUsize,
    ) -> Result<Vec<ConfigurationSnapshotSummary>> {
        let after = after.map(str::to_owned);
        self.run(move |lease| housekeeping::list_snapshots(lease, after.as_deref(), limit))
            .await
    }

    async fn delete_snapshot(&self, name: &str, expected_revision: u64) -> Result<bool> {
        let name = name.to_owned();
        self.run(move |lease| housekeeping::delete_snapshot(lease, &name, expected_revision))
            .await
    }

    async fn journal_incarnation(&self) -> Result<Option<u64>> {
        self.run(move |lease| {
            let record_key = key(&lease.instance, JOURNAL_INCARNATION)?;
            let transaction = lease.owner.database.begin_read()?;
            let table = transaction.open_table(METADATA)?;
            let value = table.get(record_key.as_str())?;
            value
                .map(|value| {
                    unseal::<u64>(
                        &lease.owner,
                        &format!("metadata:{record_key}"),
                        value.value(),
                    )
                })
                .transpose()
        })
        .await
    }

    async fn keep_journal_incarnation(&self, incarnation: u64) -> Result<u64> {
        self.run(move |lease| {
            let record_key = key(&lease.instance, JOURNAL_INCARNATION)?;
            let context = format!("metadata:{record_key}");
            let mut transaction = lease.owner.database.begin_write()?;
            transaction.set_durability(Durability::Immediate);
            let kept = {
                let mut table = transaction.open_table(METADATA)?;
                let existing = table
                    .get(record_key.as_str())?
                    .map(|value| unseal::<u64>(&lease.owner, &context, value.value()))
                    .transpose()?;
                match existing {
                    Some(kept) => kept,
                    None => {
                        let bytes = seal(&lease.owner, &context, &incarnation)?;
                        table.insert(record_key.as_str(), bytes.as_slice())?;
                        incarnation
                    }
                }
            };
            transaction
                .commit()
                .context("keep the configuration journal's incarnation")?;
            Ok(kept)
        })
        .await
    }

    async fn close(&self) -> Result<()> {
        let mut closed = self.0.closed.lock().await;
        *closed = true;
        self.0.release();
        Ok(())
    }
}

/// The change a request at `expected` makes from `current` to `desired`,
/// as the configuration owner computes it.
#[cfg(test)]
fn test_change(
    expected: u64,
    current: &DesiredInstance,
    request: &str,
    desired: &DesiredInstance,
    updates: &[AcceptedComponentUpdate],
) -> Option<ConfigurationChange> {
    drasi_lib::management::configuration_change(
        &CommittedConfiguration {
            revision: expected,
            desired: current.clone(),
            ..Default::default()
        },
        desired,
        request,
        updates,
        Vec::new(),
    )
    .unwrap()
}

/// Commits `desired` with the change the configuration owner would pass:
/// a replayed request's original change, else the change from the current
/// state.
#[cfg(test)]
#[async_trait]
trait CommitDesired {
    async fn commit_desired(
        &self,
        expected: u64,
        request: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
    ) -> Result<AcceptanceReceipt>;
}

#[cfg(test)]
#[async_trait]
impl<T: ConfigurationSession + ?Sized> CommitDesired for T {
    async fn commit_desired(
        &self,
        expected: u64,
        request: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
    ) -> Result<AcceptanceReceipt> {
        let change = match self.receipt(request).await? {
            Some(prior) => prior.change,
            None => test_change(expected, &self.load().await?.desired, request, desired, &[]),
        };
        self.commit(expected, request, desired, creation, change.as_ref())
            .await
    }
}

#[cfg(test)]
mod tests;
