// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::sync::MutexExt;
#[cfg(test)]
use drasi_contracts::sync::RwLockExt;
use std::{sync::Arc, time::Duration};

use crate::{
    config::{AssignedQueryConfig, ResolvedQueryConfig as QueryConfig},
    metrics::QueryOutputMetrics,
    query_results::{FetchError, OutboxGap, OutboxResponse, SnapshotResponse},
    ComponentStatus,
};

#[cfg(test)]
use crate::graph::query::catalog::LocalQueryOutput;
use crate::graph::{QueryChangeCodec, QueryResultsCatalog};
#[cfg(test)]
use drasi_contracts::QueryOutputView;
use drasi_contracts::{
    graph::exchange::ResultDiff, ChangeEnvelope, ComponentId, OutputCursor, OutputReadError,
    QueryOutputObservation, QueryResultSnapshot, QueryViewProvider, ResultNodeProjector, StreamId,
    SystemMetadata,
};
use drasi_query_common::QueryExecutionSettingsExt;
#[cfg(test)]
mod tests;

pub(in crate::graph) enum QueryApiOutput {
    /// The output of the unit-test query evaluator.
    #[cfg(test)]
    Local(LocalQueryOutput),
    Graph {
        reader: Arc<dyn QueryViewProvider>,
        progress: Option<Arc<crate::graph::QuerySourceProgress>>,
    },
}

#[derive(Clone)]
pub(in crate::graph) struct GraphQueryProgress {
    input: Option<Arc<crate::graph::SourceProgressSnapshot>>,
    cursor: OutputCursor,
    generation: u64,
}

/// Read access to the results of an existing query. It does not own an evaluator
/// or perform lifecycle operations; the containing component remains the owner.
pub struct QueryApi {
    pub(crate) config: QueryConfig,
    pub(crate) catalog: Option<QueryResultsCatalog>,
    pub(crate) metrics: Arc<QueryOutputMetrics>,
    pub(in crate::graph) graph_progress: Arc<std::sync::Mutex<Option<GraphQueryProgress>>>,
    pub(in crate::graph) output: Arc<QueryApiOutput>,
    pub(in crate::graph) _registration: Option<crate::graph::query::catalog::QueryRegistration>,
}

impl QueryApi {
    pub(crate) fn graph_activation_recorded(&self) -> anyhow::Result<bool> {
        Ok(self.graph_progress.lock_checked("query metrics")?.is_some())
    }

    pub fn recovery_reader(&self) -> Option<Arc<dyn drasi_contracts::QueryRecoveryReader>> {
        match self.output.as_ref() {
            #[cfg(test)]
            QueryApiOutput::Local(output) => Some(Arc::new(output.results.clone())),
            QueryApiOutput::Graph { reader, .. } => reader.clone().recovery_reader(),
        }
    }

