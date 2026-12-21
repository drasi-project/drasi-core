// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::support as fixture_support;
use crate::support::query as query_support;
use crate::support::results;
use async_trait::async_trait;
use drasi_lib::{definition::GraphDefinition, graph::*, management::*, DrasiLib, Query};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

fn name(value: &str) -> ComponentName {
    ComponentName::try_new(value).expect("component creation identity fixture")
}

/// A built-in application source named `name` with the caller-chosen `id`.
fn source_batch(name: &str, id: ComponentId) -> anyhow::Result<ComponentBatch> {
    let stream = StreamId::try_new(format!("{id}/out"))?;
    let (source, _handle) = drasi_lib::application::ApplicationSource::channel(
        name,
        ComponentBatch::GRAPH_ID,
        id,
        stream.clone(),
        std::num::NonZeroUsize::new(64).expect("capacity"),
    )?;
    let output = source.output();
    Ok(ComponentBatch::builder()
        .source(ComponentName::try_new(name)?, Box::new(source))
        .bind_stream(output, stream)
        .build()?)
}

/// Add a built-in application source named `name` under a fresh external
/// ID; eager component objects need the instance's external-ID opt-in.
async fn add_application_source(
    core: &DrasiLib,
    name: &str,
) -> anyhow::Result<(ComponentId, drasi_lib::application::ApplicationSourceHandle)> {
    let id = ComponentId::generate();
    let stream = StreamId::try_new(format!("{id}/out"))?;
    let (source, handle) = drasi_lib::application::ApplicationSource::channel(
        name,
        ComponentBatch::GRAPH_ID,
        id.clone(),
        stream.clone(),
        std::num::NonZeroUsize::new(64).expect("capacity"),
    )?;
    let output = source.output();
    core.apply(Request::merge(GraphDefinition::new()))
        .provide(
            ComponentBatch::builder()
                .source(ComponentName::try_new(name)?, Box::new(source))
                .bind_stream(output, stream)
                .build()?,
        )
        .await?;
    Ok((id, handle))
}

