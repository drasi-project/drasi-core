// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::support::query as query_support;
use anyhow::Context;
use async_trait::async_trait;
use drasi_lib::builder::QueryConfigBuilder;
use drasi_lib::{graph::*, management::*, DrasiLib};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
    time::Duration,
};

struct TestService(ComponentDescriptor);
#[async_trait]
impl Component for TestService {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Service for TestService {
    async fn run(&mut self) -> anyhow::Result<()> {
        std::future::pending().await
    }
}

struct Factory {
    descriptor: FactoryDescriptor,
    core: Mutex<Weak<DrasiLib>>,
    created: AtomicUsize,
}

impl Factory {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new("fixture.service/batch", "1")
                    .expect("configuration batch identity fixture"),
                role: ComponentRole::Service,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::new(),
                    allow_additional: true,
                },
                dependencies: BTreeMap::new(),
            },
            core: Mutex::new(Weak::new()),
            created: AtomicUsize::new(0),
        })
    }

    fn definition(&self, name: &str) -> drasi_lib::definition::GraphDefinition {
        crate::support::one_entry(
            drasi_lib::definition::RoleSection::Services,
            name,
            drasi_lib::definition::ComponentEntry {
                kind: self.descriptor.implementation.name.to_string(),
                version: Some(self.descriptor.implementation.version.to_string()),
                config: serde_json::json!({"business_key":"00000000-0000-4000-8000-000000000001"})
                    .as_object()
                    .cloned(),
                auto_start: Some(false),
                ..Default::default()
            },
        )
    }
}

#[async_trait]
impl ComponentFactory for Factory {
    fn declare(
        &self,
        _context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        Ok(drasi_lib::graph::InstanceDeclaration::undeclared())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: drasi_lib::graph::ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration = configuration
            .literal()
            .ok_or_else(|| anyhow::anyhow!("fixture takes literal configuration"))?;
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id, vec![])?,
            role: ComponentRole::Service,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration: configuration
                .as_object()
                .expect("configuration batch identity fixture")
                .iter()
                .map(|(key, value)| {
                    (
                        Arc::from(key.as_str()),
                        ConfigurationValue::Literal(value.clone()),
                    )
                })
                .collect(),
            dependencies: BTreeMap::new(),
        })
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        if let Some(core) = self
            .core
            .lock()
            .expect("configuration batch identity fixture")
            .upgrade()
        {
            let saved = core
                .configuration()
                .expect("configuration batch identity fixture");
            assert!(saved
                .desired
                .topology
                .components
                .iter()
                .any(|node| node.descriptor.id() == &context.component_id));
        }
        self.created.fetch_add(1, Ordering::SeqCst);
        Ok(ConstructedComponent::service(Box::new(TestService(
            context.specification.descriptor.clone(),
        ))))
    }
}

fn bound_batch(
    ids: &mut ComponentIds,
    factory: Arc<Factory>,
    name: &str,
) -> GraphResult<ComponentBatch> {
    let id = ids.allocate()?;
    let spec = factory
        .specification_from_config(id, serde_json::json!({}).into())
        .map_err(|error| GraphError::Topology {
            reason: "invalid specification".into(),
            source: Some(error),
        })?;
    ComponentBatch::builder()
        .component(ComponentName::try_new(name)?, spec, factory)
        .build()
}

#[tokio::test]
async fn persistent_builders_reject_initial_factories_without_invoking_them() -> anyhow::Result<()>
{
    let called = Arc::new(AtomicBool::new(false));
    let observed = called.clone();
    let result = DrasiLib::builder()
        .with_configuration_store(Arc::new(DurableStore(Arc::new(DurableFixture::default()))))
        .with_component_batch_factory(move |_| {
            observed.store(true, Ordering::SeqCst);
            ComponentBatch::builder().build()
        })
        .build()
        .await;
    assert!(result.is_err());
    assert!(!called.load(Ordering::SeqCst));
    Ok(())
}
struct Stored {
    stored: StoredConfiguration,
    snapshots: BTreeMap<String, CommittedConfiguration>,
}

struct DurableFixture(Mutex<Stored>);

impl Default for DurableFixture {
    fn default() -> Self {
        Self(Mutex::new(Stored {
            stored: StoredConfiguration::new(None, true),
            snapshots: BTreeMap::new(),
        }))
    }
}

