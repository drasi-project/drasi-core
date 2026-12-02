// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One coordinated row source (`drasi.postgres/changes`) serving several
//! subscribers, wired as a graph pairs them: the paired provider node on the
//! source's bootstrap input, durable queries (RocksDB indexes and committed
//! progress) and memory queries, each with its own results and a capture of
//! every delivered result envelope.
//!
//! Subscribing, unsubscribing, stopping, restarting or catching up one query
//! never restarts the walsender, never resets another query and never
//! changes another query's results or their order. The slot's confirmation
//! never passes the oldest active subscriber.

use super::*;
use drasi_core::{
    computation::{
        ComputationIndexes, ComputationResource, InMemoryComputationProvider, TransactionDomain,
    },
    interface::{IndexError, IndexSet, SessionControl},
};
use drasi_host_sdk::computation::PluginBootstrapNodeFactory;
use drasi_lib::DrasiLib;
use drasi_postgres_common::replication::rows::RowPosition;
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{Mutex, OnceLock},
};
use tokio::sync::watch;

const INSTANCE: &str = "postgres-subscribers";
pub(super) const DEADLINE: Duration = Duration::from_secs(60);
const SOURCE: u128 = 0x77;
const PROVIDER: u128 = 0x78;
const CRASH: &str = "DRASI_PG_SUBSCRIBER_CRASH";
const CRASH_EXIT: i32 = 83;

fn name(value: &str) -> ComponentName {
    ComponentName::try_new(value).expect("fixture name")
}
fn resource(value: &str) -> ResourceId {
    ResourceId::try_new(value).expect("fixture resource")
}
fn source_id() -> ComponentId {
    component_id(SOURCE)
}

/// The source's output: one envelope per row change, or whole commits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Output {
    Rows,
    Transactions,
}

impl Output {
    fn source(self) -> &'static str {
        match self {
            Self::Rows => drasi_source_postgres::POSTGRES_CHANGES,
            Self::Transactions => drasi_source_postgres::POSTGRES_TRANSACTIONS,
        }
    }
    fn bootstrap(self) -> &'static str {
        match self {
            Self::Rows => drasi_bootstrap_postgres::POSTGRES_COORDINATED_ROW_BOOTSTRAP,
            Self::Transactions => drasi_bootstrap_postgres::POSTGRES_COORDINATED_BOOTSTRAP,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Storage {
    Durable,
    Memory,
}

/// One subscriber's declaration. `lane` is its input pipe's capacity: a large
/// one lets the source run ahead while the subscriber is held.
#[derive(Clone, Copy, Debug)]
pub(super) struct Spec {
    pub label: &'static str,
    pub storage: Storage,
    pub recovery: QueryRecoveryPolicy,
    pub lane: usize,
}

impl Spec {
    pub fn durable(label: &'static str) -> Self {
        Self {
            label,
            storage: Storage::Durable,
            recovery: QueryRecoveryPolicy::Strict,
            lane: 8,
        }
    }
    pub fn memory(label: &'static str) -> Self {
        Self {
            storage: Storage::Memory,
            ..Self::durable(label)
        }
    }
    /// A memory subscriber of row outputs. Whole commits need atomic
    /// publication, which a memory query does not have, so it is durable
    /// there.
    pub fn memory_of(output: Output, label: &'static str) -> Self {
        match output {
            Output::Rows => Self::memory(label),
            Output::Transactions => Self::durable(label),
        }
    }
    pub fn auto_reset(self) -> Self {
        Self {
            recovery: QueryRecoveryPolicy::AutoReset,
            ..self
        }
    }
    pub fn lane(self, lane: usize) -> Self {
        Self { lane, ..self }
    }
    fn number(&self) -> u128 {
        0x100
            + u128::from(self.label.bytes().fold(0u16, |hash, byte| {
                hash.wrapping_mul(31).wrapping_add(byte.into())
            }))
    }
    fn query(&self) -> ComponentId {
        component_id(self.number() << 8)
    }
    fn results(&self) -> ComponentId {
        component_id((self.number() << 8) + 1)
    }
    fn capture(&self) -> ComponentId {
        component_id((self.number() << 8) + 2)
    }
}

/// One delivered result envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Delivered {
    pub sequence: u64,
    /// `(kind, id, name)` per operation.
    pub operations: Vec<(String, i64, Option<String>)>,
}

/// What the test sees of one subscriber, across graph restarts.
#[derive(Clone)]
pub(super) struct Subscriber {
    pub spec: Spec,
    pub progress: Arc<QuerySourceProgress>,
    pub captured: Arc<Mutex<Vec<Delivered>>>,
    /// While `true`, a durable query begins no new transaction, so it stops
    /// taking input and its committed position stays; a memory query's
    /// capture holds its next envelope, so the query stops once its outputs
    /// are full.
    pub held: watch::Sender<bool>,
}

impl Subscriber {
    fn new(spec: Spec) -> Result<Self> {
        Ok(Self {
            spec,
            progress: Arc::new(QuerySourceProgress::new(
                ComponentBatch::GRAPH_ID,
                spec.query(),
            )?),
            captured: Arc::default(),
            held: watch::channel(false).0,
        })
    }

    pub fn delivered(&self) -> Vec<Delivered> {
        self.captured.lock().expect("capture").clone()
    }

    pub fn hold(&self) {
        self.held.send_replace(true);
    }

    pub fn release(&self) {
        self.held.send_replace(false);
    }

    /// The subscriber's committed position for the source, as a row
    /// position. A whole commit is a complete position at its commit.
    pub fn position(&self) -> Result<Option<RowPosition>> {
        self.progress
            .snapshot()
            .checkpoints
            .get(&SourceProgressKey::Source(source_id()))
            .map(|checkpoint| {
                let bytes = checkpoint
                    .source_position
                    .as_deref()
                    .context("subscriber checkpoint without a position")?;
                Ok(match serde_json::from_slice::<RowPosition>(bytes) {
                    Ok(position) => position,
                    Err(_) => {
                        let whole: drasi_postgres_common::replication::Position =
                            serde_json::from_slice(bytes)?;
                        RowPosition::progress(
                            whole.binding,
                            whole.commit_lsn,
                            whole.commit_lsn,
                            whole.managed_slot,
                        )
                    }
                })
            })
            .transpose()
    }

    pub fn reset_generation(&self) -> u64 {
        self.progress.snapshot().reset_generation
    }
}

/// A durable query's RocksDB indexes whose transactions wait while held.
struct HeldIndexes {
    inner: Arc<dyn ComputationIndexProvider>,
    held: watch::Sender<bool>,
}

struct HeldControl {
    inner: Arc<dyn SessionControl>,
    held: watch::Sender<bool>,
}

#[async_trait::async_trait]
impl SessionControl for HeldControl {
    async fn begin(&self) -> Result<(), IndexError> {
        let _ = self.held.subscribe().wait_for(|held| !*held).await;
        self.inner.begin().await
    }
    async fn commit(&self) -> Result<(), IndexError> {
        self.inner.commit().await
    }
    fn rollback(&self) -> Result<(), IndexError> {
        self.inner.rollback()
    }
}

#[async_trait::async_trait]
impl ComputationIndexProvider for HeldIndexes {
    async fn create_indexes(
        &self,
        graph: &str,
        component: &drasi_core_types::ComponentId,
    ) -> Result<ComputationIndexes, IndexError> {
        let original = self.inner.create_indexes(graph, component).await?;
        let set = original.indexes();
        let control: Arc<dyn SessionControl> = Arc::new(HeldControl {
            inner: set.session_control.clone(),
            held: self.held.clone(),
        });
        let domain = TransactionDomain::new(control.clone());
        let participating = |resource| Some(ComputationResource::participating(resource, &domain));
        let indexes =
            ComputationIndexes::try_new(
                IndexSet {
                    element_index: set.element_index.clone(),
                    archive_index: set.archive_index.clone(),
                    result_index: set.result_index.clone(),
                    future_queue: set.future_queue.clone(),
                    session_control: control,
                },
                Some(domain.clone()),
                participating(original.checkpoint_store().cloned().ok_or_else(|| {
                    IndexError::other(std::io::Error::other("RocksDB checkpoints"))
                })?),
                Some(ComputationResource::participating(
                    original.outbox_writer().cloned().ok_or_else(|| {
                        IndexError::other(std::io::Error::other("RocksDB outbox"))
                    })?,
                    &domain,
                )),
                Some(ComputationResource::participating(
                    original.live_results_writer().cloned().ok_or_else(|| {
                        IndexError::other(std::io::Error::other("RocksDB live results"))
                    })?,
                    &domain,
                )),
            )
            .map_err(IndexError::other)?
            .with_durability(original.durability());
        Ok(match original.cleanup() {
            Some(cleanup) => indexes.with_cleanup(cleanup.clone()),
            None => indexes,
        })
    }
    fn is_volatile(&self) -> bool {
        self.inner.is_volatile()
    }
}

struct Capture {
    descriptor: ComponentDescriptor,
    captured: Arc<Mutex<Vec<Delivered>>>,
    held: watch::Receiver<bool>,
}

