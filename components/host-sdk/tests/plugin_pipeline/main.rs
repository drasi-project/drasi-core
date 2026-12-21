// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Build the components separately before running:
//! make build-test-plugins
//! CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 cargo test --offline -p drasi-host-sdk --test plugin_pipeline
//!
//! There is deliberately no Rust dependency on these component crates here.
//! All component calls use plugins::load and the exported C tables.

#[path = "../common/management.rs"]
mod management_support;

#[path = "../common/hooks.rs"]
mod hooks;
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::{
    graph::{BundleResource, IndexBundle, StateStore, TransactionDomain},
    interface::{ElementIndex, ElementStream, IndexError, IndexJoin, IndexSet},
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
    },
};
use drasi_host_sdk::plugins::{self, PluginComponentFactory, PluginLibrary};
use drasi_host_sdk::{
    loader::{load_plugin_from_path, scan_plugin_metadata, LoadedPlugin},
    plugin_registry::plugin_id,
    PluginLoader, PluginLoaderConfig, PluginRegistry, Role,
};
use drasi_lib::graph::*;
use drasi_state_store_rocksdb::{provider::RocksDbGraphStateStore, RocksIndexOptions};
use serde_json::{json, Value};
use std::{
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};
use tokio::sync::Notify;

use drasi_continuous_model_arithmetic::ARITHMETIC_KIND;
use drasi_continuous_model_middleware::MIDDLEWARE_KIND;
use drasi_reaction_capture::CAPTURE_KIND;
use drasi_source_counter::COUNTER_KIND;
const TIMEOUT: Duration = Duration::from_secs(30);

mod input_bindings;
mod shared;
mod sqlite_bootstrap;

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("components")
        .parent()
        .expect("workspace")
        .to_owned()
}
fn plugin_package(name: &str) -> &'static str {
    match name {
        COUNTER_KIND => "drasi-source-counter",
        MIDDLEWARE_KIND => "drasi-continuous-model-middleware",
        CAPTURE_KIND => "drasi-reaction-capture",
        ARITHMETIC_KIND => "drasi-continuous-model-arithmetic",
        drasi_bootstrap_provider_sqlite::SQLITE_SNAPSHOT_KIND => "drasi-bootstrap-provider-sqlite",
        _ => panic!("unknown test factory {name}"),
    }
}
fn plugin_path(name: &str) -> PathBuf {
    let target = match std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        Some(path) => workspace().join(path),
        None => workspace().join("target"),
    };
    let directory = std::env::var_os("DRASI_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| target.join("debug/plugins"));
    directory.join(format!(
        "{}{}{}",
        std::env::consts::DLL_PREFIX,
        plugin_package(name).replace('-', "_"),
        std::env::consts::DLL_SUFFIX
    ))
}
fn plugin() -> Result<Vec<Arc<PluginLibrary>>> {
    static PLUGINS: OnceLock<std::result::Result<Vec<Arc<PluginLibrary>>, String>> =
        OnceLock::new();
    PLUGINS
        .get_or_init(|| {
            [COUNTER_KIND, MIDDLEWARE_KIND, CAPTURE_KIND, ARITHMETIC_KIND]
                .into_iter()
                .map(|name| {
                    let path = plugin_path(name);
                    if !path.is_file() {
                        return Err(format!(
                            "missing plugin at {}; first run make build-plugin-standard-plugins (or set DRASI_PLUGIN_DIR)",
                            path.display()
                        ));
                    }
                    let plugin = plugins::load(path)
                        .map_err(|error| format!("{error:#}"))?;
                    if !plugin
                        .factories()
                        .iter()
                        .any(|factory| factory.metadata().implementation.name.as_ref() == name)
                        || plugin.metadata().plugin.id.as_ref() != plugin_package(name)
                    {
                        return Err(format!(
                            "{} must expose {name} under its own plugin identity",
                            plugin_package(name)
                        ));
                    }
                    Ok(plugin)
                })
                .collect()
        })
        .clone()
        .map_err(anyhow::Error::msg)
}
/// The statically linked continuous query plugin.
fn query_plugin() -> Arc<PluginLibrary> {
    static PLUGIN: OnceLock<Arc<PluginLibrary>> = OnceLock::new();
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
fn query_factory() -> Arc<dyn ComponentFactory> {
    query_plugin().query_factory().expect("query factory")
}
fn factory(plugin: &[Arc<PluginLibrary>], name: &str) -> Result<Arc<PluginComponentFactory>> {
    plugin
        .iter()
        .flat_map(|plugin| plugin.factories())
        .find(|factory| factory.metadata().implementation.name.as_ref() == name)
        .cloned()
        .with_context(|| format!("missing factory {name}"))
}
fn directory() -> Result<tempfile::TempDir> {
    let root = workspace().join("target/plugin-tests");
    std::fs::create_dir_all(&root)?;
    Ok(tempfile::Builder::new()
        .prefix("pipeline-")
        .tempdir_in(root)?)
}
fn id(name: &str) -> ComponentId {
    // Explicit fixture identities stay stable across reconstruction and crash children.
    let uuid = match name {
        "capture" => "00000000-0000-4000-8000-000000000001",
        "subscriber" => "00000000-0000-4000-8000-000000000002",
        "counter" => "00000000-0000-4000-8000-000000000003",
        "delivery" => "00000000-0000-4000-8000-000000000004",
        "failed" => "00000000-0000-4000-8000-000000000005",
        "first" => "00000000-0000-4000-8000-000000000006",
        "host" => "00000000-0000-4000-8000-000000000007",
        "invalid" => "00000000-0000-4000-8000-000000000008",
        "left" => "00000000-0000-4000-8000-000000000009",
        "middleware" => "00000000-0000-4000-8000-00000000000a",
        "observer" => "00000000-0000-4000-8000-00000000000b",
        "provider" => "00000000-0000-4000-8000-000000000018",
        "query" => "00000000-0000-4000-8000-00000000000c",
        "right" => "00000000-0000-4000-8000-00000000000d",
        "second" => "00000000-0000-4000-8000-00000000000e",
        "reaction" => "00000000-0000-4000-8000-00000000000f",
        "source" => "00000000-0000-4000-8000-000000000010",
        "spare" => "00000000-0000-4000-8000-000000000011",
        "stable" => "00000000-0000-4000-8000-000000000012",
        "stateful" => "00000000-0000-4000-8000-000000000013",
        "step" => "00000000-0000-4000-8000-000000000014",
        "terminal" => "00000000-0000-4000-8000-000000000015",
        "transaction" => "00000000-0000-4000-8000-000000000016",
        "model" => "00000000-0000-4000-8000-000000000017",
        _ => panic!("missing explicit fixture component ID for {name}"),
    };
    ComponentId::try_new(uuid).expect("fixture UUID")
}
fn name(value: &str) -> ComponentName {
    ComponentName::try_new(value).expect("test component name")
}
fn stream(name: &str) -> StreamId {
    StreamId::try_new(name).expect("test stream ID")
}
fn endpoint(component: &str, port: &str) -> Endpoint {
    Endpoint::new(id(component), PortId::try_new(port).expect("test port"))
}
fn edge(from: &str, to: &str) -> EdgeDefinition {
    EdgeDefinition::new(endpoint(from, "out"), endpoint(to, "in"))
}
fn codec() -> Result<EnvelopeCodec> {
    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(64 * 1024 * 1024).expect("limit"));
    codec.register_schema(GraphChangeCodec::schema())?;
    Ok(codec)
}

