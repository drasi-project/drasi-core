// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_core::{
    graph::IndexProvider,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::{graph::*, management::*, DrasiLib};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::Write,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

/// Hang guard for the waits that poll for progress. Lifecycle operations are
/// awaited to completion: under heavy load starting a query has taken longer
/// than this, and the test runner's slow-test timeout is their watchdog.
const DEADLINE: Duration = Duration::from_secs(15);
const QUERY_ID: &str = "91cac0b0-2a36-5999-9de4-99597dc9ab6e";

fn effect_sequences(root: &Path, instance: &str) -> Result<Vec<u64>> {
    let records = std::fs::read_to_string(root.join(format!("{instance}.jsonl")))?;
    records
        .lines()
        .map(|line| {
            let record: Value = serde_json::from_str(line)?;
            let sequence = record["sequence"].as_u64().context("effect sequence")?;
            let diffs: Vec<drasi_lib::channels::ResultDiff> =
                serde_json::from_value(record["diffs"].clone())?;
            let after = match diffs.as_slice() {
                [drasi_lib::channels::ResultDiff::Add { data, .. }] => data,
                [drasi_lib::channels::ResultDiff::Update { after, .. }]
                | [drasi_lib::channels::ResultDiff::Aggregation { after, .. }] => after,
                _ => anyhow::bail!("unexpected aggregate effect {diffs:?}"),
            };
            anyhow::ensure!(
                after == &json!({"total":sequence as f64}),
                "effect does not match committed aggregate"
            );
            Ok(sequence)
        })
        .collect()
}

struct Resources {
    root: PathBuf,
    consumers: Arc<dyn IndexProvider>,
    indexes: BTreeMap<String, Arc<dyn IndexProvider>>,
    configuration: Arc<RedbConfigurationStore>,
    catalogs: Mutex<BTreeMap<String, QueryResultsCatalog>>,
    channels: Mutex<BTreeMap<String, Weak<QosChannel>>>,
}

impl Resources {
    fn new(root: &Path) -> Result<Arc<Self>> {
        let indexes = ["left", "right"]
            .into_iter()
            .map(|instance| {
                let provider: Arc<dyn IndexProvider> =
                    lib_integration_tests::rocksdb_indexes(root.join("indexes").join(instance));
                (instance.to_owned(), provider)
            })
            .collect();
        Ok(Arc::new(Self {
            root: root.to_owned(),
            consumers: Arc::new(
                drasi_index_rocksdb::provider::RocksDbGraphIndexProvider::new(
                    root.join("consumers"),
                    drasi_index_rocksdb::RocksIndexOptions::new(false, false, Default::default()),
                ),
            ),
            indexes,
            configuration: Arc::new(RedbConfigurationStore::new(
                root.join("config.redb"),
                [37; 32],
            )?),
            catalogs: Mutex::new(BTreeMap::new()),
            channels: Mutex::new(BTreeMap::new()),
        }))
    }
    fn channel(&self, instance: &str, resource: &str) -> Result<Arc<QosChannel>> {
        self.channels
            .lock()
            .expect("channel observations")
            .get(&format!("{instance}/{resource}"))
            .and_then(Weak::upgrade)
            .context("QoS channel")
    }
    fn catalog(&self, instance: &str) -> Result<QueryResultsCatalog> {
        self.catalogs
            .lock()
            .expect("query catalogs")
            .get(instance)
            .cloned()
            .context("query catalog")
    }
    fn log(&self, instance: &str) -> PathBuf {
        self.root.join(format!("{instance}-input.log"))
    }
    /// Append item `id` to the instance's input log, outside the graph.
    async fn append(&self, instance: &str, id: u64) -> Result<()> {
        let path = self.log(instance);
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        writeln!(file, "{id}")?;
        file.sync_all()?;
        assert_eq!(std::fs::read_to_string(&path)?.lines().count() as u64, id);
        Ok(())
    }
}

/// An append-only item log outside the graph: the input of the item-log
/// source, which may grow while the source is stopped.
struct ItemLog(PathBuf);

/// Reads the item log from the position its port view confirms (the oldest
/// position its subscribers saved): a source with an external store that
/// replays what its subscribers have not processed.
struct ItemLogSource {
    descriptor: ComponentDescriptor,
    log: Arc<ItemLog>,
    stream: StreamId,
    cursor: u64,
    progress: Option<Arc<QuerySourceProgress>>,
}