#[tokio::test]
async fn graph_inspection_works_without_an_observer_source() -> anyhow::Result<()> {
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .build()
        .await?;
    let (source, _input) = fixture_support::add_application_source(&core, "orders", true).await?;
    source.wait_created().await?;
    assert_eq!(&core.component("orders").await?.id, source.id());
    core.graph_control()
        .unwrap()
        .rename_component(
            source.id(),
            drasi_core_types::ComponentName::try_new("purchases").expect("fixture component name"),
        )
        .await?;
    let snapshot = core.graph().await?;
    assert_eq!(snapshot.nodes.len(), 2);
    let node = snapshot
        .get_component_by_id(source.id())
        .expect("component creation identity fixture");
    assert_eq!(node.role, Some(drasi_lib::ComponentRole::Source));
    assert_eq!(
        node.name.as_ref().map(ComponentName::as_str),
        Some("purchases")
    );
    let control = core.graph_control()?;
    assert_eq!(control.desired_snapshot().nodes.len(), 1);
    assert_eq!(
        control.desired_snapshot().nodes[0].descriptor.id(),
        source.id()
    );
    core.graph_control()
        .unwrap()
        .rename_component(
            source.id(),
            drasi_core_types::ComponentName::try_new("renamed").expect("fixture component name"),
        )
        .await?;
    let snapshot = core.graph().await?;
    assert_eq!(
        snapshot
            .get_component_by_id(source.id())
            .expect("component creation identity fixture")
            .name
            .as_ref()
            .map(ComponentName::as_str),
        Some("renamed")
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn empty_instance_stays_live_without_implicit_components() -> anyhow::Result<()> {
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .build()
        .await?;
    let control = core.graph_control()?;
    assert!(core
        .components(drasi_lib::status::ComponentFilter::role(
            drasi_lib::ComponentRole::Source
        ))
        .await?
        .is_empty());
    assert!(control.desired_snapshot().nodes.is_empty());
    assert!(core
        .components(drasi_lib::status::ComponentFilter::all())
        .await?
        .is_empty());
    let snapshot = core.graph().await?;
    assert_eq!(snapshot.nodes.len(), 1);
    assert_eq!(snapshot.nodes[0].kind, None);
    assert!(snapshot.edges.is_empty());

    core.start().await?;
    let (first, _input) = fixture_support::add_application_source(&core, "orders", true).await?;
    tokio::time::timeout(Duration::from_secs(10), first.wait_started()).await??;
    crate::support::remove(&core, "orders").await?;
    assert!(control.desired_snapshot().nodes.is_empty());
    assert!(control.observed().components.is_empty());
    assert!(first.observed().is_err());
    core.stop().await?;
    core.start().await?;

    let (replacement, _input) =
        fixture_support::add_application_source(&core, "orders", true).await?;
    tokio::time::timeout(Duration::from_secs(10), replacement.wait_started()).await??;
    assert_ne!(replacement.id(), first.id());
    assert!(first.observed().is_err());
    assert_eq!(
        core.components(drasi_lib::status::ComponentFilter::role(
            drasi_lib::ComponentRole::Source
        ))
        .await?
        .len(),
        1
    );
    assert_eq!(&core.component("orders").await?.id, replacement.id());
    crate::support::remove(&core, "orders").await?;
    assert!(control.desired_snapshot().nodes.is_empty());
    core.shutdown().await.result?;
    Ok(())
}

/// Whether `error` refuses a component ID the instance did not allocate:
/// a definition is refused at the entry's `id`, and a supplied component
/// with the graph's error.
fn external(error: &drasi_lib::DrasiError) -> bool {
    if let drasi_lib::DrasiError::Refused(refused) = error {
        return refused.issues.iter().any(|issue| {
            issue.location.ends_with(".id") && issue.message.contains("allowExternalComponentIds")
        });
    }
    error
        .downcast_ref::<GraphError>()
        .is_some_and(|error| matches!(cause(error), GraphError::ExternalComponentId { .. }))
}

fn cause(error: &GraphError) -> &GraphError {
    match error {
        GraphError::AdditionRejected { cause: error, .. } => cause(error),
        GraphError::Reported { cause: error } => cause(error),
        other => other,
    }
}

struct TestService {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl Component for TestService {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Service for TestService {
    async fn run(&mut self) -> anyhow::Result<()> {
        std::future::pending().await
    }
}

fn service(id: ComponentId, label: &str) -> ComponentAddition {
    ComponentAddition::new(
        name(label),
        ConstructedComponent::service(Box::new(TestService {
            descriptor: ComponentDescriptor::try_new(id, vec![])
                .expect("component creation identity fixture"),
        })),
    )
    .auto_start(false)
}

struct ServiceFactory(FactoryDescriptor);

impl ServiceFactory {
    fn new() -> Arc<Self> {
        Arc::new(Self(FactoryDescriptor {
            implementation: ImplementationIdentity::try_new("fixture.service/identity", "1")
                .expect("component creation identity fixture"),
            role: ComponentRole::Service,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::new(),
                allow_additional: false,
            },
            dependencies: BTreeMap::new(),
        }))
    }

    fn definition(&self, label: &str) -> GraphDefinition {
        fixture_support::one_entry(
            drasi_lib::definition::RoleSection::Services,
            label,
            drasi_lib::definition::ComponentEntry {
                kind: self.0.implementation.name.to_string(),
                version: Some(self.0.implementation.version.to_string()),
                config: serde_json::json!({}).as_object().cloned(),
                auto_start: Some(false),
                ..Default::default()
            },
        )
    }

    fn specification(&self, id: ComponentId) -> GraphResult<ComponentSpecification> {
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id, vec![])?,
            role: ComponentRole::Service,
            completion: None,
            implementation: self.0.implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
            dependencies: BTreeMap::new(),
        })
    }
}

#[async_trait]
impl ComponentFactory for ServiceFactory {
    fn declare(
        &self,
        _context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        Ok(drasi_lib::graph::InstanceDeclaration::undeclared())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.0
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        _: drasi_lib::graph::ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        Ok(self.specification(id)?)
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        Ok(ConstructedComponent::service(Box::new(TestService {
            descriptor: context.specification.descriptor.clone(),
        })))
    }
}