    #[must_use = "retain the measurement until the operation finishes"]
    pub fn operation_timer(&self) -> impl Send + 'static {
        crate::metrics::query_metrics::QueryOperationTimer {
            metrics: Some(self.metrics.clone()),
            started: std::time::Instant::now(),
        }
    }

    pub(crate) fn output_metrics(&self) -> Option<Arc<QueryOutputMetrics>> {
        match self.output.as_ref() {
            QueryApiOutput::Graph { reader, .. } if !reader.supports_observations() => None,
            _ => Some(self.metrics.clone()),
        }
    }

    fn record_graph_observation(&self, observation: &QueryOutputObservation) -> anyhow::Result<()> {
        let reader = match self.output.as_ref() {
            QueryApiOutput::Graph { reader, .. } => reader,
            #[cfg(test)]
            QueryApiOutput::Local(_) => anyhow::bail!("observation requires a query"),
        };
        observation.validate(&self.config.id, &reader.description())?;
        self.metrics.update_outbox(
            observation.outbox_size,
            observation.oldest_sequence.unwrap_or(0),
            observation.cursor.sequence(),
        );
        self.metrics
            .record_live_results_count(observation.live_results);
        Ok(())
    }

    /// Capture the actual initial frontier before the host admits query input.
    /// This retains progress metadata only, never another result projection.
    pub async fn initialize_progress(&self) -> anyhow::Result<()> {
        let (reader, progress) = match self.output.as_ref() {
            QueryApiOutput::Graph {
                reader, progress, ..
            } => (reader, progress),
            #[cfg(test)]
            QueryApiOutput::Local(_) => return Ok(()),
        };
        let (head, generation) = if reader.supports_observations() {
            let observation = reader.query_observation().await?;
            self.record_graph_observation(&observation)?;
            (observation.cursor, observation.generation)
        } else {
            reader.query_head().await?
        };
        *self.graph_progress.lock_checked("query metrics")? = Some(GraphQueryProgress {
            input: progress.as_ref().map(|progress| progress.snapshot()),
            cursor: head,
            generation,
        });
        Ok(())
    }

    /// The host calls this only after the operation has completed.
    pub fn observe_progress(
        &self,
        outputs: &[crate::graph::OutputEnvelope],
        observation: Option<&QueryOutputObservation>,
    ) -> anyhow::Result<()> {
        let (progress, reader) = match self.output.as_ref() {
            QueryApiOutput::Graph {
                progress, reader, ..
            } => (progress, reader),
            #[cfg(test)]
            QueryApiOutput::Local(_) => return Ok(()),
        };
        let description = reader.description();
        let mut stored = self.graph_progress.lock_checked("query metrics")?;
        let mut next = stored
            .as_ref()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("query progress was not initialized"))?;
        let previous = next.clone();
        if let Some(observation) = observation {
            observation.validate(&self.config.id, &description)?;
            anyhow::ensure!(
                observation.generation >= previous.generation,
                "query observation regressed its output generation"
            );
            if observation.generation == previous.generation {
                previous.cursor.ensure_same_epoch(&observation.cursor)?;
                anyhow::ensure!(
                    observation.cursor.sequence() >= previous.cursor.sequence(),
                    "query observation regressed its committed output"
                );
            }
            next.cursor = observation.cursor.clone();
            next.generation = observation.generation;
        }
        let mut emitted = false;
        for output in outputs
            .iter()
            .filter(|output| output.envelope.system().stream() == &description.output_stream)
        {
            emitted = true;
            let identity =
                crate::graph::QueryRecoveryIdentity::from_query_output(&output.envelope)?;
            anyhow::ensure!(
                identity.query_id() == &self.config.id
                    && identity.graph_id() == description.graph_id
                    && identity.configuration_hash() == description.configuration_hash,
                "query progress output belongs to a different configuration"
            );
            let producer =
                crate::graph::GraphProducerProgress::from_query_envelope(&output.envelope)?
                    .ok_or_else(|| {
                        anyhow::anyhow!("query progress output has no producer identity")
                    })?;
            let sequence = crate::graph::QueryChangeCodec::query_sequence(&output.envelope)?;
            let generation = crate::graph::QueryChangeCodec::query_generation(&output.envelope)?;
            anyhow::ensure!(
                sequence != 0 && producer.sequence() == sequence,
                "query output has inconsistent logical progress"
            );
            if observation.is_none() && generation > next.generation {
                next.cursor = OutputCursor::try_new(producer.identity().clone(), sequence)?;
                next.generation = generation;
            } else {
                anyhow::ensure!(
                    generation == next.generation && producer.identity() == next.cursor.producer(),
                    "query output belongs to another output generation"
                );
                if observation.is_some() {
                    anyhow::ensure!(
                        sequence <= next.cursor.sequence(),
                        "query observation precedes its emitted output"
                    );
                } else if sequence > next.cursor.sequence() {
                    next.cursor = next.cursor.at_sequence(sequence);
                }
            }
        }
        anyhow::ensure!(
            observation.is_some() == (emitted && reader.supports_observations()),
            "query output observation does not match its negotiated emission"
        );
        if let Some(observation) = observation {
            self.record_graph_observation(observation)?;
        }
        let advances = if next.generation == previous.generation {
            next.cursor.sequence() - previous.cursor.sequence()
        } else {
            next.cursor.sequence()
        };
        self.metrics.record_seq_advances(advances);
        next.input = progress.as_ref().map(|progress| progress.snapshot());
        *stored = Some(next);
        Ok(())
    }

    pub async fn output_frontier(&self) -> anyhow::Result<(u64, u64, bool)> {
        let (sequence, generation, incarnation) = self.output.head().await?;
        Ok((sequence, generation, incarnation.is_none()))
    }

    pub(crate) fn reads_require_activation(&self) -> bool {
        matches!(self.output.as_ref(), QueryApiOutput::Graph { .. })
    }

    /// Attach read-only query APIs to an actual component-provided reader.
    /// No evaluator, storage owner or duplicate result projection is created.
    pub fn from_reader(
        id: ComponentId,
        reader: Arc<dyn QueryViewProvider>,
        progress: Option<Arc<crate::graph::QuerySourceProgress>>,
    ) -> anyhow::Result<Arc<Self>> {
        let description = reader.description();
        drasi_contracts::validate_identifier("query graph", &description.graph_id)?;
        description.execution.validate(None)?;
        anyhow::ensure!(
            progress.as_ref().is_none_or(|progress| {
                progress.graph_id() == description.graph_id && progress.component_id() == &id
            }),
            "query read progress belongs to another graph or component"
        );
        let definition = crate::graph::ContinuousQueryDefinition {
            graph_id: description.graph_id.clone(),
            id,
            query: description.query.clone(),
            language: description.language,
            output_stream: description.output_stream.clone(),
            outbox_capacity: description.outbox_capacity,
        };
        anyhow::ensure!(
            definition.configuration_hash(&description.execution)?
                == description.configuration_hash,
            "query description has an inconsistent configuration identity"
        );
        let config = crate::graph::query::configuration::query_configuration(
            &description.execution,
            &definition,
            description.bootstrap,
            if description.auto_reset {
                crate::graph::QueryRecoveryPolicy::AutoReset
            } else {
                crate::graph::QueryRecoveryPolicy::Strict
            },
        )?;
        Ok(Arc::new(Self {
            config,
            catalog: None,
            metrics: Arc::new(QueryOutputMetrics::new()),
            graph_progress: Default::default(),
            output: Arc::new(QueryApiOutput::Graph { reader, progress }),
            _registration: None,
        }))
    }

    /// Bind the read capability to an existing graph-owned result outlet.
    /// Channel/broadcast delivery stays in that outlet, not in the read ABI.
    pub fn with_graph_result_catalog(
        &self,
        catalog: QueryResultsCatalog,
        mode: crate::DispatchMode,
        capacity: usize,
    ) -> anyhow::Result<Arc<Self>> {
        let mut config = self.config.clone();
        config.dispatch_mode = Some(mode);
        config.dispatch_buffer_capacity = Some(capacity);
        self.with_resolved_configuration(config, Some(catalog), capacity)
    }

    /// Keep the ordinary declaration intact while binding the plugin's actual
    /// read capability to the existing result outlet.
    pub fn with_graph_configuration(
        &self,
        config: AssignedQueryConfig,
        catalog: Option<QueryResultsCatalog>,
        default_dispatch_capacity: usize,
    ) -> anyhow::Result<Arc<Self>> {
        self.with_resolved_configuration(
            config.into_resolved()?,
            catalog,
            default_dispatch_capacity,
        )
    }

    fn with_resolved_configuration(
        &self,
        mut config: QueryConfig,
        catalog: Option<QueryResultsCatalog>,
        default_dispatch_capacity: usize,
    ) -> anyhow::Result<Arc<Self>> {
        let reader = match self.output.as_ref() {
            QueryApiOutput::Graph { reader, .. } => reader,
            #[cfg(test)]
            QueryApiOutput::Local(_) => {
                anyhow::bail!("linked queries bind their catalogue on the executing transformer")
            }
        };
        let description = reader.description();
        anyhow::ensure!(
            self.catalog.is_none(),
            "query result catalogue is already bound"
        );
        anyhow::ensure!(
            config.id == self.config.id,
            "query declaration belongs to another component"
        );
        config.source_transactions = description.execution.source_transactions;
        let execution = config.execution_settings();
        let definition = crate::graph::ContinuousQueryDefinition {
            graph_id: description.graph_id.clone(),
            id: config.id.clone(),
            query: config.query.clone(),
            language: match config.query_language {
                crate::config::QueryLanguage::Cypher => crate::graph::GraphQueryLanguage::Cypher,
                crate::config::QueryLanguage::Gql => crate::graph::GraphQueryLanguage::Gql,
            },
            output_stream: description.output_stream.clone(),
            outbox_capacity: description.outbox_capacity,
        };
        anyhow::ensure!(
            definition.configuration_hash(&execution)? == description.configuration_hash,
            "query configuration differs from the query"
        );
        let registration = catalog
            .as_ref()
            .map(|catalog| {
                anyhow::ensure!(
                    catalog.graph_id() == description.graph_id,
                    "query result catalogue belongs to another graph"
                );
                catalog.configure_delivery(&config, default_dispatch_capacity)?;
                #[cfg(test)]
                catalog.configure_metrics(&config.id, self.metrics.clone())?;
                catalog.register_output(config.id.clone(), self.output.clone())
            })
            .transpose()?;
        Ok(Arc::new(Self {
            config,
            catalog,
            metrics: self.metrics.clone(),
            graph_progress: self.graph_progress.clone(),
            output: self.output.clone(),
            _registration: registration,
        }))
    }

    pub(crate) fn progress_metrics(
        &self,
        component: &crate::graph::ObservedComponent,
    ) -> anyhow::Result<Option<crate::metrics::QueryProgressMetricsSnapshot>> {
        match self.output.as_ref() {
            QueryApiOutput::Graph {
                reader, progress, ..
            } => {
                let description = reader.description();
                let Some(progress) = progress else {
                    return Ok(None);
                };
                let current = progress.snapshot();
                if !current.ready || current.failure.is_some() {
                    return Ok(None);
                }
                let cached = self.graph_progress.lock_checked("query metrics")?.clone();
                let Some(cached) = cached else {
                    return Ok(None);
                };
                let Some(input) = &cached.input else {
                    return Ok(None);
                };
                if input.reset_generation != current.reset_generation
                    || !input.ready
                    || input.failure.is_some()
                {
                    return Ok(None);
                }
                Ok(Some(crate::metrics::QueryProgressMetricsSnapshot {
                    query_id: self.config.id.clone(),
                    component_generation: component.generation.0,
                    component_operation: component.operation.0,
                    output_generation: cached.generation,
                    config_hash: description.configuration_hash,
                    persistent: cached.cursor.producer().persistent() && input.persistent,
                    input_sequences: input
                        .checkpoints
                        .iter()
                        .map(|(key, checkpoint)| (key.clone(), checkpoint.sequence))
                        .collect(),
                    output_sequence: cached.cursor.sequence(),
                }))
            }
            #[cfg(test)]
            QueryApiOutput::Local(output) => self.local_progress_metrics(output, component),
        }
    }

    #[cfg(test)]
    fn local_progress_metrics(
        &self,
        output: &LocalQueryOutput,
        component: &crate::graph::ObservedComponent,
    ) -> anyhow::Result<Option<crate::metrics::QueryProgressMetricsSnapshot>> {
        let Some(progress) = &output.progress else {
            return Ok(None);
        };
        let progress = progress.snapshot();
        if !progress.ready || progress.failure.is_some() {
            return Ok(None);
        }
        let snapshot = output.results.snapshot()?;
        if progress.reset_generation != snapshot.generation {
            return Ok(None);
        }
        Ok(Some(crate::metrics::QueryProgressMetricsSnapshot {
            query_id: self.config.id.clone(),
            component_generation: component.generation.0,
            component_operation: component.operation.0,
            output_generation: snapshot.generation,
            config_hash: output.config_hash,
            persistent: progress.persistent && self.is_persistent()?,
            input_sequences: progress
                .checkpoints
                .iter()
                .map(|(key, checkpoint)| (key.clone(), checkpoint.sequence))
                .collect(),
            output_sequence: snapshot.as_of_sequence,
        }))
    }

    pub(crate) async fn snapshot(&self, timeout: Duration) -> anyhow::Result<SnapshotResponse> {
        let snapshot = tokio::time::timeout(timeout, self.output.snapshot()).await??;
        self.metrics.record_snapshot_fetch();
        snapshot_response_parts(&self.config.id, &snapshot, self.output.configuration_hash())
    }

    pub(crate) async fn outbox(
        &self,
        after: u64,
        timeout: Duration,
    ) -> Result<OutboxResponse, FetchError> {
        match self.output.as_ref() {
            #[cfg(test)]
            QueryApiOutput::Local(output) => Self::local_outbox(output, after, timeout).await,
            QueryApiOutput::Graph { reader, .. } => {
                let description = reader.description();
                let read = async {
                    let (head, generation) = reader.query_head().await?;
                    if after == u64::MAX {
                        return Ok((head.sequence(), generation, Vec::new()));
                    }
                    let (replay, generation) =
                        reader.query_replay(&head.at_sequence(after)).await?;
                    Ok::<_, OutputReadError>((
                        replay.head().sequence(),
                        generation,
                        replay.into_envelopes(),
                    ))
                };
                let (head, generation, retained) = tokio::time::timeout(timeout, read)
                    .await
                    .map_err(|_| FetchError::TimedOut)?
                    .map_err(|error| match error {
                        OutputReadError::Gap {
                            requested,
                            oldest,
                            latest,
                        } => FetchError::OutboxGap(crate::query_results::OutboxGap {
                            requested,
                            earliest_available: oldest.unwrap_or(latest),
                            latest_sequence: latest,
                            config_hash: description.configuration_hash,
                        }),
                        error => {
                            log::error!("Cannot read query history: {error:#}");
                            FetchError::NotRunning {
                                status: crate::ComponentStatus::Error,
                            }
                        }
                    })?;
                outbox_response_parts(
                    &retained,
                    head,
                    generation,
                    description.configuration_hash,
                    after,
                )
            }
        }
    }

    #[cfg(test)]
    async fn local_outbox(
        output: &LocalQueryOutput,
        after: u64,
        timeout: Duration,
    ) -> Result<OutboxResponse, FetchError> {
        tokio::time::timeout(timeout, output.results.wait_ready())
            .await
            .map_err(|_| FetchError::TimedOut)?
            .map_err(|error| {
                log::error!("Query output is unavailable: {error:#}");
                FetchError::NotRunning {
                    status: crate::ComponentStatus::Error,
                }
            })?;
        let view = output.reader.query_view().map_err(|error| {
            log::error!("Cannot read query output: {error:#}");
            FetchError::NotRunning {
                status: crate::ComponentStatus::Error,
            }
        })?;
        outbox_response(&view, after)
    }

    pub(crate) fn is_persistent(&self) -> anyhow::Result<bool> {
        self.output.is_persistent()
    }

    pub(crate) async fn generation(&self) -> anyhow::Result<u64> {
        match self.output.as_ref() {
            #[cfg(test)]
            QueryApiOutput::Local(output) => Ok(output.results.snapshot()?.generation),
            QueryApiOutput::Graph { reader, .. } => {
                let observed = self
                    .graph_progress
                    .lock_checked("query metrics")?
                    .as_ref()
                    .map(|progress| progress.generation);
                match observed {
                    Some(generation) => Ok(generation),
                    None => Ok(reader.query_head().await?.1),
                }
            }
        }
    }

    pub(crate) async fn validate_subscription(
        &self,
        head: &crate::graph::query::catalog::QuerySubscriptionHead,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.output.same_owner(&head.output),
            "query output owner changed; recreate the subscription"
        );
        let (_, generation, incarnation) = self.output.head().await?;
        anyhow::ensure!(
            generation == head.generation
                && incarnation == head.incarnation
                && self.output.configuration_hash() == head.config_hash,
            "query output generation changed; recreate the subscription"
        );
        Ok(())
    }
}

