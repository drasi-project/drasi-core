// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#[path = "common/management.rs"]
mod management_support;

use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::{
    graph::{BundleCleanup, IndexBundle, StateStore},
    interface::IndexError,
    models::{ElementMetadata, ElementReference, SourceChange},
};
use drasi_host_sdk::{
    management::{source_time_merge_storage, HostManagementResources},
    PluginRegistry,
};
use drasi_lib::{
    graph::*,
    management::{DesiredInstance, ManagementResourceResolver},
    DrasiLib,
};
use serde_json::json;
use tokio::sync::{mpsc, watch, Mutex, Notify};

/// Secrets of the test secret store, shared with its in-process plugin.
#[derive(Clone, Default)]
struct MemorySecrets(Arc<std::sync::Mutex<BTreeMap<String, String>>>);

impl MemorySecrets {
    fn with_secret(self, name: &str, value: &str) -> Self {
        self.set_secret(name, value);
        self
    }
    fn set_secret(&self, name: &str, value: &str) {
        self.0
            .lock()
            .expect("test secrets")
            .insert(name.into(), value.into());
    }
}

struct MemorySecretsFactory(MemorySecrets);

impl drasi_plugin_sdk::SecretStoreFactory for MemorySecretsFactory {
    fn metadata(&self) -> drasi_plugin_sdk::ProviderFactoryMetadata {
        drasi_plugin_sdk::ProviderFactoryMetadata::new(
            ImplementationIdentity::try_new("test.secret-store/memory-secrets", "1")
                .expect("identity"),
            drasi_plugin_sdk::ResourceRole::SecretStore,
            1,
            &drasi_plugin_sdk::config::Schema::new([]),
        )
    }
    fn create(
        &self,
        _: &drasi_plugin_sdk::ProviderCreateRequest,
    ) -> Result<Arc<dyn drasi_plugin_sdk::SecretStore>> {
        Ok(Arc::new(MemorySecretsFactory(self.0.clone())))
    }
}

#[async_trait]
impl drasi_plugin_sdk::SecretStore for MemorySecretsFactory {
    async fn get_secret(
        &self,
        name: &str,
    ) -> std::result::Result<drasi_plugin_sdk::SecretValue, drasi_plugin_sdk::ProviderError> {
        let value = self
            .0
             .0
            .lock()
            .expect("test secrets")
            .get(name)
            .cloned()
            .ok_or_else(|| drasi_plugin_sdk::ProviderError::not_found("no such test secret"))?;
        drasi_plugin_sdk::SecretValue::new(value)
    }
}

/// Host resources with the `secrets` secret-store instance over `secrets`.
async fn host_resources(secrets: MemorySecrets) -> Result<HostManagementResources> {
    let mut registry = PluginRegistry::new();
    registry.register_plugin(drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_plugin_sdk::PluginDefinition::new_with_providers(
            "reconstruction-secrets",
            "1",
            vec![drasi_plugin_sdk::ProviderFactory::SecretStore(Arc::new(
                MemorySecretsFactory(secrets),
            ))],
        )?,
    )?)?;
    HostManagementResources::new(
        &registry,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_provider_instance(
        "secrets",
        drasi_host_sdk::management::ProviderSelector::new("test.secret-store/memory-secrets", 1),
    )
    .await
}

fn name(value: &str) -> ComponentName {
    ComponentName::try_new(value).expect("component name")
}
fn resource(value: &str) -> ResourceId {
    ResourceId::try_new(value).expect("resource ID")
}
fn port(value: &str) -> PortId {
    PortId::try_new(value).expect("port ID")
}
fn stream(value: &str) -> StreamId {
    StreamId::try_new(value).expect("stream ID")
}
fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("positive size")
}

#[derive(Default)]
struct Gate {
    enabled: AtomicBool,
    entered: Notify,
    release: Notify,
}

struct Fixtures {
    input: Arc<Mutex<mpsc::Receiver<ChangeEnvelope>>>,
    output: watch::Sender<Vec<(String, ChangeEnvelope)>>,
    fail: AtomicBool,
    creates: AtomicUsize,
    gate: Gate,
}

fn fixtures() -> (Arc<Fixtures>, mpsc::Sender<ChangeEnvelope>) {
    let (sender, receiver) = mpsc::channel(8);
    (
        Arc::new(Fixtures {
            input: Arc::new(Mutex::new(receiver)),
            output: watch::channel(Vec::new()).0,
            fail: AtomicBool::new(false),
            creates: AtomicUsize::new(0),
            gate: Gate::default(),
        }),
        sender,
    )
}

struct Factory {
    descriptor: FactoryDescriptor,
    fixtures: Arc<Fixtures>,
}

impl Factory {
    fn new(source: bool, fixtures: Arc<Fixtures>) -> Arc<Self> {
        Arc::new(Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(
                    if source {
                        "test.source/recipe"
                    } else {
                        "test.reaction/recipe"
                    },
                    "1",
                )
                .expect("implementation"),
                role: if source {
                    ComponentRole::Source
                } else {
                    ComponentRole::Reaction
                },
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([(
                        Arc::from("credential"),
                        ConfigurationField {
                            constraint: None,
                            value_type: ConfigurationType::String,
                            required: source,
                            secret: true,
                        },
                    )]),
                    allow_additional: false,
                },
                dependencies: BTreeMap::new(),
            },
            fixtures,
        })
    }

    fn specification(&self, id: ComponentId) -> GraphResult<ComponentSpecification> {
        let source = self.descriptor.role == ComponentRole::Source;
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(
                id,
                vec![PortDescriptor::new(
                    port(if source { "out" } else { "in" }),
                    if source {
                        PortDirection::Output
                    } else {
                        PortDirection::Input
                    },
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )?,
            role: self.descriptor.role,
            completion: (!source).then_some(ReactionCompletion::Handled),
            implementation: self.descriptor.implementation.clone(),
            configuration_version: self.descriptor.configuration_version,
            configuration: if source {
                BTreeMap::from([(
                    Arc::from("credential"),
                    ConfigurationValue::Reference {
                        resource: resource("credentials"),
                        key: "secret:token".into(),
                        secret: true,
                    },
                )])
            } else {
                BTreeMap::new()
            },
            dependencies: BTreeMap::new(),
        })
    }
}