#[tokio::test(flavor = "current_thread")]
async fn managed_redb_instance_reconstructs_real_plugin_factories_and_preserves_definitions(
) -> Result<()> {
    use drasi_config_store_redb::RedbConfigurationStore;
    use drasi_lib::{management::*, DrasiLib};
    let plugin = plugin()?;
    let directory = directory()?;
    let output_path = directory.path().join("managed.jsonl");
    let source = factory(&plugin, COUNTER_KIND)?;
    let reaction = factory(&plugin, CAPTURE_KIND)?;
    let graph = Graph::builder("managed-plugin")
        .component(
            name("counter"),
            source.specification(
                id("counter"),
                json!({
                    "stream":"counter/out","count":3,"start":10,"step":2,"intervalMs":2
                }),
            )?,
            source,
        )
        .component(
            name("capture"),
            reaction.specification(id("capture"), json!({"path":output_path}))?,
            reaction,
        )
        .bind_stream(endpoint("counter", "out"), stream("counter/out"))
        .connect(
            edge("counter", "capture"),
            Box::new(BoundedPipeConfig { capacity: 2 }),
        )
        .build()?;
    let mut definition = DesiredInstance::from(graph.snapshot().select(GraphSelection::All)?);
    // The capture path is a secret the program's own secret store supplies;
    // the stored definition holds only the reference.
    let secret_id = ResourceId::try_new("capture-secrets")?;
    definition.topology.resources.push(ResourceSpecification {
        id: secret_id.clone(),
        purpose: ResourcePurpose::SecretStore,
        ownership: ResourceOwnership::Borrowed,
        binding: Arc::from("host.capture-secrets"),
    });
    definition.topology.resource_configurations.insert(
        secret_id.clone(),
        ResourceEntry::SecretStore {
            provider: drasi_host_sdk::management::ProviderReference::Instance(
                "capture-secrets".into(),
            ),
        },
    );
    let capture = definition
        .topology
        .components
        .iter_mut()
        .find(|node| node.descriptor.id() == &id("capture"))
        .unwrap();
    let ComponentConstruction::Factory(spec) = &mut capture.construction else {
        unreachable!()
    };
    spec.configuration.insert(
        Arc::from("path"),
        ConfigurationValue::Reference {
            resource: secret_id,
            key: Arc::from("secret:capture-path"),
            secret: true,
        },
    );
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("management.redb"),
        [19; 32],
    )?);
    let mut plugins = PluginRegistry::new();
    for plugin in &plugin {
        plugins.register_plugin(plugin.clone())?;
    }
    let resources = Arc::new(
        drasi_host_sdk::management::HostManagementResources::new(
            &plugins,
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?
        .with_application_provider(
            "capture-secrets",
            drasi_host_sdk::management::ApplicationProvider::SecretStore(Arc::new(
                drasi_host_sdk::management::HostConfigurationResolver::new()
                    .with_secret("capture-path", output_path.to_string_lossy()),
            )),
        )?,
    );
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_id("managed-host")
        .with_component_factories(crate::management_support::with_query_factory(
            plugins.factory_registry()?,
            query_factory(),
        )?)
        .with_configuration_store(store.clone())
        .with_management_resources(resources.clone())
        .build()
        .await?;
    let receipt =
        crate::management_support::apply_desired(&core, 0, "create", definition.clone()).await?;
    assert!(receipt.durable);
    assert!(core.reconcile_desired_state().await?.converged());
    let handle = core.graph_control()?;
    let generation = handle.observed().components[&id("counter")].generation;
    crate::management_support::apply_desired(&core, receipt.revision, "same-config", definition)
        .await?;
    assert!(core.reconcile_desired_state().await?.converged());
    assert_eq!(
        handle.observed().components[&id("counter")].generation,
        generation
    );
    core.start().await?;
    tokio::time::timeout(TIMEOUT, async {
        loop {
            if output_path.exists() && captured(&output_path)?.len() == 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        anyhow::Ok(())
    })
    .await??;
    assert_eq!(values(&captured(&output_path)?)?, [10, 12, 14]);
    core.save_snapshot("running-definition").await?;
    core.shutdown().await.result?;
    let restored = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_id("managed-host")
        .with_component_factories(crate::management_support::with_query_factory(
            plugins.factory_registry()?,
            query_factory(),
        )?)
        .with_configuration_store(store)
        .with_management_resources(resources)
        .build()
        .await?;
    let target = restored.configuration()?;
    assert_eq!(target.revision, receipt.revision);
    let control = restored.graph_control()?;
    let mut changes = control.subscribe_observed();
    let mut latest = None;
    let ready: Result<()> = async {
        tokio::time::timeout(DEFAULT_CONSTRUCTION_TIMEOUT, async {
            let status = restored.status().await?;
            latest = Some(status.clone());
            anyhow::ensure!(
                status.accepted_revision == target.revision
                    && status.applied_revision == Some(status.accepted_revision)
                    && status.error.is_none(),
                "restored configuration was not applied: {status:?}"
            );
            for node in &target.desired.topology.components {
                restored
                    .graph_control()?
                    .component_handle_by_id(node.descriptor.id())?
                    .wait_created()
                    .await?;
            }
            loop {
                changes.borrow_and_update();
                let status = restored.status().await?;
                latest = Some(status.clone());
                let current = restored.configuration()?;
                anyhow::ensure!(
                    current.revision == target.revision
                        && current.desired == target.desired
                        && status.accepted_revision == target.revision,
                    "configuration changed while awaiting restored factories"
                );
                let resource_failed = control
                    .observed()
                    .resources
                    .values()
                    .any(|resource| resource.failure.is_some());
                anyhow::ensure!(
                    status.applied_revision == Some(status.accepted_revision)
                        && status.error.is_none()
                        && !resource_failed,
                    "restored factory completion failed: {status:?}"
                );
                if crate::management_support::converged(&restored).await? {
                    return Ok::<_, anyhow::Error>(());
                }
                let observed = control.observed();
                anyhow::ensure!(
                    target.desired.topology.relationships.iter().all(|edge| {
                        observed
                            .relationships
                            .get(&edge.definition)
                            .is_none_or(|state| state.failure.is_none())
                    }),
                    "restored relationship binding failed: {observed:?}"
                );
                changes.changed().await?;
            }
        })
        .await
        .context("restored factories exceeded the existing construction budget")?
    }
    .await;
    if let Err(error) = ready {
        let observed = control.observed();
        let cleanup = restored.shutdown().await;
        return Err(error.context(format!(
            "configuration revision {}; last status: {latest:?}; pre-cleanup graph: {observed:?}; cleanup: {cleanup:?}",
            target.revision
        )));
    }
    assert!(crate::management_support::converged(&restored).await?);
    assert_eq!(
        restored
            .graph_control()?
            .observed()
            .components
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        [id("counter"), id("capture")].into_iter().collect()
    );
    restored.snapshot("running-definition").await?;
    restored.shutdown().await.result?;
    Ok(())
}
fn captured(path: &Path) -> Result<Vec<ChangeEnvelope>> {
    let codec = codec()?;
    std::fs::read(path)?
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| Ok(codec.decode(line)?))
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn managed_graph_constructs_the_existing_query_engine_from_persisted_recipes() -> Result<()> {
    use drasi_config_store_redb::RedbConfigurationStore;
    use drasi_lib::{management::*, DrasiLib};
    struct TestReaction {
        descriptor: ComponentDescriptor,
        values: Arc<Mutex<Vec<Value>>>,
    }
    #[async_trait]
    impl Component for TestReaction {
        fn description(&self) -> drasi_lib::graph::ComponentDescription {
            drasi_lib::graph::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        fn configuration(&self) -> Result<Value> {
            Ok(json!({}))
        }
        drasi_lib::passive_component_lifecycle!();
    }
    #[async_trait]
    impl Reaction for TestReaction {
        fn completion(&self) -> ReactionCompletion {
            ReactionCompletion::Handled
        }
        async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
            for operation in input.envelope.changes().operations() {
                let after = match operation {
                    ChangeOperation::Added { after, .. }
                    | ChangeOperation::Updated { after, .. } => after,
                    _ => anyhow::bail!("unexpected query result"),
                };
                let row = QueryChangeCodec::decode_row(after)?;
                self.values
                    .lock()
                    .unwrap()
                    .push(QueryChangeCodec::row_values_to_json(&row.values));
            }
            Ok(())
        }
    }
    struct ReactionFactory {
        descriptor: FactoryDescriptor,
        values: Arc<Mutex<Vec<Value>>>,
    }
    #[async_trait]
    impl ComponentFactory for ReactionFactory {
        fn declare(
            &self,
            _context: &drasi_lib::graph::DeclareContext<'_>,
        ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
            Ok(drasi_lib::graph::InstanceDeclaration::undeclared())
        }
        fn descriptor(&self) -> &FactoryDescriptor {
            &self.descriptor
        }
        fn validate(&self, _: &ComponentSpecification) -> Result<()> {
            Ok(())
        }
        async fn create(
            &self,
            context: ConstructionContext,
        ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
            Ok(ConstructedComponent::reaction(Box::new(TestReaction {
                descriptor: context.specification.descriptor.clone(),
                values: self.values.clone(),
            })))
        }
    }
    let plugin = plugin()?;
    let source = factory(&plugin, COUNTER_KIND)?;
    let query = query_factory();
    let values = Arc::new(Mutex::new(Vec::new()));
    let reaction = Arc::new(ReactionFactory {
        descriptor: FactoryDescriptor {
            implementation: ImplementationIdentity::try_new("test.reaction/query", "1")?,
            role: ComponentRole::Reaction,
            configuration_version: 1,
            configuration: ConfigurationSchema::default(),
            dependencies: Default::default(),
        },
        values: values.clone(),
    });
    let indexes = ResourceId::try_new("indexes")?;
    let mut query_spec = query.specification_from_config(
        id("query"),
        json!({
            "query": "MATCH (n:Counter) RETURN n.value AS value",
            "language": "cypher", "stream": "query/out", "outboxCapacity": 16,
        })
        .into(),
    )?;
    query_spec
        .dependencies
        .insert(Arc::from("indexes"), vec![indexes.clone()]);
    let reaction_spec = ComponentSpecification {
        descriptor: ComponentDescriptor::try_new(
            id("reaction"),
            vec![PortDescriptor::new(
                PortId::try_new("in")?,
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?,
        role: ComponentRole::Reaction,
        completion: Some(ReactionCompletion::Handled),
        implementation: reaction.descriptor.implementation.clone(),
        configuration_version: 1,
        configuration: Default::default(),
        dependencies: Default::default(),
    };
    let graph = Graph::builder("managed-query")
        .declare_resource(ResourceSpecification {
            id: indexes.clone(),
            purpose: ResourcePurpose::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: Arc::from("memory"),
        })?
        .resource_configuration(
            indexes,
            ResourceEntry::MemoryStateStore {
                enable_archive: false,
            },
        )?
        .component(
            name("counter"),
            source.specification(
                id("counter"),
                json!({"stream":"counter/out","count":3,"start":2,"step":2,"intervalMs":2}),
            )?,
            source,
        )
        .component(
            drasi_lib::graph::ComponentName::try_new("fixture-component-1")
                .expect("fixture component name"),
            query_spec,
            query,
        )
        .component(
            drasi_lib::graph::ComponentName::try_new("fixture-component-2")
                .expect("fixture component name"),
            reaction_spec,
            reaction.clone(),
        )
        .bind_stream(endpoint("counter", "out"), stream("counter/out"))
        .bind_stream(endpoint("query", "out"), stream("query/out"))
        .connect(
            edge("counter", "query"),
            Box::new(BoundedPipeConfig { capacity: 4 }),
        )
        .relationship_policy(edge("counter", "query"), RelationshipPolicy::live_only())
        .connect(
            edge("query", "reaction"),
            Box::new(BoundedPipeConfig { capacity: 4 }),
        )
        .build()?;
    let mut plugins = PluginRegistry::new();
    for plugin in plugin {
        plugins.register_plugin(plugin)?;
    }
    plugins.register_plugin(query_plugin())?;
    let mut factories = plugins.factory_registry()?;
    factories.register(reaction)?;
    let resources = Arc::new(drasi_host_sdk::management::HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?);
    let directory = directory()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("query.redb"),
        [17; 32],
    )?);
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_component_factories(crate::management_support::with_query_factory(
            factories,
            query_factory(),
        )?)
        .with_management_resources(resources)
        .with_configuration_store(store)
        .build()
        .await?;
    crate::management_support::apply_desired(
        &core,
        0,
        "query",
        DesiredInstance::from(graph.snapshot().select(GraphSelection::All)?),
    )
    .await?;
    assert!(core.reconcile_desired_state().await?.converged());
    core.start().await?;
    tokio::time::timeout(TIMEOUT, async {
        while values.lock().unwrap().len() < 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert_eq!(
        *values.lock().unwrap(),
        [json!({"value":2}), json!({"value":4}), json!({"value":6})]
    );
    core.shutdown().await.result?;
    Ok(())
}
fn integer(element: &Element, name: &str) -> Result<i64> {
    let properties = match element {
        Element::Node { properties, .. } | Element::Relation { properties, .. } => properties,
    };
    match properties.get(name) {
        Some(ElementValue::Integer(value)) => Ok(*value),
        _ => anyhow::bail!("missing integer property {name}"),
    }
}
fn row(envelope: &ChangeEnvelope) -> Result<Element> {
    let changes = GraphChangeCodec::decode_changes(envelope)?;
    let [SourceChange::Insert { element } | SourceChange::Update { element, .. }] =
        changes.as_slice()
    else {
        anyhow::bail!("expected exactly one inserted/updated element");
    };
    Ok(element.clone())
}
fn values(envelopes: &[ChangeEnvelope]) -> Result<Vec<i64>> {
    envelopes
        .iter()
        .map(|envelope| integer(&row(envelope)?, "value"))
        .collect()
}
fn configuration(snapshot: &GraphConfigurationSnapshot, name: &str) -> Result<Value> {
    match snapshot.configurations.get(&id(name)) {
        Some(CapturedComponentConfiguration::Available { values }) => Ok(values.clone()),
        value => anyhow::bail!("configuration for {name} is not available: {value:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn loader_and_registry_execute_factories() -> Result<()> {
    let direct = plugin()?;
    let path = plugin_path(COUNTER_KIND);
    let LoadedPlugin {
        file_path,
        plugin: shared,
    } = load_plugin_from_path(&path)?;
    assert_eq!(file_path, path);
    assert_eq!(shared.metadata(), direct[0].metadata());
    assert_eq!(shared.factories().len(), 1);
    let qualified_id = plugin_id(shared.metadata());
    assert_eq!(
        qualified_id,
        format!("drasi-source-counter@{}", shared.metadata().plugin.version)
    );
    let summary = scan_plugin_metadata(&path).context("metadata-only scan")?;
    assert_eq!(summary.plugin_id, qualified_id);
    assert_eq!(summary.abi_version, drasi_plugin_abi::ABI_VERSION);
    assert_eq!(summary.version, shared.metadata().plugin.version.as_ref());

    // Restrict discovery to the existing build artifact: copying a process-pinned
    // library into a temporary directory would prevent cleanup on Windows.
    let loader = PluginLoader::new(PluginLoaderConfig {
        plugin_dir: path.parent().context("plugin directory")?.to_owned(),
        file_patterns: vec![path
            .file_name()
            .context("plugin filename")?
            .to_string_lossy()
            .into_owned()],
    });
    let mut batch = loader.load_all()?;
    assert!(batch.failures.is_empty(), "{:?}", batch.failures);
    assert_eq!(batch.loaded.len(), 1);
    let LoadedPlugin {
        file_path,
        plugin: discovered,
    } = batch.loaded.pop().context("discovered library")?;
    assert_eq!(file_path, path);
    assert_eq!(discovered.metadata(), shared.metadata());

    let mut registry = PluginRegistry::new();
    let kinds = registry.register_plugin(discovered.clone())?;
    assert_eq!(registry.version(), 1);
    assert!(!registry.is_empty());
    assert_eq!(registry.descriptor_count(), 1);
    assert_eq!(kinds.len(), 1);
    for kind in &kinds {
        assert_eq!(kind.role, Role::Source);
        assert_eq!(kind.config_version, "1");
        assert_eq!(kind.config_schema_name, kind.kind);
    }
    let mut names: Vec<_> = kinds.iter().map(|kind| kind.kind.as_str()).collect();
    names.sort_unstable();
    let mut expected = [COUNTER_KIND];
    expected.sort_unstable();
    assert_eq!(names, expected);
    assert_eq!(
        registry.plugin_metadata(),
        vec![discovered.metadata().clone()]
    );
    assert!(registry.register_plugin(shared).is_err());
    assert_eq!(
        registry.version(),
        1,
        "duplicate admission is not a mutation"
    );
    assert_eq!(registry.descriptor_count(), 1);
    for plugin in direct.iter().skip(1) {
        let kinds = registry.register_plugin(plugin.clone())?;
        assert!(!plugin.factories().is_empty());
        assert_eq!(kinds.len(), plugin.factories().len());
    }
    assert_eq!(registry.version(), 4);
    assert_eq!(
        registry.descriptor_count(),
        direct
            .iter()
            .map(|plugin| plugin.factories().len())
            .sum::<usize>()
    );

    let directory = directory()?;
    let capture_path = directory.path().join("shared-loader.jsonl");
    let source = factory(std::slice::from_ref(&discovered), COUNTER_KIND)?;
    let reaction = factory(&direct, CAPTURE_KIND)?;
    let desired = Graph::builder("shared-family")
        .component(
            name("counter"),
            source.specification(
                id("counter"),
                json!({"stream":"counter/out","count":2,"start":7}),
            )?,
            source,
        )
        .component(
            name("capture"),
            reaction.specification(id("capture"), json!({"path":capture_path}))?,
            reaction,
        )
        .connect(
            edge("counter", "capture"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .bind_stream(endpoint("counter", "out"), stream("counter/out"))
        .build()?
        .configuration_snapshot()?
        .topology;
    assert!(
        !capture_path.exists(),
        "definition/export must not activate a reaction"
    );
    let mut graph = desired.build(TopologyBindings {
        factories: registry.factory_registry()?,
        ..TopologyBindings::default()
    })?;
    tokio::time::timeout(TIMEOUT, graph.start()?).await??;
    assert_eq!(values(&captured(&capture_path)?)?, [7, 8]);
    assert_eq!(
        configuration(&graph.configuration_snapshot()?, "capture")?,
        json!({"path":capture_path,"append":false,"onPermanentFailure":"stall"})
    );

    let participants = registry.transactional_continuous_model_registry(Arc::new(
        drasi_core::middleware::MiddlewareTypeRegistry::new(),
    ))?;
    let mut transaction = TransactionModel::new(
        transaction_definition(&direct)?,
        participants,
        storage(&directory.path().join("registered-transactions")),
    )
    .await?;
    transaction.initialize(&crate::hooks::initialize()).await?;
    transaction.start(&crate::hooks::start()).await?;
    let output = transaction.transform(insert(1, 3)?).await?;
    assert_eq!(transaction_row(&output)?, (20, 1, 1));
    transaction.delivery_completed(&output).await?;
    transaction.stop(&crate::hooks::stop()).await?;
    Ok(())
}

struct HostCapture {
    descriptor: ComponentDescriptor,
    envelopes: Arc<Mutex<Vec<ChangeEnvelope>>>,
    stopped: Arc<AtomicBool>,
}
impl HostCapture {
    fn new(envelopes: Arc<Mutex<Vec<ChangeEnvelope>>>, stopped: Arc<AtomicBool>) -> Self {
        Self {
            descriptor: ComponentDescriptor::try_new(
                id("host"),
                vec![PortDescriptor::new(
                    PortId::try_new("in").expect("port"),
                    PortDirection::Input,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .expect("host descriptor"),
            envelopes,
            stopped,
        }
    }
}
#[async_trait]
impl Component for HostCapture {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<Value> {
        Ok(json!({"kind":"host-capture"}))
    }
    async fn start(&mut self, _context: &drasi_lib::graph::StartContext) -> Result<()> {
        self.stopped.store(false, Ordering::Release);
        Ok(())
    }
    async fn stop(&mut self, _context: &drasi_lib::graph::StopContext) -> Result<()> {
        self.stopped.store(true, Ordering::Release);
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(initialize, pause, resume, dispose);
}
#[async_trait]
impl Reaction for HostCapture {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.envelopes
            .lock()
            .expect("capture lock")
            .push(input.envelope);
        Ok(())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn separately_loaded_pipeline_exact_outputs_configuration_and_topology_roundtrip(
) -> Result<()> {
    let plugin = plugin()?;
    assert_eq!(
        plugin[0].metadata().plugin.id.as_ref(),
        "drasi-source-counter"
    );
    assert!(plugin
        .iter()
        .all(|plugin| plugin.metadata().abi_version == drasi_plugin_abi::ABI_VERSION));
    assert_eq!(plugin.len(), 4);
    assert!(plugin.iter().all(|plugin| !plugin.factories().is_empty()));
    let source = factory(&plugin, COUNTER_KIND)?;
    let middleware = factory(&plugin, MIDDLEWARE_KIND)?;
    let reaction = factory(&plugin, CAPTURE_KIND)?;
    let directory = directory()?;
    let path = directory.path().join("captured.jsonl");
    let source_config = json!({"stream":"counter/out","count":4,"start":2,"step":3,"intervalMs":1});
    let middleware_config = json!({"stream":"middleware/out","middleware":[{
        "name":"rename","kind":"relabel","config":{"labelMappings":{"Counter":"Projected"}}
    }],"pipeline":["rename"]});
    let host_outputs = Arc::new(Mutex::new(Vec::new()));
    let stopped = Arc::new(AtomicBool::new(false));
    let mut graph = Graph::builder("plugin-pipeline")
        .component(
            name("counter"),
            source.specification(id("counter"), source_config.clone())?,
            source,
        )
        .component(
            name("middleware"),
            middleware.specification(id("middleware"), middleware_config.clone())?,
            middleware,
        )
        .component(
            name("capture"),
            reaction.specification(id("capture"), json!({"path":path}))?,
            reaction,
        )
        .reaction(
            drasi_lib::graph::ComponentName::try_new("fixture-reaction-1")
                .expect("fixture component name"),
            Box::new(HostCapture::new(host_outputs.clone(), stopped.clone())),
        )
        .connect(
            edge("counter", "middleware"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            edge("middleware", "capture"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            edge("middleware", "host"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .bind_stream(endpoint("counter", "out"), stream("counter/out"))
        .bind_stream(endpoint("middleware", "out"), stream("middleware/out"))
        .build()?;
    let initial = graph.configuration_snapshot()?;
    assert!(matches!(
        &initial.configurations[&id("counter")],
        CapturedComponentConfiguration::Declared { .. }
    ));
    tokio::time::timeout(TIMEOUT, graph.start()?).await??;
    assert_eq!(graph.state(), GraphState::Completed);
    assert!(stopped.load(Ordering::Acquire));
    let output = captured(&path)?;
    assert_eq!(values(&output)?, [2, 5, 8, 11]);
    assert_eq!(
        values(&host_outputs.lock().expect("capture lock"))?,
        [2, 5, 8, 11]
    );
    for (index, envelope) in output.iter().enumerate() {
        assert_eq!(envelope.system().sequence(), index as u64 + 1);
        assert_eq!(envelope.system().stream(), &stream("middleware/out"));
        assert_eq!(
            row(envelope)?.metadata().labels.as_ref(),
            &[Arc::<str>::from("Projected")]
        );
        assert_eq!(
            envelope.lineage().context("lineage")?.system().stream(),
            &stream("counter/out")
        );
        let producer = GraphProducerProgress::from_envelope(envelope)?
            .context("volatile middleware identity")?;
        assert!(!producer.identity().persistent());
        assert!(envelope
            .annotations()
            .entries()
            .any(|entry| entry.key() == "drasi.standard.counter.volatile"
                && matches!(entry.value(), ContextValue::Bool(true))));
    }
    let snapshot = graph.configuration_snapshot()?;
    assert_eq!(
        configuration(&snapshot, "counter")?,
        json!({
            "stream":"counter/out","count":4,"start":2,"step":3,"intervalMs":1,"paused":false
        })
    );
    assert_eq!(configuration(&snapshot, "middleware")?, middleware_config);
    assert_eq!(
        configuration(&snapshot, "capture")?,
        json!({"path":path,"append":false,"onPermanentFailure":"stall"})
    );
    let decoded: GraphConfigurationSnapshot =
        serde_json::from_slice(&serde_json::to_vec(&snapshot)?)?;
    let ComponentConstruction::Factory(original) = &decoded
        .topology
        .components
        .iter()
        .find(|component| component.descriptor.id() == &id("counter"))
        .context("counter definition")?
        .construction
    else {
        anyhow::bail!("component lost its factory recipe");
    };
    assert_eq!(
        original.configuration.len(),
        5,
        "submitted recipe is not overwritten by normalized defaults"
    );
    assert_eq!(
        original
            .implementation
            .plugin
            .as_ref()
            .context("provenance")?
            .id
            .as_ref(),
        "drasi-source-counter"
    );
    let mut bindings = TopologyBindings::default();
    for plugin in &plugin {
        plugin.register_factories(&mut bindings.factories)?;
    }
    let restored_outputs = Arc::new(Mutex::new(Vec::new()));
    let host_binding = match &decoded
        .topology
        .components
        .iter()
        .find(|component| component.descriptor.id() == &id("host"))
        .context("host definition")?
        .construction
    {
        ComponentConstruction::External { binding } => binding.clone(),
        ComponentConstruction::Factory(_) => anyhow::bail!("host must remain externally bound"),
    };
    bindings.components.insert(
        host_binding,
        ConstructedComponent::reaction(Box::new(HostCapture::new(
            restored_outputs.clone(),
            Arc::new(AtomicBool::new(false)),
        ))),
    );
    let mut restored = decoded.topology.build(bindings)?;
    tokio::time::timeout(TIMEOUT, restored.start()?).await??;
    assert_eq!(values(&captured(&path)?)?, [2, 5, 8, 11]);
    assert_eq!(
        values(&restored_outputs.lock().expect("capture lock"))?,
        [2, 5, 8, 11]
    );
    assert_eq!(
        configuration(&restored.configuration_snapshot()?, "counter")?,
        configuration(&snapshot, "counter")?
    );
    Ok(())
}

fn stable_input(sequence: u64, change: SourceChange) -> Result<InputEnvelope> {
    // This host-owned input identity/sequence is stable across reconstruction.
    // Never use the volatile counter as a durable transaction replay source.
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: GraphChangeCodec::encode_change(
            change,
            stream("stable-host/out"),
            sequence,
            None,
        )?,
    })
}
fn metadata() -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new("stable-host", "row"),
        labels: Arc::from([Arc::from("Counter")]),
        effective_from: 1,
    }
}
fn insert(sequence: u64, value: i64) -> Result<InputEnvelope> {
    stable_input(
        sequence,
        SourceChange::Insert {
            element: Element::Node {
                metadata: metadata(),
                properties: ElementPropertyMap::from(json!({"value":value})),
            },
        },
    )
}

#[tokio::test(flavor = "current_thread")]
async fn actual_library_rejects_bad_configuration_ports_schemas_and_failed_lifecycle() -> Result<()>
{
    let plugin = plugin()?;
    let source = factory(&plugin, COUNTER_KIND)?;
    for configuration in [
        json!({"stream":"counter/out","count":-1}),
        json!({"stream":"counter/out","count":2,"start":i64::MAX,"step":1}),
        json!({"stream":"counter/out","unknown":true}),
    ] {
        assert!(source
            .create_component(id("invalid"), configuration)
            .is_err());
    }
    let reaction = factory(&plugin, CAPTURE_KIND)?;
    let directory = directory()?;
    let bad_path = directory.path().join("missing-parent/capture.jsonl");
    let mut failed = reaction.create_component(id("failed"), json!({"path":bad_path}))?;
    assert!(!bad_path.exists(), "constructor must not open files");
    failed.initialize(&crate::hooks::initialize()).await?;
    assert!(failed.start(&crate::hooks::start()).await.is_err());
    assert_eq!(
        failed.configuration()?,
        json!({"path":bad_path,"append":false,"onPermanentFailure":"stall"})
    );
    assert!(failed.handle(insert(1, 3)?).await.is_err());
    failed.stop(&crate::hooks::stop()).await?;
    let path = directory.path().join("reaction.jsonl");
    let mut capture = reaction.create_component(id("reaction"), json!({"path":path}))?;
    assert!(capture.handle(insert(1, 3)?).await.is_err());
    capture.initialize(&crate::hooks::initialize()).await?;
    capture.start(&crate::hooks::start()).await?;
    let mut bad_port = insert(1, 3)?;
    bad_port.port = PortId::try_new("not-in")?;
    assert!(capture.handle(bad_port).await.is_err());
    let schema = GraphChangeCodec::schema();
    let changes = ChangeSet::try_new(
        ChangeSetId::try_new("other", bytes::Bytes::from_static(b"other"))?,
        SchemaDescriptor::try_new(
            SchemaId::try_new("not-graph-change")?,
            schema.descriptor().version(),
            schema.descriptor().encoding(),
            schema.descriptor().definition().clone(),
        )?,
        vec![],
    )?;
    let other = ChangeEnvelope::new(
        emission_id(&stream("other"), 1)?,
        changes,
        SystemMetadata::new(stream("other"), 1),
    );
    assert!(capture
        .handle(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: other
        })
        .await
        .is_err());
    capture.handle(insert(1, 3)?).await?;
    capture.stop(&crate::hooks::stop()).await?;
    assert!(capture.handle(insert(2, 4)?).await.is_err());
    assert_eq!(values(&captured(&path)?)?, [3]);
    let mut invalid = reaction.specification(id("reaction"), json!({"path":path}))?;
    invalid.configuration_version += 1;
    assert!(ComponentFactory::validate(reaction.as_ref(), &invalid).is_err());
    let mut wrong_port = reaction.specification(id("reaction"), json!({"path":path}))?;
    wrong_port.descriptor = ComponentDescriptor::try_new(id("reaction"), vec![])?;
    assert!(ComponentFactory::validate(reaction.as_ref(), &wrong_port).is_err());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn control_and_configuration_progress_while_next_is_pending_and_cancel_cleans_up(
) -> Result<()> {
    let plugin = plugin()?;
    for cancel in [false, true] {
        let source = factory(&plugin, COUNTER_KIND)?;
        let reaction = factory(&plugin, CAPTURE_KIND)?;
        let directory = directory()?;
        let path = directory.path().join("controlled.jsonl");
        let mut graph = Graph::builder("controlled")
            .component(
                name("counter"),
                source.specification(
                    id("counter"),
                    json!({
                        "stream":"counter/out","count":2,"paused":true
                    }),
                )?,
                source,
            )
            .component(
                name("capture"),
                reaction.specification(id("capture"), json!({"path":path}))?,
                reaction,
            )
            .connect(
                edge("counter", "capture"),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .bind_stream(endpoint("counter", "out"), stream("counter/out"))
            .build()?;
        let run = graph.start()?;
        let control = run.control();
        let driver = async {
            let result = async {
                assert_eq!(
                    control.startup_report().await?.summary,
                    OperationSummary::Completed
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
                assert!(
                    captured(&path)?.is_empty(),
                    "paused counter must keep next pending"
                );
                let snapshot = control.configuration_snapshot()?;
                assert_eq!(
                    configuration(&snapshot, "counter")?["paused"],
                    true,
                    "snapshot must not attempt a getter through the busy data lease"
                );
                if cancel {
                    control.cancel();
                } else {
                    control
                        .component_handle_by_id(&id("capture"))?
                        .control()?
                        .notify_upstream(ControlNotification::Custom {
                            kind: "drasi.counter.resume".into(),
                            payload: Value::Null,
                        })?;
                }
                Result::<()>::Ok(())
            }
            .await;
            if result.is_err() {
                control.cancel();
            }
            result
        };
        let (outcome, driven) =
            tokio::time::timeout(TIMEOUT, async { tokio::join!(run, driver) }).await?;
        driven?;
        if cancel {
            assert!(
                matches!(outcome, Err(GraphError::Cancelled)),
                "cancellation must remain a failure: {outcome:?}"
            );
            assert_eq!(graph.state(), GraphState::Cancelled);
            assert!(captured(&path)?.is_empty());
            graph.shutdown().await?;
        } else {
            outcome?;
            assert_eq!(graph.state(), GraphState::Completed);
            assert_eq!(values(&captured(&path)?)?, [0, 1]);
        }
    }
    Ok(())
}

fn transaction_registry(
    plugin: &[Arc<PluginLibrary>],
) -> Result<Arc<TransactionalContinuousModelRegistry>> {
    let factories: Vec<_> = plugin
        .iter()
        .flat_map(|plugin| plugin.transactional_factories())
        .collect();
    assert_eq!(factories.len(), 1);
    assert_eq!(factories[0].implementation().name.as_ref(), ARITHMETIC_KIND);
    let mut registry = TransactionalContinuousModelRegistry::default();
    for factory in factories {
        registry.register(factory)?;
    }
    Ok(Arc::new(registry))
}
fn transaction_definition(plugin: &[Arc<PluginLibrary>]) -> Result<TransactionModelDefinition> {
    let implementation = factory(plugin, ARITHMETIC_KIND)?
        .metadata()
        .implementation
        .clone();
    Ok(TransactionModelDefinition {
        graph_id: "plugin-transactions".into(), id: id("transaction"), output_stream: stream("transaction/out"),
        steps: [
            ("first", json!({"stream":"first/out","add":2,"multiply":1,"counterProperty":"first_count"})),
            ("second", json!({"stream":"second/out","add":0,"multiply":4,"counterProperty":"second_count"})),
        ].into_iter().map(|(name, configuration)| TransactionStepDefinition {
            name: name.into(), id: id(name), implementation: implementation.clone(), configuration_version: 1, configuration,
        }).collect(),
        outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
    })
}
fn rocksdb(root: impl Into<PathBuf>, archive: bool, direct_io: bool) -> RocksDbGraphStateStore {
    RocksDbGraphStateStore::new(
        root,
        RocksIndexOptions::new(archive, direct_io, Default::default()),
    )
}
fn storage(root: &Path) -> Arc<RocksDbGraphStateStore> {
    Arc::new(rocksdb(root, false, false))
}
/// The resource handle binding `provider` as a state store.
fn index_resource(provider: Arc<dyn StateStore>) -> ResourceHandle {
    QueryStateStoreResource::handle(ResourcePurpose::StateStore, provider.clone())
        .with_shared_identity(provider)
}
async fn transaction(plugin: &[Arc<PluginLibrary>], root: &Path) -> Result<TransactionModel> {
    let mut value = TransactionModel::new(
        transaction_definition(plugin)?,
        transaction_registry(plugin)?,
        storage(root),
    )
    .await?;
    value.initialize(&crate::hooks::initialize()).await?;
    value.start(&crate::hooks::start()).await?;
    Ok(value)
}
fn transaction_row(output: &[OutputEnvelope]) -> Result<(i64, i64, i64)> {
    let [output] = output else {
        anyhow::bail!("expected exactly one transaction output");
    };
    let element = row(&output.envelope)?;
    Ok((
        integer(&element, "value")?,
        integer(&element, "first_count")?,
        integer(&element, "second_count")?,
    ))
}

#[tokio::test(flavor = "current_thread")]
async fn transaction_state_is_isolated_and_committed_output_replays_without_rerunning_steps(
) -> Result<()> {
    let plugin = plugin()?;
    let directory = directory()?;
    let root = directory.path().join("indexes");
    let original_input = insert(1, 3)?;
    let mut subject = transaction(&plugin, &root).await?;
    let original = subject.transform(original_input.clone()).await?;
    assert_eq!(transaction_row(&original)?, (20, 1, 1));
    assert!(GraphProducerProgress::from_envelope(&original[0].envelope)?
        .context("durable producer")?
        .identity()
        .persistent());
    subject.stop(&crate::hooks::stop()).await?;
    drop(subject);
    let mut subject = transaction(&plugin, &root).await?;
    assert!(subject.has_pending_emissions());
    let replay = subject.on_wakeup().await?;
    assert_eq!(transaction_row(&replay)?, (20, 1, 1));
    assert_eq!(
        replay[0].envelope.changes().id(),
        original[0].envelope.changes().id()
    );
    assert_eq!(
        replay[0].envelope.changes().operations(),
        original[0].envelope.changes().operations()
    );
    assert_eq!(
        GraphProducerProgress::from_envelope(&replay[0].envelope)?,
        GraphProducerProgress::from_envelope(&original[0].envelope)?
    );
    assert!(replay[0].envelope.system().sequence() > original[0].envelope.system().sequence());
    subject.delivery_completed(&replay).await?;
    let duplicate = subject.transform(original_input).await?;
    for output in &duplicate {
        assert_eq!(transaction_row(std::slice::from_ref(output))?, (20, 1, 1));
    }
    subject.delivery_completed(&duplicate).await?;
    let patch = stable_input(
        2,
        SourceChange::Update {
            removed_properties: Default::default(),
            element: Element::Node {
                metadata: metadata(),
                properties: ElementPropertyMap::from(json!({"tag":"updated"})),
            },
        },
    )?;
    let patched = subject.transform(patch).await?;
    assert_eq!(
        transaction_row(&patched)?,
        (20, 2, 2),
        "per-step raw element state supplies the patch's missing value"
    );
    subject.delivery_completed(&patched).await?;
    let deleted = subject
        .transform(stable_input(
            3,
            SourceChange::Delete {
                metadata: metadata(),
            },
        )?)
        .await?;
    assert!(matches!(
        GraphChangeCodec::decode_changes(&deleted[0].envelope)?.as_slice(),
        [SourceChange::Delete { .. }]
    ));
    subject.delivery_completed(&deleted).await?;
    let next = subject.transform(insert(4, 4)?).await?;
    assert_eq!(
        transaction_row(&next)?,
        (24, 4, 4),
        "replay and duplicate input must not increment either participant"
    );
    subject.delivery_completed(&next).await?;
    subject.stop(&crate::hooks::stop()).await?;
    drop(subject);
    let mut reconstructed = transaction(&plugin, &root).await?;
    assert!(!reconstructed.has_pending_emissions());
    let next = reconstructed.transform(insert(5, 5)?).await?;
    assert_eq!(transaction_row(&next)?, (28, 5, 5));
    reconstructed.delivery_completed(&next).await?;
    reconstructed.stop(&crate::hooks::stop()).await?;
    Ok(())
}

#[derive(Clone, Copy)]
enum Fault {
    Error,
    Pending,
}
struct Gate {
    mode: Fault,
    batch_writes: AtomicUsize,
    fired: AtomicBool,
    entered: Notify,
    release: Notify,
    active: AtomicUsize,
}
impl Gate {
    fn new(mode: Fault) -> Arc<Self> {
        Arc::new(Self {
            mode,
            batch_writes: AtomicUsize::new(0),
            fired: AtomicBool::new(false),
            entered: Notify::new(),
            release: Notify::new(),
            active: AtomicUsize::new(0),
        })
    }
}
struct FaultProvider {
    inner: RocksDbGraphStateStore,
    gate: Arc<Gate>,
}
#[async_trait]
impl StateStore for FaultProvider {
    async fn create_indexes(
        &self,
        graph_id: &str,
        component_id: &drasi_core_types::ComponentId,
    ) -> std::result::Result<IndexBundle, IndexError> {
        let created = self.inner.create_indexes(graph_id, component_id).await?;
        let set = created.indexes();
        let control = set.session_control.clone();
        let domain = TransactionDomain::new(control.clone());
        let faulty = IndexBundle::try_new(
            IndexSet {
                element_index: Arc::new(FaultElements {
                    inner: set.element_index.clone(),
                    gate: self.gate.clone(),
                }),
                archive_index: set.archive_index.clone(),
                result_index: set.result_index.clone(),
                future_queue: set.future_queue.clone(),
                session_control: control,
            },
            Some(domain.clone()),
            created
                .checkpoint_store()
                .map(|resource| BundleResource::participating(resource.clone(), &domain)),
            created
                .outbox_writer()
                .map(|resource| BundleResource::participating(resource.clone(), &domain)),
            created
                .live_results_writer()
                .map(|resource| BundleResource::participating(resource.clone(), &domain)),
        )
        .map_err(IndexError::other)?
        .with_durability(created.durability());
        Ok(match created.cleanup() {
            Some(cleanup) => faulty.with_cleanup(cleanup.clone()),
            None => faulty,
        })
    }
    fn durability(&self) -> drasi_core::graph::StorageDurability {
        self.inner.durability()
    }
}
struct FaultElements {
    inner: Arc<dyn ElementIndex>,
    gate: Arc<Gate>,
}
struct Active<'a>(&'a AtomicUsize);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
#[async_trait]
impl ElementIndex for FaultElements {
    async fn get_element(
        &self,
        reference: &ElementReference,
    ) -> std::result::Result<Option<Arc<Element>>, IndexError> {
        self.inner.get_element(reference).await
    }
    async fn set_element(
        &self,
        element: &Element,
        slots: &Vec<usize>,
    ) -> std::result::Result<(), IndexError> {
        if element.reference().element_id.as_ref() == "batches"
            && self.gate.batch_writes.fetch_add(1, Ordering::AcqRel) == 1
        {
            self.gate.active.fetch_add(1, Ordering::AcqRel);
            let _active = Active(&self.gate.active);
            self.inner.set_element(element, slots).await?;
            self.gate.fired.store(true, Ordering::Release);
            self.gate.entered.notify_one();
            match self.gate.mode {
                Fault::Error => {
                    return Err(IndexError::other(std::io::Error::other(
                        "injected failure after second step's staged write",
                    )))
                }
                Fault::Pending => self.gate.release.notified().await,
            }
            return Ok(());
        }
        self.inner.set_element(element, slots).await
    }
    async fn delete_element(
        &self,
        reference: &ElementReference,
    ) -> std::result::Result<(), IndexError> {
        self.inner.delete_element(reference).await
    }
    async fn get_slot_element_by_ref(
        &self,
        slot: usize,
        reference: &ElementReference,
    ) -> std::result::Result<Option<Arc<Element>>, IndexError> {
        self.inner.get_slot_element_by_ref(slot, reference).await
    }
    async fn get_slot_elements_by_inbound(
        &self,
        slot: usize,
        reference: &ElementReference,
    ) -> std::result::Result<ElementStream, IndexError> {
        self.inner
            .get_slot_elements_by_inbound(slot, reference)
            .await
    }
    async fn get_slot_elements_by_outbound(
        &self,
        slot: usize,
        reference: &ElementReference,
    ) -> std::result::Result<ElementStream, IndexError> {
        self.inner
            .get_slot_elements_by_outbound(slot, reference)
            .await
    }
    async fn clear(&self) -> std::result::Result<(), IndexError> {
        self.inner.clear().await
    }
    async fn set_joins(&self, joins: &[IndexJoin]) -> std::result::Result<(), IndexError> {
        self.inner.set_joins(joins).await
    }
}
async fn fault_transaction(
    plugin: &[Arc<PluginLibrary>],
    root: &Path,
    gate: Arc<Gate>,
) -> Result<TransactionModel> {
    let provider = Arc::new(FaultProvider {
        inner: rocksdb(root, false, false),
        gate,
    });
    let mut subject = TransactionModel::new(
        transaction_definition(plugin)?,
        transaction_registry(plugin)?,
        provider,
    )
    .await?;
    subject.initialize(&crate::hooks::initialize()).await?;
    subject.start(&crate::hooks::start()).await?;
    Ok(subject)
}

#[tokio::test(flavor = "current_thread")]
async fn failed_foreign_state_rpc_rolls_back_every_step_and_preserves_exact_retry_input(
) -> Result<()> {
    let plugin = plugin()?;
    let directory = directory()?;
    let root = directory.path().join("indexes");
    let gate = Gate::new(Fault::Error);
    let input = insert(1, 3)?;
    let mut subject = fault_transaction(&plugin, &root, gate.clone()).await?;
    let error = subject
        .transform(input.clone())
        .await
        .expect_err("real state RPC failure must propagate");
    assert!(format!("{error:#}").contains("injected failure"));
    assert!(gate.fired.load(Ordering::Acquire));
    assert!(
        subject.transform(input.clone()).await.is_err(),
        "failed container requires reconstruction"
    );
    subject.stop(&crate::hooks::stop()).await?;
    drop(subject);
    let mut subject = transaction(&plugin, &root).await?;
    assert!(
        !subject.has_pending_emissions(),
        "failed input did not commit output"
    );
    let output = subject.transform(input).await?;
    assert_eq!(
        transaction_row(&output)?,
        (20, 1, 1),
        "both already-staged per-step counters rolled back"
    );
    subject.delivery_completed(&output).await?;
    subject.stop(&crate::hooks::stop()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cancelling_borrowed_transaction_rpc_revokes_plugin_work_and_rolls_back_real_storage(
) -> Result<()> {
    let plugin = plugin()?;
    let directory = directory()?;
    let root = directory.path().join("indexes");
    let gate = Gate::new(Fault::Pending);
    let input = insert(1, 3)?;
    let mut subject = fault_transaction(&plugin, &root, gate.clone()).await?;
    {
        let work = subject.transform(input.clone());
        tokio::pin!(work);
        tokio::time::timeout(TIMEOUT, async {
            tokio::select! {
                result = &mut work => anyhow::bail!("transaction completed before pending RPC: {result:?}"),
                _ = gate.entered.notified() => Ok(()),
            }
        }).await??;
        assert_eq!(gate.active.load(Ordering::Acquire), 1);
        // Dropping the host step cancels the foreign operation and revokes the
        // borrowed RPC scope. The storage adapter still owns any submitted I/O.
    }
    gate.release.notify_one();
    tokio::time::timeout(TIMEOUT, subject.stop(&crate::hooks::stop())).await??;
    assert_eq!(
        gate.active.load(Ordering::Acquire),
        0,
        "storage cleanup drained submitted work"
    );
    assert_eq!(
        gate.batch_writes.load(Ordering::Acquire),
        2,
        "cancelled plugin did not continue processing"
    );
    drop(subject);
    let mut subject = transaction(&plugin, &root).await?;
    assert!(!subject.has_pending_emissions());
    let output = subject.transform(input).await?;
    assert_eq!(transaction_row(&output)?, (20, 1, 1));
    subject.delivery_completed(&output).await?;
    subject.stop(&crate::hooks::stop()).await?;
    Ok(())
}

struct StableSource {
    descriptor: ComponentDescriptor,
    input: Option<ChangeEnvelope>,
}
impl StableSource {
    fn new() -> Result<Self> {
        Ok(Self {
            descriptor: ComponentDescriptor::try_new(
                id("stable"),
                vec![PortDescriptor::new(
                    PortId::try_new("out")?,
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )?,
            input: Some(insert(1, 3)?.envelope),
        })
    }
}
#[async_trait]
impl Component for StableSource {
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
    fn configuration(&self) -> Result<Value> {
        Ok(
            json!({"kind":"host-owned-stable-input","stream":"stable-host/out","sequence":1,"value":3}),
        )
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Source for StableSource {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        Ok(self.input.take().map(|envelope| OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out").expect("port"),
            envelope,
        }))
    }
}

/// The fixture's custom entry kinds: storage only this test's host restores.
const ROCKSDB_INDEXES_KIND: &str = "test.host/rocksdb-indexes";
const INDEXED_ENVELOPE_STORE_KIND: &str = "test.host/indexed-envelope-store";

fn custom_config<'a>(entry: &'a ResourceEntry, kind: &str) -> Result<&'a Value> {
    match entry {
        ResourceEntry::Custom { name, config } if name == kind => Ok(config),
        other => anyhow::bail!("unknown recipe kind {}", other.kind_name()),
    }
}

fn restore_indexes(recipe: &ResourceEntry) -> Result<Arc<RocksDbGraphStateStore>> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Recipe {
        path: PathBuf,
        enable_archive: bool,
        direct_io: bool,
    }
    let recipe: Recipe =
        serde_json::from_value(custom_config(recipe, ROCKSDB_INDEXES_KIND)?.clone())?;
    Ok(Arc::new(rocksdb(
        recipe.path,
        recipe.enable_archive,
        recipe.direct_io,
    )))
}

async fn restore_retained(recipe: &ResourceEntry) -> Result<ResourceHandle> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Recipe {
        path: PathBuf,
        graph_id: String,
        component_id: ComponentId,
        key: String,
        capacity: NonZeroUsize,
        retention: RetentionPolicy,
        schemas: Vec<SchemaDescriptor>,
    }
    let recipe: Recipe =
        serde_json::from_value(custom_config(recipe, INDEXED_ENVELOPE_STORE_KIND)?.clone())?;
    anyhow::ensure!(
        recipe.schemas == vec![GraphChangeCodec::schema().descriptor().clone()],
        "this fixture's journal requires the exact graph-change schema"
    );
    let indexes = storage(&recipe.path)
        .create_indexes(&recipe.graph_id, &recipe.component_id)
        .await?;
    let store = Arc::new(IndexedEnvelopeStore::try_new(
        indexes,
        Arc::new(codec()?),
        recipe.key,
        recipe.capacity,
        recipe.retention,
    )?);
    let resource = Arc::new(RetainedStoreResource(store));
    Ok(ResourceHandle::new(ResourcePurpose::State, resource.clone()).with_cleanup(resource))
}

#[tokio::test(flavor = "current_thread")]
async fn persistent_resource_recipe_and_transaction_configuration_roundtrip() -> Result<()> {
    let plugin = plugin()?;
    let directory = directory()?;
    let root = directory.path().join("indexes");
    let registry = transaction_registry(&plugin)?;
    let definition = transaction_definition(&plugin)?;
    let indexes = ResourceId::try_new("indexes")?;
    let participants = ResourceId::try_new("participants")?;
    let retained = ResourceId::try_new("delivery")?;
    let capture = factory(&plugin, CAPTURE_KIND)?;
    let output_path = directory.path().join("durable-output.jsonl");
    let journal_root = directory.path().join("journal");
    let recipe = ResourceEntry::custom(
        ROCKSDB_INDEXES_KIND,
        json!({"path":root,"enable_archive":false,"direct_io":false}),
    )?;
    let journal_recipe = ResourceEntry::custom(
        INDEXED_ENVELOPE_STORE_KIND,
        json!({"path":journal_root,"graph_id":"plugin-transactions",
        "component_id":id("delivery"),"key":"delivery","capacity":8,"retention":"Backpressure",
        "schemas":[GraphChangeCodec::schema().descriptor()]}),
    )?;
    let specification =
        definition.specification(&registry, participants.clone(), indexes.clone())?;
    let mut graph = Graph::builder(definition.graph_id.as_str())
        .declare_resource(ResourceSpecification {
            id: indexes.clone(),
            purpose: ResourcePurpose::StateStore,
            ownership: ResourceOwnership::Graph,
            binding: "rocksdb".into(),
        })?
        .resource_configuration(indexes.clone(), recipe.clone())?
        .provide_resource(indexes.clone(), index_resource(restore_indexes(&recipe)?))?
        .declare_resource(ResourceSpecification {
            id: participants.clone(),
            purpose: ResourcePurpose::Component,
            ownership: ResourceOwnership::Borrowed,
            binding: "plugin-participants".into(),
        })?
        .provide_resource(
            participants.clone(),
            ResourceHandle::new(
                ResourcePurpose::Component,
                Arc::new(TransactionalContinuousModelRegistryResource(
                    registry.clone(),
                )),
            ),
        )?
        .declare_resource(ResourceSpecification {
            id: retained.clone(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Graph,
            binding: "delivery".into(),
        })?
        .resource_configuration(retained.clone(), journal_recipe.clone())?
        .provide_resource(retained.clone(), restore_retained(&journal_recipe).await?)?
        .source(
            drasi_lib::graph::ComponentName::try_new("fixture-source-1")
                .expect("fixture component name"),
            Box::new(StableSource::new()?),
        )
        .component(
            name("transaction"),
            specification.clone(),
            Arc::new(TransactionModelFactory::default()),
        )
        .component(
            name("capture"),
            capture.specification(id("capture"), json!({"path":output_path,"append":true}))?,
            capture,
        )
        .connect(
            edge("stable", "transaction"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            edge("transaction", "capture"),
            Box::new(RetainedPipeConfig {
                resource: retained.clone(),
                capacity: NonZeroUsize::new(8).expect("capacity"),
                durable: true,
                retention: RetentionPolicy::Backpressure,
                gap_policy: ReplayGapPolicy::Strict,
            }),
        )
        .bind_stream(endpoint("stable", "out"), stream("stable-host/out"))
        .bind_stream(endpoint("transaction", "out"), stream("transaction/out"))
        .build()?;
    tokio::time::timeout(TIMEOUT, graph.start()?).await??;
    assert_eq!(values(&captured(&output_path)?)?, [20]);
    let snapshot = graph.configuration_snapshot()?;
    assert_eq!(snapshot.topology.resource_configurations[&indexes], recipe);
    // The captured configuration is the transaction's stored settings.
    assert_eq!(
        configuration(&snapshot, "transaction")?,
        Value::Object(
            specification
                .configuration
                .iter()
                .map(|(name, value)| (name.to_string(), value.literal().unwrap_or(Value::Null)))
                .collect()
        )
    );
    let decoded: GraphConfigurationSnapshot =
        serde_json::from_slice(&serde_json::to_vec(&snapshot)?)?;
    graph.dispose().await?;
    drop(graph);
    let mut bindings = TopologyBindings {
        factories: FactoryRegistry::standard(),
        ..TopologyBindings::default()
    };
    for plugin in &plugin {
        plugin.register_factories(&mut bindings.factories)?;
    }
    bindings.resources.insert(
        indexes.clone(),
        index_resource(restore_indexes(
            &decoded.topology.resource_configurations[&indexes],
        )?),
    );
    bindings.resources.insert(
        participants,
        ResourceHandle::new(
            ResourcePurpose::Component,
            Arc::new(TransactionalContinuousModelRegistryResource(registry)),
        ),
    );
    bindings.resources.insert(
        retained.clone(),
        restore_retained(&decoded.topology.resource_configurations[&retained]).await?,
    );
    bindings.components.insert(
        match &decoded
            .topology
            .components
            .iter()
            .find(|component| component.descriptor.id() == &id("stable"))
            .context("stable definition")?
            .construction
        {
            ComponentConstruction::External { binding } => binding.clone(),
            ComponentConstruction::Factory(_) => {
                anyhow::bail!("stable source must remain externally bound")
            }
        },
        ConstructedComponent::source(Box::new(StableSource::new()?)),
    );
    let mut restored = decoded.topology.build(bindings)?;
    tokio::time::timeout(TIMEOUT, restored.start()?).await??;
    let restored_snapshot = restored.configuration_snapshot()?;
    assert_eq!(
        restored_snapshot.topology.resource_configurations[&indexes],
        recipe
    );
    assert_eq!(
        restored_snapshot.topology.resource_configurations[&retained],
        journal_recipe
    );
    assert_eq!(
        configuration(&restored_snapshot, "transaction")?,
        configuration(&snapshot, "transaction")?
    );
    let replayed = captured(&output_path)?;
    assert_eq!(
        values(&replayed)?,
        [20, 20],
        "retained output is redelivered; capture does not claim exactly-once effects"
    );
    assert_eq!(replayed[0].changes().id(), replayed[1].changes().id());
    assert_eq!(
        GraphProducerProgress::from_envelope(&replayed[0])?,
        GraphProducerProgress::from_envelope(&replayed[1])?
    );
    for output in &replayed {
        assert_eq!(integer(&row(output)?, "first_count")?, 1);
        assert_eq!(
            integer(&row(output)?, "second_count")?,
            1,
            "redelivery must not re-execute either participant"
        );
    }
    restored.dispose().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn managed_qos_recipes_replay_real_records_and_isolate_instances() -> Result<()> {
    use drasi_host_sdk::management::HostManagementResources;
    use drasi_lib::management::ManagementResourceResolver;
    let plugin = plugin()?;
    let root = directory()?;
    let mut plugins = PluginRegistry::new();
    for plugin in &plugin {
        plugins.register_plugin(plugin.clone())?;
    }
    let resources = HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_state_store("persistent", storage(root.path()))?;
    let definition = QosChannelDefinition {
        stream: stream("counter/out"),
        capacity: NonZeroUsize::new(8).unwrap(),
        durable: true,
        retention: RetentionPolicy::Backpressure,
    };
    let specification = ResourceSpecification {
        id: ResourceId::try_new("journal")?,
        purpose: ResourcePurpose::State,
        ownership: ResourceOwnership::Graph,
        binding: "host.qos".into(),
    };
    let recipe = ResourceEntry::Qos {
        channel: definition.settings(None),
        provider: Some("persistent".into()),
        recovery: None,
    };
    let mut source = factory(&plugin, COUNTER_KIND)?.create_component(
        id("counter"),
        json!({"stream":"counter/out","count":1,"start":7,"step":1,"intervalMs":1}),
    )?;
    source.initialize(&crate::hooks::initialize()).await?;
    source.start(&crate::hooks::start()).await?;
    let envelope = source.next().await?.context("source event")?.envelope;
    source.stop(&crate::hooks::stop()).await?;
    {
        let handle = resources
            .resolve("first", "graph", &specification, &recipe)
            .await?;
        let channel = handle.get::<QosChannel>()?;
        assert_eq!(channel.publish(&envelope).await?.position(), Some(1));
        channel.shutdown().await?;
    }
    {
        let handle = resources
            .resolve("second", "graph", &specification, &recipe)
            .await?;
        let channel = handle.get::<QosChannel>()?;
        assert_eq!(channel.progress().await?.accepted, 0);
        channel.shutdown().await?;
    }
    let handle = resources
        .resolve("first", "graph", &specification, &recipe)
        .await?;
    let channel = handle.get::<QosChannel>()?;
    assert_eq!(channel.progress().await?.accepted, 1);
    let mut pipe = definition
        .pipe(
            specification.id.clone(),
            "reaction",
            SubscriptionStart::Earliest,
        )
        .bind(&[(specification.id.clone(), handle.clone())].into())
        .await?;
    let mut receiver = pipe.pipe.take_receiver()?;
    let delivery = receiver.receive().await?.context("retained record")?;
    assert_eq!(values(&[delivery.envelope().clone()])?, [7]);
    delivery
        .into_parts()
        .2
        .context("acknowledgement")?
        .complete(HandlingOutcome::Handled)
        .await?;
    assert_eq!(channel.progress().await?.processed["reaction"], 1);
    channel.shutdown().await?;
    Ok(())
}