impl QueryApiOutput {
    pub(in crate::graph) fn same_owner(&self, other: &Self) -> bool {
        match (self, other) {
            #[cfg(test)]
            (Self::Local(left), Self::Local(right)) => left.results.same_owner(&right.results),
            (Self::Graph { reader: left, .. }, Self::Graph { reader: right, .. }) => {
                Arc::ptr_eq(left, right)
            }
            #[cfg(test)]
            _ => false,
        }
    }

    pub(in crate::graph) fn configuration_hash(&self) -> u64 {
        match self {
            #[cfg(test)]
            Self::Local(output) => output.config_hash,
            Self::Graph { reader, .. } => reader.description().configuration_hash,
        }
    }

    pub(in crate::graph) async fn wait_ready(&self) -> anyhow::Result<()> {
        match self {
            #[cfg(test)]
            Self::Local(output) => {
                if let Some(progress) = &output.progress {
                    progress.wait_ready().await?;
                }
                output.results.wait_ready().await?;
            }
            Self::Graph {
                reader, progress, ..
            } => {
                if let Some(progress) = progress {
                    progress.wait_ready().await?;
                }
                reader.query_head().await?;
            }
        }
        Ok(())
    }

    pub(in crate::graph) async fn head(&self) -> anyhow::Result<(u64, u64, Option<uuid::Uuid>)> {
        match self {
            #[cfg(test)]
            Self::Local(output) => {
                let head = output.results.head()?;
                anyhow::ensure!(head.ready, "query output is not ready for subscriptions");
                Ok((
                    head.sequence,
                    head.generation,
                    *output.incarnation.read_checked("query output identity")?,
                ))
            }
            Self::Graph { reader, .. } => {
                let (cursor, generation) = reader.query_head().await?;
                Ok((
                    cursor.sequence(),
                    generation,
                    (!cursor.producer().persistent()).then_some(cursor.producer().incarnation()),
                ))
            }
        }
    }