struct TestComponent {
    descriptor: ComponentDescriptor,
    configuration: serde_json::Value,
    fixtures: Arc<Fixtures>,
}

#[async_trait]
impl Component for TestComponent {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        // The source is the fixture with an output port.
        if self
            .descriptor
            .ports()
            .iter()
            .any(|port| port.direction() == PortDirection::Output)
        {
            drasi_lib::graph::InstanceClaims::new().providing(drasi_lib::graph::Claim::output(
                drasi_lib::graph::Capability::RestartableOutput,
                port("out"),
            ))
        } else {
            drasi_lib::graph::InstanceClaims::new()
        }
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(self.configuration.clone())
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Source for TestComponent {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        Ok(self
            .fixtures
            .input
            .lock()
            .await
            .recv()
            .await
            .map(|envelope| OutputEnvelope {
                execution_context: Default::default(),
                port: port("out"),
                envelope,
            }))
    }
}

#[async_trait]
impl Reaction for TestComponent {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.fixtures.output.send_modify(|output| {
            output.push((self.descriptor.id().to_string(), input.envelope));
        });
        Ok(())
    }
}

#[async_trait]
impl ComponentFactory for Factory {
    /// The test numbers the source's changes itself, the same in each
    /// process, so the source provides `restartableOutput` (5.5, M1.a).
    fn declare(
        &self,
        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        let declaration = drasi_lib::graph::InstanceDeclaration::undeclared();
        Ok(if self.descriptor.role == ComponentRole::Source {
            declaration.providing_on_outputs(
                &context.specification.descriptor,
                drasi_lib::graph::Capability::RestartableOutput,
            )
        } else {
            declaration
        })
    }
    fn kind_capabilities(&self) -> drasi_lib::graph::KindCapabilities {
        if self.descriptor.role == ComponentRole::Source {
            drasi_lib::graph::KindCapabilities::new().with_provides(
                drasi_lib::graph::Claim::any_output(
                    drasi_lib::graph::Capability::RestartableOutput,
                ),
            )
        } else {
            drasi_lib::graph::KindCapabilities::new()
        }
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
        if self.descriptor.role == ComponentRole::Source {
            self.fixtures.creates.fetch_add(1, Ordering::SeqCst);
            if self.fixtures.gate.enabled.load(Ordering::Acquire) {
                self.fixtures.gate.entered.notify_one();
                self.fixtures.gate.release.notified().await;
            }
            if self.fixtures.fail.load(Ordering::Acquire) {
                return Err(ComponentCreationError::retryable(anyhow::anyhow!(
                    "injected source construction failure"
                )));
            }
        }
        let component = Box::new(TestComponent {
            descriptor: context.specification.descriptor.clone(),
            configuration: serde_json::to_value(context.configuration())
                .map_err(ComponentCreationError::terminal)?,
            fixtures: self.fixtures.clone(),
        });
        Ok(if self.descriptor.role == ComponentRole::Source {
            ConstructedComponent::source(component)
        } else {
            ConstructedComponent::reaction(component)
        })
    }
}

struct CountedProvider {
    inner: Arc<dyn StateStore>,
    open: Arc<AtomicUsize>,
}

struct CountedCleanup {
    inner: Arc<dyn BundleCleanup>,
    open: Arc<AtomicUsize>,
    closed: AtomicBool,
}

#[async_trait]
impl BundleCleanup for CountedCleanup {
    fn cancel(&self) {
        self.inner.cancel();
    }
    async fn shutdown(&self) -> std::result::Result<(), IndexError> {
        self.inner.shutdown().await?;
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.open.fetch_sub(1, Ordering::SeqCst);
        }
        Ok(())
    }
    async fn quiesce(&self) -> std::result::Result<(), IndexError> {
        self.inner.quiesce().await
    }
}

#[async_trait]
impl StateStore for CountedProvider {
    async fn create_indexes(
        &self,
        graph: &str,
        component: &drasi_core_types::ComponentId,
    ) -> std::result::Result<IndexBundle, IndexError> {
        let indexes = self.inner.create_indexes(graph, component).await?;
        let cleanup = indexes.cleanup().expect("persistent cleanup").clone();
        self.open.fetch_add(1, Ordering::SeqCst);
        Ok(indexes.with_cleanup(Arc::new(CountedCleanup {
            inner: cleanup,
            open: self.open.clone(),
            closed: AtomicBool::new(false),
        })))
    }
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        self.inner.durability()
    }
}

fn provider(path: &std::path::Path, open: Arc<AtomicUsize>) -> Arc<dyn StateStore> {
    Arc::new(CountedProvider {
        inner: Arc::new(drasi_state_store_rocksdb::testing::provider(path)),
        open,
    })
}

fn storage_identity() -> ImplementationIdentity {
    ImplementationIdentity::try_new("test.state-store/rocksdb-provider", "1")
        .expect("storage identity")
}