#[async_trait::async_trait]
impl ComputationComponent for Capture {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl EnvelopeSink for Capture {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.held.wait_for(|held| !*held).await?;
        let row = |record: &Record| -> Result<(i64, Option<String>)> {
            let row =
                QueryChangeCodec::row_values_to_json(&QueryChangeCodec::decode_row(record)?.values);
            Ok((
                row["id"].as_i64().context("row id")?,
                row["name"].as_str().map(str::to_owned),
            ))
        };
        let operations = input
            .envelope
            .changes()
            .operations()
            .iter()
            .map(|operation| {
                let (kind, (id, name)) = match operation {
                    ChangeOperation::Added { after, .. } => ("added", row(after)?),
                    ChangeOperation::Updated { after, .. } => ("updated", row(after)?),
                    ChangeOperation::Deleted { before, .. } => (
                        "deleted",
                        before
                            .as_ref()
                            .map(row)
                            .transpose()?
                            .context("deleted row")?,
                    ),
                };
                Ok((kind.to_owned(), id, name))
            })
            .collect::<Result<Vec<_>>>()?;
        self.captured.lock().expect("capture").push(Delivered {
            sequence: input.envelope.system().sequence(),
            operations,
        });
        Ok(())
    }
}

/// The query plugin's `QueryConfig` authoring factory, defined once so that
/// every batch and the instance use the same actual factory.
fn query_factory() -> Result<Arc<dyn ComponentFactory>> {
    static FACTORY: OnceLock<Arc<dyn ComponentFactory>> = OnceLock::new();
    if let Some(factory) = FACTORY.get() {
        return Ok(factory.clone());
    }
    let factory =
        PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?.query_factory()?;
    Ok(FACTORY.get_or_init(|| factory).clone())
}

fn outlet_factory() -> Result<Arc<dyn ComponentFactory>> {
    FactoryRegistry::standard()
        .get(
            &QueryResultsOutletFactory::default()
                .descriptor()
                .implementation,
        )
        .cloned()
        .context("query results outlet factory")
}

fn provide(
    builder: ComponentBatchBuilder,
    id: &str,
    role: ResourceRole,
    ownership: ResourceOwnership,
    handle: ResourceHandle,
) -> Result<ComponentBatchBuilder> {
    Ok(builder
        .declare_resource(ResourceSpecification {
            id: resource(id),
            role,
            ownership,
            binding: id.into(),
        })?
        .provide_resource(resource(id), handle)?)
}

