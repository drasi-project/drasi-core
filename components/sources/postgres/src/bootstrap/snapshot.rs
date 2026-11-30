// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use crate::live::Shared;
use anyhow::{Context, Result};
use async_trait::async_trait;
use bytes::Bytes;
use drasi_contracts::{
    BootstrapLabels, BootstrapPreparation, BootstrapState, BootstrapWatermark, ChangeEnvelope,
    ComponentId, ComputationBootstrapSnapshot, GraphChangeCodec, SourceProgressKey,
    SourceProgressView, StreamId,
};
use drasi_core_types::{interface::FailureMode, models::SourceChange};
use drasi_plugin_sdk::DurableBootstrapProvider;
use drasi_postgres_common::replication::rows::{row_checkpoint, row_position, RowPosition};
use drasi_postgres_common::{
    connection::{format_lsn, parse_lsn},
    replication::{
        checkpoint, connect, field, quote_literal, read_position, row_element, slot_exists,
        source_binding, validate_managed_slot, validate_retention, Connection, Position,
        PostgresCdcError, PostgresTransactionConfig, TableKeys,
    },
    types::{ColumnInfo, PostgresValue, RelationInfo, ReplicaIdentity},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, RwLock},
};

/// The source's current activation settings (its configuration with any
/// host-supplied activation credentials), shared with its paired providers.
pub(crate) type Activation = Arc<RwLock<PostgresTransactionConfig>>;