#[tokio::test]
async fn unversioned_provider_bindings_remain_supported_but_do_not_invent_an_identity() -> Result<()>
{
    let provider: Arc<dyn StateStore> = Arc::new(drasi_core::graph::InMemoryStateStore);
    let resolver = HostManagementResources::new(
        &PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_state_store("external", provider.clone())?;
    let specification = ResourceSpecification {
        id: resource("indexes"),
        purpose: ResourcePurpose::StateStore,
        ownership: ResourceOwnership::Borrowed,
        binding: "external".into(),
    };
    let mut recipe = json!({"kind":"stateStore","provider":"external"});
    let handle = resolver
        .resolve("instance", "graph", &specification, &entry(recipe.clone()))
        .await?;
    assert!(Arc::ptr_eq(
        &provider,
        &handle.get::<QueryStateStoreResource>()?.0
    ));
    recipe["implementation"] = serde_json::to_value(storage_identity())?;
    recipe["configurationVersion"] = 1.into();
    assert!(resolver
        .resolve("instance", "graph", &specification, &entry(recipe))
        .await
        .is_err());
    Ok(())
}

fn entry(recipe: serde_json::Value) -> ResourceEntry {
    serde_json::from_value(recipe).expect("resource entry")
}

/// Sets one field of a stored entry, as a hand-edited definition would.
fn edit_entry(entry: &mut ResourceEntry, field: &str, value: serde_json::Value) -> Result<()> {
    let mut edited = serde_json::to_value(&*entry)?;
    edited[field] = value;
    *entry = serde_json::from_value(edited)?;
    Ok(())
}

fn add_resource(
    desired: &mut DesiredInstance,
    name: &str,
    purpose: ResourcePurpose,
    recipe: serde_json::Value,
) {
    desired.topology.resources.push(ResourceSpecification {
        id: resource(name),
        purpose,
        ownership: ResourceOwnership::Graph,
        binding: name.into(),
    });
    desired
        .topology
        .resource_configurations
        .insert(resource(name), entry(recipe));
}

fn add_component(
    desired: &mut DesiredInstance,
    component_name: &str,
    specification: ComponentSpecification,
    streams: &[(&str, &str)],
) {
    desired.topology.components.push(DesiredComponent {
        name: name(component_name),
        descriptor: specification.descriptor.clone(),
        role: specification.role,
        completion: specification.completion,
        streams: streams
            .iter()
            .map(|(name, value)| (port(name), stream(value)))
            .collect(),
        lifecycle: LifecyclePolicy::default(),
        input_merge: InputMergePolicy::default(),
        construction: ComponentConstruction::Factory(specification),
    });
}

fn definition(
    source: &Factory,
    reaction: &Factory,
    persistent: bool,
    ids: &mut ComponentIds,
) -> Result<DesiredInstance> {
    let source_id = ids.allocate()?;
    let main_id = ids.allocate()?;
    let late_id = ids.allocate()?;
    let merge_id = ids.allocate()?;
    let mut desired = DesiredInstance::default();
    add_resource(
        &mut desired,
        "credentials",
        ResourcePurpose::SecretStore,
        json!({"kind":"secretStore","provider":"secrets"}),
    );
    add_component(
        &mut desired,
        "source",
        source.specification(source_id.clone())?,
        &[("out", "source/out")],
    );
    add_component(
        &mut desired,
        "main",
        reaction.specification(main_id.clone())?,
        &[],
    );
    add_component(
        &mut desired,
        "late",
        reaction.specification(late_id.clone())?,
        &[],
    );
    let merger = SourceTimeMergeDefinition {
        graph_id: desired.topology.graph_id.clone(),
        id: merge_id.clone(),
        sources: vec![stream("source/out")],
        output_stream: stream("merge/out"),
        late_output_stream: Some(stream("merge/late")),
        reorder_window_ms: 0,
        max_wait_ms: 5,
        idle_timeout_ms: None,
        max_buffered_events: size(8),
        max_buffered_bytes: size(64 * 1024),
        late_policy: LateEventPolicy::Route,
    };
    add_component(
        &mut desired,
        "merge",
        merger.specification(persistent.then(|| resource("merge-storage")))?,
        &[("out", "merge/out"), ("late", "merge/late")],
    );
    if persistent {
        add_resource(
            &mut desired,
            "indexes",
            ResourcePurpose::StateStore,
            json!({
                "kind":"stateStore", "provider":"disk", "implementation":storage_identity(),
                "configurationVersion":1
            }),
        );
        let mut recipe = serde_json::to_value(source_time_merge_storage(
            merge_id.clone(),
            resource("indexes"),
        )?)?;
        recipe["kind"] = "sourceTimeMergeStorage".into();
        add_resource(
            &mut desired,
            "merge-storage",
            ResourcePurpose::StateStore,
            recipe,
        );
        desired.topology.resource_dependencies.insert(
            resource("merge-storage"),
            BTreeMap::from([(resource("indexes"), ResourcePurpose::StateStore)]),
        );
    }
    for (from, output, to, from_id, to_id) in [
        ("source", "out", "merge", &source_id, &merge_id),
        ("merge", "out", "main", &merge_id, &main_id),
        ("merge", "late", "late", &merge_id, &late_id),
    ] {
        let pipe = if persistent && from == "merge" {
            let channel = QosChannelDefinition {
                stream: stream(&format!("merge/{output}")),
                capacity: size(8),
                durable: true,
                retention: RetentionPolicy::Backpressure,
            };
            add_resource(
                &mut desired,
                &format!("{to}-journal"),
                ResourcePurpose::State,
                json!({
                    "kind":"qos", "provider":"disk", "channel":channel.settings(None),
                    "recovery":{"kind":"replay","receiptCapacity":8}
                }),
            );
            DesiredPipe::Qos(QosPipeConfig {
                resource: resource(&format!("{to}-journal")),
                subscriber: to.into(),
                definition: channel,
                start: SubscriptionStart::Earliest,
                gap_policy: ReplayGapPolicy::Strict,
                shared_storage: None,
            })
        } else {
            DesiredPipe::Bounded { capacity: 8 }
        };
        desired.topology.relationships.push(DesiredRelationship {
            definition: EdgeDefinition::new(
                Endpoint::new(from_id.clone(), port(output)),
                Endpoint::new(to_id.clone(), port("in")),
            ),
            policy: RelationshipPolicy::default(),
            pipe,
        });
    }
    Ok(desired.normalized()?)
}

async fn declare_definition(
    core: &DrasiLib,
    request: &'static str,
    source: Arc<Factory>,
    reaction: Arc<Factory>,
    persistent: bool,
    edit: impl FnOnce(&mut DesiredInstance) -> Result<()> + Send + 'static,
) -> Result<DesiredInstance> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let receipt = core
        .create_managed_components(0, request, move |ids| {
            let describe = || -> Result<DesiredTopology> {
                let mut desired = definition(&source, &reaction, persistent, ids)?;
                edit(&mut desired)?;
                let desired = desired.normalized()?;
                let topology = desired.topology.clone();
                sender
                    .send(desired)
                    .map_err(|_| anyhow::anyhow!("fixture declaration receiver was dropped"))?;
                Ok(topology)
            };
            describe().map_err(|source| GraphError::ReferenceResolution { source })
        })
        .await?;
    let desired = receiver.await?;
    let creation = receipt.creation.context("accepted UUID assignments")?;
    assert_eq!(creation.components.len(), desired.topology.components.len());
    assert!(creation
        .allocations
        .iter()
        .all(|allocation| allocation.requested.is_none()));
    for component in &desired.topology.components {
        assert!(creation.components.iter().any(|assignment| {
            assignment.id == *component.descriptor.id() && assignment.name == component.name
        }));
    }
    assert_eq!(core.configuration()?.desired, desired);
    Ok(desired)
}

