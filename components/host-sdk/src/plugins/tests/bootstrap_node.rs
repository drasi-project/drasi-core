// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bootstrap factories wired as graph provider nodes.

use super::*;
use drasi_core::interface::StorageDurability;

const QUERY: &str = "6ddf3eb2-187f-5740-a6ba-a07f98257ca8";
const PROVIDER: &str = "1d4f4a3d-6cce-5052-b017-09f1341b67af";
const REACTION: &str = "28c0b5df-4504-5437-b597-468cb73ff237";
const SOURCE: &str = "f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2";

fn graph_id() -> &'static str {
    ComponentBatch::GRAPH_ID
}

/// The statically linked continuous query plugin.
pub(crate) fn query_plugin() -> Arc<PluginLibrary> {
    static PLUGIN: std::sync::OnceLock<Arc<PluginLibrary>> = std::sync::OnceLock::new();
    PLUGIN
        .get_or_init(|| {
            PluginLibrary::from_definition(
                drasi_continuous_model_query::plugin().expect("query plugin definition"),
            )
            .expect("query plugin")
        })
        .clone()
}

/// The query plugin's query factory.
pub(crate) fn query_factory() -> Arc<dyn ComponentFactory> {
    query_plugin().query_factory().expect("query factory")
}

/// The query plugin's indexed query factory.
pub(crate) fn indexed_query_factory() -> Arc<PluginComponentFactory> {
    query_plugin()
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_continuous_model_query::QUERY_KIND
        })
        .cloned()
        .expect("indexed query factory")
}