struct DurableStore(Arc<DurableFixture>);

#[async_trait]
impl ConfigurationStore for DurableStore {
    fn capabilities(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::management::persistent_configuration_claims()
    }
    async fn open(&self, _: &str) -> anyhow::Result<Arc<dyn ConfigurationSession>> {
        Ok(self.0.clone())
    }
}

impl DurableFixture {
    fn stored(&self) -> std::sync::MutexGuard<'_, Stored> {
        self.0.lock().expect("configuration batch identity fixture")
    }
}

#[async_trait]
impl ConfigurationSession for DurableFixture {
    async fn load(&self) -> anyhow::Result<CommittedConfiguration> {
        self.stored().stored.load()
    }
    async fn commit(
        &self,
        expected: u64,
        request: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&drasi_contracts::configuration_change::ConfigurationChange>,
    ) -> anyhow::Result<AcceptanceReceipt> {
        self.stored()
            .stored
            .commit(expected, request, desired, creation, change)
    }
    async fn configuration_changes(
        &self,
        after: u64,
    ) -> anyhow::Result<Vec<drasi_contracts::configuration_change::ConfigurationChange>> {
        self.stored().stored.configuration_changes(after)
    }
    async fn initialize_if_absent(
        &self,
        _request_id: &str,
        _seed: drasi_lib::management::ConfigurationSeed<'_>,
    ) -> anyhow::Result<Option<AcceptanceReceipt>> {
        Err(drasi_lib::management::ManagementError::UnsupportedOperation("initialization").into())
    }