fn addition_batch(addition: ComponentAddition) -> ComponentBatch {
    let mut definition = DesiredInstance::default().topology;
    definition.components.push(addition.definition);
    definition.resources = addition.resources;
    ComponentBatch {
        definition,
        bindings: addition.bindings,
    }
}

async fn declared_component(
    core: &DrasiLib,
    receipt: drasi_lib::management::AcceptanceReceipt,
) -> Result<ComponentHandle> {
    let creation = receipt.creation.context("accepted component assignment")?;
    anyhow::ensure!(
        creation.components.len() == 1,
        "expected one component assignment"
    );
    assert!(creation
        .allocations
        .iter()
        .all(|allocation| allocation.requested.is_none()));
    let assignment = &creation.components[0];
    let mut observations = core.graph_control()?.subscribe_observed();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if observations
                .borrow_and_update()
                .components
                .contains_key(&assignment.id)
            {
                return Ok::<_, anyhow::Error>(());
            }
            observations.changed().await?;
        }
    })
    .await??;
    let handle = core
        .graph_control()?
        .component_handle_by_id(&assignment.id)?;
    assert_eq!(
        core.graph_control()?
            .component_handle_by_name(&assignment.name)?
            .id(),
        handle.id()
    );
    Ok(handle)
}

fn factories(source: Option<Arc<Factory>>, reaction: Arc<Factory>) -> Result<FactoryRegistry> {
    let mut registry = FactoryRegistry::standard();
    if let Some(source) = source {
        registry.register(source)?;
    }
    registry.register(reaction)?;
    Ok(registry)
}

async fn instance(
    factories: FactoryRegistry,
    secrets: MemorySecrets,
    provider: Arc<dyn StateStore>,
) -> Result<drasi_lib::DrasiLibBuilder> {
    instance_for("recipe-instance", factories, secrets, provider).await
}

async fn instance_for(
    name: &str,
    factories: FactoryRegistry,
    secrets: MemorySecrets,
    provider: Arc<dyn StateStore>,
) -> Result<drasi_lib::DrasiLibBuilder> {
    let resources = host_resources(secrets).await?.with_versioned_state_store(
        "disk",
        storage_identity(),
        1,
        provider,
    )?;
    Ok(DrasiLib::builder()
        .with_id(name)
        .with_component_factories(factories)
        .with_management_resources(Arc::new(resources)))
}

fn event(sequence: u64, timestamp: i64) -> Result<ChangeEnvelope> {
    Ok(GraphChangeCodec::encode_change(
        SourceChange::Delete {
            metadata: ElementMetadata {
                reference: ElementReference::new("source", &sequence.to_string()),
                labels: Arc::from([]),
                effective_from: u64::try_from(timestamp)?,
            },
        },
        stream("source/out"),
        sequence,
        Some(chrono::DateTime::from_timestamp_millis(timestamp).context("timestamp")?),
    )?)
}

async fn output(fixtures: &Fixtures, count: usize) -> Result<Vec<(String, ChangeEnvelope)>> {
    let mut receiver = fixtures.output.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let current = receiver.borrow_and_update().clone();
            if current.len() >= count {
                return Ok(current);
            }
            receiver.changed().await?;
        }
    })
    .await?
}

async fn prepare(
    core: &DrasiLib,
    definition: DesiredTopology,
    factories: FactoryRegistry,
    secrets: MemorySecrets,
) -> Result<ComponentBatch> {
    let resolver = Arc::new(host_resources(secrets).await?);
    let instance = core.id().to_owned();
    let mut bindings = TopologyBindings {
        factories,
        ..Default::default()
    };
    for specification in &definition.resources {
        bindings.resource_constructors.insert(
            specification.id.clone(),
            drasi_lib::management::resource_constructor(
                resolver.clone(),
                instance.clone(),
                definition.graph_id.clone(),
                specification.clone(),
                definition.resource_configurations[&specification.id].clone(),
            ),
        );
    }
    Ok(ComponentBatch {
        definition,
        bindings,
    })
}

