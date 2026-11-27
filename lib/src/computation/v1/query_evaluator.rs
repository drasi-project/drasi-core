// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The in-process continuous query evaluator used by DrasiLib's own unit tests.
//! Hosts run queries through the query plugin (`drasi.query/continuous`).

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, RwLock,
    },
};

use anyhow::Context;
use async_trait::async_trait;
use bytes::Bytes;
use chrono::Utc;
use drasi_core::{
    computation::{ComputationIndexProvider, ComputationQuery},
    interface::{IndexError, SourceCheckpoint},
};
use drasi_query_common::{
    parser, query_builder, FutureWakeup, QueryExecutionSettingsExt, QueryOperation,
};

use crate::{
    observability::{ComponentObservations, QueryProcessingPhase},
    profiling::{timestamp_ns, ProfilingMetadata},
};
use drasi_query_common::QueryOutputOwner;

use super::QueryExecutionSettings;
use super::{
    ComponentCreationError, ComponentDescriptor, ComponentFactory, ComputationBootstrapProvider,
    ComputationComponent, ConstructedComponent, EnvelopeCodec, GraphChangeCodec,
    ImplementationIdentity, InputEnvelope, OutputEnvelope, PortId, QueryChangeCodec, QueryOptions,
    QueryOutputMetadata, QueryPublicationMode, QueryRecoveryError, QueryRecoveryPolicy, StreamId,
    SystemMetadata, Transformer, WakeupSource,
};
use super::{QuerySourceProgress, SourceProgressSnapshot};

use super::query::*;

pub(crate) const QUERY_CONFIGURATION: &str = "\0computation:query-configuration:v1";
const BOOTSTRAP: &str = "\0computation:query-bootstrap:v1";
pub(crate) use drasi_query_common::query_reset_key;
use drasi_query_common::{QueryPublicationCheckpoint, PENDING_QUERY_OUTPUT as PENDING_OUTPUT};

#[path = "query_delivery.rs"]
mod delivery;
#[path = "query_recovery.rs"]
mod recovery;

struct ProcessingGuard {
    failure: Arc<AtomicBool>,
    complete: bool,
    progress: Option<Arc<QuerySourceProgress>>,
}
impl Drop for ProcessingGuard {
    fn drop(&mut self) {
        if !self.complete {
            self.failure.store(true, Ordering::Release);
            if let Some(progress) = &self.progress {
                progress.fail();
            }
        }
    }
}

use crate::metrics::query_metrics::QueryOperationTimer as TransactionTimer;

struct InputProgress {
    graph: super::producer_progress::GraphInputProgress,
    input_origin: drasi_computation_contracts::QueryInputOrigin,
    profiling: Option<ProfilingMetadata>,
}

impl std::ops::Deref for InputProgress {
    type Target = super::producer_progress::GraphInputProgress;
    fn deref(&self) -> &Self::Target {
        &self.graph
    }
}

impl std::ops::DerefMut for InputProgress {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.graph
    }
}

fn input_progress(input: &super::ChangeEnvelope) -> anyhow::Result<InputProgress> {
    let raw = GraphChangeCodec::source_metadata(input)?;
    let input_origin = raw
        .as_ref()
        .map(|metadata| {
            drasi_computation_contracts::QueryInputOrigin::Source(metadata.source_id.clone())
        })
        .unwrap_or_else(|| {
            drasi_computation_contracts::QueryInputOrigin::Stream(input.system().stream().clone())
        });
    Ok(InputProgress {
        graph: super::producer_progress::GraphInputProgress::for_query(input, None)?,
        input_origin,
        profiling: raw.and_then(|metadata| metadata.profiling),
    })
}

fn validate_watermarks(
    watermarks: &[super::BootstrapWatermark],
    persistent: bool,
) -> anyhow::Result<()> {
    let mut sources = std::collections::BTreeSet::new();
    for watermark in watermarks {
        watermark.validate()?;
        anyhow::ensure!(
            !persistent
                || watermark
                    .producer
                    .as_ref()
                    .is_none_or(super::GraphProducerIdentity::persistent),
            "persistent query cannot bootstrap from a volatile output"
        );
        if !sources.insert(progress_key(
            &watermark.stream,
            watermark.source_id.as_ref(),
        )) {
            anyhow::bail!("bootstrap contains duplicate source watermarks");
        }
    }
    Ok(())
}

pub struct ContinuousQueryTransformer {
    definition: ContinuousQueryDefinition,
    projector: super::ResultNodeProjector,
    descriptor: ComponentDescriptor,
    provider: Arc<dyn ComputationIndexProvider>,
    query: Option<ComputationQuery>,
    recovery_contract: super::ComponentRecovery,
    results: QueryOutputOwner,
    output_reader: Arc<super::query_output::QueryOutputProvider>,
    codec: EnvelopeCodec,
    failure: Arc<AtomicBool>,
    options: QueryOptions,
    bootstrap: Option<Arc<dyn ComputationBootstrapProvider>>,
    bootstrap_complete: AtomicBool,
    watermarks: Mutex<HashMap<drasi_core::interface::CheckpointKey, u64>>,
    input_producers:
        Mutex<HashMap<drasi_core::interface::CheckpointKey, super::GraphProducerIdentity>>,
    input_scopes: Option<drasi_query_common::QueryInputScopes>,
    source_progress: Option<Arc<QuerySourceProgress>>,
    execution: QueryExecutionSettings,
    middleware: Option<Arc<drasi_core::middleware::MiddlewareTypeRegistry>>,
    registration: Option<super::query_catalog::QueryRegistration>,
    catalog: Option<super::QueryResultsCatalog>,
    api_configuration: Option<crate::config::ResolvedQueryConfig>,
    api_view: std::sync::OnceLock<Arc<super::QueryApi>>,
    metrics: Option<Arc<crate::metrics::QueryOutputMetrics>>,
    reset_configuration: bool,
    output_persistent: bool,
    checkpoint_view: Arc<RwLock<Option<Arc<dyn drasi_core::interface::CheckpointStore>>>>,
    output_persistence_view: Arc<RwLock<Option<bool>>>,
    publication_identity: Arc<RwLock<Option<uuid::Uuid>>>,
    recovery_scope: Arc<str>,
    default_dispatch_capacity: usize,
    declaration: Option<Arc<super::query_configuration::QueryDeclaration>>,
    scheduling: Option<Arc<super::QuerySchedulingResource>>,
    draining_futures: bool,
    processing_context: crate::observability::ExecutionContext,
    #[cfg(feature = "test-support")]
    test_session: Option<crate::test_support::QueryTestSession>,
    #[cfg(feature = "test-support")]
    test_observer: Option<Arc<dyn super::PublicationObserver>>,
    delivery_tracking: bool,
    pending_output: VecDeque<super::ChangeEnvelope>,
    pending_input_replay: VecDeque<super::ChangeEnvelope>,
    replay_pending: Arc<AtomicBool>,
    delivery_changed: Arc<tokio::sync::Notify>,
    delivery_sequence: Arc<AtomicU64>,
    delivered_output: AtomicU64,
    output_binding_state: Option<Arc<super::output_bindings::OutputBindingState>>,
    output_bindings: super::OutputBindings,
    bootstrap_ports: super::BootstrapPorts,
    control: Option<super::ComponentControl>,
    snapshot_server: Arc<super::BootstrapSnapshotServer>,
    /// `bootstrap` is the graph-edge provider selected at the last start.
    graph_bootstrap: bool,
    /// Provider supplied at construction for inputs without bootstrap edges.
    resource_bootstrap: Option<Arc<dyn ComputationBootstrapProvider>>,
    local_seed: bool,
}

impl ContinuousQueryTransformer {
    pub async fn new(
        definition: ContinuousQueryDefinition,
        provider: Arc<dyn ComputationIndexProvider>,
    ) -> anyhow::Result<Self> {
        Self::new_with_options(definition, provider, QueryOptions::default()).await
    }

    pub async fn new_with_options(
        definition: ContinuousQueryDefinition,
        provider: Arc<dyn ComputationIndexProvider>,
        options: QueryOptions,
    ) -> anyhow::Result<Self> {
        Self::new_configured(
            definition,
            provider,
            options,
            QueryExecutionSettings::default(),
            None,
        )
        .await
    }