    async fn complete_updates(
        &self,
        expected: u64,
        updates: &[ComponentUpdateCompletion],
    ) -> anyhow::Result<CommittedConfiguration> {
        self.stored().stored.complete_updates(expected, updates)
    }
    async fn receipt(&self, id: &str) -> anyhow::Result<Option<AcceptanceReceipt>> {
        Ok(self.stored().stored.receipt(id))
    }
    async fn snapshot(&self, name: &str) -> anyhow::Result<CommittedConfiguration> {
        let mut state = self.stored();
        let saved = state.stored.load()?;
        state.snapshots.insert(name.into(), saved.clone());
        Ok(saved)
    }
    async fn load_snapshot(&self, name: &str) -> anyhow::Result<Option<CommittedConfiguration>> {
        Ok(self
            .0
            .lock()
            .expect("configuration batch identity fixture")
            .snapshots
            .get(name)
            .cloned())
    }
    async fn close(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

async fn core(
    factory: &Arc<Factory>,
    durable: bool,
    external: bool,
) -> anyhow::Result<Arc<DrasiLib>> {
    let mut factories = FactoryRegistry::default();
    factories.register(factory.clone())?;
    let mut builder = DrasiLib::builder()
        .with_component_factories(factories)
        .with_allow_external_component_ids(external);
    if durable {
        builder = builder
            .with_configuration_store(Arc::new(DurableStore(Arc::new(DurableFixture::default()))));
    }
    let core = Arc::new(builder.build().await?);
    *factory
        .core
        .lock()
        .expect("configuration batch identity fixture") = Arc::downgrade(&core);
    Ok(core)
}

async fn settle(core: &DrasiLib) -> anyhow::Result<()> {
    let status =
        tokio::time::timeout(Duration::from_secs(5), core.reconcile_desired_state()).await??;
    anyhow::ensure!(
        status.error.is_none() && status.resource_errors.is_empty(),
        "{status:?}"
    );
    for node in core.graph_control()?.observed().components.values() {
        anyhow::ensure!(node.failure.is_none(), "{:?}", node.failure);
    }
    Ok(())
}

/// Three components with IDs the caller chose, and a control connection
/// from the first to the second.
fn graph_topology(factory: &Factory, label: &str) -> GraphResult<DesiredTopology> {
    let root = ComponentId::generate();
    let other = ComponentId::generate();
    let helper = ComponentId::generate();
    let control_connection = (root.clone(), other.clone());
    let mut topology = DesiredInstance::default().topology;
    for (id, name) in [(root, label), (other, "other"), (helper, "helper")] {
        let specification = factory
            .specification_from_config(id, serde_json::json!({}).into())
            .map_err(|error| GraphError::Topology {
                reason: "invalid specification".into(),
                source: Some(error),
            })?;
        topology.components.push(DesiredComponent {
            name: ComponentName::try_new(name)?,
            descriptor: specification.descriptor.clone(),
            role: specification.role,
            completion: None,
            streams: BTreeMap::new(),
            lifecycle: LifecyclePolicy { auto_start: false },
            input_merge: InputMergePolicy::default(),
            construction: ComponentConstruction::Factory(specification),
        });
    }
    topology.control_connections.push(control_connection);
    Ok(topology)
}

struct Resources(Arc<Factory>, AtomicUsize);

#[async_trait]
impl ManagementResourceResolver for Resources {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        _: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        let core = self
            .0
            .core
            .lock()
            .expect("configuration batch identity fixture")
            .upgrade()
            .expect("configuration batch identity fixture");
        let committed = core.configuration()?;
        assert_eq!(committed.desired.topology.components.len(), 3);
        assert_eq!(committed.desired.topology.resources.len(), 2);
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(ResourceHandle::new(specification.purpose, Arc::new(())))
    }

    async fn resolve_with_dependencies(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        configuration: &ResourceEntry,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<ResourceHandle> {
        if specification.id.as_str() == "second" {
            assert!(dependencies.contains_key(&ResourceId::try_new("first")?));
        }
        self.resolve(instance, graph, specification, configuration)
            .await
    }
}

#[tokio::test]
async fn resources_and_connections_are_accepted_with_the_complete_group() -> anyhow::Result<()> {
    let factory = Factory::new();
    let resources = Arc::new(Resources(factory.clone(), AtomicUsize::new(0)));
    let mut factories = FactoryRegistry::default();
    factories.register(factory.clone())?;
    let core = Arc::new(
        DrasiLib::builder()
            .with_component_factories(factories)
            .with_management_resources(resources.clone())
            .with_allow_external_component_ids(true)
            .build()
            .await?,
    );
    *factory
        .core
        .lock()
        .expect("configuration batch identity fixture") = Arc::downgrade(&core);
    let mut topology = graph_topology(&factory, "root")?;
    for name in ["first", "second"] {
        let id = ResourceId::try_new(name)?;
        topology.resources.push(ResourceSpecification {
            id: id.clone(),
            purpose: ResourcePurpose::Component,
            ownership: ResourceOwnership::Borrowed,
            binding: name.into(),
        });
        topology.resource_configurations.insert(
            id,
            ResourceEntry::custom("test.lib/fixture", serde_json::json!({}))
                .expect("qualified fixture kind"),
        );
    }
    topology.resource_dependencies.insert(
        ResourceId::try_new("second")?,
        BTreeMap::from([(ResourceId::try_new("first")?, ResourcePurpose::Component)]),
    );
    let mut batch = ComponentBatch::builder().build()?;
    batch.definition = topology;
    core.apply(Request::merge(drasi_lib::definition::GraphDefinition::new()))
        .provide(batch)
        .expected_revision(0)
        .request_id("complete-group")
        .await?;
    settle(&core).await?;
    assert_eq!(resources.1.load(Ordering::SeqCst), 2);
    assert_eq!(
        core.configuration()?
            .desired
            .topology
            .control_connections
            .len(),
        1
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn single_creation_is_replayable_by_request_id() -> anyhow::Result<()> {
    let factory = Factory::new();
    let core = core(&factory, false, false).await?;
    let single = factory.definition("one");
    let receipt = core
        .apply(Request::merge(single.clone()))
        .expected_revision(0)
        .request_id("single")
        .await?
        .receipt;
    settle(&core).await?;
    let retry = core
        .apply(Request::merge(single))
        .expected_revision(0)
        .request_id("single")
        .await?
        .receipt;
    assert_eq!(retry, receipt);
    assert_eq!(
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("one").expect("fixture component name")
            )?
            .id(),
        &crate::support::declared_id(&core, "one")?
    );
    let spec = &core.configuration()?.desired.topology.components[0].construction;
    let ComponentConstruction::Factory(spec) = spec else {
        unreachable!()
    };
    assert_eq!(
        spec.configuration["business_key"],
        ConfigurationValue::Literal("00000000-0000-4000-8000-000000000001".into())
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn explicit_ids_reject_by_default_and_are_preserved_exactly_when_opted_in(
) -> anyhow::Result<()> {
    for external in [false, true] {
        let factory = Factory::new();
        let core = core(&factory, false, external).await?;
        let chosen = ComponentId::generate();
        let mut definition = factory.definition("chosen");
        definition
            .services
            .get_mut("chosen")
            .expect("configuration batch identity fixture")
            .id = Some(chosen.clone());
        let result = core
            .apply(Request::merge(definition))
            .expected_revision(0)
            .request_id("explicit")
            .await;
        if external {
            result?;
            assert_eq!(crate::support::declared_id(&core, "chosen")?, chosen);
            settle(&core).await?;
            assert_eq!(
                core.graph_control()
                    .unwrap()
                    .component_handle_by_name(
                        &drasi_core_types::ComponentName::try_new("chosen")
                            .expect("fixture component name")
                    )?
                    .id(),
                &chosen
            );
        } else {
            let error = result.unwrap_err();
            let drasi_lib::DrasiError::Refused(refused) = &error else {
                panic!("a refused definition: {error:#}");
            };
            assert!(refused
                .issues
                .iter()
                .any(|issue| issue.location == "services.chosen.id"
                    && issue.message.contains(&chosen.to_string())
                    && issue.message.contains("allowExternalComponentIds")));
            assert_eq!(factory.created.load(Ordering::SeqCst), 0);
        }
        core.shutdown().await.result?;
    }
    Ok(())
}

#[tokio::test]
async fn conflicting_batch_bindings_are_rejected_before_construction() -> anyhow::Result<()> {
    let left = Factory::new();
    let right = Factory::new();
    let first = left.clone();
    let second = right.clone();
    let result = DrasiLib::builder()
        .with_component_batch_factory(move |ids| bound_batch(ids, first, "first"))
        .with_component_batch_factory(move |ids| bound_batch(ids, second, "second"))
        .build()
        .await;
    assert!(result.is_err());
    assert_eq!(left.created.load(Ordering::SeqCst), 0);
    assert_eq!(right.created.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn removing_one_query_preserves_a_shared_outlet_for_its_peer() -> anyhow::Result<()> {
    // Two queries of one pipeline: a graph built directly, so the query
    // form, with the pipeline's own query factory.
    let core = query_support::builder()
        .with_allow_external_component_ids(true)
        .build()
        .await?;
    let pipeline = core
        .pipeline()?
        .query_factory(query_support::query_factory());
    let left = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("left").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    let right = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("right").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    let (left_id, right_id) = (ComponentId::generate(), ComponentId::generate());
    let batch = pipeline
        .query(left.with_assigned_id(left_id.clone()))
        .query(right.with_assigned_id(right_id.clone()))
        .build()?;
    core.apply(drasi_lib::management::Request::merge(
        drasi_lib::definition::GraphDefinition::new(),
    ))
    .provide(batch)
    .await
    .context("creating peer queries")?;
    settle(&core).await.context("realizing peer queries")?;
    let left = core.graph_control().unwrap().component_handle_by_name(
        &drasi_core_types::ComponentName::try_new("left").expect("fixture component name"),
    )?;
    let right = core.graph_control().unwrap().component_handle_by_name(
        &drasi_core_types::ComponentName::try_new("right").expect("fixture component name"),
    )?;
    left.wait_created().await?;
    right.wait_created().await?;
    assert_eq!(left.id(), &left_id);
    assert_eq!(right.id(), &right_id);
    crate::support::remove(&core, "left")
        .await
        .context("removing left query")?;
    assert!(left.observed().is_err());
    core.graph_control()
        .unwrap()
        .component_handle_by_id(right.id())?
        .wait_created()
        .await?;
    assert_eq!(
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("right").expect("fixture component name")
            )?
            .id(),
        right.id()
    );
    crate::support::remove(&core, "right")
        .await
        .context("removing right query")?;
    let left_over = core.graph_control()?.desired_snapshot();
    assert!(
        left_over.nodes.is_empty(),
        "{:?}",
        left_over
            .nodes
            .iter()
            .map(|node| (node.name.to_string(), node.role))
            .collect::<Vec<_>>()
    );
    core.shutdown().await.result?;
    Ok(())
}