#[tokio::test]
async fn component_factory_facades_retain_failures_retry_and_restore_the_same_connections(
) -> Result<()> {
    let (fixtures, sender) = fixtures();
    let source = Factory::new(true, fixtures.clone());
    let reaction = Factory::new(false, fixtures.clone());
    fixtures.fail.store(true, Ordering::Release);
    let secrets = MemorySecrets::default().with_secret("token", "resolved-token");
    let core = DrasiLib::builder()
        .with_id("facade-instance")
        .build()
        .await?;
    let mut phase = "declaring configuration resources";
    let result = tokio::time::timeout(Duration::from_secs(10), async {
    let mut resources = DesiredInstance::default();
    add_resource(
        &mut resources,
        "credentials",
        ResourcePurpose::SecretStore,
        json!({"kind":"secretStore","provider":"secrets"}),
    );
    crate::management_support::provide(&core, prepare(
            &core,
            resources.topology,
            FactoryRegistry::default(),
            secrets.clone(),
        )
        .await?)
    .await?;
    phase = "declaring a source without its factory";
    let receipt = core.create_components({
        let source = source.clone();
        move |ids| {
            Ok(addition_batch(
                ComponentAddition::declaration(
                    name("source"),
                    source.specification(ids.allocate()?)?,
                )
                .bind_stream(port("out"), stream("source/out")),
            ))
        }
    })
    .await?;
    let waiting = declared_component(&core, receipt).await?;
    let source_id = waiting.id().clone();
    let mut observations = core.graph_control()?.subscribe_observed();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiting = observations.borrow_and_update().components.get(&source_id).cloned();
            if waiting.is_some_and(|state| state.waiting_for.iter().any(|wait| {
                matches!(wait, DependencyWait::Factory { implementation } if implementation == &source.descriptor.implementation)
            })) {
                return Ok::<_, anyhow::Error>(());
            }
            observations.changed().await?;
        }
    }).await??;
    phase = "declaring the reaction";
    let receipt = core.create_components({
        let reaction = reaction.clone();
        move |ids| {
            Ok(addition_batch(ComponentAddition::from_specification(
                name("reaction"),
                reaction.specification(ids.allocate()?)?,
                reaction,
            )))
        }
    })
    .await?;
    let declared = declared_component(&core, receipt).await?;
    // No edge has been declared yet. The reaction can be constructed now;
    // the eventual edge, not its input declaration, depends on the source.
    declared.wait_created().await?;
    let reaction_id = declared.id().clone();
    phase = "connecting the declared source and reaction";
    let mut configuration = core.configuration()?;
    let edge = EdgeDefinition::new(
        Endpoint::new(source_id.clone(), port("out")),
        Endpoint::new(reaction_id.clone(), port("in")),
    );
    configuration.desired.topology.relationships.push(DesiredRelationship {
        definition: edge.clone(),
        pipe: DesiredPipe::Bounded { capacity: 8 },
        policy: RelationshipPolicy::default(),
    });
    crate::management_support::apply_desired(&core,
        configuration.revision,
        "connect-source-reaction",
        configuration.desired,
    )
    .await?;
    let status = core.reconcile_desired_state().await?;
    assert!(
        status.applied && status.error.is_none(),
        "relationship realization failed: {status:?}; graph: {:?}",
        core.graph_control().map(|control| control.observed())
    );
        phase = "registering the missing factory";
        core.register_component_factory(source.clone()).await?;
        phase = "observing failed source construction";
    assert!(waiting.wait_created().await.is_err());
    assert_eq!(
        waiting.observed()?.realization,
        RealizationState::CreationFailed
    );
    assert!(core.components(drasi_lib::status::ComponentFilter::role(drasi_lib::ComponentRole::Source)).await?.iter().any(|entry| {
        entry.name == "source"
            && entry.state == drasi_lib::graph::LifecycleState::CreationFailed
    }));
    assert_eq!(declared.observed()?.realization, RealizationState::Created);
    assert_ne!(core.graph_control()?.observed().relationships[&edge].binding, BindingState::Bound);
    assert!(core
        .components(drasi_lib::status::ComponentFilter::role(drasi_lib::ComponentRole::Reaction))
        .await?
        .iter()
        .any(|entry| entry.name == "reaction"));

    fixtures.fail.store(false, Ordering::Release);
    phase = "retrying source construction through start_source";
    core.start_component("source").await?;
    phase = "observing reaction construction after its source is available";
    declared.wait_created().await?;
    phase = "starting the reaction";
    core.start_component("reaction").await?;
    phase = "delivering an event";
    sender.send(event(1, 100)?).await?;
    assert_eq!(output(&fixtures, 1).await?[0].0, reaction_id.to_string());
    let count = fixtures.creates.load(Ordering::SeqCst);
    phase = "exporting reconstructible configuration";
    let exported = core
        .graph_control()?
        .configuration_snapshot()?
        .reconstructible_topology()?;
    assert_eq!(
        fixtures.creates.load(Ordering::SeqCst),
        count,
        "export never constructs an object"
    );
    assert_eq!(exported.components.len(), 2);
    assert_eq!(exported.relationships.len(), 1);
    assert!(!serde_json::to_string(&exported)?.contains("resolved-token"));
    phase = "shutting down the first instance";
    core.shutdown().await.result?;

    phase = "constructing a clean instance";
    let core = DrasiLib::builder()
        .with_id("facade-instance")
        .with_allow_external_component_ids(true)
        .build()
        .await?;
    let report = crate::management_support::provide(&core, prepare(&core, exported, factories(Some(source), reaction)?, secrets).await?)
        .await?;
    assert!(report.revision() > 0);
    phase = "starting the restored instance";
    core.start().await?;
    assert_eq!(core.graph_control()?.component_handle_by_name(&name("source"))?.id(), &source_id);
    assert_eq!(core.graph_control()?.component_handle_by_name(&name("reaction"))?.id(), &reaction_id);
    phase = "delivering a restored event";
    sender.send(event(2, 200)?).await?;
    assert_eq!(output(&fixtures, 2).await?[1].0, reaction_id.to_string());
    phase = "shutting down the restored instance";
    core.shutdown().await.result?;
    Ok(())
    }).await;
    result.with_context(|| {
        format!(
            "timed out while {phase}; graph observation: {:?}",
            core.graph_control().map(|control| control.observed())
        )
    })?
}