    pub async fn new_configured(
        definition: ContinuousQueryDefinition,
        provider: Arc<dyn ComputationIndexProvider>,
        options: QueryOptions,
        execution: QueryExecutionSettings,
        middleware: Option<Arc<drasi_core::middleware::MiddlewareTypeRegistry>>,
    ) -> anyhow::Result<Self> {
        Self::construct(definition, provider, options, execution, middleware, false).await
    }
    async fn construct(
        definition: ContinuousQueryDefinition,
        provider: Arc<dyn ComputationIndexProvider>,
        options: QueryOptions,
        execution: QueryExecutionSettings,
        middleware: Option<Arc<drasi_core::middleware::MiddlewareTypeRegistry>>,
        defer_build: bool,
    ) -> anyhow::Result<Self> {
        execution.validate(middleware.as_deref())?;
        anyhow::ensure!(
            execution.source_transactions.is_none()
                || options.publication == QueryPublicationMode::Atomic,
            "complete source transactions require atomic publication"
        );
        if !execution.middleware.is_empty() && middleware.is_none() {
            anyhow::bail!("query middleware requires a registered middleware resource");
        }
        let (parser, _) = parser(definition.language);
        parser.parse(&definition.query)?;
        let mut codec =
            EnvelopeCodec::new(NonZeroUsize::new(64 * 1024 * 1024).expect("storage limit"));
        codec.register_schema(QueryChangeCodec::schema())?;
        let projector = definition.projector(&definition.graph_id, &execution)?;
        let results = QueryOutputOwner::new(definition.outbox_capacity, projector.clone());
        let output_reader =
            super::query_output::QueryOutputProvider::new(&results, &definition.output_stream);
        let mut instance = Self {
            snapshot_server: super::BootstrapSnapshotServer::new(
                output_reader.clone(),
                Some(output_reader.clone()),
            ),
            output_reader,
            descriptor: definition.descriptor(),
            recovery_scope: Arc::from(definition.graph_id.as_str()),
            default_dispatch_capacity: 1_000,
            declaration: None,
            definition,
            projector,
            provider,
            query: None,
            recovery_contract: super::ComponentRecovery::default(),
            results,
            codec,
            failure: Arc::new(AtomicBool::new(false)),
            options,
            bootstrap: None,
            bootstrap_complete: AtomicBool::new(false),
            watermarks: Mutex::new(HashMap::new()),
            input_producers: Mutex::new(HashMap::new()),
            input_scopes: None,
            source_progress: None,
            execution,
            middleware,
            registration: None,
            catalog: None,
            api_configuration: None,
            api_view: std::sync::OnceLock::new(),
            metrics: Some(Arc::new(crate::metrics::QueryOutputMetrics::new())),
            reset_configuration: false,
            output_persistent: false,
            checkpoint_view: Arc::new(RwLock::new(None)),
            output_persistence_view: Arc::new(RwLock::new(None)),
            publication_identity: Arc::new(RwLock::new(Some(uuid::Uuid::new_v4()))),
            scheduling: None,
            draining_futures: false,
            processing_context: Default::default(),
            #[cfg(feature = "test-support")]
            test_session: None,
            #[cfg(feature = "test-support")]
            test_observer: None,
            delivery_tracking: false,
            pending_output: VecDeque::new(),
            pending_input_replay: VecDeque::new(),
            replay_pending: Arc::new(AtomicBool::new(false)),
            delivery_changed: Arc::new(tokio::sync::Notify::new()),
            delivery_sequence: Arc::new(AtomicU64::new(0)),
            delivered_output: AtomicU64::new(0),
            output_binding_state: None,
            output_bindings: super::OutputBindings::default(),
            bootstrap_ports: super::BootstrapPorts::default(),
            control: None,
            graph_bootstrap: false,
            resource_bootstrap: None,
            local_seed: false,
        };
        if !defer_build {
            instance.build().await?;
        }
        Ok(instance)
    }

    pub fn results(&self) -> QueryResults {
        self.results.reader()
    }

    #[cfg(test)]
    pub(super) fn output_owner(&self) -> QueryOutputOwner {
        self.results.clone()
    }

    /// Bind identity to an enclosing instance/storage scope before registration
    /// or activation. Factories supply their construction scope automatically;
    /// standalone queries otherwise use their definition's graph scope.
    pub fn with_recovery_scope(mut self, scope: impl Into<Arc<str>>) -> anyhow::Result<Self> {
        let scope = scope.into();
        super::data::validate_identifier("query construction scope", &scope)?;
        {
            let state = self
                .results
                .state
                .read()
                .map_err(|_| anyhow::anyhow!("query output state poisoned"))?;
            if self.registration.is_some()
                || state.recovery_ready
                || state.sequence != 0
                || !state.rows.is_empty()
                || self.failure.load(Ordering::Acquire)
            {
                anyhow::bail!(
                    "query recovery scope must be selected before registration or activation"
                );
            }
        }
        self.recovery_scope = scope;
        self.projector = super::ResultNodeProjector::try_new(
            &super::output_identity::dataset_namespace(
                &self.recovery_scope,
                &self.definition.graph_id,
                &self.definition.id,
                &PortId::try_new("out")?,
            )?,
            Some(self.projector.label()),
        )?;
        let identity = self.recovery_identity()?;
        let mut state = self
            .results
            .state
            .write()
            .map_err(|_| anyhow::anyhow!("query output state poisoned"))?;
        state.projector = self.projector.clone();
        state.identity = Some(identity);
        drop(state);
        Ok(self)
    }

    pub fn with_result_catalog(
        mut self,
        catalog: &super::QueryResultsCatalog,
    ) -> anyhow::Result<Self> {
        self.api_view.take();
        if catalog.graph_id() != self.definition.graph_id {
            anyhow::bail!("query catalogue belongs to another graph");
        }
        let configuration = self.api_configuration()?;
        let hash = self.definition.configuration_hash(&self.execution)?;
        catalog.configure_delivery(
            &configuration,
            self.metrics.clone().expect("query metrics"),
            self.default_dispatch_capacity,
        )?;
        self.delivery_sequence = catalog.transport_sequence(&self.definition.output_stream)?;
        if let Some(metrics) = catalog.configured_metrics(&self.definition.id)? {
            self.metrics = Some(metrics);
        }
        self.registration = Some(catalog.register(
            self.definition.id.clone(),
            self.output_reader.clone(),
            self.source_progress.clone(),
            hash,
            self.publication_identity.clone(),
            self.checkpoint_view.clone(),
            self.output_persistence_view.clone(),
        )?);
        self.catalog = Some(catalog.clone());
        Ok(self)
    }

    pub fn with_query_configuration(
        mut self,
        configuration: crate::config::AssignedQueryConfig,
    ) -> anyhow::Result<Self> {
        self.api_view.take();
        anyhow::ensure!(
            configuration.id == self.definition.id
                && configuration.query == self.definition.query
                && configuration.outbox_capacity.clamp(1, 1_000_000)
                    == self.definition.outbox_capacity.get()
                && matches!(
                    (&configuration.query_language, self.definition.language),
                    (
                        crate::config::QueryLanguage::Cypher,
                        ComputationQueryLanguage::Cypher
                    ) | (
                        crate::config::QueryLanguage::GQL,
                        ComputationQueryLanguage::Gql
                    )
                )
                && serde_json::to_value(QueryExecutionSettings::from_configuration(
                    &configuration
                )?)? == serde_json::to_value(&self.execution)?,
            "query API configuration does not describe the executing query"
        );
        self.api_configuration = Some(configuration.into_resolved()?);
        Ok(self)
    }

    fn api_configuration(&self) -> anyhow::Result<crate::config::ResolvedQueryConfig> {
        match self.api_configuration.clone() {
            Some(configuration) => Ok(configuration),
            None => super::query_configuration::query_configuration(
                &self.execution,
                &self.definition,
                self.bootstrap.is_some(),
                self.options.recovery,
            ),
        }
    }