    #[cfg(test)]
    pub(in crate::graph) async fn view(&self) -> anyhow::Result<QueryOutputView> {
        match self {
            Self::Local(output) => Ok(output.reader.query_view()?),
            Self::Graph { reader, .. } => Ok(reader.query_view().await?.1),
        }
    }

    pub(in crate::graph) async fn snapshot(&self) -> anyhow::Result<QueryResultSnapshot> {
        match self {
            #[cfg(test)]
            Self::Local(output) => {
                output.results.wait_ready().await?;
                Ok(output.reader.query_view()?.snapshot)
            }
            Self::Graph { reader, .. } => {
                let (snapshot, generation) = reader.query_snapshot().await?;
                let description = reader.description();
                Ok(QueryResultSnapshot {
                    projector: ResultNodeProjector::try_new(
                        snapshot.dataset(),
                        description.execution.result.label.as_deref(),
                    )?,
                    as_of_sequence: snapshot.cursor().sequence(),
                    generation,
                    rows: snapshot.records().clone(),
                })
            }
        }
    }

    pub(in crate::graph) async fn replay(&self, after: u64) -> anyhow::Result<Vec<ChangeEnvelope>> {
        let replay = match self {
            #[cfg(test)]
            Self::Local(output) => {
                let (head, _) = output.reader.query_head()?;
                output.reader.query_replay(&head.at_sequence(after))?.0
            }
            Self::Graph { reader, .. } => {
                let (head, _) = reader.query_head().await?;
                reader.query_replay(&head.at_sequence(after)).await?.0
            }
        };
        Ok(replay.into_envelopes())
    }