#[tokio::test]
async fn default_creation_owns_uuid_and_rejects_all_external_admission_paths() -> anyhow::Result<()>
{
    let core = DrasiLib::builder()
        .with_id("not-a-component-uuid")
        .build()
        .await?;
    assert!(!core.settings().allow_external_component_ids);
    assert!(!core.graph_control()?.allows_external_component_ids());
    let factory = ServiceFactory::new();
    core.register_component_factory(factory.clone()).await?;
    let outcome = core
        .apply(Request::merge(factory.definition("orders")))
        .await?;
    let created = fixture_support::settled_handle(&core, outcome.revision(), "orders").await?;
    created.wait_created().await?;
    assert_eq!(
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("orders")
                    .expect("fixture component name")
            )?
            .id(),
        created.id()
    );
    let external_id = ComponentId::generate();
    assert!(external(
        &core
            .apply(Request::merge(GraphDefinition::new()))
            .provide(source_batch("external", external_id.clone())?)
            .await
            .unwrap_err()
    ));
    assert!(external(
        &fixture_support::add_component(&core, service(external_id.clone(), "external"))
            .await
            .expect_err("component creation identity fixture")
            .downcast::<drasi_lib::DrasiError>()
            .expect("a DrasiLib error")
    ));
    let control = core.graph_control()?;
    let error = control
        .add_component(service(external_id.clone(), "direct"))
        .await
        .expect_err("component creation identity fixture");
    assert!(error.to_string().contains("managed configuration"));
    let batch = ComponentBatch::builder()
        .service(
            name("batch"),
            Box::new(TestService {
                descriptor: ComponentDescriptor::try_new(external_id.clone(), vec![])?,
            }),
        )
        .build()?;
    assert!(external(
        &core
            .apply(Request::merge(GraphDefinition::new()))
            .provide(batch)
            .await
            .unwrap_err()
    ));
    let declaration = service(external_id, "reconcile").definition;
    let preview = control
        .preview(
            control.desired_snapshot().revision,
            vec![DesiredMutation::PutComponent(declaration)],
        )
        .await?;
    assert!(control
        .reconcile(preview, TopologyBindings::default())
        .await
        .unwrap_err()
        .to_string()
        .contains("managed configuration"));
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn opt_in_preserves_external_ids_and_conflicts_keep_existing_metadata() -> anyhow::Result<()>
{
    let id = ComponentId::generate();
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_components(source_batch("orders", id.clone())?)
        .build()
        .await?;
    assert_eq!(
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("orders")
                    .expect("fixture component name")
            )?
            .id(),
        &id
    );
    for (other, label, same_id) in
        [(id.clone(), "other", true), (ComponentId::generate(), "orders", false)]
    {
        let error = core
            .apply(Request::merge(GraphDefinition::new()))
            .provide(source_batch(label, other)?)
            .await
            .unwrap_err();
        let conflict = match (
            same_id,
            cause(
                error
                    .downcast_ref::<GraphError>()
                    .expect("component creation identity fixture"),
            ),
        ) {
            (true, GraphError::DuplicateComponentId { existing })
            | (false, GraphError::DuplicateComponentName { existing }) => existing,
            _ => panic!("missing structured conflict: {error:#}"),
        };
        assert_eq!(conflict.id, id);
        assert_eq!(conflict.name, name("orders"));
    }
    let old = core.graph_control().unwrap().component_handle_by_id(&id)?;
    crate::support::remove(&core, "orders").await?;
    core.apply(Request::merge(GraphDefinition::new()))
        .provide(source_batch("orders", id.clone())?)
        .await?;
    assert!(old.observed().is_err());
    assert_eq!(
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("orders")
                    .expect("fixture component name")
            )?
            .id(),
        &id
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn fresh_instances_allocate_new_ids_and_explicit_query_ids_require_opt_in(
) -> anyhow::Result<()> {
    async fn build() -> anyhow::Result<DrasiLib> {
        let application = crate::support::definition::Application::default();
        Ok(application
            .source(
                crate::support::definition::builder(
                    r#"
version: 1
sources:
  orders: {kind: drasi.source/application}
continuousModels:
  view:
    kind: drasi.continuous-model/query
    autoStart: false
    inputs: [orders]
    config: {query: "MATCH (n) RETURN n"}
"#,
                ),
                "orders",
            )
            .build()
            .await?)
    }
    let first = build().await?;
    let second = build().await?;
    assert_ne!(
        first
            .graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("view").expect("fixture component name")
            )?
            .id(),
        second
            .graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("view").expect("fixture component name")
            )?
            .id()
    );
    let error = first
        .add_continuous_model(
            "external",
            Query::cypher("MATCH (n) RETURN n").id(ComponentId::generate()),
        )
        .await
        .unwrap_err();
    assert!(external(&error));
    first.shutdown().await.result?;
    second.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn processing_continues_under_the_same_uuid_after_rename() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(15), async {
        let core = query_support::builder()
            .with_allow_external_component_ids(true)
            .build()
            .await?;
        let (upstream, input) = add_application_source(&core, "events").await?;
        let upstream = core
            .graph_control()
            .unwrap()
            .component_handle_by_id(&upstream)?;
        let outcome = core
            .add_continuous_model(
                "view",
                Query::cypher("MATCH (n:Item) RETURN n.value AS value")
                    .input("events")
                    .bootstrap(false),
            )
            .await?;
        let query = fixture_support::settled_handle(&core, outcome.revision(), "view").await?;
        let (reaction, mut results) =
            fixture_support::add_application_reaction(&core, "subscriber", &["view"], true).await?;
        core.start().await?;
        query.wait_started().await?;
        reaction.wait_started().await?;
        input
            .send_node_insert(
                "one",
                vec!["Item"],
                drasi_lib::application::PropertyMapBuilder::new()
                    .with_integer("value", 1)
                    .build(),
            )
            .await?;
        assert_eq!(
            QueryChangeCodec::metadata(
                &results
                    .recv()
                    .await
                    .expect("component creation identity fixture")
                    .envelope
            )?
            .query_id,
            query.id().clone()
        );
        let revision = core.graph_control()?.desired_snapshot().revision;
        let generation = query.generation();
        core.graph_control()
            .unwrap()
            .rename_component(
                upstream.id(),
                drasi_core_types::ComponentName::try_new("renamed-events")
                    .expect("fixture component name"),
            )
            .await?;
        core.graph_control()
            .unwrap()
            .rename_component(
                query.id(),
                drasi_core_types::ComponentName::try_new("renamed-view")
                    .expect("fixture component name"),
            )
            .await?;
        assert!(core.graph_control()?.desired_snapshot().revision > revision);
        input
            .send_node_insert(
                "two",
                vec!["Item"],
                drasi_lib::application::PropertyMapBuilder::new()
                    .with_integer("value", 2)
                    .build(),
            )
            .await?;
        assert_eq!(
            QueryChangeCodec::metadata(
                &results
                    .recv()
                    .await
                    .expect("component creation identity fixture")
                    .envelope
            )?
            .query_id,
            query.id().clone()
        );
        assert_eq!(results::snapshot(&core, "renamed-view").await?.len(), 2);
        assert_eq!(
            core.graph_control()
                .unwrap()
                .component_handle_by_name(
                    &drasi_core_types::ComponentName::try_new("renamed-view")
                        .expect("fixture component name")
                )?
                .generation(),
            generation
        );
        assert_eq!(
            reaction.id(),
            core.graph_control()
                .unwrap()
                .component_handle_by_name(
                    &drasi_core_types::ComponentName::try_new("subscriber")
                        .expect("fixture component name")
                )?
                .id()
        );
        core.stop().await?;
        core.start().await?;
        assert_eq!(
            core.graph_control()
                .unwrap()
                .component_handle_by_name(
                    &drasi_core_types::ComponentName::try_new("renamed-view")
                        .expect("fixture component name")
                )?
                .id(),
            query.id()
        );
        assert_eq!(results::snapshot(&core, "renamed-view").await?.len(), 2);
        core.shutdown().await.result?;
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok(())
}