    /// Bootstrap from bound bootstrap edges when there are any. A provider
    /// supplied at construction serves the inputs that have no bootstrap
    /// edge; both are merged into one bootstrap.
    fn select_graph_bootstrap(&mut self) -> anyhow::Result<()> {
        let bound = !self.bootstrap_ports.inputs().is_empty();
        if self.graph_bootstrap {
            self.bootstrap = self.resource_bootstrap.clone();
            self.graph_bootstrap = false;
            self.api_view.take();
        }
        if !bound {
            return Ok(());
        }
        let control = self.control.clone().ok_or_else(|| {
            anyhow::anyhow!(
                "query {} bootstraps from edges without control",
                self.definition.id
            )
        })?;
        // Even a directly constructed persistent query (no external progress
        // resource) must resume from its recovered, committed input positions.
        if self.source_progress.is_none() && !self.provider.is_volatile() {
            self.source_progress = Some(Arc::new(QuerySourceProgress::new(
                self.definition.graph_id.as_str(),
                self.definition.id.clone(),
            )?));
        }
        // Every producer is asked for only the labels this query reads.
        let edges = super::PipeBootstrapProvider::new_with_labels(
            self.definition.graph_id.as_str(),
            self.bootstrap_ports.clone(),
            control,
            self.source_progress.clone(),
            super::query_configuration::bootstrap_labels(&self.execution, &self.definition)?,
        )?;
        if self.bootstrap_complete.load(Ordering::Acquire) {
            edges.mark_completed();
        }
        let provider: Arc<dyn ComputationBootstrapProvider> = match &self.resource_bootstrap {
            None => edges,
            Some(resource) => Arc::new(super::CompositeBootstrapProvider::new(
                self.recovery_scope.to_string(),
                self.definition.graph_id.clone(),
                self.definition.id.clone(),
                vec![
                    (super::ResourceId::try_new("inputs")?, resource.clone()),
                    (super::ResourceId::try_new("bootstrap-edges")?, edges),
                ],
            )?),
        };
        self.bootstrap = Some(provider);
        self.graph_bootstrap = true;
        self.api_view.take();
        Ok(())
    }

    /// Use one component-wide seed instead of asking the connected inputs for state.
    pub fn with_bootstrap(mut self, provider: Arc<dyn ComputationBootstrapProvider>) -> Self {
        self.local_seed = true;
        self.with_input_bootstrap_resource(provider)
    }

    fn with_input_bootstrap_resource(
        mut self,
        provider: Arc<dyn ComputationBootstrapProvider>,
    ) -> Self {
        self.api_view.take();
        self.resource_bootstrap = Some(provider.clone());
        self.bootstrap = Some(provider);
        self
    }

    pub fn with_source_progress(
        mut self,
        progress: Arc<QuerySourceProgress>,
    ) -> anyhow::Result<Self> {
        self.api_view.take();
        anyhow::ensure!(
            !progress.replay_only(),
            "query cannot own middleware's replay-only source progress"
        );
        if progress.graph_id() != self.definition.graph_id
            || progress.query_id() != &self.definition.id
        {
            anyhow::bail!("source progress belongs to another graph/query");
        }
        self.source_progress = Some(progress);
        Ok(self)
    }

    async fn publish_source_progress(&self, ready: bool) -> anyhow::Result<()> {
        let Some(progress) = &self.source_progress else {
            return Ok(());
        };
        let mut checkpoints = BTreeMap::new();
        let mut transport_sequences = BTreeMap::new();
        let store = self.query()?.resources().checkpoint_store();
        let persistent =
            store.is_some_and(|store| store.is_persistent()) && !self.provider.is_volatile();
        if let Some(store) = store {
            for (key, checkpoint) in store.read_all_checkpoints().await? {
                if key.is_progress() {
                    checkpoints.insert(progress_identity(&key)?, checkpoint);
                } else if key
                    .associated_checkpoint(super::producer_progress::INPUT_TRANSPORT_PREFIX)
                    .is_some()
                {
                    transport_sequences.insert(
                        super::producer_progress::transport_identity(&key, &checkpoint)?,
                        checkpoint.sequence,
                    );
                }
            }
        } else {
            let previous = progress.snapshot();
            let same_generation = previous.reset_generation == self.results.snapshot()?.generation;
            for (key, sequence) in self
                .watermarks
                .lock()
                .map_err(|_| anyhow::anyhow!("watermarks poisoned"))?
                .iter()
            {
                let key = progress_identity(key)?;
                let position = previous
                    .checkpoints
                    .get(&key)
                    .filter(|saved| saved.sequence == *sequence)
                    .and_then(|saved| saved.source_position.clone());
                checkpoints.insert(key, SourceCheckpoint::new(*sequence, position));
            }
            if same_generation && !checkpoints.is_empty() {
                transport_sequences = previous.transport_sequences.clone();
            }
        }
        progress.publish(SourceProgressSnapshot {
            ready,
            admitting: ready,
            recovered: true,
            bootstrap_complete: self.bootstrap_complete.load(Ordering::Acquire),
            persistent,
            reset_generation: self.results.snapshot()?.generation,
            checkpoints,
            transport_sequences,
            failure: None,
        });
        Ok(())
    }

    async fn build(&mut self) -> anyhow::Result<()> {
        *self
            .output_persistence_view
            .write()
            .map_err(|_| anyhow::anyhow!("query output persistence view poisoned"))? = None;
        let resources = self
            .provider
            .create_indexes(&self.definition.graph_id, &self.definition.id)
            .await?;
        self.output_persistent = !self.provider.is_volatile()
            && resources
                .checkpoint_store()
                .is_some_and(|store| store.is_persistent())
            && resources.outbox_writer().is_some()
            && resources.live_results_writer().is_some();
        {
            let mut identity = self
                .publication_identity
                .write()
                .map_err(|_| anyhow::anyhow!("query output identity poisoned"))?;
            if self.output_persistent {
                *identity = None;
            } else if identity.is_none() {
                *identity = Some(uuid::Uuid::new_v4());
            }
        }
        if self.execution.source_transactions.is_some()
            || (!self.provider.is_volatile()
                && self.options.publication == QueryPublicationMode::Atomic)
        {
            resources.atomic_result_transaction()?;
        }
        let recovery_contract = if self.options.publication == QueryPublicationMode::Atomic
            && resources.atomic_result_transaction().is_ok()
        {
            super::ComponentRecovery::transactional(&resources)?
        } else {
            super::ComponentRecovery::default()
        };
        if !self.provider.is_volatile() && !self.output_persistent {
            anyhow::bail!(
                "persistent query recovery requires persistent checkpoint, outbox and live-result resources"
            );
        }
        let builder = query_builder(
            &self.definition.query,
            self.definition.language,
            &self.execution,
            self.middleware.clone(),
        )?;
        let query = ComputationQuery::try_build(builder, resources).await?;
        let checkpoint = query.resources().checkpoint_store().cloned();
        self.query = Some(query);
        self.bind_query_observer(crate::observability::QueryPhase::Bootstrap, false)?;
        *self
            .checkpoint_view
            .write()
            .map_err(|_| anyhow::anyhow!("query checkpoint view poisoned"))? = checkpoint;
        self.recovery_contract = recovery_contract;
        self.configure_output_binding_state();
        self.results
            .state
            .write()
            .map_err(|_| anyhow::anyhow!("query output state poisoned"))?
            .identity = Some(self.recovery_identity()?);
        *self
            .output_persistence_view
            .write()
            .map_err(|_| anyhow::anyhow!("query output persistence view poisoned"))? =
            Some(self.output_persistent);
        Ok(())
    }

    fn bind_query_observer(
        &mut self,
        phase: crate::observability::QueryPhase,
        detail: bool,
    ) -> anyhow::Result<()> {
        let observer = match crate::observability::ComponentObservations::current() {
            Some(owner) => {
                owner.bind_query_metrics()?;
                owner.query_observer_for(phase, detail)
            }
            None => None,
        };
        self.query
            .as_mut()
            .expect("constructed query")
            .set_observer(observer)?;
        Ok(())
    }

    fn release_query(&mut self) -> anyhow::Result<()> {
        *self
            .checkpoint_view
            .write()
            .map_err(|_| anyhow::anyhow!("query checkpoint view poisoned"))? = None;
        *self
            .output_persistence_view
            .write()
            .map_err(|_| anyhow::anyhow!("query output persistence view poisoned"))? = None;
        self.query = None;
        Ok(())
    }