    pub(in crate::graph) fn is_persistent(&self) -> anyhow::Result<bool> {
        match self {
            #[cfg(test)]
            QueryApiOutput::Local(output) => output
                .output_persistence
                .read_checked("query persistence observation")?
                .ok_or_else(|| anyhow::anyhow!("query output persistence is not yet known")),
            QueryApiOutput::Graph { reader, .. } => Ok(!reader.description().volatile),
        }
    }
}

pub(in crate::graph) fn snapshot_response_parts(
    query_id: &ComponentId,
    snapshot: &QueryResultSnapshot,
    config_hash: u64,
) -> anyhow::Result<SnapshotResponse> {
    if snapshot.rows.is_empty() {
        return Ok(
            SnapshotResponse::new(im::HashMap::new(), snapshot.as_of_sequence, config_hash)
                .with_output_generation(snapshot.generation),
        );
    }
    let envelope = QueryChangeCodec::snapshot_envelope(
        &snapshot.projector,
        query_id,
        snapshot,
        &ComponentId::derive_owned(&query_id.clone(), "snapshot-bridge")?,
        SystemMetadata::new(
            StreamId::try_new("snapshot-bridge/out")?,
            snapshot.as_of_sequence,
        ),
    )?;
    let result = QueryChangeCodec::to_query_result(&envelope)?;
    let mut rows = im::HashMap::new();
    for row in result.results {
        match row {
            ResultDiff::Add {
                data,
                row_signature,
            } => {
                rows.insert(row_signature, data);
            }
            _ => anyhow::bail!("snapshot codec produced a non-add row"),
        }
    }
    Ok(
        SnapshotResponse::new(rows, snapshot.as_of_sequence, config_hash)
            .with_output_generation(snapshot.generation),
    )
}