#[async_trait]
impl Component for ItemLogSource {
    /// It can read its log again from any position, so the bind-time
    /// catch-up check accepts its durable subscribers. Without an ordering
    /// rule the graph never pins it back.
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared().with_rereads()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn start(&mut self, _context: &drasi_lib::graph::StartContext) -> Result<()> {
        self.cursor = 0;
        if let Some(progress) = &self.progress {
            let snapshot = progress.wait_ready().await?;
            anyhow::ensure!(snapshot.persistent, "resume requires persistent progress");
            // Its subscribers save its changes under its stream, numbered by
            // their position in the log.
            self.cursor = snapshot
                .checkpoints
                .get(&SourceProgressKey::Stream(self.stream.clone()))
                .map_or(0, |checkpoint| checkpoint.sequence);
        }
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    drasi_lib::passive_component_lifecycle!(@hook stop, StopContext);
    async fn dispose(&mut self, context: &drasi_lib::graph::DisposeContext) -> Result<()> {
        anyhow::ensure!(
            !context.erases_owned_state(),
            "this component does not support permanent state removal"
        );
        Ok(())
    }
}

#[async_trait]
impl EnvelopeSource for ItemLogSource {
    fn recovery_progress(&self) -> Option<Arc<QuerySourceProgress>> {
        self.progress.clone()
    }

    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        loop {
            let items = match std::fs::read_to_string(&self.log.0) {
                Ok(text) => text.lines().count() as u64,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
                Err(error) => return Err(error.into()),
            };
            if items > self.cursor {
                let id = self.cursor + 1;
                let change = SourceChange::Insert {
                    element: Element::Node {
                        metadata: ElementMetadata {
                            reference: ElementReference::new("input", &id.to_string()),
                            labels: Arc::from([Arc::from("Item")]),
                            effective_from: id,
                        },
                        properties: ElementPropertyMap::from(json!({"value":1})),
                    },
                };
                let envelope = GraphChangeCodec::encode_change(
                    change,
                    self.stream.clone(),
                    id,
                    chrono::DateTime::from_timestamp_millis(i64::try_from(id)?),
                )?;
                self.cursor = id;
                return Ok(Some(OutputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("out")?,
                    envelope,
                }));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

struct ItemLogSourceFactory(FactoryDescriptor);

impl ItemLogSourceFactory {
    fn new() -> Result<Self> {
        Ok(Self(FactoryDescriptor {
            implementation: ImplementationIdentity::try_new("test/item-log-source", "1")?,
            role: ComponentRole::Source,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::from([(
                    Arc::from("stream"),
                    ConfigurationField {
                        constraint: None,
                        value_type: ConfigurationType::String,
                        required: true,
                        secret: false,
                    },
                )]),
                allow_additional: false,
            },
            dependencies: BTreeMap::from([
                (
                    Arc::from("log"),
                    ResourceRequirement::exactly_one::<ItemLog>(ResourceRole::StateStore),
                ),
                (
                    Arc::from("source_progress"),
                    ResourceRequirement::exactly_one::<drasi_lib::graph::QueryIndexProviderResource>(
                        ResourceRole::IndexBackend,
                    ),
                ),
            ]),
        }))
    }
}

#[async_trait]
impl ComponentFactory for ItemLogSourceFactory {
    fn describe(
        &self,
        _context: &drasi_lib::graph::ConstructionContext,
    ) -> anyhow::Result<drasi_lib::graph::ComponentDescription> {
        Ok(drasi_lib::graph::ComponentDescription::undeclared().with_rereads())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.0
    }
    fn validate(&self, _: &ComponentSpecification) -> Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let creation = || -> Result<ItemLogSource> {
            let log = context
                .resources::<ItemLog>("log")?
                .pop()
                .context("item log")?;
            let store = context
                .resources::<drasi_lib::graph::QueryIndexProviderResource>("source_progress")?
                .pop()
                .context("source progress storage")?;
            let progress = QuerySourceProgress::port_view(
                context.graph_id.clone(),
                context.component_id.clone(),
                Some(store.0.clone()),
            )?;
            let stream = context.configuration()["stream"]
                .as_str()
                .context("source stream")?;
            Ok(ItemLogSource {
                descriptor: context.specification.descriptor.clone(),
                log,
                stream: StreamId::try_new(stream)?,
                cursor: 0,
                progress: Some(Arc::new(progress)),
            })
        };
        Ok(ConstructedComponent::source(Box::new(
            creation().map_err(ComponentCreationError::terminal)?,
        )))
    }
}

fn channel_definition() -> QosChannelDefinition {
    QosChannelDefinition {
        stream: StreamId::try_new("query/out").expect("stream"),
        capacity: NonZeroUsize::new(2).expect("capacity"),
        durable: true,
        retention: RetentionPolicy::Backpressure,
    }
}

/// This test's own resource kinds, named `test.integration/<kind>`.
fn fixture_entry(kind: &str) -> ResourceEntry {
    ResourceEntry::custom(format!("test.integration/{kind}"), json!({}))
        .expect("qualified fixture kind")
}

#[async_trait]
impl ManagementResourceResolver for Resources {
    async fn resolve(
        &self,
        instance: &str,
        graph_id: &str,
        specification: &ResourceSpecification,
        config: &ResourceEntry,
    ) -> Result<ResourceHandle> {
        let handle = match config
            .kind_name()
            .strip_prefix("test.integration/")
            .context("fixture resource kind")?
        {
            "log" => ResourceHandle::new(
                ResourceRole::StateStore,
                Arc::new(ItemLog(self.log(instance))),
            ),
            "indexes" => drasi_lib::graph::QueryIndexProviderResource::handle(
                ResourceRole::IndexBackend,
                self.indexes[instance].clone(),
            ),
            "progress" => ResourceHandle::new(
                ResourceRole::Checkpoint,
                Arc::new(QuerySourceProgressResource(Arc::new(
                    QuerySourceProgress::new(graph_id, ComponentId::try_new(QUERY_ID)?)?,
                ))),
            ),
            "catalog" => {
                let catalog = QueryResultsCatalog::new(graph_id)?;
                self.catalogs
                    .lock()
                    .expect("query catalogs")
                    .insert(instance.to_owned(), catalog.clone());
                ResourceHandle::new(ResourceRole::QueryCatalog, Arc::new(catalog))
            }
            "consumer" => ResourceHandle::new(
                ResourceRole::Checkpoint,
                Arc::new(DeliveryProgressResource(Arc::new(
                    IndexDeliveryProgress::open(
                        self.consumers.as_ref(),
                        instance,
                        &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000ee")
                            .expect("fixture UUID"),
                    )
                    .await?,
                ))),
            ),
            kind @ ("output" | "incoming") => {
                let channel = QosChannel::persistent(
                    if kind == "output" {
                        channel_definition()
                    } else {
                        incoming_definition()
                    },
                    self.indexes[instance]
                        .create_indexes(
                            graph_id,
                            &ComponentId::try_new(if kind == "output" {
                                "00000000-0000-0000-0000-000000000501"
                            } else {
                                "00000000-0000-0000-0000-000000000502"
                            })?,
                        )
                        .await?,
                    FactoryRegistry::standard()
                        .envelope_codec(NonZeroUsize::new(1024 * 1024).expect("codec limit"))?,
                    kind,
                )
                .await?;
                self.channels
                    .lock()
                    .expect("channel observations")
                    .insert(format!("{instance}/{kind}"), Arc::downgrade(&channel));
                channel.resource()
            }
            kind => anyhow::bail!("unsupported resource recipe {kind}"),
        };
        anyhow::ensure!(
            handle.role() == specification.role,
            "resource role mismatch"
        );
        Ok(handle)
    }
}

struct RecordingReaction {
    descriptor: ComponentDescriptor,
    path: PathBuf,
}

#[async_trait]
impl Component for RecordingReaction {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeReaction for RecordingReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        let sequence = QueryChangeCodec::query_sequence(&input.envelope)?;
        let query_result = QueryChangeCodec::to_query_result(&input.envelope)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        serde_json::to_writer(
            &mut file,
            &json!({"sequence":sequence,"diffs":query_result.results}),
        )?;
        writeln!(file)?;
        file.sync_all()?;
        Ok(())
    }
}