/// The committed result rows of a plugin query.
pub(crate) async fn query_rows(query: &PluginComponentProxy) -> anyhow::Result<Vec<Value>> {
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

struct TestReaction {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl Component for TestReaction {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Reaction for TestReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

fn reaction() -> anyhow::Result<TestReaction> {
    Ok(TestReaction {
        descriptor: ComponentDescriptor::try_new(
            ComponentId::try_new(REACTION)?,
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
impl Component for Idle {
    /// The test numbers its changes the same way in every process, so a
    /// subscriber that kept its position restarts from it (M1.a).
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::graph::InstanceDeclaration::undeclared()
            .providing_on_outputs(
                self.descriptor(),
                drasi_lib::graph::Capability::RestartableOutput,
            )
            .claims()
    }
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Source for Idle {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

pub(super) fn idle() -> anyhow::Result<impl Source> {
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

pub(super) fn endpoint(component: &str, port: &str) -> Endpoint {
    Endpoint::new(
        ComponentId::try_new(component).unwrap(),
        PortId::try_new(port).unwrap(),
    )
}

pub(super) fn name(value: &str) -> anyhow::Result<ComponentName> {
    Ok(ComponentName::try_new(value)?)
}

/// Runs a provider node wired to a plugin query's bootstrap input until the
/// query has started and returns the query's row count.
pub(crate) async fn run(
    node: Arc<PluginBootstrapNodeFactory>,
    configuration: serde_json::Value,
    path: &std::path::Path,
    owner: Arc<QuerySourceProgress>,
) -> anyhow::Result<usize> {
    let query_id = owner.query_id().to_string();
    let query_id = query_id.as_str();
    let mut provider =
        node.specification_from_config(ComponentId::try_new(PROVIDER)?, configuration.into())?;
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
            "outboxCapacity": 8, "recovery": "autoReset",
        })
        .into(),
    )?;
    query
        .dependencies
        .insert("indexes".into(), vec![indexes_id.clone()]);
    query
        .dependencies
        .insert("source_progress".into(), vec![progress_id.clone()]);
    let indexes = Arc::new(drasi_state_store_rocksdb::testing::provider(path));
    let batch = ComponentBatch::builder()
        .declare_resource(ResourceSpecification {
            id: progress_id.clone(),
            purpose: ResourcePurpose::Checkpoint,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-progress".into(),
        })?
        .provide_resource(
            progress_id,
            ResourceHandle::new(
                ResourcePurpose::Checkpoint,
                Arc::new(QuerySourceProgressResource(owner.clone())),
            ),
        )?
        .declare_resource(ResourceSpecification {
            id: indexes_id.clone(),
            purpose: ResourcePurpose::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-indexes".into(),
        })?
        .provide_resource(
            indexes_id,
            QueryStateStoreResource::handle(ResourcePurpose::StateStore, indexes),
        )?
        .component(name("provider")?, provider, node)
        .component(name("query")?, query, query_factory())
        .source(name("source")?, Box::new(idle()?))
        .reaction(name("reaction")?, Box::new(reaction()?))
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
            EdgeDefinition::new(endpoint(query_id, "out"), endpoint(REACTION, "in")),
            Box::new(BoundedPipeConfig { capacity: 16 }),
        )
        .build()?;
    let core = drasi_lib::DrasiLib::builder()
        .with_id("plugin-bootstrap")
        .with_allow_external_component_ids(true)
        .with_component_factories({
            let mut factories = drasi_lib::graph::FactoryRegistry::standard();
            factories.register(query_factory())?;
            factories
        })
        .with_components(batch)
        .build()
        .await?;
    let rows = async {
        core.start().await?;
        tokio::time::timeout(
            Duration::from_secs(20),
            core.graph_control()?
                .component_handle_by_name(&name("query")?)?
                .wait_started(),
        )
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "query did not start: {:#?}",
                core.graph_control().map(|control| control.observed())
            )
        })??;
        Ok::<_, anyhow::Error>(
            drasi_lib::test_support::results::query_rows_by_name(
                &core,
                name("query")?.as_str(),
                std::time::Duration::from_secs(10),
            )
            .await?
            .len(),
        )
    }
    .await;
    core.shutdown().await.result?;
    rows
}

fn nodes() -> anyhow::Result<Vec<Arc<PluginBootstrapNodeFactory>>> {
    let linked = PluginLibrary::from_definition(sdk::PluginDefinition::new_with_bootstrap(
        "fixture/bootstrap-node",
        "1",
        vec![],
        vec![Arc::new(super::bootstrap_fixture::Factory {
            progress: false,
        })],
        vec![GraphChangeCodec::schema()],
    )?)?;
    let dynamic = crate::plugins::factory::tests::recovery_fixture()?;
    Ok(vec![
        Arc::new(PluginBootstrapNodeFactory::new(
            linked.bootstrap_factories()[0].clone(),
        )),
        Arc::new(PluginBootstrapNodeFactory::new(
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
    let plugin = crate::plugins::factory::tests::recovery_fixture()?;
    let node = Arc::new(PluginBootstrapNodeFactory::new(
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
    let plugin = crate::plugins::factory::tests::recovery_fixture()?;
    let node = PluginBootstrapNodeFactory::new(plugin.bootstrap_factories()[1].clone());
    assert_eq!(node.descriptor().role, ComponentRole::BootstrapProvider);
    let mut specification = node.specification_from_config(
        ComponentId::try_new(PROVIDER)?,
        json!({"durability":StorageDurability::LOCAL_PROCESS_RESTART}).into(),
    )?;
    assert_eq!(specification.descriptor.ports().len(), 1);
    assert_eq!(
        specification.descriptor.ports()[0].kind(),
        drasi_contracts::PortKind::Bootstrap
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

#[test]
fn provider_nodes_declare_fingerprints_from_their_schema_marks() -> anyhow::Result<()> {
    let plugin = crate::plugins::factory::tests::recovery_fixture()?;
    let node = PluginBootstrapNodeFactory::new(plugin.bootstrap_factories()[0].clone());
    let fingerprints = |configuration: Value| -> anyhow::Result<_> {
        let specification =
            node.specification_from_config(ComponentId::try_new(PROVIDER)?, configuration.into())?;
        let values = match configuration_values(&specification) {
            Some(values) => values,
            None => anyhow::bail!("literal configuration"),
        };
        Ok(node
            .declare(&drasi_lib::graph::DeclareContext {
                specification: &specification,
                component_name: None,
                configuration: &values,
                unresolved: &[],
                inputs: &[],
                bound: &BTreeMap::new(),
            })?
            .fingerprints
            .expect("a provider node declares fingerprints"))
    };
    let durability = StorageDurability::LOCAL_PROCESS_RESTART;
    let base = fingerprints(json!({"count": 2, "durability": durability}))?;
    assert_eq!(
        base,
        fingerprints(json!({"count": 2, "durability": durability}))?
    );
    assert_eq!(
        base.version,
        node.bootstrap_factory().metadata().fingerprint_version
    );
    // An unmarked setting is state.
    assert_eq!(
        fingerprints(json!({"count": 3, "durability": durability}))?.change_from(&base),
        drasi_contracts::FingerprintChange::State
    );
    Ok(())
}

fn configuration_values(
    specification: &ComponentSpecification,
) -> Option<BTreeMap<Arc<str>, Value>> {
    specification
        .configuration
        .iter()
        .map(|(name, value)| Some((name.clone(), value.literal()?)))
        .collect()
}

#[test]
fn a_query_kind_publishes_one_set_of_lists_for_both_of_its_forms() {
    let factory = indexed_query_factory();
    assert!(factory.supports_query_authoring());
    assert!(factory.metadata().kind_capabilities.may_require.contains(
        &drasi_contracts::Claim::slot(drasi_contracts::Capability::IndexedState, "indexes")
    ));
    // The published lists carry what the laws of the set imply.
    assert_eq!(
        ComponentFactory::kind_capabilities(factory.as_ref()).with_laws(),
        factory.metadata().kind_capabilities.with_laws()
    );
}