#[cfg(test)]
pub(in crate::graph) fn outbox_response(
    view: &QueryOutputView,
    after: u64,
) -> std::result::Result<OutboxResponse, FetchError> {
    outbox_response_parts(
        &view.retained,
        view.snapshot.as_of_sequence,
        view.snapshot.generation,
        view.config_hash,
        after,
    )
}

fn outbox_response_parts(
    retained: &[ChangeEnvelope],
    latest_sequence: u64,
    generation: u64,
    config_hash: u64,
    after: u64,
) -> std::result::Result<OutboxResponse, FetchError> {
    if after == u64::MAX {
        return Ok(OutboxResponse {
            results: Vec::new(),
            latest_sequence,
            config_hash,
            output_generation: generation,
        });
    }
    let oldest = retained
        .first()
        .map(|event| event.system().sequence())
        .unwrap_or(latest_sequence);
    if after > latest_sequence
        || after < latest_sequence && (retained.is_empty() || after < oldest.saturating_sub(1))
    {
        return Err(FetchError::OutboxGap(OutboxGap {
            requested: after,
            earliest_available: oldest,
            latest_sequence,
            config_hash,
        }));
    }
    let results = retained
        .iter()
        .filter(|event| event.system().sequence() > after)
        .map(|event| {
            QueryChangeCodec::to_query_result(event)
                .map(Arc::new)
                .map_err(|error| {
                    log::error!("Cannot decode query history: {error}");
                    FetchError::NotRunning {
                        status: ComponentStatus::Error,
                    }
                })
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(OutboxResponse {
        results,
        latest_sequence,
        config_hash,
        output_generation: generation,
    })
}