struct Store {
    state: Mutex<StoreState>,
    fail_after_commit: AtomicBool,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            state: Mutex::new(StoreState {
                stored: StoredConfiguration::new(None, true),
                snapshots: BTreeMap::new(),
            }),
            fail_after_commit: AtomicBool::new(false),
        }
    }
}

struct StoreState {
    stored: StoredConfiguration,
    snapshots: BTreeMap<String, CommittedConfiguration>,
}

struct StoreOwner(Arc<Store>);

#[async_trait]
impl ConfigurationStore for StoreOwner {
    fn capabilities(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::management::persistent_configuration_claims()
    }

    async fn open(&self, _: &str) -> anyhow::Result<Arc<dyn ConfigurationSession>> {
        Ok(self.0.clone())
    }
}

#[async_trait]
impl ConfigurationSession for Store {
    async fn load(&self) -> anyhow::Result<CommittedConfiguration> {
        self.state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .load()
    }
    async fn commit(
        &self,
        expected: u64,
        request: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&drasi_contracts::configuration_change::ConfigurationChange>,
    ) -> anyhow::Result<AcceptanceReceipt> {
        let receipt = self
            .state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .commit(expected, request, desired, creation, change)?;
        anyhow::ensure!(
            !self.fail_after_commit.swap(false, Ordering::SeqCst),
            "lost commit acknowledgement"
        );
        Ok(receipt)
    }
    async fn configuration_changes(
        &self,
        after: u64,
    ) -> anyhow::Result<Vec<drasi_contracts::configuration_change::ConfigurationChange>> {
        self.state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .configuration_changes(after)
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
        self.state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .complete_updates(expected, updates)
    }
    async fn receipt(&self, request: &str) -> anyhow::Result<Option<AcceptanceReceipt>> {
        Ok(self
            .state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .receipt(request))
    }
    async fn snapshot(&self, name: &str) -> anyhow::Result<CommittedConfiguration> {
        let mut state = self
            .state
            .lock()
            .expect("component creation identity fixture");
        let current = state.stored.load()?;
        state.snapshots.insert(name.into(), current.clone());
        Ok(current)
    }
    async fn load_snapshot(&self, name: &str) -> anyhow::Result<Option<CommittedConfiguration>> {
        Ok(self
            .state
            .lock()
            .expect("component creation identity fixture")
            .snapshots
            .get(name)
            .cloned())
    }
    async fn close(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

struct Factory {
    descriptor: FactoryDescriptor,
    store: Arc<Store>,
    creations: AtomicUsize,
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
        _: drasi_lib::graph::ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id, vec![])?,
            role: ComponentRole::Service,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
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
        assert!(self
            .store
            .state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .load()
            .expect("component creation identity fixture")
            .desired
            .topology
            .components
            .iter()
            .any(|component| component.descriptor.id() == &context.component_id));
        self.creations.fetch_add(1, Ordering::SeqCst);
        Ok(ConstructedComponent::service(Box::new(TestService {
            descriptor: context.specification.descriptor.clone(),
        })))
    }
}