    fn query(&self) -> anyhow::Result<&ComputationQuery> {
        self.query
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("query requires reconstruction"))
    }

    fn recovery_identity(&self) -> anyhow::Result<super::QueryRecoveryIdentity> {
        Ok(super::QueryRecoveryIdentity::try_new(
            self.definition.graph_id.clone(),
            self.definition.id.clone(),
            self.definition.configuration_hash(&self.execution)?,
            *self
                .publication_identity
                .read()
                .map_err(|_| anyhow::anyhow!("query output identity poisoned"))?,
        )?
        .with_construction_scope(&self.recovery_scope)?)
    }

    fn stamp_output_identity(&self, output: &mut super::ChangeEnvelope) -> anyhow::Result<()> {
        self.results.stamp(output, &self.definition.id)
    }

    async fn recover(&self) -> anyhow::Result<()> {
        let query = self.query()?;
        let Some(checkpoint) = query.resources().checkpoint_store() else {
            return Ok(());
        };
        if self.output_persistent {
            self.load_delivery_bindings().await?;
        }
        if let Some(marker) = checkpoint
            .read_checkpoint(&drasi_core::interface::CheckpointKey::Metadata(
                BOOTSTRAP.to_owned(),
            ))
            .await?
        {
            if marker.sequence > 1 || marker.source_position.is_some() {
                return Err(
                    QueryRecoveryError::Inconsistent("invalid bootstrap marker".into()).into(),
                );
            }
            if marker.sequence == 0 {
                return Err(QueryRecoveryError::IncompleteBootstrap.into());
            }
            self.bootstrap_complete.store(true, Ordering::Release);
        }
        if QueryPublicationCheckpoint::is_incomplete(
            checkpoint
                .read_checkpoint(&drasi_core::interface::CheckpointKey::Metadata(
                    PENDING_OUTPUT.to_owned(),
                ))
                .await?
                .as_ref(),
        ) {
            return Err(QueryRecoveryError::PendingPublication.into());
        }
        let reset = self.read_reset_marker().await?;
        if reset.as_ref().is_some_and(|marker| marker.in_progress) {
            return Err(QueryRecoveryError::IncompleteReset.into());
        }
        let generation = checkpoint
            .read_output_generation(&self.output_key())
            .await?
            .unwrap_or(0)
            .max(reset.as_ref().map_or(0, |marker| marker.generation));
        let configuration = self.definition.configuration_bytes(&self.execution)?;
        let stored = checkpoint
            .read_checkpoint(&drasi_core::interface::CheckpointKey::Metadata(
                QUERY_CONFIGURATION.to_owned(),
            ))
            .await
            .with_context(|| {
                format!("query {} cannot read its configuration", self.definition.id)
            })?;
        let configuration_missing = stored.is_none();
        if let Some(stored) = stored {
            if stored.sequence != 1 {
                return Err(QueryRecoveryError::Inconsistent(
                    "unsupported query configuration record".into(),
                )
                .into());
            }
            if stored.source_position.as_ref() != Some(&configuration) {
                return Err(QueryRecoveryError::ConfigurationChanged.into());
            }
        }
        if !self.output_persistent {
            if configuration_missing {
                self.write_configuration(&configuration).await?;
            }
            *self
                .watermarks
                .lock()
                .map_err(|_| anyhow::anyhow!("watermarks poisoned"))? = checkpoint
                .read_all_checkpoints()
                .await?
                .into_iter()
                .filter(|(key, _)| key.is_progress())
                .map(|(key, checkpoint)| (key, checkpoint.sequence))
                .collect();
            return Ok(());
        }
        let sequence = checkpoint.read_result_sequence(&self.output_key()).await?;
        let outbox = query
            .resources()
            .outbox_writer()
            .ok_or_else(|| anyhow::anyhow!("missing output store"))?
            .read_from(&self.output_key(), 0)
            .await?;
        let live = query
            .resources()
            .live_results_writer()
            .ok_or_else(|| anyhow::anyhow!("missing live-result store"))?
            .read_snapshot(&self.definition.id)
            .await?;
        if sequence.is_none() && (!outbox.is_empty() || !live.is_empty()) {
            return Err(QueryRecoveryError::Inconsistent(
                "state exists without a committed sequence".into(),
            )
            .into());
        }
        let sequence = sequence.unwrap_or(0);
        let baseline = outbox.is_empty()
            && reset
                .as_ref()
                .is_some_and(|marker| !marker.in_progress && marker.sequence == sequence);
        let mut rows = im::HashMap::new();
        for (signature, bytes) in live {
            let row =
                QueryChangeCodec::restore_live_row(&self.projector, signature, Bytes::from(bytes))
                    .with_context(|| {
                        QueryRecoveryError::Inconsistent(format!(
                            "failed to deserialize durable live row {signature}"
                        ))
                    })?;
            rows.insert(row.identity().clone(), row);
        }
        let mut recovered = Vec::new();
        let identity = self.recovery_identity()?;
        for (position, bytes) in outbox {
            let envelope = self.codec.decode(&bytes).with_context(|| {
                QueryRecoveryError::Inconsistent(format!(
                    "failed to deserialize durable outbox entry {position}"
                ))
            })?;
            if envelope.system().sequence() != position {
                return Err(QueryRecoveryError::Inconsistent(
                    "retained output identity differs from the query".into(),
                )
                .into());
            }
            recovered.push(envelope);
        }
        let cursor = super::OutputCursor::try_new(
            identity.output_producer(self.definition.output_stream.clone(), generation)?,
            sequence,
        )?;
        drasi_query_common::validate_query_recovery(
            &cursor, &identity, generation, &rows, &recovered, baseline,
        )?;
        if configuration_missing {
            self.write_configuration(&configuration).await?;
        }
        self.results
            .state
            .write()
            .map_err(|_| anyhow::anyhow!("query output state poisoned"))?
            .hydrate(rows, sequence, recovered, generation, identity)?;
        let saved = checkpoint.read_all_checkpoints().await?;
        *self
            .watermarks
            .lock()
            .map_err(|_| anyhow::anyhow!("watermarks poisoned"))? = saved
            .into_iter()
            .filter(|(key, _)| key.is_progress())
            .map(|(key, checkpoint)| (key, checkpoint.sequence))
            .collect();
        Ok(())
    }

    async fn write_configuration(&self, configuration: &Bytes) -> anyhow::Result<()> {
        let query = self.query()?;
        let checkpoint = query
            .resources()
            .checkpoint_store()
            .ok_or_else(|| anyhow::anyhow!("missing query configuration store"))?;
        query
            .resource_transaction(|| async {
                checkpoint
                    .stage_checkpoint(
                        &drasi_core::interface::CheckpointKey::Metadata(
                            QUERY_CONFIGURATION.to_owned(),
                        ),
                        1,
                        Some(configuration),
                    )
                    .await
            })
            .await?;
        Ok(())
    }

    fn output_key(&self) -> drasi_core::interface::OutputPartition {
        drasi_core::interface::OutputPartition::Component(self.definition.id.clone())
    }

    async fn stage_output(&self, output: &super::ChangeEnvelope) -> Result<(), IndexError> {
        let query = self
            .query()
            .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
        let bytes = self.codec.encode(output).map_err(IndexError::other)?;
        let id = self.output_key();
        let resources = query.resources();
        let sequence = output.system().sequence();
        let retain_from = sequence
            .saturating_sub(self.definition.outbox_capacity.get() as u64)
            .saturating_add(1);
        if self.delivery_tracking
            && retain_from.saturating_sub(1) > self.delivered_output.load(Ordering::Acquire)
        {
            return Err(IndexError::Other(
                anyhow::anyhow!("query output retention cannot evict unconfirmed handoff")
                    .into_boxed_dyn_error(),
            ));
        }
        resources
            .outbox_writer()
            .ok_or(IndexError::NotSupported)?
            .append_and_trim(&id, sequence, &bytes, retain_from)
            .await?;
        self.stage_projection(output).await?;
        resources
            .checkpoint_store()
            .ok_or(IndexError::NotSupported)?
            .stage_result_sequence(&id, sequence)
            .await?;
        self.stage_delivery().await
    }

    async fn stage_projection(&self, output: &super::ChangeEnvelope) -> Result<(), IndexError> {
        let query = self
            .query()
            .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
        let mutations = QueryChangeCodec::live_row_mutations(&self.projector, output)?;
        query
            .resources()
            .live_results_writer()
            .ok_or(IndexError::NotSupported)?
            .apply_mutations(&self.definition.id, &mutations)
            .await
    }

    fn publish(
        &self,
        output: Option<super::ChangeEnvelope>,
    ) -> anyhow::Result<Vec<OutputEnvelope>> {
        match output {
            Some(output) => {
                self.results
                    .state
                    .write()
                    .map_err(|_| anyhow::anyhow!("query output state poisoned"))?
                    .apply(output.clone())?;
                self.results.notify.notify_waiters();
                if let Some(metrics) = &self.metrics {
                    metrics.record_seq_advance();
                }
                self.sync_metrics()?;
                let delivery = self.live_delivery(output)?;
                crate::observability::ComponentObservations::current_or_disabled()
                    .query_results(&delivery);
                Ok(vec![OutputEnvelope {
                    execution_context: crate::observability::ExecutionContext::current(),
                    port: PortId::try_new("out")?,
                    envelope: delivery,
                }])
            }
            None => Ok(Vec::new()),
        }
    }
    fn sync_metrics(&self) -> anyhow::Result<()> {
        let state = self
            .results
            .state
            .read()
            .map_err(|_| anyhow::anyhow!("query output state poisoned"))?;
        if let Some(metrics) = &self.metrics {
            metrics.update_outbox(
                state.outbox.len(),
                state
                    .outbox
                    .front()
                    .map_or(0, |output| output.system().sequence()),
                state.sequence,
            );
            metrics.record_live_results_count(state.rows.len());
        }
        let (outbox, live) = (state.outbox.len(), state.rows.len());
        let head = if state.ready {
            state
                .identity
                .as_ref()
                .map(|identity| crate::observability::QueryHead {
                    sequence: state.sequence,
                    epoch: crate::observability::QueryEpoch {
                        generation: state.generation,
                        config_hash: identity.configuration_hash(),
                        incarnation: identity.incarnation(),
                    },
                })
        } else {
            None
        };
        drop(state);
        crate::observability::ComponentObservations::current_or_disabled()
            .query_state(outbox, live);
        if let Some(entry) = self
            .catalog
            .as_ref()
            .map(|catalog| catalog.get(&self.definition.id))
            .transpose()?
            .flatten()
        {
            entry.telemetry.publish(head);
        }
        Ok(())
    }

    // The caller selects the input contract once; ordinary evaluation carries
    // neither grouped-transaction branches nor deadline checks through its hook.
    async fn process<const SOURCE_TRANSACTION: bool>(
        &self,
        input: InputEnvelope,
    ) -> anyhow::Result<Vec<OutputEnvelope>> {
        if self.failure.load(Ordering::Acquire) {
            anyhow::bail!("query processing is fenced pending recovery");
        }
        let query = self.query()?;
        let Some((progress, changes, reservations, transaction_deadline)) =
            ComponentObservations::current_or_disabled()
                .query_phase(QueryProcessingPhase::PrepareInput, async {
                    let ordering = input.envelope.system().ordering();
                    let prepared_input = drasi_query_common::prepare_query_input::<
                        SOURCE_TRANSACTION,
                    >(
                        &input.envelope, self.execution.source_transactions
                    )?;
                    let transaction_deadline = self
                        .execution
                        .source_transactions
                        .filter(|_| SOURCE_TRANSACTION)
                        .map(|limits| {
                            tokio::time::Instant::now()
                                .checked_add(limits.duration())
                                .ok_or(super::SourceTransactionError::InvalidDeadline)
                        })
                        .transpose()?;
                    let mut progress = input_progress(&input.envelope)?;
                    progress.graph = progress
                        .graph
                        .with_consumer_boundary(&input.envelope, self.source_progress.as_deref())?;
                    if let Some(source) = &prepared_input.source_id {
                        progress.input_origin =
                            drasi_computation_contracts::QueryInputOrigin::Source(source.clone());
                    }
                    let saved = if let Some(checkpoint) = query.resources().checkpoint_store() {
                        progress
                            .graph
                            .validate(
                                checkpoint.as_ref(),
                                !self.provider.is_volatile() && checkpoint.is_persistent(),
                            )
                            .await?
                    } else {
                        let watermarks = self
                            .watermarks
                            .lock()
                            .map_err(|_| anyhow::anyhow!("watermarks poisoned"))?;
                        let producers = self
                            .input_producers
                            .lock()
                            .map_err(|_| anyhow::anyhow!("input producer identities poisoned"))?;
                        progress.graph.validate_owner(
                            watermarks.get(&progress.graph.key).copied(),
                            producers.get(&progress.graph.key),
                        )?;
                        None
                    };
                    let watermark = self
                        .watermarks
                        .lock()
                        .map_err(|_| anyhow::anyhow!("watermarks poisoned"))?
                        .get(&progress.key)
                        .copied();
                    let duplicate = progress.graph.is_duplicate(
                        saved.as_ref(),
                        watermark,
                        self.source_progress.as_deref(),
                    )?;
                    if duplicate {
                        if let Some(checkpoint) = query.resources().checkpoint_store() {
                            if progress
                                .graph
                                .needs_transport_update(checkpoint.as_ref())
                                .await?
                            {
                                query
                                    .resource_transaction(|| async {
                                        progress.graph.stage_transport(checkpoint.as_ref()).await
                                    })
                                    .await?;
                                self.publish_source_progress(true).await?;
                            }
                        } else if let Some(owner) = &self.source_progress {
                            let mut snapshot = (*owner.snapshot()).clone();
                            progress
                                .graph
                                .record_transport(&mut snapshot.transport_sequences);
                            owner.publish(snapshot);
                        }
                        return Ok(None);
                    }
                    if query.resources().checkpoint_store().is_some() {
                        progress
                            .graph
                            .retain_valid_position(saved.as_ref(), &self.definition.id);
                    }
                    let changes = drasi_core::computation::QueryInputBatch::new(
                        prepared_input.into_changes(&input.envelope)?,
                        ordering,
                    )
                    .with_optional_input_scope(
                        drasi_query_common::query_input_scope(self.input_scopes.as_ref(), &input)?,
                    );
                    let reservations = if self.output_bindings.has_shared() {
                        Some(Box::pin(self.output_bindings.reserve()).await?)
                    } else {
                        None
                    };
                    self.begin_non_atomic().await?;
                    Ok::<_, anyhow::Error>(Some((
                        progress,
                        changes,
                        reservations,
                        transaction_deadline,
                    )))
                })
                .await?
        else {
            return Ok(Vec::new());
        };
        let prepared = Mutex::new(None);
        let operation = QueryOperation::from_metadata(
            &input.envelope,
            progress.input_origin.clone(),
            progress.profiling.clone(),
        );
        let hook = |results: Arc<[drasi_core::evaluation::context::QueryPartEvaluationContext]>| {
            let prepared = &prepared;
            let progress = &progress;
            let operation = &operation;
            ComponentObservations::current_or_disabled().query_phase(
                QueryProcessingPhase::PrepareOutput,
                async move {
                    let sequence = QueryOperation::output_sequence(
                        self.results.head().map_err(IndexError::other)?.sequence,
                        &results,
                    )
                    .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
                    let mut output = operation
                        .project(&self.definition, &self.projector, sequence, &results)
                        .map_err(IndexError::other)?;
                    if let Some(output) = &mut output {
                        self.stamp_output_identity(output)
                            .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
                    }
                    if transaction_deadline
                        .is_some_and(|deadline| tokio::time::Instant::now() >= deadline)
                    {
                        return Err(IndexError::other(super::SourceTransactionError::Deadline));
                    }
                    if let Some(checkpoint) = query.resources().checkpoint_store() {
                        progress.graph.stage(checkpoint.as_ref()).await?;
                        if let Some(output) = &output {
                            if self.output_persistent {
                                if self.options.publication == QueryPublicationMode::Atomic {
                                    self.stage_output(output).await?;
                                } else {
                                    QueryPublicationCheckpoint::Pending(output.system().sequence())
                                        .stage(checkpoint.as_ref())
                                        .await?;
                                }
                            }
                        }
                    }
                    *prepared.lock().map_err(|_| IndexError::CorruptedData)? = output;
                    Ok(())
                },
            )
        };
        match query.resources().atomic_result_transaction() {
            Ok(transaction) if self.options.publication == QueryPublicationMode::Atomic => {
                if SOURCE_TRANSACTION {
                    // Keep opt-in transaction futures out of the ordinary input's allocation.
                    if let Some(reservations) = reservations {
                        Box::pin(query.process_source_transaction_with_transaction_group(
                            changes,
                            &transaction,
                            |results| {
                                let pending = hook(results);
                                let prepared = &prepared;
                                async move {
                                    pending.await?;
                                    let output =
                                        prepared.lock().map_err(|_| IndexError::CorruptedData)?;
                                    self.shared_delivery_mutations(reservations, output.as_ref())
                                }
                            },
                        ))
                        .await?;
                    } else {
                        Box::pin(query.process_source_transaction_with_result_hook(
                            changes,
                            &transaction,
                            hook,
                        ))
                        .await?;
                    }
                } else if let Some(reservations) = reservations {
                    Box::pin(query.process_source_changes_with_transaction_group(
                        changes,
                        &transaction,
                        |results| {
                            let pending = hook(results);
                            let prepared = &prepared;
                            async move {
                                pending.await?;
                                let output =
                                    prepared.lock().map_err(|_| IndexError::CorruptedData)?;
                                self.shared_delivery_mutations(reservations, output.as_ref())
                            }
                        },
                    ))
                    .await?;
                } else {
                    query
                        .process_source_changes_with_result_hook(changes, &transaction, hook)
                        .await?;
                }
            }
            _ if self.provider.is_volatile()
                || self.options.publication == QueryPublicationMode::NonAtomic =>
            {
                query
                    .process_source_changes_with_non_atomic_result_hook(changes, hook)
                    .await?;
            }
            Err(error) => return Err(error.into()),
            Ok(_) => unreachable!(),
        }
        let core_return_ns = timestamp_ns();
        ComponentObservations::current_or_disabled()
            .query_phase(QueryProcessingPhase::Finalize, async {
                let mut output = prepared
                    .into_inner()
                    .map_err(|_| anyhow::anyhow!("prepared output poisoned"))?;
                if self.options.publication == QueryPublicationMode::NonAtomic
                    && self.output_persistent
                {
                    self.finish_non_atomic(output.as_ref()).await?;
                }
                if query.resources().checkpoint_store().is_none() {
                    if let Some(producer) = &progress.graph.producer {
                        let mut owners = self
                            .input_producers
                            .lock()
                            .map_err(|_| anyhow::anyhow!("input producer identities poisoned"))?;
                        if !owners.contains_key(&progress.graph.key) {
                            owners.insert(progress.graph.key.clone(), producer.clone());
                        }
                    }
                }
                self.watermarks
                    .lock()
                    .map_err(|_| anyhow::anyhow!("watermarks poisoned"))?
                    .insert(progress.graph.key.clone(), progress.sequence);
                // Keep completion timings on the live branch, not in already committed outbox bytes.
                if let Some(output) = &mut output {
                    QueryOperation::committed(output, &self.definition.id, core_return_ns)?;
                }
                let outputs = self.publish(output)?;
                if SOURCE_TRANSACTION || !GraphChangeCodec::is_futures_due(&input.envelope) {
                    crate::observability::ComponentObservations::current_or_disabled()
                        .query_input(crate::observability::QueryPhase::Steady);
                }
                if let Some(confirmation) = &self.source_progress {
                    confirmation.confirm_input(&progress.graph);
                }
                Ok::<_, anyhow::Error>(outputs)
            })
            .await
    }
}

