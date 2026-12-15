// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Host's part in the check points of compatibility (5.5), with its
//! plugins. A delivery reaction's `delivery` requires `persistence` of the
//! store its delivery tracking is kept in: when the state is matched at a
//! start (check point 2) and when the graph binds the tracking the Host
//! resolved over that store (check point 3); check point 1 is in the
//! refusal corpus (`compatibility-m1h-delivery.yaml`). A stored-procedure
//! reaction's construction-time declaration sees the identity bound to it.

use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::{Capability, Claim, InstanceClaims, InstanceDeclaration};
use drasi_core::graph::StateStore;
use drasi_host_sdk::management::HostManagementResources;
use drasi_lib::definition::{
    check_creation, compile, CheckContext, CompileContext, GraphDefinition, GraphDefinitionExt,
};
use drasi_lib::graph::*;
use drasi_lib::management::ManagementResourceResolver;

use crate::host::{host, host_facts, temporary_directory};

/// A delivery reaction whose tracking is kept in the program's store
/// `main`, reading a source admitted on a store that always persists.
const DELIVERY: &str = r#"
version: 1
stateStores:
  main: {kind: drasi.state-store/application}
  durable: {kind: drasi.state-store/rocksdb, config: {path: durable}}
sources:
  orders: {kind: drasi.source/application, admission: {stateStore: durable}}
reactions:
  notify:
    kind: drasi.reaction/http-delivery
    inputs: [orders]
    stateStore: main
    delivery: {maxStreams: 1, receiptsPerStream: 64}
    config: {url: "https://hooks.example.com/orders"}
"#;

/// Check point 2: the program supplied `main` as a persistent store when
/// the state was configured, and supplies a memory store at a later start.
/// The delivery reaction is not created there, refused at its `delivery`;
/// nothing else is.
#[test]
fn delivery_on_a_store_that_no_longer_persists_is_not_created_at_a_start() -> anyhow::Result<()> {
    let directory = temporary_directory();
    let facts = |persistent: bool| {
        host_facts(directory.path(), ["orders".to_owned()].into()).with_application_store(
            "main",
            // A store provides both storage services whether or not it
            // persists.
            drasi_contracts::state_store_claims(if persistent {
                drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART
            } else {
                drasi_core::interface::StorageDurability::VOLATILE
            }),
        )
    };
    let host = host();
    let configured = facts(true);
    let desired = compile(
        &GraphDefinition::from_yaml(DELIVERY)?,
        &CompileContext::new(&host.factories, "check-points")
            .with_provider_registry(&host.providers)
            .with_host_facts(&configured),
    )?;
    let start = |facts| {
        check_creation(
            &desired,
            &CheckContext::new(&host.factories, &host.providers, facts),
        )
    };
    assert!(start(&configured)?.is_empty());
    let failed = start(&facts(false))?;
    let notify = desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == "notify")
        .map(|component| component.descriptor.id().clone())
        .expect("the reaction");
    assert_eq!(
        failed.keys().collect::<Vec<_>>(),
        [&notify],
        "only the reaction fails: {failed:?}"
    );
    let issues = &failed[&notify];
    assert_eq!(
        issues
            .iter()
            .map(|issue| issue.location.as_str())
            .collect::<Vec<_>>(),
        ["reactions.notify.delivery"],
        "{issues:?}"
    );
    assert!(
        issues[0]
            .message
            .contains("`persistence` of its delivery tracking [M1.h]"),
        "{issues:?}"
    );
    Ok(())
}

fn factory(kind: &str) -> Arc<dyn ComponentFactory> {
    host()
        .factories
        .get_by_name(kind, None)
        .unwrap_or_else(|error| panic!("{error}"))
        .clone()
}

fn resource(id: &str, purpose: ResourcePurpose) -> anyhow::Result<ResourceSpecification> {
    Ok(ResourceSpecification {
        id: ResourceId::try_new(id)?,
        purpose,
        ownership: ResourceOwnership::Borrowed,
        binding: id.into(),
    })
}

/// The delivery tracking the Host resolves over `store`.
async fn delivery_tracking(store: Arc<dyn StateStore>) -> anyhow::Result<ResourceHandle> {
    let resources = HostManagementResources::new(
        &host().plugins,
        drasi_continuous_model_query::default_middleware_registry(),
    )?;
    let store = QueryStateStoreResource::handle(ResourcePurpose::StateStore, store);
    resources
        .resolve_with_dependencies(
            "check-points",
            "graph",
            &ResourceSpecification {
                ownership: ResourceOwnership::Graph,
                ..resource("delivery", ResourcePurpose::StateStore)?
            },
            &ResourceEntry::DeliveryReaction(drasi_contracts::resources::DeliveryReaction {
                max_streams: NonZeroUsize::MIN,
                receipts_per_stream: NonZeroUsize::MIN,
            }),
            &BTreeMap::from([(ResourceId::try_new("store")?, store)]),
        )
        .await
}