struct ReactionFactory(FactoryDescriptor);
impl ReactionFactory {
    fn new() -> Result<Self> {
        Ok(Self(FactoryDescriptor {
            implementation: ImplementationIdentity::try_new("test/checkpointed-reaction", "1")?,
            role: ComponentRole::Reaction,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::from([(
                    Arc::from("path"),
                    ConfigurationField {
                        constraint: None,
                        value_type: ConfigurationType::String,
                        required: true,
                        secret: false,
                    },
                )]),
                allow_additional: false,
            },
            dependencies: BTreeMap::from([(
                Arc::from("progress"),
                ResourceRequirement::exactly_one::<DeliveryProgressResource>(
                    ResourceRole::Checkpoint,
                ),
            )]),
        }))
    }
}
#[async_trait]
impl ComponentFactory for ReactionFactory {
    fn describe(
        &self,
        _context: &drasi_lib::graph::ConstructionContext,
    ) -> anyhow::Result<drasi_lib::graph::ComponentDescription> {
        Ok(drasi_lib::graph::ComponentDescription::undeclared())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.0
    }
    fn validate(&self, _: &ComponentSpecification) -> Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let progress = context
            .resources::<DeliveryProgressResource>("progress")
            .map_err(ComponentCreationError::terminal)?
            .pop()
            .context("consumer progress")
            .map_err(ComponentCreationError::terminal)?;
        let path = context.configuration()["path"]
            .as_str()
            .context("reaction path")
            .map_err(ComponentCreationError::terminal)?;
        let reaction = CheckpointedReaction::new(
            Box::new(RecordingReaction {
                descriptor: context.specification.descriptor.clone(),
                path: PathBuf::from(path),
            }),
            progress.0.clone(),
        )
        .map_err(ComponentCreationError::terminal)?;
        Ok(ConstructedComponent::reaction(Box::new(reaction)))
    }
}