impl Drop for ContinuousQueryTransformer {
    fn drop(&mut self) {
        if let Some(scheduling) = &self.scheduling {
            scheduling.stopped();
        }
        *self.checkpoint_view.write().unwrap_or_else(|error| {
            log::error!("Releasing a poisoned query checkpoint view: {error}");
            error.into_inner()
        }) = None;
    }
}

#[async_trait]
impl ComputationComponent for ContinuousQueryTransformer {
    fn bind_bootstrap(&mut self, ports: super::BootstrapPorts) {
        self.snapshot_server.bind(ports.clone());
        self.bootstrap_ports = ports;
    }

    fn bind_control(&mut self, control: super::ComponentControl) {
        self.control = Some(control);
    }

    fn control_handler(&self) -> Option<Arc<dyn super::ControlHandler>> {
        Some(self.snapshot_server.clone())
    }

    /// Outputs follow the durability its index provider declares.
    fn description(&self) -> crate::computation::v1::ComponentDescription {
        let mut description = indexed_description(
            self.descriptor(),
            index_provider_capabilities(self.provider.as_ref()).durability,
        );
        description.local_seed = self.local_seed;
        description
    }

    #[cfg(feature = "test-support")]
    fn bind_query_test_support(
        &mut self,
        inspector: &super::ComputationInspector,
        generation: super::ComponentGeneration,
    ) {
        if let Some(control) = self
            .scheduling
            .as_ref()
            .and_then(|scheduling| scheduling.test_control.as_ref())
        {
            self.test_observer =
                Some(control.observe_component(inspector, self.definition.id.clone(), generation));
        }
    }
    fn binds_inputs(&self) -> bool {
        self.execution
            .inputs
            .iter()
            .any(|input| !input.pipeline.is_empty())
    }