/// `error` and every cause of it.
fn causes(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(&format!(": {error}"));
        cause = error.source();
    }
    text
}

/// A source whose output carries a volatile producer identity, which
/// publishes nothing.
struct Quiet {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl Component for Quiet {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn claims(&self) -> InstanceClaims {
        InstanceDeclaration::origin_outputs(&self.descriptor, false).claims()
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Source for Quiet {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        Ok(None)
    }
}

/// Runs a graph of the one component `specification`, built by `factory`
/// with `resources` bound and, when given, its input `in` connected to a
/// [`Quiet`] source `producer`, until it is created or fails, and returns
/// how it was observed.
async fn realize(
    factory: Arc<dyn ComponentFactory>,
    specification: ComponentSpecification,
    resources: Vec<(ResourceSpecification, ResourceHandle)>,
    producer: Option<ComponentId>,
) -> anyhow::Result<ObservedComponent> {
    let id = specification.descriptor.id().clone();
    let mut builder = Graph::builder("graph");
    for (declaration, handle) in resources {
        let resource = declaration.id.clone();
        builder = builder
            .declare_resource(declaration)?
            .provide_resource(resource, handle)?;
    }
    builder = builder.component(ComponentName::try_new("component")?, specification, factory);
    if let Some(producer) = producer {
        let out = Endpoint::new(producer.clone(), PortId::try_new("out")?);
        builder = builder
            .source(
                ComponentName::try_new("producer")?,
                Box::new(Quiet {
                    descriptor: ComponentDescriptor::try_new(
                        producer,
                        vec![PortDescriptor::new(
                            PortId::try_new("out")?,
                            PortDirection::Output,
                            drasi_contracts::GraphChangeCodec::schema()
                                .descriptor()
                                .clone(),
                            PipeRequirements::default(),
                        )],
                    )?,
                }),
            )
            .bind_stream(out.clone(), StreamId::try_new("producer/out")?)
            .connect(
                EdgeDefinition::new(out, Endpoint::new(id.clone(), PortId::try_new("in")?)),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            );
    }
    let mut graph = builder.build()?;
    let run = graph.run()?;
    let control = run.control();
    let (_, observed) = tokio::join!(run, async {
        let mut changes = control.subscribe_observed();
        let settled = tokio::time::timeout(
            Duration::from_secs(30),
            changes.wait_for(|state| {
                state.components.get(&id).is_some_and(|component| {
                    component.failure.is_some()
                        || component.realization == RealizationState::Created
                })
            }),
        )
        .await;
        let observed = control.observed().components.get(&id).cloned();
        control.cancel();
        settled??;
        observed.ok_or_else(|| anyhow::anyhow!("the component is observed"))
    });
    graph.dispose().await?;
    observed
}

/// Check point 3: the Host's delivery tracking provides what the store it
/// is kept in provides, and the graph binds it to a delivery reaction's
/// `delivery` only when that is `persistence`.
#[tokio::test(flavor = "current_thread")]
async fn the_graph_binds_delivery_tracking_only_on_a_persistent_store() -> anyhow::Result<()> {
    let directory = temporary_directory();
    let notify = factory("drasi.reaction/http-delivery");
    for persistent in [false, true] {
        let store: Arc<dyn StateStore> = if persistent {
            Arc::new(drasi_state_store_rocksdb::testing::provider(
                directory.path(),
            ))
        } else {
            Arc::new(drasi_core::graph::InMemoryStateStore)
        };
        let tracking = delivery_tracking(store).await?;
        assert_eq!(
            tracking
                .claims()
                .contains(&Claim::component(Capability::Persistence)),
            persistent
        );
        let mut specification = notify.specification_from_config(
            ComponentId::generate(),
            serde_json::json!({"url": "https://hooks.example.com/orders"}).into(),
        )?;
        specification
            .dependencies
            .insert("delivery".into(), vec![ResourceId::try_new("delivery")?]);
        let observed = realize(
            notify.clone(),
            specification,
            vec![(resource("delivery", ResourcePurpose::StateStore)?, tracking)],
            None,
        )
        .await?;
        if persistent {
            assert!(observed.failure.is_none(), "{observed:?}");
        } else {
            let failure = observed.failure.expect("refused binding");
            assert_eq!(failure.phase, FailurePhase::Binding);
            let cause = causes(failure.cause.as_ref());
            assert!(
                cause.contains("slot 'delivery'") && cause.contains("persistence"),
                "{cause}"
            );
        }
    }
    Ok(())
}

/// Builds nothing: records the declaration its factory gives at
/// construction, and stands in for the component with that declaration.
struct Recording {
    inner: Arc<dyn ComponentFactory>,
    declared: Arc<Mutex<Option<InstanceClaims>>>,
}

#[async_trait]
impl ComponentFactory for Recording {
    fn descriptor(&self) -> &FactoryDescriptor {
        self.inner.descriptor()
    }
    fn dependency_slots(&self) -> &BTreeMap<Arc<str>, ResourceRequirement> {
        self.inner.dependency_slots()
    }
    fn binds_inputs(&self) -> bool {
        self.inner.binds_inputs()
    }
    fn kind_capabilities(&self) -> drasi_contracts::KindCapabilities {
        self.inner.kind_capabilities()
    }
    fn declare(&self, request: &DeclareContext<'_>) -> anyhow::Result<InstanceDeclaration> {
        self.inner.declare(request)
    }
    fn validate(&self, specification: &ComponentSpecification) -> anyhow::Result<()> {
        self.inner.validate(specification)
    }
    fn validate_scope(
        &self,
        graph_id: &str,
        specification: &ComponentSpecification,
        declarations: &BTreeMap<ResourceId, ResourceSpecification>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<()> {
        self.inner
            .validate_scope(graph_id, specification, declarations, resources)
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let declaration = context
            .declare(self.inner.as_ref())
            .map_err(ComponentCreationError::terminal)?;
        *self.declared.lock().expect("recording") = Some(declaration.claims());
        Ok(ConstructedComponent::reaction(Box::new(Declared {
            descriptor: context.specification.descriptor.clone(),
            completion: context
                .specification
                .completion
                .unwrap_or(ReactionCompletion::Handled),
            declaration,
        })))
    }
}

/// A reaction that does nothing, with the claims and relations declared
/// for it.
struct Declared {
    descriptor: ComponentDescriptor,
    completion: ReactionCompletion,
    declaration: InstanceDeclaration,
}

#[async_trait]
impl Component for Declared {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn description(&self) -> ComponentDescription {
        self.declaration.relations.clone()
    }
    fn claims(&self) -> InstanceClaims {
        self.declaration.claims()
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Reaction for Declared {
    fn completion(&self) -> ReactionCompletion {
        self.completion
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

/// An identity resource of the test identity provider.
async fn identity() -> anyhow::Result<ResourceHandle> {
    let plugin = drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_identity_provider_test_fixture::plugin()?,
    )?;
    let factory = &plugin.provider_factories()[0];
    let provider = factory
        .create(drasi_plugin_sdk::ProviderCreateRequest {
            implementation: factory.metadata().implementation.clone(),
            configuration_version: factory.metadata().configuration_version,
            configuration: serde_json::json!({"username": "drasi"}),
            scope: drasi_plugin_sdk::ProviderScope {
                instance: "check-points".into(),
                graph: None,
                resource: "identity".into(),
            },
        })
        .await?;
    Ok(Arc::new(drasi_host_sdk::plugins::IdentityResource::new(
        provider,
        Default::default(),
    )?)
    .resource())
}

/// A stored-procedure reaction that logs in with the identity bound to it
/// writes no account; its construction-time declaration sees the bound
/// `identity` slot, so it is accepted and requires `identity`. Without the
/// identity it is refused at `user`, the plugin's own rule.
#[tokio::test(flavor = "current_thread")]
async fn a_construction_time_declaration_sees_the_bound_identity() -> anyhow::Result<()> {
    let directory = temporary_directory();
    let procedures = factory("drasi.reaction/mysql-storedproc");
    for bound in [true, false] {
        let declared = Arc::new(Mutex::new(None));
        let recording = Arc::new(Recording {
            inner: procedures.clone(),
            declared: declared.clone(),
        });
        let producer = ComponentId::generate();
        let mut specification = procedures.specification_from_config(
            ComponentId::generate(),
            serde_json::json!({
                "host": "db.example", "database": "app", "user": "",
                "deliveryGuarantee": "atLeastOnce",
                "outputs": {"totals": {"component": producer.as_str(), "port": "out"}},
                "defaultTemplate": {"added": {"template": "CALL record({{param after.total}})"}},
            })
            .into(),
        )?;
        specification
            .dependencies
            .insert("delivery".into(), vec![ResourceId::try_new("delivery")?]);
        let mut resources = vec![(
            resource("delivery", ResourcePurpose::StateStore)?,
            delivery_tracking(Arc::new(drasi_state_store_rocksdb::testing::provider(
                directory.path(),
            )))
            .await?,
        )];
        if bound {
            specification
                .dependencies
                .insert("identity".into(), vec![ResourceId::try_new("identity")?]);
            resources.push((
                resource("identity", ResourcePurpose::Identity)?,
                identity().await?,
            ));
        }
        let observed = realize(recording, specification, resources, Some(producer)).await?;
        let declared = declared.lock().expect("recording").take();
        if bound {
            assert!(observed.failure.is_none(), "{observed:?}");
            let claims = declared.expect("declared at construction");
            assert!(
                claims.requires(Capability::Identity, &drasi_contracts::Site::Component),
                "{claims:?}"
            );
        } else {
            let failure = observed.failure.expect("refused");
            assert_eq!(failure.phase, FailurePhase::Creation);
            let cause = causes(failure.cause.as_ref());
            assert!(cause.contains("refused at `user`"), "{cause}");
            assert!(declared.is_none());
        }
    }
    Ok(())
}