async fn reconcile_created_recipes(core: &DrasiLib, open: &AtomicUsize) -> Result<bool> {
    let target = core.configuration()?;
    let control = core.graph_control()?;
    let mut changes = control.subscribe_observed();
    let mut latest = None;
    let result: Result<_> = async {
        let pass = core.reconcile_desired_state().await?;
        latest = Some(format!("{pass:?}"));
        anyhow::ensure!(
            pass.revision == target.revision && pass.applied && pass.error.is_none(),
            "recipe reconciliation was not applied: {pass:?}"
        );
        tokio::time::timeout(DEFAULT_CONSTRUCTION_TIMEOUT, async {
            for node in &target.desired.topology.components {
                core.graph_control()?
                    .component_handle_by_id(node.descriptor.id())?
                    .wait_created()
                    .await?;
            }
            loop {
                changes.borrow_and_update();
                let status = core.status().await?;
                latest = Some(format!("{status:?}"));
                let current = core.configuration()?;
                anyhow::ensure!(
                    current.revision == target.revision
                        && current.desired == target.desired
                        && status.accepted_revision == target.revision,
                    "configuration changed while awaiting recipe completion"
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
                    "recipe completion failed: {status:?}"
                );
                if crate::management_support::converged(core).await? {
                    return Ok::<_, anyhow::Error>(true);
                }
                let observed = control.observed();
                anyhow::ensure!(
                    target.desired.topology.relationships.iter().all(|edge| {
                        observed
                            .relationships
                            .get(&edge.definition)
                            .is_none_or(|state| state.failure.is_none())
                    }),
                    "recipe relationship binding failed: {observed:?}"
                );
                changes.changed().await?;
            }
        })
        .await
        .context("recipe completion exceeded the existing construction budget")?
    }
    .await;
    match result {
        Ok(status) => Ok(status),
        Err(error) => {
            let observed = control.observed();
            let cleanup = core.shutdown().await;
            Err(error.context(format!(
                "configuration revision {}; last status: {latest:?}; pre-cleanup graph: {observed:?}; cleanup: {cleanup:?}; open bundles: {}",
                target.revision,
                open.load(Ordering::SeqCst)
            )))
        }
    }
}

#[tokio::test]
async fn merger_recipes_restore_connections_scope_and_not_processing_history() -> Result<()> {
    for persistent in [false, true] {
        let directory = tempfile::tempdir()?;
        let open = Arc::new(AtomicUsize::new(0));
        let storage = provider(directory.path(), open.clone());
        let (fixtures, sender) = fixtures();
        let source = Factory::new(true, fixtures.clone());
        let reaction = Factory::new(false, fixtures.clone());
        let registry = factories(Some(source.clone()), reaction.clone())?;
        let secrets = MemorySecrets::default().with_secret("token", "resolved-token");
        let core = instance(registry.clone(), secrets.clone(), storage.clone())
            .await?
            .build()
            .await?;
        declare_definition(
            &core,
            "install",
            source.clone(),
            reaction.clone(),
            persistent,
            |_| Ok(()),
        )
        .await?;
        assert!(reconcile_created_recipes(&core, &open).await?);
        let main_id = core
            .graph_control()?
            .component_handle_by_name(&name("main"))?
            .id()
            .clone();
        let late_id = core
            .graph_control()?
            .component_handle_by_name(&name("late"))?
            .id()
            .clone();
        core.start().await?;
        sender.send(event(1, 100)?).await?;
        let first = output(&fixtures, 1).await?;
        assert_eq!(first[0].0, main_id.to_string());
        let progress = GraphProducerProgress::from_envelope(&first[0].1)?.context("producer")?;
        assert_eq!(progress.identity().construction_scope(), "recipe-instance");
        let exported = core
            .graph_control()?
            .configuration_snapshot()?
            .reconstructible_topology()?;
        let saved = core.configuration()?.desired;
        assert_eq!(exported.relationships, saved.topology.relationships);
        assert_eq!(
            exported.resource_configurations,
            saved.topology.resource_configurations
        );
        assert!(!serde_json::to_string(&exported)?.contains("resolved-token"));
        assert!(serde_json::to_string(&exported)?.contains("secret:token"));
        core.shutdown().await.result?;
        drop(core);
        assert_eq!(
            open.load(Ordering::SeqCst),
            0,
            "all acquired bundles were explicitly cleaned"
        );

        let core = instance(registry.clone(), secrets.clone(), storage.clone())
            .await?
            .with_allow_external_component_ids(true)
            .build()
            .await?;
        crate::management_support::apply_desired(&core, 0, "restore", saved.clone()).await?;
        let converged = reconcile_created_recipes(&core, &open).await?;
        let failure = if converged {
            None
        } else {
            let observed = core.graph_control().map(|control| control.observed());
            let cleanup = core.shutdown().await;
            Some((observed, cleanup, open.load(Ordering::SeqCst)))
        };
        assert!(
            converged,
            "persistent={persistent}: failure (observation, cleanup, open bundles): {failure:?}"
        );
        assert_eq!(core.configuration()?.desired, saved);
        core.start().await?;
        sender.send(event(2, 50)?).await?;
        let restored = output(&fixtures, 2).await?;
        assert_eq!(
            restored[1].0,
            if persistent {
                late_id.to_string()
            } else {
                main_id.to_string()
            }
        );
        let restored_progress =
            GraphProducerProgress::from_envelope(&restored[1].1)?.context("producer")?;
        assert_eq!(
            restored_progress.identity().construction_scope(),
            "recipe-instance"
        );
        core.shutdown().await.result?;
        assert_eq!(open.load(Ordering::SeqCst), 0);
        if persistent {
            let core = instance_for("different-instance", registry, secrets, storage)
                .await?
                .with_allow_external_component_ids(true)
                .build()
                .await?;
            crate::management_support::apply_desired(&core, 0, "isolated", saved).await?;
            assert!(reconcile_created_recipes(&core, &open).await?);
            core.start().await?;
            sender.send(event(1, 25)?).await?;
            let isolated = output(&fixtures, 3).await?;
            assert_eq!(
                isolated[2].0,
                main_id.to_string(),
                "a different instance must not adopt the old frontier"
            );
            let progress =
                GraphProducerProgress::from_envelope(&isolated[2].1)?.context("producer")?;
            assert_eq!(
                progress.identity().construction_scope(),
                "different-instance"
            );
            core.shutdown().await.result?;
            assert_eq!(open.load(Ordering::SeqCst), 0);
        }
    }
    Ok(())
}