    async fn bind_inputs(&mut self, bindings: &[super::InputBinding]) -> anyhow::Result<()> {
        let inputs: Vec<_> = self
            .api_configuration
            .as_ref()
            .into_iter()
            .flat_map(|config| &config.inputs)
            .cloned()
            .collect();
        self.input_scopes = Some(drasi_query_common::query_input_scopes(
            &self.definition.id,
            &inputs,
            bindings,
        )?);
        Ok(())
    }

    fn recovery_contract(&self) -> super::ComponentRecovery {
        let contract = match &self.source_progress {
            Some(progress) => self
                .recovery_contract
                .clone()
                .with_committed_progress(progress.clone()),
            None => self.recovery_contract.clone(),
        };
        match &self.output_binding_state {
            Some(bindings) => contract.with_output_bindings(bindings.clone()),
            None => contract,
        }
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn query_api(&self) -> Option<Arc<super::QueryApi>> {
        let config = match self.api_configuration() {
            Ok(config) => config,
            Err(error) => {
                log::error!("Query configuration has unresolved component identities: {error:#}");
                return None;
            }
        };
        Some(
            self.api_view
                .get_or_init(|| {
                    Arc::new(super::QueryApi {
                        config,
                        catalog: self.catalog.clone(),
                        metrics: self.metrics.clone().expect("query metrics"),
                        native_progress: Default::default(),
                        _registration: None,
                        links: Mutex::new(Vec::new()),
                        output: Arc::new(super::query_api::QueryApiOutput::Local(
                            super::query_catalog::LocalQueryOutput {
                                config_hash: self
                                    .definition
                                    .configuration_hash(&self.execution)
                                    .expect("query configuration encoding"),
                                results: self.results.reader(),
                                reader: self.output_reader.clone(),
                                progress: self.source_progress.clone(),
                                incarnation: self.publication_identity.clone(),
                                _checkpoint: self.checkpoint_view.clone(),
                                output_persistence: self.output_persistence_view.clone(),
                            },
                        )),
                    })
                })
                .clone(),
        )
    }

    fn output_readers(&self) -> super::OutputReaders {
        self.output_reader.readers()
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        let mut configuration = serde_json::json!({
            "query": self.definition.query,
            "language": match self.definition.language {
                ComputationQueryLanguage::Cypher => "cypher",
                ComputationQueryLanguage::Gql => "gql",
            },
            "stream": self.definition.output_stream,
            "outbox_capacity": self.definition.outbox_capacity,
            "execution": self.execution,
            "recovery": match self.options.recovery {
                QueryRecoveryPolicy::Strict => "strict",
                QueryRecoveryPolicy::AutoReset => "auto_reset",
            },
            "publication": match self.options.publication {
                QueryPublicationMode::Atomic => "atomic",
                QueryPublicationMode::NonAtomic => "non_atomic",
            },
        });
        if let Some(config) = &self.api_configuration {
            configuration["query_config"] = serde_json::to_value(config)?;
        }
        Ok(configuration)
    }

    async fn start(
        &mut self,
        _context: &crate::computation::v1::StartContext,
    ) -> anyhow::Result<()> {
        self.results.begin_activation()?;
        if let Some(scheduling) = &self.scheduling {
            scheduling.stopped();
        }
        if let Some(progress) = &self.source_progress {
            progress.pending();
        }
        let mut guard = ProcessingGuard {
            failure: self.failure.clone(),
            complete: false,
            progress: self.source_progress.clone(),
        };
        self.select_graph_bootstrap()?;
        if let Some(provider) = &self.bootstrap {
            provider.validate_query_scope(
                &self.recovery_scope,
                &self.definition.graph_id,
                &self.definition.id,
            )?;
        }
        if let Some(reader) = self
            .bootstrap
            .as_ref()
            .and_then(|provider| provider.recovery_reader())
        {
            let owner = self.source_progress.as_ref().ok_or_else(|| {
                anyhow::anyhow!(
                    "bootstrap recovery reader requires the query's source progress owner"
                )
            })?;
            anyhow::ensure!(
                reader.same_owner(&super::SourceProgressReader::Local(owner.clone())),
                "bootstrap recovery reader is not bound to this query's actual progress owner"
            );
        }
        if self.failure.load(Ordering::Acquire)
            && self.provider.is_volatile()
            && (self.options.recovery != QueryRecoveryPolicy::AutoReset || self.bootstrap.is_none())
        {
            anyhow::bail!("failed volatile query requires explicit reconstruction and bootstrap");
        }
        if self.query.is_none() {
            self.build().await?;
        }
        anyhow::ensure!(
            self.options.recovery != QueryRecoveryPolicy::AutoReset || self.bootstrap.is_some(),
            "auto_reset requires a bootstrap provider or a connected bootstrap input"
        );
        self.sync_metrics()?;
        self.bind_query_observer(crate::observability::QueryPhase::Bootstrap, false)?;
        Box::pin(self.initialize_recovery()).await?;
        self.prepare_delivery().await?;
        self.pending_input_replay = match &self.bootstrap {
            Some(provider) => provider.take_input_replay()?.into(),
            None => VecDeque::new(),
        };
        self.publish_source_progress(true).await?;
        guard.complete = true;
        self.failure.store(false, Ordering::Release);
        self.results.activate()?;
        self.sync_metrics()?;
        #[cfg(feature = "test-support")]
        if let Some(control) = self
            .scheduling
            .as_ref()
            .and_then(|scheduling| scheduling.test_control.as_ref())
        {
            self.test_session = Some(control.connect()?);
        }
        if let Some(scheduling) = &self.scheduling {
            scheduling.ready(self.query()?.scheduling_queue());
        }
        self.bind_query_observer(crate::observability::QueryPhase::Steady, true)?;
        Ok(())
    }

    async fn stop(&mut self, _context: &crate::computation::v1::StopContext) -> anyhow::Result<()> {
        #[cfg(feature = "test-support")]
        self.test_session.take();
        self.draining_futures = false;
        self.replay_pending.store(false, Ordering::Release);
        if let Some(scheduling) = &self.scheduling {
            scheduling.stopped();
        }
        if let Some(progress) = &self.source_progress {
            progress.pending();
        }
        self.results.suspend()?;
        self.sync_metrics()?;
        if let Some(bootstrap) = &self.bootstrap {
            bootstrap.stop().await?;
        }
        if self.failure.load(Ordering::Acquire)
            || self
                .query
                .as_ref()
                .is_some_and(ComputationQuery::recovery_required)
        {
            if let Some(query) = &self.query {
                query.shutdown().await?;
            }
            self.release_query()?;
        } else if let Some(query) = &self.query {
            query.quiesce().await?;
        }
        Ok(())
    }

    async fn initialize(
        &mut self,
        _context: &crate::computation::v1::InitializeContext,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    async fn pause(
        &mut self,
        _context: &crate::computation::v1::PauseContext,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    async fn resume(
        &mut self,
        _context: &crate::computation::v1::ResumeContext,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    async fn dispose(
        &mut self,
        context: &crate::computation::v1::DisposeContext,
    ) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            self.erase_owned_state().await?;
        }
        Ok(())
    }
}

impl ContinuousQueryTransformer {
    async fn erase_owned_state(&mut self) -> anyhow::Result<()> {
        self.delete_owned_state().await
    }
}

#[async_trait]
impl Transformer for ContinuousQueryTransformer {
    fn processing_context(&self) -> Option<crate::observability::ExecutionContext> {
        Some(self.processing_context.clone())
    }

    fn observes_input(&self, input: &InputEnvelope) -> bool {
        self.execution.source_transactions.is_none()
            && GraphChangeCodec::is_futures_due(&input.envelope)
    }

    async fn bind_output_destinations(
        &mut self,
        bindings: &super::OutputBindings,
    ) -> anyhow::Result<()> {
        self.bind_delivery_destinations(bindings).await
    }

    async fn delivery_completed(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        let result = self.confirm_delivery(outputs).await;
        self.processing_context = self.processing_context.clone().without_handled_branch();
        result
    }

    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        let scope = crate::observability::ExecutionScope::for_input(&input.execution_context);
        self.processing_context = scope.context().clone();
        scope.scope(self.transform_input(input)).await
    }

    fn wakeup_source(&self) -> Option<Arc<dyn WakeupSource>> {
        #[cfg(feature = "test-support")]
        if let Some(session) = &self.test_session {
            return Some(Arc::new(delivery::QueryTestWakeup {
                control: session.control.clone(),
                pending: self.replay_pending.clone(),
                changed: self.delivery_changed.clone(),
            }));
        }
        if self.delivery_tracking {
            return self.query.as_ref().map(|query| {
                Arc::new(delivery::QueryDeliveryWakeup {
                    scheduled: self
                        .scheduling
                        .is_none()
                        .then(|| FutureWakeup::for_queue(query.future_queue())),
                    pending: self.replay_pending.clone(),
                    changed: self.delivery_changed.clone(),
                }) as Arc<dyn WakeupSource>
            });
        }
        if self.scheduling.is_some() {
            return None;
        }
        self.query.as_ref().map(|query| {
            Arc::new(FutureWakeup::for_queue(query.future_queue())) as Arc<dyn WakeupSource>
        })
    }

    fn has_pending_emissions(&self) -> bool {
        self.draining_futures
            || !self.pending_output.is_empty()
            || !self.pending_input_replay.is_empty()
    }

    async fn continue_transform(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.on_wakeup().await
    }

    async fn on_wakeup(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.processing_context = Default::default();
        // Box inherent futures before wrapping them: unoptimized builds otherwise copy
        // the large query future through each observation frame and overflow 2 MiB stacks.
        if !self.pending_output.is_empty() {
            let observation = self.scheduled_observation("output_replay")?;
            return observation
                .run_outputs(Box::pin(self.replay_output()))
                .await;
        }
        if let Some(envelope) = self.pending_input_replay.front().cloned() {
            let observation = self.scheduled_observation("input_replay")?;
            let output = observation
                .run_outputs(Box::pin(self.transform_input(InputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("in")?,
                    envelope,
                })))
                .await?;
            self.pending_input_replay.pop_front();
            return Ok(output);
        }
        #[cfg(feature = "test-support")]
        if let Some(session) = &mut self.test_session {
            if !session.begin() {
                self.draining_futures = false;
                return Ok(Vec::new());
            }
            self.draining_futures = true;
        }
        let _timer = TransactionTimer {
            metrics: self.metrics.clone(),
            started: std::time::Instant::now(),
        };
        if self.failure.load(Ordering::Acquire) {
            anyhow::bail!("query processing is fenced pending recovery");
        }
        let mut guard = ProcessingGuard {
            failure: self.failure.clone(),
            complete: false,
            progress: self.source_progress.clone(),
        };
        #[cfg(feature = "test-support")]
        let now = match self
            .test_session
            .as_ref()
            .map(|session| session.control.now())
        {
            Some(now) => now,
            None => u64::try_from(Utc::now().timestamp_millis())
                .map_err(|_| anyhow::anyhow!("clock before epoch"))?,
        };
        #[cfg(not(feature = "test-support"))]
        let now = u64::try_from(Utc::now().timestamp_millis())
            .map_err(|_| anyhow::anyhow!("clock before epoch"))?;
        if self
            .query()?
            .future_queue()
            .peek_due_time()
            .await?
            .is_none_or(|due| due > now)
        {
            self.draining_futures = false;
            #[cfg(feature = "test-support")]
            if let Some(session) = &mut self.test_session {
                let snapshot = self.results.snapshot()?;
                session.complete(crate::test_support::DrainReport {
                    physical_time_ms: now,
                    output_sequence: snapshot.as_of_sequence,
                    output_generation: snapshot.generation,
                    output_persistent: self.output_persistent,
                    publication: self.options.publication,
                });
            }
            guard.complete = true;
            return Ok(Vec::new());
        }
        let observation = self.scheduled_observation("future_queue")?;
        observation
            .run_outputs(Box::pin(async {
                let query = self.query()?;
                let reservations = if self.output_bindings.has_shared() {
                    Some(self.output_bindings.reserve().await?)
                } else {
                    None
                };
                self.begin_non_atomic().await?;
                let prepared = Mutex::new(None);
                let owner = &*self;
                let hook = |due: Arc<drasi_core::computation::ComputationFutureResult>| {
                    let prepared = &prepared;
                    async move {
                        let sequence = QueryOperation::output_sequence(
                            owner.results.head().map_err(IndexError::other)?.sequence,
                            &due.results,
                        )
                        .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
                        let mut output = drasi_query_common::project_due_query_output(
                            &owner.definition,
                            &owner.projector,
                            sequence,
                            &due,
                        )?;
                        if let Some(output) = &mut output {
                            owner
                                .stamp_output_identity(output)
                                .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
                        }
                        if owner.output_persistent {
                            if let Some(output) = &output {
                                if owner.options.publication == QueryPublicationMode::Atomic {
                                    owner.stage_output(output).await?;
                                } else {
                                    QueryPublicationCheckpoint::Pending(output.system().sequence())
                                        .stage(
                                            query
                                                .resources()
                                                .checkpoint_store()
                                                .ok_or(IndexError::NotSupported)?
                                                .as_ref(),
                                        )
                                        .await?;
                                }
                            }
                        }
                        *prepared.lock().map_err(|_| IndexError::CorruptedData)? = output;
                        Ok(())
                    }
                };
                match query.resources().atomic_result_transaction() {
                    Ok(transaction) if self.options.publication == QueryPublicationMode::Atomic => {
                        if let Some(reservations) = reservations {
                            Box::pin(query.process_due_futures_with_transaction_group(
                                &transaction,
                                |due| {
                                    let pending = hook(due);
                                    let prepared = &prepared;
                                    async move {
                                        pending.await?;
                                        let output = prepared
                                            .lock()
                                            .map_err(|_| IndexError::CorruptedData)?;
                                        owner.shared_delivery_mutations(
                                            reservations,
                                            output.as_ref(),
                                        )
                                    }
                                },
                            ))
                            .await?;
                        } else {
                            Box::pin(
                                query.process_due_futures_with_result_hook(&transaction, hook),
                            )
                            .await?;
                        }
                    }
                    _ if self.provider.is_volatile()
                        || self.options.publication == QueryPublicationMode::NonAtomic =>
                    {
                        Box::pin(query.process_due_futures_with_non_atomic_result_hook(hook))
                            .await?;
                    }
                    Err(error) => return Err(error.into()),
                    Ok(_) => unreachable!(),
                }
                let output = prepared
                    .into_inner()
                    .map_err(|_| anyhow::anyhow!("prepared future output poisoned"))?;
                if self.options.publication == QueryPublicationMode::NonAtomic
                    && self.output_persistent
                {
                    self.finish_non_atomic(output.as_ref()).await?;
                }
                let result = self.publish(output);
                guard.complete = result.is_ok();
                result
            }))
            .await
    }
}