/// `config` with the user and password the source's current activation
/// connects with, when the provider is paired with a source.
pub(crate) fn with_activation(
    config: &PostgresTransactionConfig,
    activation: Option<&Activation>,
) -> PostgresTransactionConfig {
    match activation {
        Some(activation) => {
            let active = activation
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            config.with_credentials(active.user.clone(), active.password.clone())
        }
        None => config.clone(),
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Handover {
    version: u32,
    slot: String,
    binding: [u8; 32],
    boundary: Option<u64>,
    completed: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    rows: bool,
    /// The snapshot was exported from a temporary slot and hands over the
    /// source's main slot (`slot`), which it never owned.
    #[serde(default, skip_serializing_if = "is_false")]
    temporary: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// Query-owned durable state authorizes only this provider's UUID-suffixed slots,
/// named under the paired source's own managed prefix. The committed watermark
/// transfers the slot to that source. Created only by the source's coordinator.
///
/// Only the first snapshot creates the source's main slot. Once it exists, a
/// subscriber's snapshot is exported from a temporary slot, while the source
/// keeps streaming, and hands over the main slot at the temporary slot's
/// consistent point: positions of every subscriber then name the one slot.
pub struct PostgresSnapshot {
    source: ComponentId,
    stream: StreamId,
    config: PostgresTransactionConfig,
    progress: SourceProgressView,
    handover: Arc<Mutex<Option<Handover>>>,
    rows: bool,
    labels: Option<BootstrapLabels>,
    activation: Option<Activation>,
    /// The main slot, shared with the source and the coordinator's other
    /// providers.
    shared: Arc<Shared>,
    /// The source's own port view, whose positions name the main slot.
    source_view: Option<SourceProgressView>,
}

impl PostgresSnapshot {
    pub fn new(
        source: ComponentId,
        stream: StreamId,
        mut config: PostgresTransactionConfig,
        progress: SourceProgressView,
    ) -> Result<Self> {
        config.resolve(progress.graph_id(), &source)?;
        config.validate_coordinated()?;
        Ok(Self {
            source,
            stream,
            config,
            progress,
            handover: Arc::new(Mutex::new(None)),
            rows: false,
            labels: None,
            activation: None,
            shared: Arc::default(),
            source_view: None,
        })
    }

    /// Share the main slot with the coordinator's source and providers.
    pub(crate) fn with_shared(
        mut self,
        shared: Arc<Shared>,
        source_view: Option<SourceProgressView>,
    ) -> Self {
        self.shared = shared;
        self.source_view = source_view;
        self
    }

    /// The main slot named by the source's own positions.
    fn viewed_slot(&self) -> Result<Option<String>> {
        let Some(view) = &self.source_view else {
            return Ok(None);
        };
        let progress = view.snapshot()?;
        Ok(if self.rows {
            row_position(&progress, &self.source)?.and_then(|position| position.managed_slot)
        } else {
            read_position(&progress, &self.source)?.and_then(|position| position.managed_slot)
        })
    }

    /// Read only the published tables whose label the query declares.
    pub fn with_labels(mut self, labels: Option<BootstrapLabels>) -> Self {
        self.labels = labels;
        self
    }

    /// Connect with the paired source's current activation credentials.
    pub(crate) fn with_activation(mut self, activation: Option<Activation>) -> Self {
        self.activation = activation;
        self
    }

    fn connection_config(&self) -> PostgresTransactionConfig {
        with_activation(&self.config, self.activation.as_ref())
    }

    pub fn rows(
        source: ComponentId,
        stream: StreamId,
        config: PostgresTransactionConfig,
        progress: SourceProgressView,
    ) -> Result<Self> {
        let mut provider = Self::new(source, stream, config, progress)?;
        provider.rows = true;
        Ok(provider)
    }

    fn current(&self) -> Result<Option<Handover>> {
        Ok(self
            .handover
            .lock()
            .map_err(|_| anyhow::anyhow!("PostgreSQL handover poisoned"))?
            .clone())
    }

    fn config_for(
        &self,
        base: &PostgresTransactionConfig,
        handover: &Handover,
    ) -> Result<PostgresTransactionConfig> {
        validate_managed_slot(self.config.managed_prefix()?, &handover.slot)?;
        anyhow::ensure!(
            handover.version == 1
                && handover.rows == self.rows
                && (!handover.completed || handover.boundary.is_some_and(|lsn| lsn > 0)),
            "invalid PostgreSQL handover state"
        );
        Ok(base.with_active_slot(handover.slot.clone(), handover.boundary.unwrap_or(0)))
    }

    /// `state` is the subscriber's handover state; a memory subscriber has
    /// none and reads only from a temporary slot.
    async fn begin(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> Result<ComputationBootstrapSnapshot> {
        let base = self.connection_config();
        let mut connection = connect(&base).await?;
        // Held until the main slot exists, so only one first snapshot
        // creates it. The provider node serves one session at a time, so no
        // session waits here for another one.
        let mut main = self.shared.main.lock().await;
        let mut known = match main.clone() {
            Some(slot) => Some(slot),
            None => self.viewed_slot()?,
        };
        if let Some(slot) = &known {
            validate_managed_slot(base.managed_prefix()?, slot)?;
        }
        let previous = self.current()?;
        if let Some(previous) = &previous {
            anyhow::ensure!(!previous.completed, "completed PostgreSQL initialization requires explicit retirement, not automatic replacement");
        }
        if let Some(previous) = previous
            .as_ref()
            .filter(|previous| !previous.temporary && known.as_ref() != Some(&previous.slot))
        {
            let config = self.config_for(&base, previous)?;
            let (_, binding) =
                source_binding(&mut connection, &config, &self.source, &self.stream).await?;
            anyhow::ensure!(
                binding == previous.binding,
                "unfinished PostgreSQL slot binding changed"
            );
            let rows = connection.query_rows(
                format!("SELECT plugin, database, temporary, active FROM pg_replication_slots WHERE slot_name = {}", quote_literal(&previous.slot)),
                config.max_protocol_bytes,
            ).await?;
            if let [row] = rows.as_slice() {
                anyhow::ensure!(
                    field(row, 0)? == "pgoutput"
                        && field(row, 1)? == config.database
                        && field(row, 2)? == "f"
                        && field(row, 3)? == "f",
                    "unfinished PostgreSQL slot is incompatible or still active"
                );
                connection
                    .query_rows(
                        format!("DROP_REPLICATION_SLOT {}", previous.slot),
                        config.max_protocol_bytes,
                    )
                    .await?;
            } else {
                anyhow::ensure!(rows.is_empty(), "duplicate PostgreSQL slot identity");
            }
        }
        // Before any position names the main slot (a new process whose view
        // has not heard from its subscribers yet), the one persistent slot
        // under the source's prefix is the main one: every other snapshot
        // reads from a temporary slot.
        if known.is_none() {
            let owned = persistent_owned_slots(&mut connection, &base).await?;
            known = match previous.filter(|previous| previous.temporary) {
                Some(previous) if owned.contains(&previous.slot) => Some(previous.slot),
                _ => match owned.as_slice() {
                    [slot] => Some(slot.clone()),
                    _ => None,
                },
            };
        }
        let fresh = || -> Result<String> {
            Ok(format!(
                "{}_{}",
                base.managed_prefix()?,
                uuid::Uuid::new_v4().simple()
            ))
        };
        let (slot, temporary) = match known {
            Some(slot) => {
                if !slot_exists(&mut connection, &base, &slot).await? {
                    return Err(PostgresCdcError::PositionUnavailable(format!(
                        "the source's replication slot {slot} no longer exists"
                    ))
                    .into());
                }
                (slot, true)
            }
            // The first snapshot creates the main slot. A durable subscriber
            // records it in its handover state; a memory subscriber leaves it
            // to the source, which owns every slot under its prefix.
            None => {
                if let Some(state) = state {
                    state.durability().require(FailureMode::ProcessRestart)?;
                }
                (fresh()?, false)
            }
        };
        let config = base.with_active_slot(slot.clone(), 0);
        let (keys, binding) =
            source_binding(&mut connection, &config, &self.source, &self.stream).await?;
        validate_snapshot_publication(&mut connection, &config).await?;
        let mut handover = Handover {
            version: 1,
            slot: slot.clone(),
            binding,
            boundary: None,
            completed: false,
            rows: self.rows,
            temporary,
        };
        // Live changes use PostgreSQL commit time. Sampling that same clock
        // before the snapshot boundary prevents host clock skew from making
        // subsequent WAL updates/deletes appear older than the initial rows.
        let timestamp = snapshot_timestamp(&mut connection, &config).await?;
        if let Some(state) = state {
            state
                .write(Bytes::from(serde_json::to_vec(&handover)?))
                .await?;
        }
        *self
            .handover
            .lock()
            .map_err(|_| anyhow::anyhow!("PostgreSQL handover poisoned"))? = Some(handover.clone());

        // No further command may use this connection before the second session
        // imports the exported snapshot: another command invalidates its name.
        // A temporary slot's consistent point is exact, and it is dropped
        // with this session once the snapshot is imported.
        let exported = if temporary { fresh()? } else { slot.clone() };
        let (boundary, snapshot) =
            export_snapshot(&mut connection, &config, &exported, temporary).await?;
        if !temporary {
            *main = Some(slot.clone());
        }
        drop(main);
        let mut reader = connect(&config).await?;
        reader.query_rows(
            format!("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET TRANSACTION SNAPSHOT '{snapshot}'"),
            config.max_protocol_bytes,
        ).await?;
        drop(connection);
        handover.boundary = Some(boundary);
        let mut reader = SnapshotReader::new(
            reader,
            config,
            keys,
            timestamp,
            self.source.clone(),
            self.stream.clone(),
            self.labels.as_ref(),
        )
        .await?;
        reader.completed = Some((handover, self.handover.clone()));
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(futures::stream::try_unfold(
                reader,
                |mut reader| async move {
                    reader
                        .next()
                        .await
                        .map(|item| item.map(|item| (item, reader)))
                },
            )),
            watermarks: Vec::new(),
        })
    }
}

#[async_trait]
impl DurableBootstrapProvider for PostgresSnapshot {
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.progress.clone())
    }

    fn validate_query_scope(
        &self,
        _instance_id: &str,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> Result<()> {
        anyhow::ensure!(
            self.progress.graph_id() == graph_id && self.progress.component_id() == component_id,
            "PostgreSQL snapshot belongs to another query"
        );
        Ok(())
    }

    fn has_pending_snapshot(&self) -> Result<bool> {
        Ok(false)
    }

    async fn prepare(&self, state: Option<&dyn BootstrapState>) -> Result<BootstrapPreparation> {
        let progress = self.progress.snapshot()?;
        if !progress.persistent {
            // A memory subscriber keeps no handover: it snapshots from a
            // temporary slot each time it starts.
            anyhow::ensure!(
                progress.recovered && progress.failure.is_none(),
                "PostgreSQL snapshot requires its recovered subscriber"
            );
            *self
                .handover
                .lock()
                .map_err(|_| anyhow::anyhow!("PostgreSQL handover poisoned"))? = None;
            let present = progress
                .checkpoints
                .contains_key(&SourceProgressKey::Source(self.source.clone()));
            return Ok(if present {
                BootstrapPreparation::RefreshVolatile
            } else {
                BootstrapPreparation::Ready
            });
        }
        let state = state.context("PostgreSQL snapshot requires query-owned handover state")?;
        state.durability().require(FailureMode::ProcessRestart)?;
        anyhow::ensure!(
            progress.recovered && progress.persistent && progress.failure.is_none(),
            "PostgreSQL handover requires recovered persistent owner progress"
        );
        let handover = state
            .read()
            .await?
            .map(|bytes| serde_json::from_slice::<Handover>(&bytes))
            .transpose()?;
        if let Some(handover) = &handover {
            self.config_for(&self.config, handover)?;
            let row_position = if self.rows {
                row_checkpoint(&progress, &self.source, handover.binding)?
            } else {
                None
            };
            let position = if self.rows {
                row_position.as_ref().map(|position| position.commit_lsn)
            } else {
                checkpoint(&progress, &self.source, handover.binding)?
            };
            if handover.completed && position.is_none() && !progress.bootstrap_complete {
                // The subscriber was reset. Its snapshot read from a
                // temporary slot or handed over the source's main slot,
                // which the source keeps: a new snapshot reads from a
                // temporary slot and replaces nothing.
                *self
                    .handover
                    .lock()
                    .map_err(|_| anyhow::anyhow!("PostgreSQL handover poisoned"))? = None;
                return Ok(BootstrapPreparation::Ready);
            }
            anyhow::ensure!(
                handover.completed == position.is_some(),
                "PostgreSQL handover and committed owner position disagree; explicit recovery required"
            );
            if let Some(position) = position {
                anyhow::ensure!(
                    position >= handover.boundary.context("missing snapshot boundary")?
                        && if self.rows {
                            row_position.and_then(|position| position.managed_slot)
                        } else {
                            read_position(&progress, &self.source)?
                                .and_then(|position| position.managed_slot)
                        }
                        .as_deref()
                            == Some(handover.slot.as_str()),
                    "PostgreSQL committed position changed its managed slot or snapshot boundary"
                );
            }
        } else {
            anyhow::ensure!(
                !progress.bootstrap_complete
                    && !progress
                        .checkpoints
                        .contains_key(&SourceProgressKey::Source(self.source.clone())),
                "PostgreSQL handover ownership state is missing"
            );
        }
        *self
            .handover
            .lock()
            .map_err(|_| anyhow::anyhow!("PostgreSQL handover poisoned"))? = handover;
        Ok(BootstrapPreparation::Ready)
    }

    async fn snapshot(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> Result<ComputationBootstrapSnapshot> {
        let persistent = self.progress.snapshot()?.persistent;
        anyhow::ensure!(
            state.is_some() || !persistent,
            "PostgreSQL snapshot requires query-owned handover state"
        );
        tokio::time::timeout(
            self.config.timeout(),
            self.begin(state.filter(|_| persistent)),
        )
        .await
        .context("PostgreSQL snapshot initialization timed out")?
    }

    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        let handover = self.current()?.context("missing PostgreSQL handover")?;
        anyhow::ensure!(
            handover.completed,
            "PostgreSQL snapshot stream did not complete"
        );
        let boundary = handover
            .boundary
            .context("missing PostgreSQL snapshot boundary")?;
        let (sequence, position) = if self.rows {
            (
                0,
                serde_json::to_vec(&RowPosition::snapshot(
                    handover.binding,
                    handover.slot,
                    boundary,
                ))?,
            )
        } else {
            (
                boundary,
                serde_json::to_vec(&Position {
                    version: 1,
                    binding: handover.binding,
                    commit_lsn: boundary,
                    managed_slot: Some(handover.slot),
                })?,
            )
        };
        Ok(vec![BootstrapWatermark {
            producer: None,
            stream: self.stream.clone(),
            source_id: Some(self.source.clone()),
            sequence,
            position: Some(Bytes::from(position)),
        }])
    }

    /// The snapshot's connection and imported transaction belong to its
    /// stream, which the host drops before stopping; a created slot is
    /// recorded in the query-owned handover state and is released or adopted
    /// by the next preparation, so there is no owned worker to finish.
    async fn stop(&self) -> Result<()> {
        Ok(())
    }

    fn completion_state(&self) -> Result<Option<Bytes>> {
        if !self.progress.snapshot()?.persistent {
            return Ok(None);
        }
        let handover = self.current()?.context("missing PostgreSQL handover")?;
        anyhow::ensure!(handover.completed, "PostgreSQL snapshot is incomplete");
        Ok(Some(Bytes::from(serde_json::to_vec(&handover)?)))
    }
}

struct SnapshotTable {
    relation: RelationInfo,
    keys: Vec<String>,
}

pub(super) struct SnapshotReader {
    connection: Connection,
    config: PostgresTransactionConfig,
    tables: VecDeque<SnapshotTable>,
    opened: bool,
    ordinal: u64,
    timestamp: u64,
    source: ComponentId,
    stream: StreamId,
    completed: Option<(Handover, Arc<Mutex<Option<Handover>>>)>,
}

impl SnapshotReader {
    pub(super) async fn new(
        mut connection: Connection,
        config: PostgresTransactionConfig,
        keys: TableKeys,
        timestamp: u64,
        source: ComponentId,
        stream: StreamId,
        labels: Option<&BootstrapLabels>,
    ) -> Result<Self> {
        validate_retention(&mut connection, &config).await?;
        let tables = snapshot_tables(&mut connection, &config, keys, labels).await?;
        Ok(Self {
            connection,
            config,
            tables,
            opened: false,
            ordinal: 0,
            timestamp,
            source,
            stream,
            completed: None,
        })
    }

    pub(super) fn connection(&mut self) -> &mut Connection {
        &mut self.connection
    }

    pub(super) async fn next(&mut self) -> Result<Option<ChangeEnvelope>> {
        loop {
            let Some(table) = self.tables.front() else {
                tokio::time::timeout(
                    self.config.timeout(),
                    self.connection
                        .query_rows("COMMIT".into(), self.config.max_protocol_bytes),
                )
                .await??;
                if let Some((handover, completed)) = &mut self.completed {
                    handover.completed = true;
                    *completed
                        .lock()
                        .map_err(|_| anyhow::anyhow!("PostgreSQL handover poisoned"))? =
                        Some(handover.clone());
                }
                return Ok(None);
            };
            if !self.opened {
                let columns = table
                    .relation
                    .columns
                    .iter()
                    .map(|column| format!("{}::text", quote(&column.name)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let statement = format!(
                    "DECLARE drasi_snapshot NO SCROLL CURSOR FOR SELECT {columns} FROM ONLY {}.{}",
                    quote(&table.relation.namespace),
                    quote(&table.relation.name)
                );
                tokio::time::timeout(
                    self.config.timeout(),
                    self.connection
                        .query_rows(statement, self.config.max_protocol_bytes),
                )
                .await??;
                self.opened = true;
            }
            let rows = tokio::time::timeout(
                self.config.timeout(),
                self.connection.query_rows(
                    "FETCH FORWARD 1 FROM drasi_snapshot".into(),
                    self.config.max_protocol_bytes,
                ),
            )
            .await??;
            if rows.is_empty() {
                tokio::time::timeout(
                    self.config.timeout(),
                    self.connection.query_rows(
                        "CLOSE drasi_snapshot".into(),
                        self.config.max_protocol_bytes,
                    ),
                )
                .await??;
                self.tables.pop_front();
                self.opened = false;
                continue;
            }
            let [row] = rows.as_slice() else {
                anyhow::bail!("PostgreSQL cursor returned more than one row");
            };
            anyhow::ensure!(
                row.len() == table.relation.columns.len(),
                "PostgreSQL snapshot column count changed"
            );
            let tuple = row
                .iter()
                .zip(&table.relation.columns)
                .map(|(value, column)| match value {
                    None => Ok(PostgresValue::Null),
                    Some(bytes) => drasi_postgres_common::decode_text_to_postgres_value(
                        std::str::from_utf8(bytes)?,
                        column.type_oid,
                    ),
                })
                .collect::<Result<Vec<_>>>()?;
            let element = row_element(
                &self.source,
                &table.relation,
                &table.keys,
                &tuple,
                self.timestamp,
            )?;
            self.ordinal = self
                .ordinal
                .checked_add(1)
                .context("snapshot ordinal exhausted")?;
            return Ok(Some(GraphChangeCodec::encode_change(
                SourceChange::Insert { element },
                self.stream.clone(),
                self.ordinal,
                None,
            )?));
        }
    }
}

pub(super) async fn snapshot_timestamp(
    connection: &mut Connection,
    config: &PostgresTransactionConfig,
) -> Result<u64> {
    let rows = connection
        .query_rows(
            "SELECT floor(extract(epoch FROM pg_catalog.clock_timestamp()) * 1000)::bigint".into(),
            config.max_protocol_bytes,
        )
        .await?;
    let [row] = rows.as_slice() else {
        anyhow::bail!("PostgreSQL did not return one snapshot timestamp");
    };
    field(row, 0)?
        .parse::<u64>()
        .context("invalid PostgreSQL snapshot timestamp")
}

pub(super) async fn export_snapshot(
    connection: &mut Connection,
    config: &PostgresTransactionConfig,
    slot: &str,
    temporary: bool,
) -> Result<(u64, String)> {
    let temporary = if temporary { " TEMPORARY" } else { "" };
    let rows = connection
        .query_rows(
            format!("CREATE_REPLICATION_SLOT {slot}{temporary} LOGICAL pgoutput EXPORT_SNAPSHOT"),
            config.max_protocol_bytes,
        )
        .await?;
    let [row] = rows.as_slice() else {
        anyhow::bail!("PostgreSQL did not return one exported snapshot");
    };
    anyhow::ensure!(
        field(row, 0)? == slot && field(row, 3)? == "pgoutput",
        "unexpected exported slot identity"
    );
    let boundary = parse_lsn(&field(row, 1)?)?;
    anyhow::ensure!(boundary > 0, "invalid PostgreSQL snapshot boundary");
    let snapshot = field(row, 2)?;
    anyhow::ensure!(
        !snapshot.is_empty()
            && snapshot
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-'),
        "invalid PostgreSQL exported snapshot name"
    );
    Ok((boundary, snapshot))
}

/// The persistent slots under the source's managed prefix in this database.
async fn persistent_owned_slots(
    connection: &mut Connection,
    config: &PostgresTransactionConfig,
) -> Result<Vec<String>> {
    let identity = config
        .slot_identity()
        .context("coordinated PostgreSQL snapshots require managed slot ownership")?;
    let pattern = format!("{}_", identity.prefix);
    let rows = connection
        .query_rows(
            format!(
                "SELECT slot_name::text FROM pg_replication_slots WHERE database = current_database() \
                 AND NOT temporary AND left(slot_name, {}) = {}",
                pattern.len(),
                quote_literal(&pattern)
            ),
            config.max_protocol_bytes,
        )
        .await?;
    rows.iter()
        .map(|row| field(row, 0))
        .filter(|slot| slot.as_ref().map_or(true, |slot| identity.owns(slot)))
        .collect()
}

fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

pub(super) async fn validate_snapshot_publication(
    connection: &mut Connection,
    config: &PostgresTransactionConfig,
) -> Result<()> {
    let publication = quote_literal(&config.publication);
    let rows = connection.query_rows(
        format!("SELECT current_setting('server_version_num')::int >= 150000, pubinsert, pubupdate, pubdelete, NOT pubviaroot FROM pg_publication WHERE pubname = {publication}"),
        config.max_protocol_bytes,
    ).await?;
    let [row] = rows.as_slice() else {
        anyhow::bail!("missing PostgreSQL publication");
    };
    anyhow::ensure!((0..5).all(|index| field(row, index).is_ok_and(|value| value == "t")), "coordinated PostgreSQL snapshots require PostgreSQL 15+ and a complete insert/update/delete publication without partition-root remapping");
    let rows = connection.query_rows(
        format!("SELECT 1 FROM pg_publication_tables p JOIN pg_namespace n ON n.nspname = p.schemaname JOIN pg_class c ON c.relnamespace = n.oid AND c.relname = p.tablename WHERE p.pubname = {publication} AND (p.rowfilter IS NOT NULL OR cardinality(p.attnames) <> (SELECT count(*) FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped AND a.attgenerated = '')) LIMIT 1"),
        config.max_protocol_bytes,
    ).await?;
    anyhow::ensure!(
        rows.is_empty(),
        "coordinated PostgreSQL snapshots do not support filtered publication rows or columns"
    );
    Ok(())
}

/// Whether the query reads a published table: its rows carry the table's
/// label (`schema.table`, or `table` in `public`). `None` reads every table.
pub(crate) fn table_selected(
    labels: Option<&BootstrapLabels>,
    namespace: &str,
    name: &str,
) -> bool {
    labels.is_none_or(|labels| {
        labels.requests_node(&drasi_postgres_common::replication::schema::table_label(
            namespace, name,
        ))
    })
}

async fn snapshot_tables(
    connection: &mut Connection,
    config: &PostgresTransactionConfig,
    keys: TableKeys,
    labels: Option<&BootstrapLabels>,
) -> Result<VecDeque<SnapshotTable>> {
    let mut tables = VecDeque::new();
    let mut bytes = 0usize;
    for ((namespace, name), keys) in keys
        .into_iter()
        .filter(|((namespace, name), _)| table_selected(labels, namespace, name))
    {
        connection
            .query_rows(
                format!(
                    "LOCK TABLE {}.{} IN ACCESS SHARE MODE",
                    quote(&namespace),
                    quote(&name)
                ),
                config.max_protocol_bytes,
            )
            .await?;
        let rows = connection.query_rows(
            format!("SELECT a.attname, a.atttypid::text FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = '{}' AND c.relname = '{}' AND c.relkind = 'r' AND NOT c.relispartition AND NOT c.relhassubclass AND a.attnum > 0 AND NOT a.attisdropped AND a.attgenerated = '' ORDER BY a.attnum", namespace.replace('\'', "''"), name.replace('\'', "''")),
            config.max_protocol_bytes,
        ).await?;
        anyhow::ensure!(
            !rows.is_empty(),
            "coordinated PostgreSQL snapshots require regular non-partitioned tables"
        );
        let columns = rows
            .iter()
            .map(|row| {
                let name = field(row, 0)?;
                Ok(ColumnInfo {
                    is_key: keys.contains(&name),
                    name,
                    type_oid: field(row, 1)?.parse()?,
                    type_modifier: -1,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        anyhow::ensure!(
            keys.iter()
                .all(|key| columns.iter().any(|column| &column.name == key)),
            "PostgreSQL snapshot key is incomplete"
        );
        bytes = bytes
            .checked_add(
                std::mem::size_of::<SnapshotTable>()
                    + namespace.len()
                    + name.len()
                    + columns
                        .iter()
                        .map(|column| std::mem::size_of::<ColumnInfo>() + column.name.len())
                        .sum::<usize>()
                    + keys
                        .iter()
                        .map(|key| std::mem::size_of::<String>() + key.len())
                        .sum::<usize>(),
            )
            .context("snapshot metadata overflow")?;
        anyhow::ensure!(
            bytes <= config.max_protocol_bytes.get(),
            "PostgreSQL snapshot metadata exceeds configured byte limit"
        );
        tables.push_back(SnapshotTable {
            relation: RelationInfo {
                id: 0,
                namespace,
                name,
                replica_identity: ReplicaIdentity::Full,
                columns,
            },
            keys,
        });
    }
    Ok(tables)
}

#[cfg(test)]
mod tests;
