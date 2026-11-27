// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Native bootstrap factories wired as graph provider nodes.

use super::*;
use drasi_core::interface::StorageDurability;

const QUERY: &str = "6ddf3eb2-187f-5740-a6ba-a07f98257ca8";
const PROVIDER: &str = "1d4f4a3d-6cce-5052-b017-09f1341b67af";
const SINK: &str = "28c0b5df-4504-5437-b597-468cb73ff237";
const SOURCE: &str = "f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2";

fn graph_id() -> &'static str {
    ComponentBatch::GRAPH_ID
}

/// The statically linked continuous query plugin.
pub(crate) fn query_plugin() -> Arc<NativePlugin> {
    static PLUGIN: std::sync::OnceLock<Arc<NativePlugin>> = std::sync::OnceLock::new();
    PLUGIN
        .get_or_init(|| {
            NativePlugin::from_definition(
                drasi_computation_transformer_query::plugin().expect("query plugin definition"),
            )
            .expect("query plugin")
        })
        .clone()
}

/// The query plugin's `QueryConfig` authoring factory.
pub(crate) fn query_factory() -> Arc<dyn ComponentFactory> {
    query_plugin()
        .query_factory()
        .expect("query authoring factory")
}

/// The query plugin's indexed query factory.
pub(crate) fn indexed_query_factory() -> Arc<NativeFactory> {
    query_plugin()
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == "drasi.query/indexed")
        .cloned()
        .expect("indexed query factory")
}

/// The committed result rows of a plugin query.
pub(crate) async fn query_rows(query: &NativeComponentProxy) -> anyhow::Result<Vec<Value>> {
    query
        .output_readers()
        .ports()
        .get(&PortId::try_new("out")?)
        .and_then(|readers| readers.snapshot())
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("query result snapshot reader"))?
        .snapshot()
        .await?
        .records()
        .values()
        .map(|row| {
            Ok(QueryChangeCodec::row_values_to_json(
                &QueryChangeCodec::decode_row(row)?.values,
            ))
        })
        .collect()
}

fn progress() -> Arc<QuerySourceProgress> {
    Arc::new(QuerySourceProgress::new(graph_id(), ComponentId::try_new(QUERY).unwrap()).unwrap())
}