impl ContinuousQueryTransformer {
    fn scheduled_observation(
        &mut self,
        work_kind: &'static str,
    ) -> anyhow::Result<crate::observability::OperationObservation> {
        let observation = crate::observability::ComponentObservations::current_or_disabled().root(
            crate::observability::ObservedOperation::Scheduled,
            &Default::default(),
            crate::observability::OperationFields {
                input_count: Some(0),
                work_kind: Some(work_kind),
                ..Default::default()
            },
        )?;
        self.processing_context = observation.context().clone();
        Ok(observation)
    }

    async fn transform_input(
        &mut self,
        input: InputEnvelope,
    ) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::ensure!(
            self.pending_output.is_empty(),
            "drain recovered query output before accepting input"
        );
        let futures_due = self.execution.source_transactions.is_none()
            && GraphChangeCodec::is_futures_due(&input.envelope);
        let progress = if futures_due {
            super::GraphProducerProgress::from_envelope(&input.envelope)?
        } else {
            None
        };
        if futures_due
            && progress.as_ref().is_none_or(|progress| {
                !progress.identity().persistent() && self.provider.is_volatile()
            })
        {
            self.draining_futures = true;
            return self.on_wakeup().await;
        }
        let _timer = TransactionTimer {
            metrics: self.metrics.clone(),
            started: std::time::Instant::now(),
        };
        let mut guard = ProcessingGuard {
            failure: self.failure.clone(),
            complete: false,
            progress: self.source_progress.clone(),
        };
        let mut result = match self.execution.source_transactions {
            Some(limits) => {
                tokio::time::timeout(limits.duration(), Box::pin(self.process::<true>(input)))
                    .await
                    .map_err(|_| super::SourceTransactionError::Deadline)?
            }
            None => self.process::<false>(input).await,
        };
        if futures_due && result.is_ok() {
            // Notification progress is committed before draining the durable queue.
            self.draining_futures = true;
            result = self.on_wakeup().await;
        }
        guard.complete = result.is_ok();
        result
    }
}