fn entry(factory: &Factory) -> drasi_lib::definition::ComponentEntry {
    drasi_lib::definition::ComponentEntry {
        kind: factory.descriptor.implementation.name.to_string(),
        version: Some(factory.descriptor.implementation.version.to_string()),
        config: serde_json::json!({}).as_object().cloned(),
        auto_start: Some(false),
        ..Default::default()
    }
}

/// The service `managed` as a partial definition.
fn definition(factory: &Factory) -> GraphDefinition {
    fixture_support::one_entry(
        drasi_lib::definition::RoleSection::Services,
        "managed",
        entry(factory),
    )
}

async fn managed(store: Arc<Store>, factory: Arc<Factory>) -> anyhow::Result<DrasiLib> {
    let mut factories = FactoryRegistry::default();
    factories.register(factory)?;
    Ok(DrasiLib::builder()
        .with_id("persistent-identity")
        .with_component_factories(factories)
        .with_configuration_store(Arc::new(StoreOwner(store)))
        .build()
        .await?)
}

#[tokio::test]
async fn managed_receipts_and_trusted_restoration_preserve_ids_without_external_adoption(
) -> anyhow::Result<()> {
    let store = Arc::new(Store::default());
    let factory = Arc::new(Factory {
        descriptor: FactoryDescriptor {
            implementation: ImplementationIdentity::try_new("identity.service/service", "1")?,
            role: ComponentRole::Service,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::new(),
                allow_additional: false,
            },
            dependencies: BTreeMap::new(),
        },
        store: store.clone(),
        creations: AtomicUsize::new(0),
    });
    let core = managed(store.clone(), factory.clone()).await?;
    store.fail_after_commit.store(true, Ordering::SeqCst);
    assert!(core
        .apply(Request::merge(definition(&factory)))
        .expected_revision(0)
        .request_id("create")
        .await
        .is_err());
    let receipt = core
        .apply(Request::merge(definition(&factory)))
        .expected_revision(0)
        .request_id("create")
        .await?
        .receipt;
    let id = fixture_support::declared_id(&core, "managed")?;
    assert!(receipt.durable);
    core.reconcile_desired_state().await?;
    let old = core.graph_control().unwrap().component_handle_by_id(&id)?;
    old.wait_created().await?;
    core.save_snapshot("saved").await?;
    let saved = core
        .export_snapshot(
            "saved",
            drasi_lib::definition::ExportOptions {
                exact: true,
                ..Default::default()
            },
        )
        .await?;
    let removed = core
        .apply(Request::removal("managed"))
        .expected_revision(receipt.revision)
        .request_id("remove")
        .await?
        .receipt;
    core.reconcile_desired_state().await?;
    assert!(old.observed().is_err());
    let error = core
        .apply(saved)
        .expected_revision(removed.revision)
        .request_id("import")
        .await
        .unwrap_err();
    assert!(external(&error), "{error:#}");
    assert_eq!(
        core.apply(Request::merge(definition(&factory)))
            .expected_revision(0)
            .request_id("create")
            .await?
            .receipt,
        receipt
    );
    assert!(core
        .graph_control()
        .unwrap()
        .component_handle_by_id(&id)
        .is_err());
    let restored = core
        .apply_snapshot("saved")
        .expected_revision(removed.revision)
        .request_id("restore")
        .await?
        .receipt;
    core.reconcile_desired_state().await?;
    assert_eq!(
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("managed")
                    .expect("fixture component name")
            )?
            .id(),
        &id
    );
    assert!(old.observed().is_err());
    let restored_handle = core.graph_control().unwrap().component_handle_by_id(&id)?;
    let before_rename = factory.creations.load(Ordering::SeqCst);
    core.graph_control()?
        .rename_component(&id, name("owner-routed"))
        .await?;
    let renamed = core.configuration()?;
    assert!(renamed.revision > restored.revision);
    assert_eq!(
        renamed.desired.topology.components[0].name,
        name("owner-routed")
    );
    assert_eq!(
        restored_handle.generation(),
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("owner-routed")
                    .expect("fixture component name")
            )?
            .generation()
    );
    assert_eq!(factory.creations.load(Ordering::SeqCst), before_rename);
    let (section, mut owned) = core.component_entry("owner-routed")?;
    owned.id = Some(id.clone());
    let before_rename = factory.creations.load(Ordering::SeqCst);
    core.apply(Request::merge(fixture_support::one_entry(
        section, "renamed", owned,
    )))
    .expected_revision(renamed.revision)
    .request_id("rename")
    .await?;
    core.reconcile_desired_state().await?;
    assert_eq!(factory.creations.load(Ordering::SeqCst), before_rename);
    core.shutdown().await.result?;
    let restarted = managed(store, factory.clone()).await?;
    assert!(!restarted.settings().allow_external_component_ids);
    assert_eq!(
        restarted
            .graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("renamed")
                    .expect("fixture component name")
            )?
            .id(),
        &id
    );
    assert!(factory.creations.load(Ordering::SeqCst) >= 3);
    let mut external_entry = entry(&factory);
    external_entry.id = Some(ComponentId::generate());
    assert!(external(
        &restarted
            .apply(Request::merge(fixture_support::one_entry(
                drasi_lib::definition::RoleSection::Services,
                "managed",
                external_entry,
            )))
            .expected_revision(restarted.configuration()?.revision)
            .request_id("external")
            .await
            .unwrap_err()
    ));
    restarted.shutdown().await.result?;
    Ok(())
}