/// Adds one subscriber: its storage and progress, the query, its results
/// outlet and its capture, connected to the source.
fn subscribe(
    builder: ComponentBatchBuilder,
    output: Output,
    directory: &Path,
    subscriber: &Subscriber,
) -> Result<ComponentBatchBuilder> {
    let spec = subscriber.spec;
    let label = spec.label;
    let (indexes, capabilities): (Arc<dyn ComputationIndexProvider>, _) = match spec.storage {
        Storage::Durable => (
            Arc::new(HeldIndexes {
                inner: rocksdb(&directory.join(label))?,
                held: subscriber.held.clone(),
            }),
            ResourceCapabilities::DURABLE,
        ),
        Storage::Memory => (
            Arc::new(InMemoryComputationProvider),
            ResourceCapabilities::VOLATILE,
        ),
    };
    let mut builder = provide(
        builder,
        &format!("indexes-{label}"),
        ResourceRole::IndexBackend,
        ResourceOwnership::Borrowed,
        QueryIndexProviderResource::handle(ResourceRole::IndexBackend, indexes),
    )?;
    builder = provide(
        builder,
        &format!("progress-{label}"),
        ResourceRole::Checkpoint,
        ResourceOwnership::Borrowed,
        ResourceHandle::new(
            ResourceRole::Checkpoint,
            Arc::new(QuerySourceProgressResource(subscriber.progress.clone())),
        )
        .with_capabilities(capabilities),
    )?;
    let mut configuration = json!({
        "query": "MATCH (n:person) RETURN n.id AS id, n.name AS name",
        "stream": format!("{label}/out"),
        "outbox_capacity": 1,
        "recovery": match spec.recovery {
            QueryRecoveryPolicy::Strict => "strict",
            QueryRecoveryPolicy::AutoReset => "auto_reset",
        },
    });
    if output == Output::Transactions {
        configuration["execution"] =
            serde_json::to_value(drasi_contracts::QueryExecutionSettings {
                source_transactions: Some(limits(64)),
                ..Default::default()
            })?;
    }
    let mut query = query_factory()?.specification_from_config(spec.query(), configuration)?;
    query.dependencies = BTreeMap::from([
        (
            "indexes".into(),
            vec![resource(&format!("indexes-{label}"))],
        ),
        ("catalog".into(), vec![resource("catalog")]),
        (
            "source_progress".into(),
            vec![resource(&format!("progress-{label}"))],
        ),
    ]);
    let outlet = outlet_factory()?;
    let results = ComponentSpecification {
        descriptor: QueryResultsOutlet::new(
            spec.results(),
            QueryResultsCatalog::new(ComponentBatch::GRAPH_ID)?,
        )
        .descriptor()
        .clone(),
        role: ComponentRole::Sink,
        completion: Some(SinkCompletion::Handled),
        implementation: outlet.descriptor().implementation.clone(),
        configuration_version: 1,
        configuration: BTreeMap::new(),
        dependencies: BTreeMap::from([("catalog".into(), vec![resource("catalog")])]),
    };
    let capture = Capture {
        descriptor: ComponentDescriptor::try_new(
            spec.capture(),
            vec![PortDescriptor::new(
                PortId::try_new("in")?,
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?,
        captured: subscriber.captured.clone(),
        held: subscriber.held.subscribe(),
    };
    Ok(builder
        .component(name(label), query, query_factory()?)
        .component(name(&format!("{label}-results")), results, outlet)
        .sink(name(&format!("{label}-capture")), Box::new(capture))
        .bind_stream(
            endpoint(&spec.query(), "out"),
            StreamId::try_new(format!("{label}/out"))?,
        )
        .connect(
            EdgeDefinition::new(endpoint(&source_id(), "out"), endpoint(&spec.query(), "in")),
            Box::new(BoundedPipeConfig {
                capacity: spec.lane,
            }),
        )
        .connect(
            EdgeDefinition::new(
                endpoint(&spec.query(), "out"),
                endpoint(&spec.results(), "in"),
            ),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )
        .connect(
            EdgeDefinition::new(
                endpoint(&spec.query(), "out"),
                endpoint(&spec.capture(), "in"),
            ),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        ))
}

/// The graph: the coordinated row source with its view kept in RocksDB, its
/// paired provider node, a results catalog and the subscribers.
pub(super) struct Graph {
    pub core: DrasiLib,
    output: Output,
    pub subscribers: BTreeMap<&'static str, Subscriber>,
    directory: PathBuf,
    /// Stopped subscribers, which hold no history.
    stopped: Mutex<std::collections::BTreeSet<String>>,
}

/// Adjusts the source's settings before the graph is built.
type Tune = fn(&mut PostgresTransactionConfig);

fn source_specification(
    factory: &drasi_host_sdk::computation::PluginComponentFactory,
    output: Output,
    database: &Database,
    tune: Tune,
    coordinated: bool,
) -> Result<ComponentSpecification> {
    // Without a coordinated snapshot the source streams the fixture's own
    // slot from its start position.
    let mut settings = if coordinated {
        coordinated_config(&database.config)
    } else {
        database.config.clone()
    };
    tune(&mut settings);
    let mut fields = vec![
        ("stream", json!("changes")),
        ("coordinatedSnapshot", json!(coordinated)),
    ];
    if output == Output::Rows {
        fields.push(("persistent", json!(true)));
    }
    let configuration = fields
        .into_iter()
        .map(|(key, value)| (key.to_owned(), ConfigurationValue::Literal(value)))
        .chain(settings_fields(&settings, &resource("settings")))
        .map(|(key, value)| (key.into(), value))
        .collect();
    Ok(ComponentSpecification {
        descriptor: factory.metadata().descriptor(source_id())?,
        role: ComponentRole::Source,
        completion: None,
        implementation: factory.descriptor().implementation.clone(),
        configuration_version: 1,
        configuration,
        dependencies: BTreeMap::from([(
            drasi_source_postgres::PROGRESS_DEPENDENCY.into(),
            vec![resource("view")],
        )]),
    })
}

impl Graph {
    /// Builds and starts the graph; `subscribers` carries each subscriber's
    /// progress and capture over from a previous process or graph.
    pub async fn open(
        database: &Database,
        directory: &Path,
        subscribers: Vec<Subscriber>,
    ) -> Result<Self> {
        Self::open_output(Output::Rows, database, directory, subscribers).await
    }

    pub async fn open_output(
        output: Output,
        database: &Database,
        directory: &Path,
        subscribers: Vec<Subscriber>,
    ) -> Result<Self> {
        Self::open_tuned(output, database, directory, subscribers, |_| {}).await
    }

    pub async fn open_tuned(
        output: Output,
        database: &Database,
        directory: &Path,
        subscribers: Vec<Subscriber>,
        tune: Tune,
    ) -> Result<Self> {
        Self::open_with(output, database, directory, subscribers, tune, true).await
    }

    /// The graph around a source without a coordinated snapshot: its paired
    /// provider starts a new subscriber with the live stream and catches a
    /// returning one up.
    pub async fn open_live_start(
        output: Output,
        database: &Database,
        directory: &Path,
        subscribers: Vec<Subscriber>,
    ) -> Result<Self> {
        Self::open_with(output, database, directory, subscribers, |_| {}, false).await
    }

    async fn open_with(
        output: Output,
        database: &Database,
        directory: &Path,
        subscribers: Vec<Subscriber>,
        tune: Tune,
        coordinated: bool,
    ) -> Result<Self> {
        let graph =
            Self::build(output, database, directory, subscribers, tune, coordinated).await?;
        let inspector = graph.core.inspect_computation_graph()?;
        tokio::time::timeout(DEADLINE, graph.core.start())
            .await
            .with_context(|| {
                format!(
                    "subscriber graph did not start: {:?}",
                    inspector.snapshot().observed
                )
            })??;
        Ok(graph)
    }

    async fn build(
        output: Output,
        database: &Database,
        directory: &Path,
        subscribers: Vec<Subscriber>,
        tune: Tune,
        coordinated: bool,
    ) -> Result<Self> {
        let source = PluginLibrary::from_definition(drasi_source_postgres::plugin()?)?;
        let factory = source
            .factories()
            .iter()
            .find(|factory| factory.metadata().implementation.name.as_ref() == output.source())
            .context("source factory")?
            .clone();
        let bootstrap = PluginLibrary::from_definition(drasi_bootstrap_postgres::plugin()?)?;
        let paired = bootstrap
            .bootstrap_factories()
            .iter()
            .find(|factory| factory.metadata().implementation.name.as_ref() == output.bootstrap())
            .context("paired bootstrap factory")?
            .clone();
        let provider = Arc::new(PluginBootstrapNodeFactory::new(paired));
        let provider_specification =
            provider.specification_from_config(component_id(PROVIDER), json!({}))?;
        let mut builder = provide(
            ComponentBatch::builder(),
            "settings",
            ResourceRole::SecretStore,
            ResourceOwnership::Borrowed,
            ResourceHandle::new(
                ResourceRole::SecretStore,
                Arc::new(ConfigurationResolverResource(Arc::new(Settings(json!(
                    database.config.password
                ))))),
            ),
        )?;
        builder = provide(
            builder,
            "view",
            ResourceRole::IndexBackend,
            ResourceOwnership::Borrowed,
            QueryIndexProviderResource::handle(
                ResourceRole::IndexBackend,
                rocksdb(&directory.join("view"))?,
            ),
        )?;
        builder = provide(
            builder,
            "catalog",
            ResourceRole::QueryCatalog,
            ResourceOwnership::Graph,
            ResourceHandle::new(
                ResourceRole::QueryCatalog,
                Arc::new(QueryResultsCatalog::new(ComponentBatch::GRAPH_ID)?),
            ),
        )?;
        builder = builder
            .component(name("provider"), provider_specification, provider)
            .component(
                name("source"),
                source_specification(&factory, output, database, tune, coordinated)?,
                factory,
            )
            .bind_stream(endpoint(&source_id(), "out"), StreamId::try_new("changes")?)
            .connect(
                EdgeDefinition::new(
                    endpoint(&component_id(PROVIDER), "snapshot"),
                    endpoint(&source_id(), "bootstrap"),
                ),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            );
        for subscriber in &subscribers {
            builder = subscribe(builder, output, directory, subscriber)?;
        }
        let core = DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_query_factory(query_factory()?)
            .with_id(INSTANCE)
            .with_components(builder.build()?)
            .build()
            .await?;
        Ok(Self {
            core,
            output,
            subscribers: subscribers
                .into_iter()
                .map(|subscriber| (subscriber.spec.label, subscriber))
                .collect(),
            directory: directory.to_owned(),
            stopped: Mutex::default(),
        })
    }

    pub fn subscriber(&self, label: &str) -> &Subscriber {
        &self.subscribers[label]
    }

    /// Adds a subscriber to the running graph.
    pub async fn add(&mut self, spec: Spec) -> Result<()> {
        let subscriber = Subscriber::new(spec)?;
        let batch = subscribe(
            ComponentBatch::builder(),
            self.output,
            &self.directory,
            &subscriber,
        )?
        .build()?;
        self.core.add_components(batch).await?;
        let status = tokio::time::timeout(DEADLINE, self.core.reconcile_desired_state()).await??;
        anyhow::ensure!(
            status.applied && status.error.is_none(),
            "subscriber {} was not added: {status:?}",
            spec.label
        );
        self.subscribers.insert(spec.label, subscriber);
        tokio::time::timeout(
            DEADLINE,
            self.core
                .component_by_name(&name(spec.label))?
                .wait_started(),
        )
        .await??;
        Ok(())
    }

    /// Adds a subscriber to the running graph without waiting for it to
    /// start, so its snapshot can be interrupted part-way.
    pub async fn add_starting(&mut self, spec: Spec) -> Result<()> {
        let subscriber = Subscriber::new(spec)?;
        let batch = subscribe(
            ComponentBatch::builder(),
            self.output,
            &self.directory,
            &subscriber,
        )?
        .build()?;
        self.core.add_components(batch).await?;
        let status = tokio::time::timeout(DEADLINE, self.core.reconcile_desired_state()).await??;
        anyhow::ensure!(
            status.applied && status.error.is_none(),
            "subscriber {} was not added: {status:?}",
            spec.label
        );
        self.subscribers.insert(spec.label, subscriber);
        Ok(())
    }

    /// Unsubscribes: removes a subscriber's query, results and capture
    /// from the desired topology and reconciles.
    pub async fn remove(&mut self, label: &str) -> Result<Subscriber> {
        let subscriber = self.subscribers.remove(label).context("subscriber")?;
        let removed = [
            subscriber.spec.query(),
            subscriber.spec.results(),
            subscriber.spec.capture(),
        ];
        let gone = |id: &ComponentId| removed.contains(id);
        let current = self.core.desired_configuration()?;
        let mut desired = current.desired;
        let topology = &mut desired.topology;
        topology
            .components
            .retain(|component| !gone(component.descriptor.id()));
        topology.relationships.retain(|relationship| {
            !gone(&relationship.definition.from.component)
                && !gone(&relationship.definition.to.component)
        });
        topology.boundary_relationships.retain(|relationship| {
            !gone(&relationship.definition.from.component)
                && !gone(&relationship.definition.to.component)
        });
        topology
            .subscriptions
            .retain(|(from, to)| !gone(from) && !gone(to));
        topology
            .control_connections
            .retain(|(from, to)| !gone(from) && !gone(to));
        for id in &removed {
            topology.component_resources.remove(id);
            topology.component_plugins.remove(id);
            topology.readiness_required.remove(id);
        }
        self.core
            .apply_desired_state(current.revision, format!("unsubscribe-{label}"), desired)
            .await?;
        let status = tokio::time::timeout(DEADLINE, self.core.reconcile_desired_state()).await??;
        anyhow::ensure!(
            status.applied && status.error.is_none(),
            "subscriber {label} was not removed: {status:?}"
        );
        for id in &removed {
            anyhow::ensure!(
                self.core.component_by_id(id).is_err(),
                "{id} is still present"
            );
        }
        Ok(subscriber)
    }

    pub async fn stop(&self, label: &str) -> Result<()> {
        tokio::time::timeout(DEADLINE, self.core.component_by_name(&name(label))?.stop()).await??;
        self.stopped
            .lock()
            .expect("stopped")
            .insert(label.to_owned());
        Ok(())
    }

    pub async fn start(&self, label: &str) -> Result<()> {
        tokio::time::timeout(DEADLINE, self.core.component_by_name(&name(label))?.start())
            .await??;
        self.stopped.lock().expect("stopped").remove(label);
        Ok(())
    }

    fn active(&self, label: &str) -> bool {
        !self.stopped.lock().expect("stopped").contains(label)
    }

    pub async fn rows(&self, label: &str) -> Result<BTreeMap<i64, String>> {
        self.core
            .get_query_results_by_name(&name(label))
            .await?
            .into_iter()
            .map(|row| {
                Ok((
                    row["id"].as_i64().context("row id")?,
                    row["name"].as_str().context("row name")?.to_owned(),
                ))
            })
            .collect()
    }

    /// Waits until every subscriber in `labels` shows the database's rows.
    pub async fn converge(&self, database: &Database, labels: &[&str]) -> Result<()> {
        let expected = table(database).await?;
        tokio::time::timeout(DEADLINE, async {
            loop {
                let mut done = true;
                for label in labels {
                    done &= self.rows(label).await.ok().as_ref() == Some(&expected);
                }
                if done {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .with_context(|| {
            format!(
                "subscribers {labels:?} did not converge to {} rows",
                expected.len()
            )
        })?
    }

    pub async fn shutdown(self) -> Result<Vec<Subscriber>> {
        for subscriber in self.subscribers.values() {
            subscriber.release();
        }
        tokio::time::timeout(DEADLINE, self.core.shutdown()).await??;
        Ok(self.subscribers.into_values().collect())
    }
}

/// The table's rows.
pub(super) async fn table(database: &Database) -> Result<BTreeMap<i64, String>> {
    Ok(database
        .client()
        .query("SELECT id, name FROM person ORDER BY id", &[])
        .await?
        .iter()
        .map(|row| (i64::from(row.get::<_, i32>(0)), row.get::<_, String>(1)))
        .collect())
}

/// The source's main slot: the one persistent managed slot.
pub(super) async fn main_slot(database: &Database) -> Result<String> {
    let rows = database
        .client()
        .query(
            "SELECT slot_name::text FROM pg_replication_slots \
             WHERE slot_name LIKE 'drasi\\_%' AND NOT temporary",
            &[],
        )
        .await?;
    anyhow::ensure!(
        rows.len() == 1,
        "expected one persistent managed slot, found {}",
        rows.len()
    );
    Ok(rows[0].get(0))
}

/// The walsender streaming `slot`.
pub(super) async fn walsender(database: &Database, slot: &str) -> Result<Option<i32>> {
    Ok(database
        .client()
        .query_one(
            "SELECT active_pid FROM pg_replication_slots WHERE slot_name = $1",
            &[&slot],
        )
        .await?
        .get(0))
}

pub(super) async fn confirmed(database: &Database, slot: &str) -> Result<u64> {
    let value: String = database
        .client()
        .query_one(
            "SELECT confirmed_flush_lsn::text FROM pg_replication_slots WHERE slot_name = $1",
            &[&slot],
        )
        .await?
        .get(0);
    Ok(lsn(&value))
}

/// The slot never confirmed past the oldest of the running durable
/// subscribers' committed positions.
pub(super) async fn assert_feedback_held(
    database: &Database,
    slot: &str,
    graph: &Graph,
) -> Result<()> {
    let confirmed = confirmed(database, slot).await?;
    for subscriber in graph.subscribers.values() {
        if subscriber.spec.storage != Storage::Durable || !graph.active(subscriber.spec.label) {
            continue;
        }
        if let Some(position) = subscriber.position()? {
            anyhow::ensure!(
                confirmed <= position.resume_floor(),
                "the slot confirmed {confirmed:X} past {}'s position {position:?}",
                subscriber.spec.label,
            );
        }
    }
    Ok(())
}

/// Each delivered envelope follows the previous one, with no gap and no
/// repeat.
pub(super) fn assert_contiguous(label: &str, delivered: &[Delivered]) {
    for pair in delivered.windows(2) {
        assert_eq!(
            pair[1].sequence,
            pair[0].sequence + 1,
            "{label}'s results are not contiguous: {pair:?}"
        );
    }
}

/// Applies delivered result operations over `base`: a row is never added
/// twice, nor updated or deleted while absent.
pub(super) fn replay(
    label: &str,
    base: &BTreeMap<i64, String>,
    delivered: &[Delivered],
) -> Result<BTreeMap<i64, String>> {
    let mut rows = base.clone();
    for envelope in delivered {
        for (kind, id, value) in &envelope.operations {
            match kind.as_str() {
                "added" => anyhow::ensure!(
                    rows.insert(*id, value.clone().context("added name")?)
                        .is_none(),
                    "{label} added row {id} twice"
                ),
                "updated" => anyhow::ensure!(
                    rows.insert(*id, value.clone().context("updated name")?)
                        .is_some(),
                    "{label} updated absent row {id}"
                ),
                _ => anyhow::ensure!(rows.remove(id).is_some(), "{label} deleted absent row {id}"),
            }
        }
    }
    Ok(rows)
}

async fn write(database: &Database, statements: &str) -> Result<()> {
    database.client().batch_execute(statements).await?;
    Ok(())
}

async fn wait(what: &str, mut condition: impl FnMut() -> Result<bool>) -> Result<()> {
    tokio::time::timeout(DEADLINE, async {
        loop {
            if condition()? {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .with_context(|| format!("timed out waiting for {what}"))?
}

async fn seeded() -> Result<Database> {
    let database = Database::new().await?;
    write(
        &database,
        "INSERT INTO person SELECT n, 'initial-' || n FROM generate_series(1, 5) n",
    )
    .await?;
    Ok(database)
}

/// Waits until a held subscriber stopped taking input: its committed
/// position stays the same for a while.
async fn stalled(subscriber: &Subscriber) -> Result<Option<RowPosition>> {
    let mut last = subscriber.position()?;
    let mut quiet = 0;
    tokio::time::timeout(DEADLINE, async {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let now = subscriber.position()?;
            if now == last {
                quiet += 1;
                if quiet == 5 {
                    return Ok::<_, anyhow::Error>(now);
                }
            } else {
                quiet = 0;
                last = now;
            }
        }
    })
    .await
    .context("held subscriber never stalled")?
}

/// A late subscriber takes its own snapshot from a temporary slot while the
/// source keeps streaming and its siblings keep receiving changes. Writes
/// commit concurrently with the snapshot; none is lost or seen twice. The
/// changes the source had queued before the late snapshot (its pipes were
/// full while a sibling was held) reach the late subscriber after it switched
/// on, and it skips them: its snapshot already covers them. Removing it
/// again leaves the others untouched and releases its hold on the slot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn late_subscriber_receives_its_own_snapshot_while_live_changes_continue() -> Result<()> {
    for output in [Output::Rows, Output::Transactions] {
        late_subscriber(output)
            .await
            .with_context(|| format!("{output:?}"))?;
    }
    Ok(())
}

async fn late_subscriber(output: Output) -> Result<()> {
    let database = seeded().await?;
    let directory = tempfile::tempdir()?;
    let mut graph = Graph::open_output(
        output,
        &database,
        directory.path(),
        vec![
            Subscriber::new(Spec::durable("a"))?,
            Subscriber::new(Spec::memory_of(output, "m"))?,
        ],
    )
    .await?;
    let checked = async {
        graph.converge(&database, &["a", "m"]).await?;
        let slot = main_slot(&database).await?;
        let pid = walsender(&database, &slot)
            .await?
            .context("streaming walsender")?;
        let generations = graph.subscriber("a").reset_generation();

        // Hold `a` until the source's pipes are full, then queue a change
        // the late snapshot will cover: an insert and a delete of row 50.
        graph.subscriber("a").hold();
        for n in 0..40 {
            write(
                &database,
                &format!("UPDATE person SET name = 'queued-{n}' WHERE id = 1"),
            )
            .await?;
        }
        stalled(graph.subscriber("a")).await?;
        write(&database, "INSERT INTO person VALUES (50, 'covered')").await?;
        write(&database, "DELETE FROM person WHERE id = 50").await?;
        let concurrent = {
            let config = database.config.clone();
            tokio::spawn(async move {
                let mut settings = tokio_postgres::Config::new();
                settings
                    .host(&config.host)
                    .port(config.port)
                    .user(&config.user)
                    .password(config.password.expose())
                    .dbname(&config.database);
                let (client, connection) = settings.connect(NoTls).await?;
                let driver = tokio::spawn(connection);
                for n in 0..60 {
                    client
                        .batch_execute(&format!(
                            "BEGIN; UPDATE person SET name = 'concurrent-{n}' WHERE id = 2; \
                             INSERT INTO person VALUES ({}, 'concurrent'); COMMIT;",
                            100 + n
                        ))
                        .await?;
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
                drop(client);
                let _ = driver.await;
                Result::<()>::Ok(())
            })
        };
        let released = {
            let held = graph.subscriber("a").held.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                held.send_replace(false);
            })
        };
        graph.add(Spec::durable("late")).await?;
        concurrent.await??;
        released.await?;
        graph.converge(&database, &["a", "m", "late"]).await?;
        write(&database, "UPDATE person SET name = 'after' WHERE id = 3").await?;
        graph.converge(&database, &["a", "m", "late"]).await?;

        assert_eq!(
            walsender(&database, &slot).await?,
            Some(pid),
            "no source restart"
        );
        assert_eq!(
            main_slot(&database).await?,
            slot,
            "the late snapshot used a temporary slot"
        );
        assert_eq!(graph.subscriber("a").reset_generation(), generations);
        assert_eq!(graph.subscriber("late").reset_generation(), 0);
        for label in ["a", "m"] {
            assert_contiguous(label, &graph.subscriber(label).delivered());
        }
        let late = graph.subscriber("late").delivered();
        assert_contiguous("late", &late);
        assert!(
            late.iter()
                .flat_map(|delivered| &delivered.operations)
                .all(|(_, id, _)| *id != 50),
            "the late subscriber received a change its snapshot covered: {late:?}"
        );
        assert_feedback_held(&database, &slot, &graph).await?;

        // Unsubscribe: the others continue, and the slot follows them.
        let late_position = graph
            .subscriber("late")
            .position()?
            .context("late position")?;
        graph.remove("late").await?;
        write(
            &database,
            "UPDATE person SET name = 'after removal' WHERE id = 4",
        )
        .await?;
        graph.converge(&database, &["a", "m"]).await?;
        let position = graph.subscriber("a").position()?.context("a position")?;
        assert!(position.commit_lsn > late_position.commit_lsn);
        tokio::time::timeout(DEADLINE, async {
            while confirmed(&database, &slot).await? < position.feedback_lsn() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Result::<()>::Ok(())
        })
        .await??;
        assert_eq!(
            walsender(&database, &slot).await?,
            Some(pid),
            "no source restart"
        );
        assert_eq!(graph.subscriber("a").reset_generation(), generations);
        for label in ["a", "m"] {
            assert_contiguous(label, &graph.subscriber(label).delivered());
        }
        Result::<()>::Ok(())
    }
    .await;
    graph.shutdown().await?;
    checked?;
    database.shutdown().await
}

/// A returning subscriber whose position the slot still retains (a slower
/// sibling holds the confirmation) catches up from a temporary copy of the
/// slot: with strict recovery, without a reset, without a source restart and
/// without its siblings seeing anything again. Once the slower sibling
/// confirms past it, a stopped subscriber no longer holds the history: it
/// returns to a reset and a new snapshot, and only it is reset.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn a_returning_subscriber_catches_up_while_history_is_retained_and_resets_once_released(
) -> Result<()> {
    for output in [Output::Rows, Output::Transactions] {
        catch_up(output)
            .await
            .with_context(|| format!("{output:?}"))?;
    }
    Ok(())
}

async fn catch_up(output: Output) -> Result<()> {
    let database = seeded().await?;
    let directory = tempfile::tempdir()?;
    let graph = Graph::open_output(
        output,
        &database,
        directory.path(),
        vec![
            Subscriber::new(Spec::durable("slow").lane(512))?,
            Subscriber::new(Spec::durable("strict"))?,
            Subscriber::new(Spec::durable("reset").auto_reset())?,
            Subscriber::new(Spec::memory_of(output, "m"))?,
        ],
    )
    .await?;
    let checked = async {
        let all = ["slow", "strict", "reset", "m"];
        graph.converge(&database, &all).await?;
        let slot = main_slot(&database).await?;
        let pid = walsender(&database, &slot).await?.context("streaming walsender")?;

        // `slow` stops taking input; its large lane lets the source go on.
        graph.subscriber("slow").hold();
        for n in 0..12 {
            write(&database, &format!("UPDATE person SET name = 'held-{n}' WHERE id = 1")).await?;
        }
        let held = stalled(graph.subscriber("slow")).await?.context("held position")?;
        graph.converge(&database, &["strict", "reset", "m"]).await?;

        // `strict` misses changes while stopped, then catches up.
        let before = graph.rows("strict").await?;
        let delivered = graph.subscriber("strict").delivered().len();
        graph.stop("strict").await?;
        write(
            &database,
            "BEGIN; UPDATE person SET name = 'missed' WHERE id = 2; DELETE FROM person WHERE id = 3; \
             INSERT INTO person VALUES (6, 'missed'); COMMIT;
             UPDATE person SET name = 'missed again' WHERE id = 4;",
        )
        .await?;
        graph.converge(&database, &["reset", "m"]).await?;
        assert!(
            confirmed(&database, &slot).await? <= held.feedback_lsn(),
            "the held subscriber holds the slot's confirmation"
        );
        graph.start("strict").await?;
        graph.converge(&database, &["strict", "reset", "m"]).await?;
        let caught_up = graph.subscriber("strict").delivered();
        assert_eq!(
            replay("strict", &before, &caught_up[delivered..])?,
            table(&database).await?,
            "the missed changes arrived exactly once"
        );
        assert_contiguous("strict", &caught_up);
        assert_eq!(graph.subscriber("strict").reset_generation(), 0, "no reset");
        assert_eq!(walsender(&database, &slot).await?, Some(pid), "no source restart");
        assert_feedback_held(&database, &slot, &graph).await?;

        // Release `slow`: the slot follows the active subscribers past
        // `reset` while it is stopped.
        graph.subscriber("slow").release();
        graph.converge(&database, &all).await?;
        let stopped = graph.subscriber("reset").position()?.context("reset position")?;
        graph.stop("reset").await?;
        write(&database, "UPDATE person SET name = 'released' WHERE id = 5").await?;
        graph.converge(&database, &["slow", "strict", "m"]).await?;
        tokio::time::timeout(DEADLINE, async {
            while confirmed(&database, &slot).await? <= stopped.feedback_lsn() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Result::<()>::Ok(())
        })
        .await
        .context("the slot kept the stopped subscriber's history")??;
        graph.start("reset").await?;
        graph.converge(&database, &all).await?;
        assert_eq!(graph.subscriber("reset").reset_generation(), 1, "only it reset");
        for label in ["slow", "strict"] {
            assert_eq!(graph.subscriber(label).reset_generation(), 0, "{label}");
        }
        for label in ["slow", "strict", "m"] {
            assert_contiguous(label, &graph.subscriber(label).delivered());
        }
        assert_eq!(walsender(&database, &slot).await?, Some(pid), "no source restart");
        assert_eq!(main_slot(&database).await?, slot);
        assert_feedback_held(&database, &slot, &graph).await?;
        Result::<()>::Ok(())
    }
    .await;
    graph.shutdown().await?;
    checked?;
    database.shutdown().await
}

/// Ports `actual_postgres_crash_keeps_offline_query_changes_and_recovers_exact_rows`.
/// With every subscriber stopped, changes are made, and the database server
/// is killed and started again on the same data. The stopped durable
/// subscriber's history is kept (nobody running holds it, and it is under
/// the limit), the slot never confirms what it has not seen, and when it
/// returns it catches up exactly, without a reset; the memory subscriber
/// takes a new snapshot. After a process reopen both are still exact and
/// the slot is still not ahead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn stopped_subscribers_keep_their_changes_through_a_database_crash() -> Result<()> {
    let mut database = Database::with_fixed_port().await?;
    write(
        &database,
        "INSERT INTO person SELECT n, 'initial-' || n FROM generate_series(1, 5) n",
    )
    .await?;
    let directory = tempfile::tempdir()?;
    let all = ["a", "m"];
    let graph = Graph::open(
        &database,
        directory.path(),
        vec![
            Subscriber::new(Spec::durable("a"))?,
            Subscriber::new(Spec::memory("m"))?,
        ],
    )
    .await?;
    let checked = async {
        write(&database, "UPDATE person SET name = 'before' WHERE id = 1").await?;
        graph.converge(&database, &all).await?;
        let slot = main_slot(&database).await?;
        let before = graph.rows("a").await?;
        let delivered = graph.subscriber("a").delivered().len();
        for label in all {
            graph.stop(label).await?;
        }
        let saved = graph.subscriber("a").position()?.context("a's position")?;
        write(
            &database,
            "BEGIN; UPDATE person SET name = 'offline' WHERE id = 2;              DELETE FROM person WHERE id = 3; INSERT INTO person VALUES (9, 'offline'); COMMIT;
             UPDATE person SET name = 'offline again' WHERE id = 4; CHECKPOINT;",
        )
        .await?;
        // The source reads on, but never confirms what nobody has seen.
        tokio::time::sleep(Duration::from_secs(1)).await;
        anyhow::ensure!(
            confirmed(&database, &slot).await? <= saved.feedback_lsn(),
            "the slot confirmed changes the stopped subscriber never saw"
        );
        assert_eq!(
            graph.subscriber("a").position()?,
            Some(saved.clone()),
            "a stopped subscriber acknowledges nothing"
        );
        let expected = table(&database).await?;

        let server = postmaster(&database).await?;
        database.crash_and_restart().await?;
        assert_ne!(postmaster(&database).await?, server, "the server restarted");
        assert_eq!(table(&database).await?, expected, "the database kept its rows");
        assert_eq!(main_slot(&database).await?, slot);
        anyhow::ensure!(
            confirmed(&database, &slot).await? <= saved.feedback_lsn(),
            "the slot confirmed changes the stopped subscriber never saw"
        );

        for label in all {
            graph.start(label).await?;
        }
        graph.converge(&database, &all).await?;
        let caught_up = graph.subscriber("a").delivered();
        assert_eq!(
            replay("a", &before, &caught_up[delivered..])?,
            expected,
            "the offline changes arrived exactly once"
        );
        assert_contiguous("a", &caught_up);
        assert_eq!(graph.subscriber("a").reset_generation(), 0, "no reset");
        assert_feedback_held(&database, &slot, &graph).await?;
        Result::<String>::Ok(slot)
    }
    .await;
    graph.shutdown().await?;
    let slot = checked?;

    // A process reopen: both are exact, and the slot is still not ahead.
    let graph = Graph::open(
        &database,
        directory.path(),
        vec![
            Subscriber::new(Spec::durable("a"))?,
            Subscriber::new(Spec::memory("m"))?,
        ],
    )
    .await?;
    let checked = async {
        write(
            &database,
            "UPDATE person SET name = 'reopened' WHERE id = 5",
        )
        .await?;
        graph.converge(&database, &all).await?;
        assert_eq!(graph.subscriber("a").reset_generation(), 0, "no reset");
        assert_contiguous("a", &graph.subscriber("a").delivered());
        assert_feedback_held(&database, &slot, &graph).await?;
        Result::<()>::Ok(())
    }
    .await;
    graph.shutdown().await?;
    checked?;
    database.shutdown().await
}

/// When the database server started.
async fn postmaster(database: &Database) -> Result<String> {
    Ok(database
        .client()
        .query_one("SELECT pg_postmaster_start_time()::text", &[])
        .await?
        .get(0))
}

/// A source without a coordinated snapshot (the fixture's own slot and
/// start position) declares catch-up too: durable subscribers subscribe
/// through its paired provider node, which starts them with the live stream.
/// A returning subscriber whose position the slot still retains catches up
/// from a temporary copy of that slot, without a reset, without a source
/// restart and without its siblings seeing anything again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn a_live_start_subscriber_catches_up_without_a_coordinated_snapshot() -> Result<()> {
    for output in [Output::Rows, Output::Transactions] {
        live_start_catch_up(output)
            .await
            .with_context(|| format!("{output:?}"))?;
    }
    Ok(())
}

async fn live_start_catch_up(output: Output) -> Result<()> {
    // The subscribers take no snapshot: the table starts empty.
    let database = Database::new().await?;
    let directory = tempfile::tempdir()?;
    let graph = Graph::open_live_start(
        output,
        &database,
        directory.path(),
        vec![
            Subscriber::new(Spec::durable("slow").lane(512))?,
            Subscriber::new(Spec::durable("strict"))?,
            Subscriber::new(Spec::memory_of(output, "m"))?,
        ],
    )
    .await?;
    let checked = async {
        let all = ["slow", "strict", "m"];
        write(
            &database,
            "INSERT INTO person SELECT n, 'live-' || n FROM generate_series(1, 5) n",
        )
        .await?;
        graph.converge(&database, &all).await?;
        let slot = database.config.slot_name.clone().context("fixture slot")?;
        let pid = walsender(&database, &slot).await?.context("streaming walsender")?;

        graph.subscriber("slow").hold();
        for n in 0..12 {
            write(&database, &format!("UPDATE person SET name = 'held-{n}' WHERE id = 1")).await?;
        }
        let held = stalled(graph.subscriber("slow")).await?.context("held position")?;
        graph.converge(&database, &["strict", "m"]).await?;

        let before = graph.rows("strict").await?;
        let delivered = graph.subscriber("strict").delivered().len();
        graph.stop("strict").await?;
        write(
            &database,
            "BEGIN; UPDATE person SET name = 'missed' WHERE id = 2; DELETE FROM person WHERE id = 3; \
             INSERT INTO person VALUES (6, 'missed'); COMMIT;
             UPDATE person SET name = 'missed again' WHERE id = 4;",
        )
        .await?;
        graph.converge(&database, &["m"]).await?;
        assert!(
            confirmed(&database, &slot).await? <= held.feedback_lsn(),
            "the held subscriber holds the slot's confirmation"
        );
        graph.start("strict").await?;
        graph.converge(&database, &["strict", "m"]).await?;
        let caught_up = graph.subscriber("strict").delivered();
        assert_eq!(
            replay("strict", &before, &caught_up[delivered..])?,
            table(&database).await?,
            "the missed changes arrived exactly once"
        );
        assert_contiguous("strict", &caught_up);
        assert_eq!(graph.subscriber("strict").reset_generation(), 0, "no reset");
        assert_eq!(walsender(&database, &slot).await?, Some(pid), "no source restart");

        graph.subscriber("slow").release();
        graph.converge(&database, &all).await?;
        for label in ["slow", "strict", "m"] {
            assert_contiguous(label, &graph.subscriber(label).delivered());
        }
        assert_eq!(walsender(&database, &slot).await?, Some(pid), "no source restart");
        assert_feedback_held(&database, &slot, &graph).await?;
        Result::<()>::Ok(())
    }
    .await;
    graph.shutdown().await?;
    checked?;
    database.shutdown().await
}

/// While every subscriber is stopped, the slot keeps WAL only up to
/// `stoppedHistoryLimitBytes`. Under the limit nothing is released. Beyond
/// it the source releases the oldest WAL, and writes never fail. The slot
/// records the release: a source restarted while every subscriber is still
/// stopped resumes there, and each returning subscriber learns its history
/// is gone. The AutoReset subscriber takes a new snapshot and the Strict one
/// fails, alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn stopped_subscribers_keep_history_only_up_to_the_limit() -> Result<()> {
    const LIMIT: u64 = 1 << 20;
    let database = seeded().await?;
    write(&database, "CREATE TABLE filler (id INTEGER NOT NULL)").await?;
    let directory = tempfile::tempdir()?;
    let graph = Graph::open_tuned(
        Output::Rows,
        &database,
        directory.path(),
        vec![
            Subscriber::new(Spec::durable("strict"))?,
            Subscriber::new(Spec::durable("reset").auto_reset())?,
        ],
        |settings| {
            settings.stopped_history_limit_bytes = LIMIT;
            settings.feedback_interval_ms = std::num::NonZeroU64::new(200).expect("interval");
        },
    )
    .await?;
    let checked = async {
        let all = ["strict", "reset"];
        graph.converge(&database, &all).await?;
        let slot = main_slot(&database).await?;
        graph.stop("strict").await?;
        graph.stop("reset").await?;
        let newest = [
            graph.subscriber("strict").position()?.context("strict")?,
            graph.subscriber("reset").position()?.context("reset")?,
        ]
        .into_iter()
        .map(|position| position.feedback_lsn())
        .max()
        .context("positions")?;
        // The last subscriber to stop holds the slot where it stopped.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let held = confirmed(&database, &slot).await?;
        assert!(held <= newest, "the slot confirmed past every subscriber");

        // Under the limit, the stopped subscribers' history is kept.
        write(&database, "UPDATE person SET name = 'kept' WHERE id = 1").await?;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let kept = confirmed(&database, &slot).await?;
        assert_eq!(kept, held, "history under the limit was released");

        // Beyond it, the oldest is released and every write succeeds.
        write(
            &database,
            "INSERT INTO filler SELECT generate_series(1, 200000)",
        )
        .await?;
        write(
            &database,
            "UPDATE person SET name = 'released' WHERE id = 2",
        )
        .await?;
        let wal_end: String = database
            .client()
            .query_one("SELECT pg_current_wal_lsn()::text", &[])
            .await?
            .get(0);
        let wal_end = lsn(&wal_end);
        tokio::time::timeout(DEADLINE, async {
            while confirmed(&database, &slot).await? <= newest {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Result::<()>::Ok(())
        })
        .await
        .context("the slot kept history beyond the limit")??;
        let released = confirmed(&database, &slot).await?;
        assert!(
            released <= wal_end,
            "the release stays behind the WAL end: {released:X} > {wal_end:X}"
        );

        // The slot records the release: a restarted source resumes there.
        graph.stop("source").await?;
        graph.start("source").await?;
        let observed = graph.core.computation_control()?.observed();
        assert!(
            observed.components[&source_id()].failure.is_none(),
            "{:?}",
            observed.components[&source_id()]
        );
        write(
            &database,
            "UPDATE person SET name = 'after restart' WHERE id = 3",
        )
        .await?;

        // Only the returning subscribers learn their history is gone.
        graph.start("reset").await?;
        graph.converge(&database, &["reset"]).await?;
        assert_eq!(
            graph.subscriber("reset").reset_generation(),
            1,
            "reset took a new snapshot"
        );
        let strict = graph.start("strict").await;
        let failed = match strict {
            Err(_) => true,
            Ok(()) => tokio::time::timeout(DEADLINE, async {
                loop {
                    let observed = graph.core.computation_control()?.observed();
                    if observed.components[&graph.subscriber("strict").spec.query()]
                        .failure
                        .is_some()
                    {
                        return Result::<bool>::Ok(true);
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .context("the strict subscriber did not fail")??,
        };
        assert!(failed, "the strict subscriber fails");
        assert_eq!(
            graph.subscriber("strict").reset_generation(),
            0,
            "strict never reset"
        );
        write(
            &database,
            "UPDATE person SET name = 'still running' WHERE id = 4",
        )
        .await?;
        graph.converge(&database, &["reset"]).await?;
        assert_eq!(main_slot(&database).await?, slot);
        Result::<()>::Ok(())
    }
    .await;
    graph.shutdown().await?;
    checked?;
    database.shutdown().await
}

/// A memory subscriber restarted while the source streams takes a new
/// snapshot from a temporary slot. The source is not restarted, the
/// siblings are untouched, and its result numbering continues.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn a_returning_memory_subscriber_resnapshots_without_stopping_the_source() -> Result<()> {
    let database = seeded().await?;
    let directory = tempfile::tempdir()?;
    let graph = Graph::open(
        &database,
        directory.path(),
        vec![
            Subscriber::new(Spec::durable("a"))?,
            Subscriber::new(Spec::memory("m"))?,
            Subscriber::new(Spec::memory("n"))?,
        ],
    )
    .await?;
    let checked = async {
        let all = ["a", "m", "n"];
        graph.converge(&database, &all).await?;
        write(&database, "UPDATE person SET name = 'before' WHERE id = 1").await?;
        graph.converge(&database, &all).await?;
        let slot = main_slot(&database).await?;
        let pid = walsender(&database, &slot).await?.context("streaming walsender")?;
        let last = graph
            .subscriber("m")
            .delivered()
            .last()
            .context("m delivered")?
            .sequence;
        graph.stop("m").await?;
        write(
            &database,
            "UPDATE person SET name = 'while stopped' WHERE id = 2; DELETE FROM person WHERE id = 3;",
        )
        .await?;
        graph.converge(&database, &["a", "n"]).await?;
        graph.start("m").await?;
        graph.converge(&database, &all).await?;
        write(&database, "INSERT INTO person VALUES (7, 'after')").await?;
        graph.converge(&database, &all).await?;
        let delivered = graph.subscriber("m").delivered();
        let restarted = delivered
            .iter()
            .filter(|delivered| delivered.sequence > last)
            .count();
        assert!(restarted > 0, "m continued its numbering above {last}");
        assert!(
            delivered.windows(2).all(|pair| pair[1].sequence > pair[0].sequence),
            "m's numbering never went back: {delivered:?}"
        );
        for label in ["a", "n"] {
            assert_contiguous(label, &graph.subscriber(label).delivered());
        }
        assert_eq!(graph.subscriber("a").reset_generation(), 0);
        assert_eq!(walsender(&database, &slot).await?, Some(pid), "no source restart");
        assert_eq!(main_slot(&database).await?, slot);
        assert_feedback_held(&database, &slot, &graph).await?;
        Result::<()>::Ok(())
    }
    .await;
    graph.shutdown().await?;
    checked?;
    database.shutdown().await
}

/// After a source restart the source resumes from the oldest subscriber,
/// below a sibling's position saved before the restart. While the restarted
/// source is still decoding a large unpublished transaction, the oldest
/// subscriber stops, and the view confirms the sibling's position before
/// this run emitted it again. The source accepts that confirmation as
/// feedback and keeps streaming; the sibling sees nothing again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn a_source_restart_accepts_a_confirmation_beyond_where_it_resumed() -> Result<()> {
    let database = seeded().await?;
    write(&database, "CREATE TABLE filler (id INTEGER NOT NULL)").await?;
    let directory = tempfile::tempdir()?;
    let graph = Graph::open(
        &database,
        directory.path(),
        vec![
            Subscriber::new(Spec::durable("ahead"))?,
            Subscriber::new(Spec::durable("behind").lane(512))?,
        ],
    )
    .await?;
    let checked = async {
        graph.converge(&database, &["ahead", "behind"]).await?;
        graph.subscriber("behind").hold();
        write(&database, "UPDATE person SET name = 'held' WHERE id = 5").await?;
        let behind = stalled(graph.subscriber("behind"))
            .await?
            .context("behind")?;
        // Slow to decode again after the restart: nothing of it is
        // published.
        write(
            &database,
            "INSERT INTO filler SELECT generate_series(1, 150000)",
        )
        .await?;
        for n in 0..12 {
            write(
                &database,
                &format!("UPDATE person SET name = 'ahead-{n}' WHERE id = 1"),
            )
            .await?;
        }
        graph.converge(&database, &["ahead"]).await?;
        let ahead = graph.subscriber("ahead").position()?.context("ahead")?;
        assert!(ahead.commit_lsn > behind.commit_lsn);
        let delivered = graph.subscriber("ahead").delivered().len();
        let slot = main_slot(&database).await?;

        // Restart only the source: it resumes from `behind`. `behind`
        // stops, so the view confirms `ahead`'s position.
        graph.stop("source").await?;
        graph.start("source").await?;
        graph.subscriber("behind").release();
        graph.stop("behind").await?;
        let started = std::time::Instant::now();
        tokio::time::timeout(DEADLINE * 2, async {
            while confirmed(&database, &slot).await? < ahead.feedback_lsn() {
                let observed = graph.core.computation_control()?.observed();
                anyhow::ensure!(
                    observed.components[&source_id()].failure.is_none(),
                    "the source failed: {:?}",
                    observed.components[&source_id()]
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Result::<()>::Ok(())
        })
        .await
        .context("feedback did not follow the view")??;
        println!("feedback followed the view after {:?}", started.elapsed());
        write(
            &database,
            "UPDATE person SET name = 'after restart' WHERE id = 2",
        )
        .await?;
        graph.converge(&database, &["ahead"]).await?;
        let observed = graph.core.computation_control()?.observed();
        assert!(
            observed.components[&source_id()].failure.is_none(),
            "{:?}",
            observed.components[&source_id()]
        );
        let after = graph.subscriber("ahead").delivered();
        assert_eq!(after.len(), delivered + 1, "only the new change");
        assert_contiguous("ahead", &after);
        assert_eq!(graph.subscriber("ahead").reset_generation(), 0);
        assert_feedback_held(&database, &slot, &graph).await?;
        Result::<()>::Ok(())
    }
    .await;
    graph.shutdown().await?;
    checked?;
    database.shutdown().await
}

/// The labels of the end-to-end graph.
fn end_to_end_specs() -> Vec<Spec> {
    vec![
        Spec::durable("a"),
        Spec::durable("b").lane(512).auto_reset(),
        Spec::memory("m"),
    ]
}

/// The process the end-to-end test crashes: it holds `b` behind `a`, then
/// exits without stopping anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "process-exit child launched by the subscriber crash test"]
async fn subscriber_crash_child() -> Result<()> {
    let Some(directory) = std::env::var_os(CRASH) else {
        return Ok(());
    };
    let config: PostgresTransactionConfig =
        serde_json::from_str(&std::env::var("DRASI_PG_SUBSCRIBER_CONFIG")?)?;
    let database = Database::attach(config).await?;
    let subscribers = end_to_end_specs()
        .into_iter()
        .map(Subscriber::new)
        .collect::<Result<Vec<_>>>()?;
    let graph = Graph::open(&database, Path::new(&directory), subscribers).await?;
    graph.converge(&database, &["a", "b", "m"]).await?;
    graph.subscriber("b").hold();
    for n in 0..12 {
        write(
            &database,
            &format!("UPDATE person SET name = 'crash-{n}' WHERE id = 1"),
        )
        .await?;
    }
    let behind = stalled(graph.subscriber("b"))
        .await?
        .context("b position")?;
    graph.converge(&database, &["a", "m"]).await?;
    let ahead = graph.subscriber("a").position()?.context("a position")?;
    anyhow::ensure!(ahead.commit_lsn > behind.commit_lsn, "b is not behind a");
    println!(
        "SUBSCRIBER-CRASH:{}:{}",
        ahead.commit_lsn, behind.commit_lsn
    );
    std::process::exit(CRASH_EXIT)
}

/// Durable and memory subscribers at different positions through a process
/// crash, then a restart of one, a subscribe and an unsubscribe. After the
/// crash the source starts at once from its recorded view; each durable
/// subscriber resumes at its own committed position, exactly, without a
/// reset; the memory subscriber takes a new snapshot. Afterwards no
/// lifecycle change of one subscriber restarts the walsender or resets
/// another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn subscribers_resume_at_their_committed_positions_after_a_crash() -> Result<()> {
    let database = seeded().await?;
    let directory = tempfile::tempdir()?;
    let output = tokio::time::timeout(
        Duration::from_secs(180),
        tokio::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "subscribers::subscriber_crash_child",
                "--ignored",
                "--nocapture",
            ])
            .env(CRASH, directory.path())
            .env(
                "DRASI_PG_SUBSCRIBER_CONFIG",
                serde_json::to_string(&database.config)?,
            )
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    let stdout = String::from_utf8_lossy(&output.stdout);
    anyhow::ensure!(
        output.status.code() == Some(CRASH_EXIT),
        "crash child failed: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let (ahead, behind) = stdout
        .lines()
        .find_map(|line| line.strip_prefix("SUBSCRIBER-CRASH:"))
        .and_then(|line| line.split_once(':'))
        .context("crash evidence")?;
    let (ahead, behind): (u64, u64) = (ahead.parse()?, behind.parse()?);
    let slot = main_slot(&database).await?;
    tokio::time::timeout(DEADLINE, async {
        while walsender(&database, &slot).await?.is_some() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Result::<()>::Ok(())
    })
    .await??;
    assert!(
        confirmed(&database, &slot).await? <= behind,
        "the slot confirmed past the subscriber that was behind"
    );
    write(
        &database,
        "UPDATE person SET name = 'while down' WHERE id = 2",
    )
    .await?;

    let subscribers = end_to_end_specs()
        .into_iter()
        .map(Subscriber::new)
        .collect::<Result<Vec<_>>>()?;
    let mut graph = Graph::open(&database, directory.path(), subscribers).await?;
    let checked = async {
        let all = ["a", "b", "m"];
        graph.converge(&database, &all).await?;
        for label in ["a", "b"] {
            assert_eq!(
                graph.subscriber(label).reset_generation(),
                0,
                "{label} was reset"
            );
        }
        assert!(graph.subscriber("a").position()?.context("a")?.commit_lsn > ahead);
        assert_feedback_held(&database, &slot, &graph).await?;
        assert_eq!(main_slot(&database).await?, slot);
        let pid = walsender(&database, &slot)
            .await?
            .context("streaming walsender")?;
        // Every durable subscriber's changes after the crash replay exactly
        // over the rows it had committed: it resumed at its own position.
        for label in ["a", "b"] {
            assert_contiguous(label, &graph.subscriber(label).delivered());
        }

        // A restart of one, a subscribe and an unsubscribe.
        graph.stop("b").await?;
        write(
            &database,
            "UPDATE person SET name = 'b stopped' WHERE id = 3",
        )
        .await?;
        graph.converge(&database, &["a", "m"]).await?;
        graph.start("b").await?;
        graph.add(Spec::durable("c")).await?;
        write(&database, "INSERT INTO person VALUES (8, 'with c')").await?;
        graph.converge(&database, &["a", "b", "m", "c"]).await?;
        graph.remove("c").await?;
        graph.stop("m").await?;
        graph.start("m").await?;
        write(&database, "DELETE FROM person WHERE id = 8").await?;
        graph.converge(&database, &all).await?;
        assert_eq!(
            walsender(&database, &slot).await?,
            Some(pid),
            "no source restart"
        );
        assert_eq!(graph.subscriber("a").reset_generation(), 0);
        assert_contiguous("a", &graph.subscriber("a").delivered());
        assert_feedback_held(&database, &slot, &graph).await?;
        Result::<()>::Ok(())
    }
    .await;
    graph.shutdown().await?;
    checked?;
    database.shutdown().await
}

/// A large transaction streams its rows with partial positions while
/// several subscribers read it. One subscriber stops inside it, and the
/// walsender is terminated. The source reconnects at that subscriber's
/// partial position and replays the rest of the transaction, numbering above
/// everything it sent. The others drop the rows they already handled, and
/// the slot's feedback never passes the partial transaction.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn partial_feedback_and_a_reconnect_filter_queued_duplicates() -> Result<()> {
    let database = seeded().await?;
    let directory = tempfile::tempdir()?;
    let graph = Graph::open(
        &database,
        directory.path(),
        vec![
            Subscriber::new(Spec::durable("a").lane(8192))?,
            Subscriber::new(Spec::durable("b"))?,
            Subscriber::new(Spec::memory("m"))?,
        ],
    )
    .await?;
    let checked = async {
        let all = ["a", "b", "m"];
        graph.converge(&database, &all).await?;
        let slot = main_slot(&database).await?;
        let before = graph.rows("b").await?;
        let delivered = graph.subscriber("b").delivered().len();
        // Larger than maxTransactionChanges (16): its rows stream.
        write(
            &database,
            "INSERT INTO person SELECT n, 'bulk-' || n FROM generate_series(1000, 5999) n",
        )
        .await?;
        wait("a partial position", || {
            Ok(graph
                .subscriber("a")
                .position()?
                .is_some_and(|position| !position.complete()))
        })
        .await?;
        graph.subscriber("a").hold();
        let partial = stalled(graph.subscriber("a")).await?.context("partial")?;
        assert!(!partial.complete(), "a stopped inside the transaction");
        graph.converge(&database, &["b", "m"]).await?;
        let feedback = confirmed(&database, &slot).await?;
        assert!(
            feedback < partial.commit_lsn,
            "feedback {feedback:X} passed the partial transaction {partial:?}; b is at {:?}",
            graph.subscriber("b").position()?
        );
        let source = |graph: &Graph| -> Result<_> {
            let observed = graph.core.computation_control()?.observed();
            let source = &observed.components[&source_id()];
            anyhow::ensure!(source.failure.is_none(), "the source failed: {source:?}");
            Ok((source.generation, source.operation))
        };
        let activation = source(&graph)?;
        let pid = walsender(&database, &slot)
            .await?
            .context("streaming walsender")?;
        let terminated: bool = database
            .client()
            .query_one("SELECT pg_terminate_backend($1)", &[&pid])
            .await?
            .get(0);
        assert!(terminated);
        tokio::time::timeout(DEADLINE, async {
            loop {
                match walsender(&database, &slot).await? {
                    Some(next) if next != pid => return Result::<()>::Ok(()),
                    _ => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
        })
        .await
        .context("the source did not reconnect")??;
        graph.subscriber("a").release();
        graph.converge(&database, &all).await?;
        write(
            &database,
            "UPDATE person SET name = 'after reconnect' WHERE id = 1",
        )
        .await?;
        graph.converge(&database, &all).await?;
        assert_eq!(
            replay(
                "b",
                &before,
                &graph.subscriber("b").delivered()[delivered..]
            )?,
            table(&database).await?
        );
        assert_eq!(
            source(&graph)?,
            activation,
            "the source reconnected within its activation"
        );
        for label in ["a", "b"] {
            assert_eq!(graph.subscriber(label).reset_generation(), 0, "{label}");
            assert_contiguous(label, &graph.subscriber(label).delivered());
        }
        assert_contiguous("m", &graph.subscriber("m").delivered());
        assert_feedback_held(&database, &slot, &graph).await?;
        Result::<()>::Ok(())
    }
    .await;
    graph.shutdown().await?;
    checked?;
    database.shutdown().await
}

/// How a late subscriber's snapshot is interrupted part-way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Interrupt {
    /// Its reader's backend is terminated.
    Fail,
    /// The subscriber is stopped.
    Cancel,
}

/// A second connection to the fixture database.
async fn connection(database: &Database) -> Result<tokio_postgres::Client> {
    let mut settings = tokio_postgres::Config::new();
    settings
        .host(&database.config.host)
        .port(database.config.port)
        .user(&database.config.user)
        .password(database.config.password.expose())
        .dbname(&database.config.database);
    let (client, connection) = settings.connect(NoTls).await?;
    tokio::spawn(connection);
    Ok(client)
}

/// The backend of the one session waiting on a lock other than `locker`'s:
/// the late snapshot's reader.
async fn blocked_reader(database: &Database, locker: i32) -> Result<i32> {
    tokio::time::timeout(DEADLINE, async {
        loop {
            let rows = database
                .client()
                .query(
                    "SELECT pid FROM pg_stat_activity WHERE datname = current_database() \
                     AND wait_event_type = 'Lock' AND pid <> $1",
                    &[&locker],
                )
                .await?;
            if let Some(row) = rows.first() {
                return Result::<i32>::Ok(row.get(0));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("the late snapshot never waited on the table lock")?
}

/// Waits until no temporary slot is left.
async fn no_temporary_slots(database: &Database) -> Result<()> {
    tokio::time::timeout(DEADLINE, async {
        loop {
            let count: i64 = database
                .client()
                .query_one(
                    "SELECT count(*) FROM pg_replication_slots WHERE temporary",
                    &[],
                )
                .await?
                .get(0);
            if count == 0 {
                return Result::<()>::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("a temporary slot was left behind")?
}

/// A late subscriber's snapshot (exported from a temporary slot while the
/// source streams) is interrupted part-way, while it waits on a lock held
/// on the table. It never completes: the subscriber publishes no position
/// and no completed bootstrap, the temporary slot is gone, and the main
/// slot's confirmation only follows the running sibling. The source and the
/// sibling are untouched. Started again, the late subscriber takes a new
/// snapshot on its own.
async fn interrupted_late_snapshot(
    output: Output,
    storage: Storage,
    interrupt: Interrupt,
) -> Result<()> {
    let database = seeded().await?;
    let directory = tempfile::tempdir()?;
    let mut graph = Graph::open_output(
        output,
        &database,
        directory.path(),
        vec![Subscriber::new(Spec::durable("a"))?],
    )
    .await?;
    let checked = async {
        graph.converge(&database, &["a"]).await?;
        let slot = main_slot(&database).await?;
        let pid = walsender(&database, &slot)
            .await?
            .context("streaming walsender")?;
        let before = confirmed(&database, &slot).await?;
        let locker = connection(&database).await?;
        locker
            .batch_execute("BEGIN; LOCK TABLE person IN ACCESS EXCLUSIVE MODE")
            .await?;
        let locker_pid: i32 = locker
            .query_one("SELECT pg_backend_pid()", &[])
            .await?
            .get(0);
        let spec = match storage {
            Storage::Memory => Spec::memory("late").auto_reset(),
            Storage::Durable => Spec::durable("late").auto_reset(),
        };
        graph.add_starting(spec).await?;
        let reader = blocked_reader(&database, locker_pid).await?;
        match interrupt {
            Interrupt::Fail => {
                let terminated: bool = database
                    .client()
                    .query_one("SELECT pg_terminate_backend($1)", &[&reader])
                    .await?
                    .get(0);
                assert!(terminated);
                tokio::time::timeout(DEADLINE, async {
                    loop {
                        let observed = graph.core.computation_control()?.observed();
                        if observed.components[&graph.subscriber("late").spec.query()]
                            .failure
                            .is_some()
                        {
                            return Result::<()>::Ok(());
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .context("the late subscriber did not fail")??;
            }
            Interrupt::Cancel => graph.stop("late").await?,
        }
        locker.batch_execute("ROLLBACK").await?;
        drop(locker);
        let late = graph.subscriber("late").progress.snapshot();
        assert!(!late.bootstrap_complete, "{interrupt:?}: completed");
        assert!(
            graph.subscriber("late").position()?.is_none(),
            "{interrupt:?}: a position was published"
        );
        assert!(graph.subscriber("late").delivered().is_empty());
        no_temporary_slots(&database).await?;
        assert_eq!(main_slot(&database).await?, slot);

        // The sibling and the source go on; the slot follows the sibling.
        write(&database, "UPDATE person SET name = 'after' WHERE id = 1").await?;
        graph.converge(&database, &["a"]).await?;
        assert_eq!(
            walsender(&database, &slot).await?,
            Some(pid),
            "no source restart"
        );
        assert_eq!(graph.subscriber("a").reset_generation(), 0);
        assert_contiguous("a", &graph.subscriber("a").delivered());
        assert!(confirmed(&database, &slot).await? >= before);
        assert_feedback_held(&database, &slot, &graph).await?;

        // Started again, it takes a new snapshot on its own.
        if interrupt == Interrupt::Fail {
            graph.stop("late").await?;
        }
        graph.start("late").await?;
        graph.converge(&database, &["a", "late"]).await?;
        assert_eq!(
            walsender(&database, &slot).await?,
            Some(pid),
            "no source restart"
        );
        assert_eq!(graph.subscriber("a").reset_generation(), 0);
        no_temporary_slots(&database).await?;
        Result::<()>::Ok(())
    }
    .await;
    graph.shutdown().await?;
    checked?;
    database.shutdown().await
}

/// A late durable subscriber whose snapshot reader fails part-way never
/// completes its snapshot or confirms its partial rows (ledger entry 12).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn a_failed_late_snapshot_never_completes_or_confirms_its_partial_rows() -> Result<()> {
    for output in [Output::Rows, Output::Transactions] {
        interrupted_late_snapshot(output, Storage::Durable, Interrupt::Fail)
            .await
            .with_context(|| format!("{output:?}"))?;
    }
    Ok(())
}

/// A late memory subscriber stopped part-way through its snapshot publishes
/// no position and moves no slot feedback (ledger entry 13).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn a_cancelled_memory_snapshot_publishes_no_position_or_slot_feedback() -> Result<()> {
    interrupted_late_snapshot(Output::Rows, Storage::Memory, Interrupt::Cancel).await
}

async fn interrupted_late_snapshots() -> Result<()> {
    for interrupt in [Interrupt::Fail, Interrupt::Cancel] {
        interrupted_late_snapshot(Output::Transactions, Storage::Durable, interrupt)
            .await
            .with_context(|| format!("{interrupt:?}"))?;
    }
    Ok(())
}

/// Late durable snapshots of whole transactions interrupted by a failure or
/// a stop leave no slot and restart alone (ledger entries 22 and 23).
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn interrupted_late_snapshots_leave_no_slot_and_restart_alone_current_thread() -> Result<()> {
    interrupted_late_snapshots().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn interrupted_late_snapshots_leave_no_slot_and_restart_alone_multi_thread() -> Result<()> {
    interrupted_late_snapshots().await
}