/// Runs `QueryConfig` queries with [`ContinuousQueryTransformer`] in unit tests.
struct EvaluatorConstructor;

#[async_trait]
impl super::QueryConstructor for EvaluatorConstructor {
    async fn create_query(
        &self,
        construction: super::QueryConstruction,
    ) -> Result<ConstructedComponent, ComponentCreationError> {
        let mut query = ContinuousQueryTransformer::construct(
            construction.definition,
            construction.provider,
            construction.options,
            construction.execution,
            construction.middleware,
            construction.defer_build,
        )
        .await
        .map_err(ComponentCreationError::retryable)?
        .with_recovery_scope(construction.instance_id)
        .map_err(ComponentCreationError::terminal)?;
        query.reset_configuration = construction.reset_configuration;
        query.default_dispatch_capacity = construction.default_dispatch_capacity;
        query.declaration = construction.declaration;
        query.scheduling = construction.scheduling;
        if let Some(bootstrap) = construction.bootstrap {
            query = query.with_input_bootstrap_resource(bootstrap);
        }
        if let Some(progress) = construction.source_progress {
            query = query
                .with_source_progress(progress)
                .map_err(ComponentCreationError::terminal)?;
        }
        if let Some(config) = construction.configuration {
            query = query
                .with_query_configuration(config)
                .map_err(ComponentCreationError::terminal)?;
        }
        if let Some(catalog) = construction.catalog {
            query = query
                .with_result_catalog(&catalog)
                .map_err(ComponentCreationError::terminal)?;
        }
        Ok(ConstructedComponent::transformer(Box::new(
            query.with_delivery_tracking(),
        )))
    }
}

/// The implementation identity of [`test_query_factory`].
pub(crate) const TEST_QUERY_IMPLEMENTATION: &str = "drasi.test/query";

/// A query factory for DrasiLib's unit tests, evaluating in process.
pub(crate) fn test_query_factory() -> Arc<dyn ComponentFactory> {
    Arc::new(ContinuousQueryFactory::with_constructor(
        ImplementationIdentity::try_new(TEST_QUERY_IMPLEMENTATION, "1").expect("implementation"),
        Arc::new(EvaluatorConstructor),
    ))
}