struct Sink {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl ComputationComponent for Sink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSink for Sink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

fn sink() -> anyhow::Result<Sink> {
    Ok(Sink {
        descriptor: ComponentDescriptor::try_new(
            ComponentId::try_new(SINK)?,
            vec![PortDescriptor::new(
                PortId::try_new("in")?,
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?,
    })
}

/// A live source that emits nothing; the query's data comes from bootstrap.
struct Idle {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl ComputationComponent for Idle {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSource for Idle {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

fn idle() -> anyhow::Result<Idle> {
    Ok(Idle {
        descriptor: ComponentDescriptor::try_new(
            ComponentId::try_new(SOURCE)?,
            vec![PortDescriptor::new(
                PortId::try_new("out")?,
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?,
    })
}

fn endpoint(component: &str, port: &str) -> Endpoint {
    Endpoint::new(
        ComponentId::try_new(component).unwrap(),
        PortId::try_new(port).unwrap(),
    )
}

fn name(value: &str) -> anyhow::Result<ComponentName> {
    Ok(ComponentName::try_new(value)?)
}

/// Runs a provider node wired to a plugin query's bootstrap input until the
/// query has started and returns the query's row count.
pub(crate) async fn run(
    node: Arc<NativeBootstrapNodeFactory>,
    configuration: serde_json::Value,
    path: &std::path::Path,
    owner: Arc<QuerySourceProgress>,
) -> anyhow::Result<usize> {
    use drasi_index_rocksdb::{
        computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
    };
    let query_id = owner.query_id().to_string();
    let query_id = query_id.as_str();
    let mut provider =
        node.specification_from_config(ComponentId::try_new(PROVIDER)?, configuration)?;
    let progress_id = ResourceId::try_new("query-progress")?;
    let indexes_id = ResourceId::try_new("query-indexes")?;
    if node.bootstrap_factory().metadata().source_progress {
        provider
            .dependencies
            .insert("source_progress".into(), vec![progress_id.clone()]);
    }
    let mut query = query_factory().specification_from_config(
        owner.query_id().clone(),
        json!({
            "query": "MATCH (n:Item) RETURN n.value AS value", "stream": "results",
            "outbox_capacity": 8, "recovery": "auto_reset",
        }),
    )?;
    query
        .dependencies
        .insert("indexes".into(), vec![indexes_id.clone()]);
    query
        .dependencies
        .insert("source_progress".into(), vec![progress_id.clone()]);
    let indexes = Arc::new(RocksDbComputationProvider::new(
        path,
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
        ),
    ));
    let batch = ComponentBatch::builder()
        .declare_resource(ResourceSpecification {
            id: progress_id.clone(),
            role: ResourceRole::Checkpoint,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-progress".into(),
        })?
        .provide_resource(
            progress_id,
            ResourceHandle::new(
                ResourceRole::Checkpoint,
                Arc::new(QuerySourceProgressResource(owner.clone())),
            ),
        )?
        .declare_resource(ResourceSpecification {
            id: indexes_id.clone(),
            role: ResourceRole::IndexBackend,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-indexes".into(),
        })?
        .provide_resource(
            indexes_id,
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, indexes),
        )?
        .component(name("provider")?, provider, node)
        .component(name("query")?, query, query_factory())
        .source(name("source")?, Box::new(idle()?))
        .sink(name("sink")?, Box::new(sink()?))
        .bind_stream(endpoint(SOURCE, "out"), StreamId::try_new("live")?)
        .bind_stream(endpoint(query_id, "out"), StreamId::try_new("results")?)
        .connect(
            EdgeDefinition::new(endpoint(SOURCE, "out"), endpoint(query_id, "in")),
            Box::new(BoundedPipeConfig { capacity: 16 }),
        )
        .connect(
            EdgeDefinition::new(
                endpoint(PROVIDER, "snapshot"),
                endpoint(query_id, "bootstrap"),
            ),
            Box::new(BoundedPipeConfig { capacity: 16 }),
        )
        .connect(
            EdgeDefinition::new(endpoint(query_id, "out"), endpoint(SINK, "in")),
            Box::new(BoundedPipeConfig { capacity: 16 }),
        )
        .build()?;
    let core = drasi_lib::DrasiLib::builder()
        .with_id("native-bootstrap")
        .with_allow_external_component_ids(true)
        .with_query_factory(query_factory())
        .with_components(batch)
        .build()
        .await?;
    let rows = async {
        core.start().await?;
        tokio::time::timeout(
            Duration::from_secs(20),
            core.component_by_name(&name("query")?)?.wait_started(),
        )
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "query did not start: {:#?}",
                core.computation_control().map(|control| control.observed())
            )
        })??;
        Ok::<_, anyhow::Error>(core.get_query_results_by_name(&name("query")?).await?.len())
    }
    .await;
    core.shutdown().await?;
    rows
}

fn nodes() -> anyhow::Result<Vec<Arc<NativeBootstrapNodeFactory>>> {
    let linked = NativePlugin::from_definition(sdk::PluginDefinition::new_with_bootstrap(
        "fixture/bootstrap-node",
        "1",
        vec![],
        vec![Arc::new(super::bootstrap_fixture::Factory {
            progress: false,
        })],
        vec![GraphChangeCodec::schema()],
    )?)?;
    let dynamic = super::super::factory::recovery_tests::recovery_fixture()?;
    Ok(vec![
        Arc::new(NativeBootstrapNodeFactory::new(
            linked.bootstrap_factories()[0].clone(),
        )),
        Arc::new(NativeBootstrapNodeFactory::new(
            dynamic.bootstrap_factories()[0].clone(),
        )),
    ])
}

#[tokio::test(flavor = "current_thread")]
async fn static_and_dynamic_provider_nodes_bootstrap_a_query_over_its_edge() -> anyhow::Result<()> {
    for node in nodes()? {
        let directory = tempfile::tempdir()?;
        let rows = run(
            node.clone(),
            json!({"count":2, "durability":StorageDurability::LOCAL_PROCESS_RESTART}),
            directory.path(),
            progress(),
        )
        .await?;
        assert_eq!(
            rows,
            2,
            "{:?}",
            node.bootstrap_factory().metadata().implementation
        );
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn durable_provider_node_does_not_rebootstrap_a_query_with_progress() -> anyhow::Result<()> {
    let plugin = super::super::factory::recovery_tests::recovery_fixture()?;
    let node = Arc::new(NativeBootstrapNodeFactory::new(
        plugin.bootstrap_factories()[1].clone(),
    ));
    assert!(node.bootstrap_factory().metadata().source_progress);
    let directory = tempfile::tempdir()?;
    let owner = progress();
    for count in [3, 99] {
        let rows = run(
            node.clone(),
            json!({"count":count, "durability":StorageDurability::LOCAL_PROCESS_RESTART}),
            directory.path(),
            owner.clone(),
        )
        .await?;
        assert_eq!(rows, 3, "the restart must reuse the committed snapshot");
        assert!(owner.snapshot().bootstrap_complete);
    }
    Ok(())
}

#[test]
fn provider_nodes_validate_their_progress_dependencies() -> anyhow::Result<()> {
    let plugin = super::super::factory::recovery_tests::recovery_fixture()?;
    let node = NativeBootstrapNodeFactory::new(plugin.bootstrap_factories()[1].clone());
    assert_eq!(node.descriptor().role, ComponentRole::BootstrapProvider);
    let mut specification = node.specification_from_config(
        ComponentId::try_new(PROVIDER)?,
        json!({"durability":StorageDurability::LOCAL_PROCESS_RESTART}),
    )?;
    assert_eq!(specification.descriptor.ports().len(), 1);
    assert_eq!(
        specification.descriptor.ports()[0].kind(),
        drasi_computation_contracts::PortKind::Bootstrap
    );
    assert!(node.validate(&specification).is_err());
    specification.dependencies.insert(
        "source_progress".into(),
        vec![ResourceId::try_new("progress")?],
    );
    node.validate(&specification)?;
    specification
        .dependencies
        .insert("bootstrap".into(), vec![ResourceId::try_new("other")?]);
    assert!(node.validate(&specification).is_err());
    Ok(())
}