#[tokio::test]
async fn incompatible_provider_recipe_versions_remain_visible_without_opening_merger_storage(
) -> Result<()> {
    for (name, field, value) in [
        ("indexes", "configurationVersion", json!(2)),
        (
            "indexes",
            "implementation",
            json!(ImplementationIdentity::try_new(
                "test.state-store/rocksdb-provider",
                "2"
            )?),
        ),
        ("merge-storage", "configurationVersion", json!(2)),
        (
            "merge-storage",
            "implementation",
            json!(ImplementationIdentity::try_new(
                drasi_host_sdk::management::HOST_SOURCE_TIME_MERGE_STORAGE,
                "2"
            )?),
        ),
    ] {
        let directory = tempfile::tempdir()?;
        let open = Arc::new(AtomicUsize::new(0));
        let storage = provider(directory.path(), open.clone());
        let (fixtures, _sender) = fixtures();
        let source = Factory::new(true, fixtures.clone());
        let reaction = Factory::new(false, fixtures);
        let secrets = MemorySecrets::default().with_secret("token", "resolved-token");
        let core = instance(
            factories(Some(source.clone()), reaction.clone())?,
            secrets,
            storage,
        )
        .await?
        .build()
        .await?;
        let desired =
            declare_definition(&core, "restore", source, reaction, true, move |desired| {
                edit_entry(
                    desired
                        .topology
                        .resource_configurations
                        .get_mut(&resource(name))
                        .context("recipe")?,
                    field,
                    value,
                )
            })
            .await?;
        let status = core.reconcile_desired_state().await?;
        assert!(!status.converged());
        assert!(
            status.resource_errors.contains_key(&resource(name)),
            "{status:?}"
        );
        assert_eq!(core.configuration()?.desired, desired);
        assert!(!core
            .graph_control()?
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("merge").expect("fixture component name")
            )?
            .observed()?
            .waiting_for
            .is_empty());
        core.shutdown().await.result?;
        assert_eq!(open.load(Ordering::SeqCst), 0);
    }
    Ok(())
}

struct EmptyCleanup;

#[async_trait]
impl BundleCleanup for EmptyCleanup {
    fn cancel(&self) {}
    async fn shutdown(&self) -> std::result::Result<(), IndexError> {
        Ok(())
    }
}

struct InvalidPersistentProvider(Arc<AtomicUsize>);

#[async_trait]
impl StateStore for InvalidPersistentProvider {
    async fn create_indexes(
        &self,
        graph: &str,
        component: &drasi_core_types::ComponentId,
    ) -> std::result::Result<IndexBundle, IndexError> {
        let indexes = drasi_core::graph::InMemoryStateStore
            .create_indexes(graph, component)
            .await?;
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(indexes.with_cleanup(Arc::new(CountedCleanup {
            inner: Arc::new(EmptyCleanup),
            open: self.0.clone(),
            closed: AtomicBool::new(false),
        })))
    }
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART
    }
}

