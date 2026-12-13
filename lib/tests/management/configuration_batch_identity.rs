// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::support::query as query_support;
use anyhow::Context;
use async_trait::async_trait;
use drasi_lib::{graph::*, management::*, DrasiLib, Query};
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
                implementation: ImplementationIdentity::try_new("fixture/batch-service", "1")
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

    fn definition(&self, name: &str) -> ComponentDefinition {
        ComponentDefinition {
            name: ComponentName::try_new(name).expect("configuration batch identity fixture"),
            id: None,
            implementation: self.descriptor.implementation.clone(),
            configuration:
                serde_json::json!({"business_key":"00000000-0000-4000-8000-000000000001"}).into(),
            dependencies: BTreeMap::new(),
            streams: BTreeMap::new(),
            lifecycle: LifecyclePolicy { auto_start: false },
        }
    }
}

#[async_trait]
impl ComponentFactory for Factory {
    fn describe(
        &self,
        _context: &drasi_lib::graph::ConstructionContext,
    ) -> anyhow::Result<drasi_lib::graph::ComponentDescription> {
        Ok(drasi_lib::graph::ComponentDescription::undeclared())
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
                .desired_configuration()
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
#[derive(Default)]
struct Stored {
    current: CommittedConfiguration,
    receipts: BTreeMap<String, (DesiredInstance, AcceptanceReceipt)>,
    snapshots: BTreeMap<String, CommittedConfiguration>,
}

#[derive(Default)]
struct DurableFixture(Mutex<Stored>);
struct DurableStore(Arc<DurableFixture>);

#[async_trait]
impl ConfigurationStore for DurableStore {
    fn guarantees(&self) -> ConfigurationStoreGuarantees {
        ConfigurationStoreGuarantees::DURABLE
    }
    async fn open(&self, _: &str) -> anyhow::Result<Arc<dyn ConfigurationSession>> {
        Ok(self.0.clone())
    }
}

#[async_trait]
impl ConfigurationSession for DurableFixture {
    async fn load(&self) -> anyhow::Result<CommittedConfiguration> {
        Ok(self
            .0
            .lock()
            .expect("configuration batch identity fixture")
            .current
            .clone())
    }
    async fn commit(
        &self,
        expected: u64,
        request: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        updates: &[AcceptedComponentUpdate],
    ) -> anyhow::Result<AcceptanceReceipt> {
        let mut state = self.0.lock().expect("configuration batch identity fixture");
        if let Some((prior, receipt)) = state.receipts.get(request) {
            anyhow::ensure!(
                prior == desired
                    && receipt.creation.as_ref() == creation
                    && receipt.updates == updates,
                ManagementError::RequestConflict
            );
            return Ok(receipt.clone());
        }
        anyhow::ensure!(
            expected == state.current.revision,
            ManagementError::RevisionConflict {
                expected,
                actual: state.current.revision,
            }
        );
        if state.current.desired != *desired {
            state.current = CommittedConfiguration {
                revision: expected + 1,
                desired: desired.clone(),
                pending_updates: state.current.pending_updates.clone(),
            };
        }
        state.current.pending_updates.extend_from_slice(updates);
        let receipt = AcceptanceReceipt {
            request_id: request.into(),
            revision: state.current.revision,
            durable: true,
            creation: creation.cloned(),
            updates: updates.to_vec(),
        };
        state
            .receipts
            .insert(request.into(), (desired.clone(), receipt.clone()));
        Ok(receipt)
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
        let mut state = self.0.lock().expect("configuration batch identity fixture");
        anyhow::ensure!(
            state.current.revision == expected,
            ManagementError::RevisionConflict {
                expected,
                actual: state.current.revision,
            }
        );
        for update in updates {
            if let Some(pending) = state
                .current
                .pending_updates
                .iter()
                .find(|pending| pending.component_id == update.component_id)
            {
                anyhow::ensure!(
                    pending.operation_id == update.operation_id,
                    ManagementError::RequestConflict
                );
            }
        }
        state.current.pending_updates.retain(|pending| {
            !updates.iter().any(|update| {
                update.component_id == pending.component_id
                    && update.operation_id == pending.operation_id
            })
        });
        Ok(state.current.clone())
    }
    async fn receipt(&self, id: &str) -> anyhow::Result<Option<AcceptanceReceipt>> {
        Ok(self
            .0
            .lock()
            .expect("configuration batch identity fixture")
            .receipts
            .get(id)
            .map(|(_, receipt)| receipt.clone()))
    }
    async fn snapshot(&self, name: &str) -> anyhow::Result<CommittedConfiguration> {
        let mut state = self.0.lock().expect("configuration batch identity fixture");
        let saved = state.current.clone();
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

fn graph_batch(
    ids: &mut ComponentIds,
    factory: &Factory,
    label: &str,
) -> GraphResult<DesiredTopology> {
    let root = ids.allocate()?;
    let other = ids.allocate()?;
    let helper = ids.derive_owned(&root, "fixed-helper")?;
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
        let committed = core.desired_configuration()?;
        assert_eq!(committed.desired.topology.components.len(), 3);
        assert_eq!(committed.desired.topology.resources.len(), 2);
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(ResourceHandle::new(specification.role, Arc::new(())))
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
            .build()
            .await?,
    );
    *factory
        .core
        .lock()
        .expect("configuration batch identity fixture") = Arc::downgrade(&core);
    let builder = factory.clone();
    core.create_managed_components(0, "complete-group", move |ids| {
        let mut topology = graph_batch(ids, &builder, "root")?;
        for name in ["first", "second"] {
            let id = ResourceId::try_new(name)?;
            topology.resources.push(ResourceSpecification {
                id: id.clone(),
                role: ResourceRole::Component,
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
            BTreeMap::from([(ResourceId::try_new("first")?, ResourceRole::Component)]),
        );
        Ok(topology)
    })
    .await?;
    settle(&core).await?;
    assert_eq!(resources.1.load(Ordering::SeqCst), 2);
    assert_eq!(
        core.desired_configuration()?
            .desired
            .topology
            .control_connections
            .len(),
        1
    );
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn scoped_batches_keep_all_assignments_after_deletion_in_both_stores() -> anyhow::Result<()> {
    for durable in [false, true] {
        let factory = Factory::new();
        let core = core(&factory, durable, false).await?;
        assert!(core.has_managed_configuration());
        assert_eq!(core.configuration_is_persistent(), durable);
        let builder = factory.clone();
        let receipt = core
            .create_managed_components(0, "batch", move |ids| graph_batch(ids, &builder, "root"))
            .await?;
        assert_eq!(receipt.durable, durable);
        assert_eq!(
            receipt
                .creation
                .as_ref()
                .expect("configuration batch identity fixture")
                .components
                .len(),
            3
        );
        assert_eq!(
            receipt
                .creation
                .as_ref()
                .expect("configuration batch identity fixture")
                .allocations
                .len(),
            2
        );
        settle(&core).await?;
        assert_eq!(factory.created.load(Ordering::SeqCst), 3);
        let saved = core.snapshot_desired_configuration("before-delete").await?;
        let removed = core
            .apply_desired_state(receipt.revision, "delete", DesiredInstance::default())
            .await?;
        settle(&core).await?;
        let builder = factory.clone();
        let retry = core
            .create_managed_components(0, "batch", move |ids| graph_batch(ids, &builder, "root"))
            .await?;
        assert_eq!(retry, receipt);
        assert!(core
            .desired_configuration()?
            .desired
            .topology
            .components
            .is_empty());
        assert_eq!(factory.created.load(Ordering::SeqCst), 3);
        let builder = factory.clone();
        assert!(core
            .create_managed_components(0, "batch", move |ids| graph_batch(ids, &builder, "changed"))
            .await
            .is_err());
        assert!(core
            .apply_desired_state(removed.revision, "copied", saved.desired)
            .await
            .is_err());
        core.restore_configuration_snapshot("before-delete", removed.revision, "restore")
            .await?;
        settle(&core).await?;
        for assignment in &receipt
            .creation
            .as_ref()
            .expect("configuration batch identity fixture")
            .components
        {
            assert_eq!(
                core.component_by_name(&assignment.name)?.id(),
                &assignment.id
            );
        }
        core.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn general_authoring_validates_all_new_members_and_single_creation_is_a_batch(
) -> anyhow::Result<()> {
    let factory = Factory::new();
    let core = core(&factory, false, false).await?;
    let request = ConfigurationRequest::adding([
        NewComponentDefinition::Component(factory.definition("same")),
        NewComponentDefinition::Component(factory.definition("same")),
    ]);
    assert!(core
        .apply_configuration(0, "conflict", request)
        .await
        .is_err());
    assert_eq!(factory.created.load(Ordering::SeqCst), 0);
    assert_eq!(core.desired_configuration()?.revision, 0);
    let single = factory.definition("one");
    let receipt = core
        .create_managed_component(0, "single", single.clone())
        .await?;
    settle(&core).await?;
    let retry = core
        .apply_configuration(
            0,
            "single",
            ConfigurationRequest::adding([NewComponentDefinition::Component(single)]),
        )
        .await?;
    assert_eq!(retry, receipt);
    let assigned = &receipt
        .creation
        .as_ref()
        .expect("configuration batch identity fixture")
        .components[0];
    assert_eq!(
        core.component_by_name(
            &drasi_core_types::ComponentName::try_new("one").expect("fixture component name")
        )?
        .id(),
        &assigned.id
    );
    let spec = &core.desired_configuration()?.desired.topology.components[0].construction;
    let ComponentConstruction::Factory(spec) = spec else {
        unreachable!()
    };
    assert_eq!(
        spec.configuration["business_key"],
        ConfigurationValue::Literal("00000000-0000-4000-8000-000000000001".into())
    );
    core.shutdown().await?;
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
        definition.id = Some(chosen.clone());
        let result = core
            .create_managed_component(0, "explicit", definition)
            .await;
        if external {
            let receipt = result?;
            assert_eq!(
                receipt
                    .creation
                    .expect("configuration batch identity fixture")
                    .components[0]
                    .id,
                chosen
            );
            settle(&core).await?;
            assert_eq!(
                core.component_by_name(
                    &drasi_core_types::ComponentName::try_new("chosen")
                        .expect("fixture component name")
                )?
                .id(),
                &chosen
            );
        } else {
            assert!(matches!(result.unwrap_err().downcast_ref::<GraphError>(),
                Some(GraphError::ExternalComponentId { component }) if component == &chosen));
            assert_eq!(factory.created.load(Ordering::SeqCst), 0);
        }
        core.shutdown().await?;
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
    let core = DrasiLib::builder()
        .with_query_factory(query_support::query_factory())
        .build()
        .await?;
    let pipeline = core.pipeline()?;
    let left = Query::cypher(
        drasi_core_types::ComponentName::try_new("left").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    let right = Query::cypher(
        drasi_core_types::ComponentName::try_new("right").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    let receipt = core
        .create_components(move |ids| {
            let left_id = ids.allocate()?;
            let right_id = ids.allocate()?;
            pipeline
                .query(left.with_assigned_id(left_id))
                .query(right.with_assigned_id(right_id))
                .build_owned(ids)
        })
        .await
        .context("creating peer queries")?;
    settle(&core).await.context("realizing peer queries")?;
    let left = core.component_by_name(
        &drasi_core_types::ComponentName::try_new("left").expect("fixture component name"),
    )?;
    let right = core.component_by_name(
        &drasi_core_types::ComponentName::try_new("right").expect("fixture component name"),
    )?;
    left.wait_created().await?;
    right.wait_created().await?;
    let assigned = receipt
        .creation
        .expect("configuration batch identity fixture")
        .components;
    assert!(assigned.iter().any(|entry| &entry.id == left.id()));
    core.remove_query_by_id(left.id())
        .await
        .context("removing left query")?;
    assert!(left.observed().is_err());
    core.component_by_id(right.id())?.wait_created().await?;
    assert_eq!(
        core.component_by_name(
            &drasi_core_types::ComponentName::try_new("right").expect("fixture component name")
        )?
        .id(),
        right.id()
    );
    core.remove_query_by_id(right.id())
        .await
        .context("removing right query")?;
    assert!(core.graph_control()?.desired_snapshot().nodes.is_empty());
    core.shutdown().await?;
    Ok(())
}