fn resource(id: &str) -> ResourceId {
    ResourceId::try_new(id).expect("resource ID")
}
fn endpoint(id: &ComponentId, port: &str) -> Result<Endpoint> {
    Ok(Endpoint::new(id.clone(), PortId::try_new(port)?))
}
fn source_descriptor() -> Result<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        ComponentId::try_new("6019851a-ca7e-56a2-8f51-b608b0bcdeef")?,
        vec![PortDescriptor::new(
            PortId::try_new("out")?,
            PortDirection::Output,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
    )?)
}

fn incoming_definition() -> QosChannelDefinition {
    QosChannelDefinition {
        stream: StreamId::try_new("source/out").expect("stream"),
        ..channel_definition()
    }
}

fn desired(root: &Path, instance: &str, durable_input: bool) -> Result<DesiredInstance> {
    let mut topology = DesiredInstance::default().topology;
    for (id, role, owned) in [
        ("log", ResourceRole::StateStore, false),
        ("indexes", ResourceRole::IndexBackend, false),
        ("progress", ResourceRole::Checkpoint, false),
        ("catalog", ResourceRole::QueryCatalog, false),
        ("consumer", ResourceRole::Checkpoint, false),
        ("output", ResourceRole::StateStore, true),
    ] {
        topology.resources.push(ResourceSpecification {
            id: resource(id),
            role,
            ownership: if owned {
                ResourceOwnership::Graph
            } else {
                ResourceOwnership::Borrowed
            },
            binding: id.into(),
        });
        topology
            .resource_configurations
            .insert(resource(id), fixture_entry(id));
    }
    if durable_input {
        topology.resources.push(ResourceSpecification {
            id: resource("incoming"),
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Graph,
            binding: "incoming".into(),
        });
        topology
            .resource_configurations
            .insert(resource("incoming"), fixture_entry("incoming"));
    }
    let source = ComponentSpecification {
        descriptor: source_descriptor()?,
        role: ComponentRole::Source,
        completion: None,
        implementation: ItemLogSourceFactory::new()?
            .descriptor()
            .implementation
            .clone(),
        configuration_version: 1,
        configuration: BTreeMap::from([(
            Arc::from("stream"),
            ConfigurationValue::Literal(json!("source/out")),
        )]),
        dependencies: BTreeMap::from([
            (Arc::from("log"), vec![resource("log")]),
            (Arc::from("source_progress"), vec![resource("indexes")]),
        ]),
    };
    let definition = ContinuousQueryDefinition {
        graph_id: topology.graph_id.clone(),
        id: ComponentId::try_new(QUERY_ID)?,
        query: "MATCH (n:Item) RETURN sum(n.value) AS total".into(),
        language: GraphQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query/out")?,
        outbox_capacity: NonZeroUsize::new(16).expect("query outbox"),
    };
    let mut query = lib_integration_tests::query_factory().specification_from_config(
        definition.id.clone(),
        json!({"query": definition.query, "stream": "query/out", "outboxCapacity": 16}).into(),
    )?;
    query.dependencies = BTreeMap::from([
        (Arc::from("indexes"), vec![resource("indexes")]),
        (Arc::from("source_progress"), vec![resource("progress")]),
        (Arc::from("catalog"), vec![resource("catalog")]),
    ]);
    let reaction = ComponentSpecification {
        descriptor: ComponentDescriptor::try_new(
            ComponentId::try_new("dcead356-cd75-56ec-974a-fbc4d5aa7325")?,
            vec![PortDescriptor::new(
                PortId::try_new("in")?,
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?,
        role: ComponentRole::Reaction,
        completion: Some(ReactionCompletion::Handled),
        implementation: ReactionFactory::new()?.descriptor().implementation.clone(),
        configuration_version: 1,
        configuration: BTreeMap::from([(
            Arc::from("path"),
            ConfigurationValue::Literal(json!(root.join(format!("{instance}.jsonl")))),
        )]),
        dependencies: BTreeMap::from([(Arc::from("progress"), vec![resource("consumer")])]),
    };
    let source_id = source.descriptor.id().clone();
    let query_id = query.descriptor.id().clone();
    let reaction_id = reaction.descriptor.id().clone();
    for (name, spec, stream) in [
        ("source", source, Some("source/out")),
        ("query", query, Some("query/out")),
        ("reaction", reaction, None),
    ] {
        topology.components.push(DesiredComponent {
            descriptor: spec.descriptor.clone(),
            name: ComponentName::try_new(name)?,
            role: spec.role,
            completion: spec.completion,
            streams: match stream {
                Some(value) => {
                    BTreeMap::from([(PortId::try_new("out")?, StreamId::try_new(value)?)])
                }
                None => BTreeMap::new(),
            },
            lifecycle: LifecyclePolicy::default(),
            input_merge: InputMergePolicy::Arrival,
            construction: ComponentConstruction::Factory(spec),
            description: None,
            bindings: Default::default(),
            origin: None,
        });
    }
    topology.relationships = vec![
        DesiredRelationship {
            definition: EdgeDefinition::new(
                endpoint(&source_id, "out")?,
                endpoint(&query_id, "in")?,
            ),
            policy: RelationshipPolicy::default(),
            pipe: if durable_input {
                DesiredPipe::Qos(incoming_definition().pipe(
                    resource("incoming"),
                    "query",
                    SubscriptionStart::Earliest,
                ))
            } else {
                DesiredPipe::Bounded { capacity: 2 }
            },
        },
        DesiredRelationship {
            definition: EdgeDefinition::new(
                endpoint(&query_id, "out")?,
                endpoint(&reaction_id, "in")?,
            ),
            policy: RelationshipPolicy::default(),
            pipe: DesiredPipe::Qos(channel_definition().pipe(
                resource("output"),
                "reaction",
                SubscriptionStart::Earliest,
            )),
        },
    ];
    Ok(topology.into())
}

async fn open(root: &Path, reaction_available: bool) -> Result<(DrasiLib, Arc<Resources>)> {
    let resources = Resources::new(root)?;
    let core = open_instance(resources.clone(), "left", reaction_available).await?;
    Ok((core, resources))
}

async fn open_instance(
    resources: Arc<Resources>,
    instance: &str,
    reaction_available: bool,
) -> Result<DrasiLib> {
    let mut factories = FactoryRegistry::standard();
    factories.register(Arc::new(ItemLogSourceFactory::new()?))?;
    if reaction_available {
        factories.register(Arc::new(ReactionFactory::new()?))?;
    }
    let core = lib_integration_tests::query_builder()
        .with_id(instance)
        .with_configuration_store(resources.configuration.clone())
        .with_component_factories(factories)
        .with_management_resources(resources.clone())
        .build()
        .await?;
    Ok(core)
}

async fn wait_query(resources: &Resources, instance: &str, sequence: u64) -> Result<()> {
    let catalog = resources.catalog(instance)?;
    let mut last = None;
    tokio::time::timeout(DEADLINE, async {
        loop {
            let snapshot = catalog
                .snapshot(&ComponentId::try_new(QUERY_ID)?, DEADLINE)
                .await?;
            last = Some(snapshot.as_of_sequence);
            anyhow::ensure!(
                snapshot.as_of_sequence <= sequence,
                "query recomputed committed input"
            );
            if snapshot.as_of_sequence == sequence {
                assert_eq!(snapshot.rows.len(), 1);
                let row = QueryChangeCodec::decode_row(
                    snapshot.rows.values().next().context("aggregate row")?,
                )?;
                assert_eq!(
                    QueryChangeCodec::row_values_to_json(&row.values),
                    json!({"total":sequence as f64})
                );
                return Ok::<_, anyhow::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .with_context(|| format!("{instance} query to commit {sequence}; last committed {last:?}"))?
}

async fn wait_delivery(resources: &Resources, instance: &str, sequence: u64) -> Result<()> {
    wait_query(resources, instance, sequence).await?;
    let mut last = None;
    tokio::time::timeout(DEADLINE, async {
        loop {
            let channel = resources.channel(instance, "output")?.progress().await?;
            last = Some((channel.accepted, channel.processed.clone()));
            if channel.accepted >= sequence && channel.processed["reaction"] == channel.accepted {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .with_context(|| {
        format!("{instance} reaction to handle {sequence}; last (accepted, processed) {last:?}")
    })?
}

async fn stage(core: &DrasiLib, name: &str, start: bool) -> Result<()> {
    let control = core.graph_control()?;
    let id = core
        .component_by_name(&ComponentName::try_new(name)?)?
        .id()
        .clone();
    let selected = GraphSelection::Exact(vec![id]);
    if start {
        let report = control
            .start_components(control.desired_snapshot().revision, selected)
            .await?;
        assert_eq!(report.summary, OperationSummary::Completed, "{report:?}");
    } else {
        let report = control
            .stop_components(control.desired_snapshot().revision, selected)
            .await?;
        assert_eq!(report.summary, OperationSummary::Completed, "{report:?}");
    }
    Ok(())
}

#[tokio::test]
async fn bulk_factories_restore_instances_state_backlog_and_independent_stage_positions(
) -> Result<()> {
    // Only the progress waits have a hang guard (`DEADLINE`). The scenario
    // has no wall-clock bound: under fsync-heavy load opening and starting
    // the instances' stores alone has taken close to a minute.
    for durable_input in [false, true] {
        factory_lifecycle(durable_input)
            .await
            .with_context(|| format!("durable input: {durable_input}"))?;
    }
    Ok(())
}

async fn factory_lifecycle(durable_input: bool) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let (core, resources) = open(directory.path(), false).await?;
    let right = open_instance(resources.clone(), "right", false).await?;
    for (instance, core) in [("left", &core), ("right", &right)] {
        core.apply_desired_state(
            0,
            "configure",
            desired(directory.path(), instance, durable_input)?,
        )
        .await?;
        let pending = core.reconcile_desired_state().await?;
        assert!(!pending.converged());
        assert!(pending.resource_errors.is_empty(), "{pending:?}");
        let observed = core.graph_control()?.observed();
        assert_eq!(observed.components.len(), 3);
        let reaction =
            &observed.components[&ComponentId::try_new("dcead356-cd75-56ec-974a-fbc4d5aa7325")?];
        assert!(reaction.failure.is_none(), "{reaction:?}");
        assert_eq!(reaction.realization, RealizationState::Blocked);
        assert!(
            reaction.waiting_for.contains(&DependencyWait::Factory {
                implementation: ReactionFactory::new()?.descriptor().implementation.clone(),
            }),
            "{reaction:?}"
        );
        core.register_component_factory(Arc::new(ReactionFactory::new()?))
            .await?;
        let realized = core.reconcile_desired_state().await?;
        assert!(
            realized.converged(),
            "{realized:?}; left={:?}",
            core.graph_control()?.observed()
        );
        core.snapshot_desired_configuration("configured").await?;
        core.start().await?;
    }
    let configuration = core.desired_configuration()?;
    let right_configuration = right.desired_configuration()?;
    for instance in ["left", "right"] {
        resources.append(instance, 1).await?;
        wait_delivery(&resources, instance, 1).await?;
    }
    stage(&core, "source", false).await?;
    resources.append("left", 2).await?;
    resources.append("right", 2).await?;
    wait_delivery(&resources, "right", 2).await?;
    assert_eq!(
        resources
            .catalog("left")?
            .snapshot(&ComponentId::try_new(QUERY_ID)?, DEADLINE)
            .await?
            .as_of_sequence,
        1
    );
    stage(&core, "source", true).await?;
    wait_delivery(&resources, "left", 2).await?;
    stage(&core, "query", false).await?;
    if durable_input {
        // The journal keeps what the source emits while the query is stopped.
        resources.append("left", 3).await?;
        tokio::time::timeout(DEADLINE, async {
            loop {
                let progress = resources.channel("left", "incoming")?.progress().await?;
                if progress.accepted == 3 {
                    assert_eq!(progress.processed["query"], 2);
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::task::yield_now().await;
            }
        })
        .await??;
        stage(&core, "query", true).await?;
    } else {
        // Without a journal the stopped query's edge drops what the source
        // emits, and a source without an ordering rule is never asked to
        // re-read it: append only once the query is back.
        stage(&core, "query", true).await?;
        resources.append("left", 3).await?;
    }
    wait_delivery(&resources, "left", 3).await?;
    stage(&core, "reaction", false).await?;
    resources.append("left", 4).await?;
    resources.append("left", 5).await?;
    wait_query(&resources, "left", 5).await?;
    assert_eq!(
        resources
            .channel("left", "output")?
            .progress()
            .await?
            .processed["reaction"],
        3
    );
    resources.append("left", 6).await?;
    wait_query(&resources, "left", 6).await?;
    // The stopped reaction keeps this journal full: interrupt, rather than request
    // a drain, to recover the producer's retained output in the next instance.
    core.graph_control()?.cancel();
    core.shutdown().await?;
    right.shutdown().await?;
    drop((core, right, resources));

    let (restored, resources) = open(directory.path(), true).await?;
    let right = open_instance(resources.clone(), "right", true).await?;
    assert_eq!(restored.desired_configuration()?, configuration);
    assert_eq!(
        restored.load_configuration_snapshot("configured").await?,
        Some(configuration)
    );
    restored.start().await?;
    assert_eq!(right.desired_configuration()?, right_configuration);
    assert_eq!(
        right.load_configuration_snapshot("configured").await?,
        Some(right_configuration)
    );
    right.start().await?;
    let left = restored.graph_control()?;
    wait_delivery(&resources, "left", 6)
        .await
        .with_context(|| format!("restore pending left output: {:?}", left.observed()))?;
    wait_delivery(&resources, "right", 2).await?;
    resources.append("left", 7).await?;
    resources.append("right", 3).await?;
    wait_delivery(&resources, "left", 7)
        .await
        .with_context(|| format!("resume fresh left input: {:?}", left.observed()))?;
    wait_delivery(&resources, "right", 3).await?;
    restored.shutdown().await?;
    right.shutdown().await?;
    for (instance, count) in [("left", 7), ("right", 3)] {
        assert_eq!(
            effect_sequences(directory.path(), instance)?,
            (1..=count).collect::<Vec<_>>(),
            "{instance} effects"
        );
    }
    Ok(())
}

#[tokio::test]
async fn factory_restart_replays_input_accepted_while_the_query_was_stopped() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let (core, resources) = open(directory.path(), true).await?;
    core.apply_desired_state(0, "initial", desired(directory.path(), "left", true)?)
        .await?;
    assert!(core.reconcile_desired_state().await?.converged());
    core.start().await?;
    resources.append("left", 1).await?;
    wait_delivery(&resources, "left", 1).await?;
    stage(&core, "query", false).await?;
    resources.append("left", 2).await?;
    tokio::time::timeout(DEADLINE, async {
        loop {
            let progress = resources.channel("left", "incoming")?.progress().await?;
            if progress.accepted == 2 {
                assert_eq!(progress.processed["query"], 1);
                return Ok::<_, anyhow::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    core.shutdown().await?;
    drop((core, resources));
    let (core, resources) = open(directory.path(), true).await?;
    core.start().await?;
    let left = core.graph_control()?;
    wait_delivery(&resources, "left", 2)
        .await
        .with_context(|| format!("accepted input recovery: {:?}", left.observed()))?;
    resources.append("left", 3).await?;
    wait_delivery(&resources, "left", 3)
        .await
        .with_context(|| format!("fresh input after recovery: {:?}", left.observed()))?;
    core.shutdown().await?;
    assert_eq!(effect_sequences(directory.path(), "left")?, [1, 2, 3]);
    Ok(())
}

#[tokio::test]
async fn factory_query_apis_restore_committed_results_without_a_second_evaluator() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let (core, resources) = open(directory.path(), true).await?;
    core.apply_desired_state(0, "configuration", desired(directory.path(), "left", true)?)
        .await?;
    assert!(core.reconcile_desired_state().await?.converged());
    let queries = core.list_queries().await?;
    assert_eq!(queries.len(), 1);
    assert_eq!(
        queries[0].name,
        drasi_core::ComponentName::try_new("query")?
    );
    assert_eq!(queries[0].status, drasi_lib::ComponentStatus::Added);
    assert_eq!(
        core.get_query_config_by_name(
            &drasi_core::ComponentName::try_new("query").expect("fixture component name")
        )
        .await?
        .query,
        "MATCH (n:Item) RETURN sum(n.value) AS total"
    );
    core.start().await?;
    resources.append("left", 1).await?;
    wait_delivery(&resources, "left", 1).await?;
    assert_eq!(
        core.get_query_results_by_name(
            &drasi_core::ComponentName::try_new("query").expect("fixture component name")
        )
        .await?,
        vec![json!({"total":1.0})]
    );
    let query = drasi_core::ComponentName::try_new("query").expect("fixture component name");
    let first = core.get_query_output_metrics_by_name(&query).await?;
    assert_eq!(first.outbox_latest_seq, 1);
    let first_rows = core.get_query_results_by_name(&query).await?;
    assert!(
        core.subscribe_query_results_by_name(&query).await.is_err(),
        "a result catalogue alone is not a subscription outlet"
    );
    core.shutdown().await?;
    assert!(core.get_query_results_by_name(&query).await.is_err());
    drop((core, resources));
    let (core, resources) = open(directory.path(), true).await?;
    core.start().await?;
    let restored = core.get_query_output_metrics_by_name(&query).await?;
    assert_eq!(restored.outbox_latest_seq, first.outbox_latest_seq);
    assert_eq!(core.get_query_results_by_name(&query).await?, first_rows);
    resources.append("left", 2).await?;
    wait_delivery(&resources, "left", 2).await?;
    assert_eq!(
        core.get_query_results_by_name(
            &drasi_core::ComponentName::try_new("query").expect("fixture component name")
        )
        .await?,
        vec![json!({"total":2.0})]
    );
    assert_eq!(
        core.get_query_output_metrics_by_name(&query)
            .await?
            .outbox_latest_seq,
        2
    );
    core.shutdown().await?;
    assert_eq!(effect_sequences(directory.path(), "left")?, [1, 2]);
    Ok(())
}

#[tokio::test]
async fn source_restart_with_pipe_ahead_preserves_transport_identity_on_later_reconstruction(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let (core, resources) = open(directory.path(), true).await?;
    core.apply_desired_state(0, "initial", desired(directory.path(), "left", true)?)
        .await?;
    assert!(core.reconcile_desired_state().await?.converged());
    core.start().await?;
    resources.append("left", 1).await?;
    wait_delivery(&resources, "left", 1).await?;
    stage(&core, "reaction", false).await?;
    for sequence in 2..=4 {
        resources.append("left", sequence).await?;
    }
    wait_query(&resources, "left", 4).await?;
    resources.append("left", 5).await?;
    tokio::time::timeout(DEADLINE, async {
        while resources
            .channel("left", "incoming")?
            .progress()
            .await?
            .accepted
            != 5
        {
            tokio::task::yield_now().await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    stage(&core, "source", false).await?;
    stage(&core, "source", true).await?;
    stage(&core, "reaction", true).await?;
    wait_delivery(&resources, "left", 5).await?;
    // The restarted source resumes after the position already transported
    // into the pipe, so the pipe holds no duplicate of the unprocessed item.
    tokio::time::timeout(DEADLINE, async {
        loop {
            let input = resources.channel("left", "incoming")?.progress().await?;
            if input.accepted == 5 && input.processed["query"] == 5 {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    core.shutdown().await?;
    drop((core, resources));
    let (core, resources) = open(directory.path(), true).await?;
    core.start().await?;
    resources.append("left", 6).await?;
    let instance = core.graph_control()?;
    wait_delivery(&resources, "left", 6)
        .await
        .with_context(|| format!("transport identity after replay: {:?}", instance.observed()))?;
    core.shutdown().await?;
    assert_eq!(
        effect_sequences(directory.path(), "left")?,
        [1, 2, 3, 4, 5, 6]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "factory lifecycle crash worker invoked by the parent test"]
async fn factory_lifecycle_crash_worker() -> Result<()> {
    let root = PathBuf::from(std::env::var("DRASI_FACTORY_LIFECYCLE_ROOT")?);
    let (core, resources) = open(&root, true).await?;
    let right = open_instance(resources.clone(), "right", true).await?;
    for (instance, core) in [("left", &core), ("right", &right)] {
        core.apply_desired_state(0, "initial", desired(&root, instance, true)?)
            .await?;
        assert!(core.reconcile_desired_state().await?.converged());
        core.start().await?;
    }
    for instance in ["left", "right"] {
        resources.append(instance, 1).await?;
        wait_delivery(&resources, instance, 1).await?;
    }
    stage(&core, "query", false).await?;
    resources.append("left", 2).await?;
    tokio::time::timeout(DEADLINE, async {
        loop {
            let progress = resources.channel("left", "incoming")?.progress().await?;
            if progress.accepted == 2 && progress.processed["query"] == 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    std::process::exit(89);
}

#[tokio::test]
async fn process_restart_restores_bulk_factories_and_pending_input_without_resubmitting_configuration(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let worker = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "factory_lifecycle_crash_worker",
                "--ignored",
                "--nocapture",
            ])
            .env("DRASI_FACTORY_LIFECYCLE_ROOT", directory.path())
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    assert_eq!(
        worker.status.code(),
        Some(89),
        "{}\n{}",
        String::from_utf8_lossy(&worker.stdout),
        String::from_utf8_lossy(&worker.stderr)
    );
    let (core, resources) = open(directory.path(), false).await?;
    let right = open_instance(resources.clone(), "right", false).await?;
    for core in [&core, &right] {
        assert_eq!(core.desired_configuration()?.revision, 1);
        assert_eq!(
            core.desired_configuration()?
                .desired
                .topology
                .components
                .len(),
            3
        );
        assert!(
            !core.management_status().await?.converged(),
            "missing factory must remain visible"
        );
        core.register_component_factory(Arc::new(ReactionFactory::new()?))
            .await?;
        assert!(core.reconcile_desired_state().await?.converged());
        core.start().await?;
    }
    wait_delivery(&resources, "left", 2).await?;
    wait_delivery(&resources, "right", 1).await?;
    resources.append("left", 3).await?;
    resources.append("right", 2).await?;
    wait_delivery(&resources, "left", 3).await?;
    wait_delivery(&resources, "right", 2).await?;
    core.shutdown().await?;
    right.shutdown().await?;
    for (instance, expected) in [("left", vec![1, 2, 3]), ("right", vec![1, 2])] {
        assert_eq!(effect_sequences(directory.path(), instance)?, expected);
    }
    Ok(())
}