#[tokio::test]
async fn rejected_storage_bundle_keeps_its_cleanup_owner_until_graph_shutdown() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let open = Arc::new(AtomicUsize::new(0));
    let invalid_open = Arc::new(AtomicUsize::new(0));
    let (fixtures, _sender) = fixtures();
    let source = Factory::new(true, fixtures.clone());
    let reaction = Factory::new(false, fixtures);
    let resources = host_resources(MemorySecrets::default().with_secret("token", "resolved-token"))
        .await?
        .with_state_store("disk", provider(directory.path(), open.clone()))?
        .with_versioned_state_store(
            "invalid",
            storage_identity(),
            1,
            Arc::new(InvalidPersistentProvider(invalid_open.clone())),
        )?;
    let core = DrasiLib::builder()
        .with_id("recipe-instance")
        .with_component_factories(factories(Some(source.clone()), reaction.clone())?)
        .with_management_resources(Arc::new(resources))
        .build()
        .await?;
    declare_definition(
        &core,
        "invalid-provider",
        source,
        reaction,
        true,
        |desired| {
            edit_entry(
                desired
                    .topology
                    .resource_configurations
                    .get_mut(&resource("indexes"))
                    .context("indexes")?,
                "provider",
                "invalid".into(),
            )
        },
    )
    .await?;
    assert!(!core.reconcile_desired_state().await?.converged());
    assert_eq!(
        core.graph_control()?
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("merge").expect("fixture component name")
            )?
            .observed()?
            .realization,
        RealizationState::CreationFailed
    );
    assert_eq!(
        invalid_open.load(Ordering::SeqCst),
        1,
        "failed bundle is retained, not repeatedly opened"
    );
    core.shutdown().await.result?;
    assert_eq!(
        invalid_open.load(Ordering::SeqCst),
        0,
        "failed acquired bundle was explicitly cleaned"
    );
    assert_eq!(open.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn unavailable_factory_version_secret_and_constructor_retain_retryable_recipes() -> Result<()>
{
    for failure in [
        "factory",
        "implementation",
        "configuration",
        "secret",
        "constructor",
    ] {
        let directory = tempfile::tempdir()?;
        let open = Arc::new(AtomicUsize::new(0));
        let storage = provider(directory.path(), open.clone());
        let (fixtures, _sender) = fixtures();
        let source = Factory::new(true, fixtures.clone());
        let reaction = Factory::new(false, fixtures.clone());
        let mut available = Factory::new(true, fixtures.clone());
        if failure == "implementation" {
            Arc::get_mut(&mut available)
                .context("unshared factory")?
                .descriptor
                .implementation
                .version = "2".into();
        } else if failure == "configuration" {
            Arc::get_mut(&mut available)
                .context("unshared factory")?
                .descriptor
                .configuration_version = 2;
        }
        let secrets = MemorySecrets::default();
        if failure != "secret" {
            secrets.set_secret("token", "resolved-token");
        }
        fixtures
            .fail
            .store(failure == "constructor", Ordering::Release);
        let core = instance(
            factories(
                (failure != "factory").then_some(available),
                reaction.clone(),
            )?,
            secrets.clone(),
            storage.clone(),
        )
        .await?
        .build()
        .await?;
        let saved = declare_definition(
            &core,
            "restore",
            source.clone(),
            reaction.clone(),
            true,
            |_| Ok(()),
        )
        .await?;
        assert!(
            !core.reconcile_desired_state().await?.converged(),
            "{failure}"
        );
        assert_eq!(core.configuration()?.desired, saved);
        let observed = core
            .graph_control()?
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("source")
                    .expect("fixture component name"),
            )?
            .observed()?;
        assert!(
            observed.realization == RealizationState::CreationFailed
                || !observed.waiting_for.is_empty(),
            "{failure}: {observed:?}"
        );
        core.shutdown().await.result?;
        drop(core);
        assert_eq!(
            open.load(Ordering::SeqCst),
            0,
            "{failure}: resources must not be orphaned"
        );

        fixtures.fail.store(false, Ordering::Release);
        secrets.set_secret("token", "resolved-token");
        let core = instance(factories(Some(source), reaction)?, secrets, storage)
            .await?
            .with_allow_external_component_ids(true)
            .build()
            .await?;
        crate::management_support::apply_desired(&core, 0, "retry", saved).await?;
        let converged = reconcile_created_recipes(&core, &open).await?;
        let failed_retry = if converged {
            None
        } else {
            let observed = core.graph_control().map(|control| control.observed());
            let cleanup = core.shutdown().await;
            Some((observed, cleanup, open.load(Ordering::SeqCst)))
        };
        assert!(
            converged,
            "{failure}: failure (observation, cleanup, open bundles): {failed_retry:?}"
        );
        core.shutdown().await.result?;
        assert_eq!(open.load(Ordering::SeqCst), 0);
    }
    Ok(())
}

#[tokio::test]
async fn cancelled_restoration_wait_keeps_declarations_and_cleanup_owned() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let open = Arc::new(AtomicUsize::new(0));
    let storage = provider(directory.path(), open.clone());
    let (fixtures, _sender) = fixtures();
    fixtures.gate.enabled.store(true, Ordering::Release);
    let source = Factory::new(true, fixtures.clone());
    let reaction = Factory::new(false, fixtures.clone());
    let registry = factories(Some(source.clone()), reaction.clone())?;
    let secrets = MemorySecrets::default().with_secret("token", "resolved-token");
    let core = instance(registry.clone(), secrets.clone(), storage.clone())
        .await?
        .build()
        .await?;
    let saved = declare_definition(&core, "restore", source, reaction, true, |_| Ok(())).await?;
    tokio::time::timeout(Duration::from_secs(5), fixtures.gate.entered.notified()).await?;
    let waiter = tokio::spawn({
        let core = core.clone();
        async move { core.reconcile_desired_state().await }
    });
    waiter.abort();
    assert!(waiter.await.expect_err("cancelled waiter").is_cancelled());
    assert_eq!(core.configuration()?.desired, saved);
    assert_eq!(
        core.graph_control()?
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("source")
                    .expect("fixture component name")
            )?
            .observed()?
            .realization,
        RealizationState::Creating
    );
    tokio::time::timeout(Duration::from_secs(5), core.shutdown())
        .await?
        .result?;
    drop(core);
    assert_eq!(open.load(Ordering::SeqCst), 0);

    fixtures.gate.enabled.store(false, Ordering::Release);
    let core = instance(registry, secrets, storage)
        .await?
        .with_allow_external_component_ids(true)
        .build()
        .await?;
    crate::management_support::apply_desired(&core, 0, "retry", saved).await?;
    assert!(reconcile_created_recipes(&core, &open).await?);
    core.shutdown().await.result?;
    assert_eq!(open.load(Ordering::SeqCst), 0);
    Ok(())
}