#[test]
fn identity_authoring_is_explicit_and_untrusted_flags_are_rejected() -> anyhow::Result<()> {
    let id = ComponentId::generate();
    let input: drasi_lib::QueryInputConfig =
        serde_json::from_value(serde_json::json!(id.to_string()))?;
    assert_eq!(
        input
            .component
            .as_name()
            .expect("component creation identity fixture")
            .as_str(),
        id.as_str()
    );
    let explicit: drasi_lib::QueryInputConfig =
        serde_json::from_value(serde_json::json!({"id": id}))?;
    assert_eq!(explicit.component.as_id(), Some(&id));
    assert!(
        serde_json::from_value::<drasi_lib::QueryConfig>(serde_json::json!({
            "name":"query", "query":"MATCH (n) RETURN n", "trusted":true
        }))
        .is_err()
    );
    let mut old = serde_json::to_value(DesiredInstance::default())?;
    old["version"] = 1.into();
    assert!(serde_json::from_value::<DesiredInstance>(old).is_err());
    let mut future = DesiredInstance::default();
    future.version += 1;
    assert!(future.normalized().is_err());
    Ok(())
}

/// An object a program supplies may not take the ID of a component the
/// instance already has, whether or not the instance takes IDs from outside.
#[tokio::test]
async fn a_supplied_object_with_an_existing_components_id_is_refused() -> anyhow::Result<()> {
    for external_ids in [false, true] {
        let factory = ServiceFactory::new();
        let mut factories = FactoryRegistry::standard();
        factories.register(factory.clone())?;
        let core = DrasiLib::builder()
            .with_allow_external_component_ids(external_ids)
            .with_component_factories(factories)
            .build()
            .await?;
        let added = core
            .apply(Request::merge(factory.definition("plugin")))
            .await?;
        core.settled(added.revision()).await?;
        let created = core
            .graph_control()?
            .component_handle_by_name(&name("plugin"))?;
        created.wait_created().await?;
        let old_id = created.id().clone();
        let error = core
            .apply(Request::merge(GraphDefinition::new()))
            .provide(
                ComponentBatch::builder()
                    .service(
                        name("copied"),
                        Box::new(TestService {
                            descriptor: ComponentDescriptor::try_new(old_id.clone(), vec![])?,
                        }),
                    )
                    .build()?,
            )
            .await
            .expect_err("a supplied object reused an existing component's ID");
        // The conflict is named before the question of outside IDs.
        let conflict = match cause(
            error
                .downcast_ref::<GraphError>()
                .expect("component creation identity fixture"),
        ) {
            GraphError::DuplicateComponentId { existing } => existing,
            other => panic!("missing structured conflict: {other:#}"),
        };
        assert_eq!(conflict.id, old_id);
        assert_eq!(conflict.name, name("plugin"));
        assert_eq!(
            core.graph_control()?.component_handle_by_id(&old_id)?.id(),
            &old_id
        );
        assert!(core
            .graph_control()?
            .component_handle_by_name(&name("copied"))
            .is_err());
        core.shutdown().await.result?;
    }
    Ok(())
}

/// An ID DrasiLib allocated is not given again after its component is
/// removed: an entry added again under the same name is a new component,
/// with the memory store and with a persistent store.
#[tokio::test]
async fn an_allocated_id_is_not_reused_after_removal() -> anyhow::Result<()> {
    for persistent in [false, true] {
        let factory = ServiceFactory::new();
        let mut factories = FactoryRegistry::standard();
        factories.register(factory.clone())?;
        let mut builder = DrasiLib::builder().with_component_factories(factories);
        if persistent {
            builder =
                builder.with_configuration_store(Arc::new(StoreOwner(Arc::new(Store::default()))));
        }
        let core = builder.build().await?;
        let mut seen = Vec::new();
        for _ in 0..3 {
            let added = core
                .apply(Request::merge(factory.definition("plugin")))
                .await?;
            core.settled(added.revision()).await?;
            let id = core
                .graph_control()?
                .component_handle_by_name(&name("plugin"))?
                .id()
                .clone();
            assert!(
                !seen.contains(&id),
                "persistent={persistent}: {id} was given again"
            );
            seen.push(id);
            crate::support::remove(&core, "plugin").await?;
        }
        core.shutdown().await.result?;
    }
    Ok(())
}
