// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Declared component descriptions are compared when the graph binds an
//! edge or a resource. A mismatch never rejects the graph: both nodes stay,
//! the edge is failed and unbound, and the subscriber carries a terminal
//! binding failure until either side changes.

use crate::support as fixture_support;
use crate::support::query as query_support;

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use async_trait::async_trait;
use drasi_lib::graph::*;
use serde_json::json;

fn component(value: u128) -> ComponentId {
    fixture_support::component_id(value)
}

fn port(value: &str) -> PortId {
    PortId::try_new(value).expect("port")
}

fn name(value: &str) -> ComponentName {
    ComponentName::try_new(value).expect("name")
}

fn literal(value: &str) -> ConfigurationValue {
    ConfigurationValue::Literal(json!(value))
}

fn configured(specification: &ComponentSpecification, key: &str) -> String {
    match specification.configuration.get(key) {
        Some(ConfigurationValue::Literal(value)) => value.as_str().unwrap_or_default().to_owned(),
        _ => String::new(),
    }
}

fn producer_description(descriptor: &ComponentDescriptor, identity: &str) -> InstanceDeclaration {
    match identity {
        "durable" => InstanceDeclaration::origin_outputs(descriptor, true),
        "volatile" => InstanceDeclaration::origin_outputs(descriptor, false),
        "relay" => InstanceDeclaration::new(
            ComponentDescription::undeclared().with_outputs(descriptor, OutputRelation::RELAY),
        ),
        _ => InstanceDeclaration::undeclared(),
    }
}

fn subscriber_description(descriptor: &ComponentDescriptor, delivery: &str) -> InstanceDeclaration {
    let declaration =
        InstanceDeclaration::undeclared().providing(Claim::component(Capability::Persistence));
    match delivery {
        "exactlyOnce" => {
            declaration.requiring_on_inputs(descriptor, Capability::ExactlyOnceDelivery)
        }
        "atLeastOnce" => declaration.requiring_on_inputs(
            descriptor,
            Capability::OutputIdentity(IdentityGrade::Volatile),
        ),
        _ => declaration,
    }
}

struct Producer {
    descriptor: ComponentDescriptor,
    description: InstanceDeclaration,
}

#[async_trait]
impl Component for Producer {
    fn description(&self) -> ComponentDescription {
        self.description.relations.clone()
    }
    fn claims(&self) -> InstanceClaims {
        self.description.claims()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Source for Producer {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

struct Subscriber {
    descriptor: ComponentDescriptor,
    description: InstanceDeclaration,
}

#[async_trait]
impl Component for Subscriber {
    fn description(&self) -> ComponentDescription {
        self.description.relations.clone()
    }
    fn claims(&self) -> InstanceClaims {
        self.description.claims()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Reaction for Subscriber {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A store whose durability the test chooses.
struct Store;

/// Producers declare `identity` (durable, volatile, untracked or relay); the
/// instance reports `instance` when set, to exercise the instance check.
struct ProducerFactory(FactoryDescriptor);

#[async_trait]
impl ComponentFactory for ProducerFactory {
    fn declare(
        &self,
        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<InstanceDeclaration> {
        Ok(producer_description(
            &context.specification.descriptor,
            &configured(context.specification, "identity"),
        ))
    }
    fn kind_capabilities(&self) -> KindCapabilities {
        // An untracked or relay producer claims no identity, so even the
        // volatile one is only possible.
        KindCapabilities::new()
            .with_may_provide(Claim::any_output(Capability::OutputIdentity(
                IdentityGrade::Durable,
            )))
            .with_may_provide(Claim::any_output(Capability::Replay))
            .with_may_provide(Claim::component(Capability::Persistence))
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.0
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let specification = &context.specification;
        let identity = match configured(specification, "instance").as_str() {
            "" => configured(specification, "identity"),
            other => other.to_owned(),
        };
        Ok(ConstructedComponent::source(Box::new(Producer {
            description: producer_description(&specification.descriptor, &identity),
            descriptor: specification.descriptor.clone(),
        })))
    }
}

/// Subscribers declare their inputs' `delivery`, and optionally require a
/// durable `store`.
struct SubscriberFactory(FactoryDescriptor);

#[async_trait]
impl ComponentFactory for SubscriberFactory {
    fn declare(
        &self,
        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<InstanceDeclaration> {
        Ok(
            describe_subscriber(context.specification).with_fingerprints(
                Fingerprints::runtime_only(1, &serde_json::to_value(context.configuration)?),
            ),
        )
    }

    fn kind_capabilities(&self) -> KindCapabilities {
        KindCapabilities::new()
            .with_provides(Claim::component(Capability::Persistence))
            .with_may_require(Claim::any_input(Capability::ExactlyOnceDelivery))
            .with_may_require(Claim::any_input(Capability::OutputIdentity(
                IdentityGrade::Volatile,
            )))
            .with_may_require(Claim::slot(Capability::Persistence, "store"))
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.0
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        Ok(ConstructedComponent::reaction(Box::new(Subscriber {
            description: describe_subscriber(&context.specification),
            descriptor: context.specification.descriptor.clone(),
        })))
    }
}

fn describe_subscriber(specification: &ComponentSpecification) -> InstanceDeclaration {
    let description = subscriber_description(
        &specification.descriptor,
        &configured(specification, "delivery"),
    );
    if specification.dependencies.contains_key("store") {
        description.requiring(Claim::slot(Capability::Persistence, "store"))
    } else {
        description
    }
}

fn factory_descriptor(name: &str, role: ComponentRole) -> FactoryDescriptor {
    FactoryDescriptor {
        implementation: ImplementationIdentity::try_new(name, "1").expect("implementation"),
        role,
        configuration_version: 1,
        configuration: ConfigurationSchema {
            allow_additional: true,
            ..Default::default()
        },
        dependencies: if role == ComponentRole::Reaction {
            BTreeMap::from([(
                Arc::from("store"),
                ResourceRequirement {
                    purpose: ResourcePurpose::State,
                    minimum: 0,
                    maximum: Some(1),
                    concrete_type: Some(std::any::TypeId::of::<Store>()),
                },
            )])
        } else {
            BTreeMap::new()
        },
    }
}

fn producer_spec(
    factory: &ProducerFactory,
    id: u128,
    identity: &str,
    instance: Option<&str>,
) -> ComponentSpecification {
    let mut configuration = BTreeMap::from([(Arc::from("identity"), literal(identity))]);
    if let Some(instance) = instance {
        configuration.insert(Arc::from("instance"), literal(instance));
    }
    ComponentSpecification {
        descriptor: ComponentDescriptor::try_new(
            component(id),
            vec![PortDescriptor::new(
                port("out"),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )
        .expect("producer descriptor"),
        role: ComponentRole::Source,
        completion: None,
        implementation: factory.0.implementation.clone(),
        configuration_version: 1,
        configuration,
        dependencies: BTreeMap::new(),
    }
}

fn subscriber_descriptor(id: u128) -> ComponentDescriptor {
    ComponentDescriptor::try_new(
        component(id),
        vec![PortDescriptor::new(
            port("in"),
            PortDirection::Input,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
    .expect("subscriber descriptor")
}

fn subscriber_spec(
    factory: &SubscriberFactory,
    id: u128,
    delivery: &str,
    store: Option<&str>,
) -> ComponentSpecification {
    ComponentSpecification {
        descriptor: subscriber_descriptor(id),
        role: ComponentRole::Reaction,
        completion: Some(ReactionCompletion::Handled),
        implementation: factory.0.implementation.clone(),
        configuration_version: 1,
        configuration: BTreeMap::from([(Arc::from("delivery"), literal(delivery))]),
        dependencies: store
            .map(|store| {
                BTreeMap::from([(
                    Arc::from("store"),
                    vec![ResourceId::try_new(store).expect("resource")],
                )])
            })
            .unwrap_or_default(),
    }
}

fn edge(from: u128, to: u128) -> EdgeDefinition {
    EdgeDefinition::new(
        Endpoint::new(component(from), port("out")),
        Endpoint::new(component(to), port("in")),
    )
}

struct Fixture {
    producers: Arc<ProducerFactory>,
    subscribers: Arc<SubscriberFactory>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            producers: Arc::new(ProducerFactory(factory_descriptor(
                "test.source/described-producer",
                ComponentRole::Source,
            ))),
            subscribers: Arc::new(SubscriberFactory(factory_descriptor(
                "test.reaction/described-subscriber",
                ComponentRole::Reaction,
            ))),
        }
    }

    fn builder(&self) -> GraphBuilder {
        Graph::builder("component-descriptions")
    }

    fn producer(
        &self,
        builder: GraphBuilder,
        id: u128,
        identity: &str,
        instance: Option<&str>,
    ) -> GraphBuilder {
        builder
            .component(
                name(&format!("producer-{id}")),
                producer_spec(&self.producers, id, identity, instance),
                self.producers.clone(),
            )
            .bind_stream(
                Endpoint::new(component(id), port("out")),
                StreamId::try_new(format!("producer-{id}/out")).expect("stream"),
            )
    }

    fn subscriber(
        &self,
        builder: GraphBuilder,
        id: u128,
        delivery: &str,
        store: Option<&str>,
    ) -> GraphBuilder {
        builder.component(
            name(&format!("subscriber-{id}")),
            subscriber_spec(&self.subscribers, id, delivery, store),
            self.subscribers.clone(),
        )
    }
}

fn connect(builder: GraphBuilder, from: u128, to: u128) -> GraphBuilder {
    builder.connect(edge(from, to), Box::new(BoundedPipeConfig { capacity: 2 }))
}

/// Run the graph through deployment, then let `check` observe and drive it.
async fn deployed<F, Fut>(mut graph: Graph, check: F)
where
    F: FnOnce(GraphControl) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let run = graph.run().expect("run");
    let control = run.control();
    let (outcome, ()) = tokio::join!(run, async {
        tokio::time::timeout(Duration::from_secs(10), async {
            control.deployment_report().await.expect("deployment");
            check(control.clone()).await;
        })
        .await
        .expect("check deadline");
        control.cancel();
    });
    assert!(matches!(outcome, Err(GraphError::Cancelled)), "{outcome:?}");
    graph.dispose().await.expect("cleanup");
}

fn assert_incompatible_edge(observed: &ObservedGraph, from: u128, to: u128) {
    let relationship = &observed.relationships[&edge(from, to)];
    assert_eq!(
        relationship.binding,
        BindingState::Failed,
        "{relationship:?}"
    );
    let subscriber = &observed.components[&component(to)];
    let failure = subscriber
        .failure
        .as_ref()
        .expect("subscriber binding failure");
    assert_eq!(failure.phase, FailurePhase::Binding);
    assert_eq!(failure.disposition, FailureDisposition::Terminal);
    assert!(
        matches!(
            failure.cause.underlying(),
            GraphError::Incompatible {
                source: Incompatibility::ProducerOutput { .. } | Incompatibility::ConnectionReplay,
                ..
            }
        ),
        "{failure:?}"
    );
    assert_eq!(subscriber.realization, RealizationState::Blocked);
    let producer = &observed.components[&component(from)];
    assert!(producer.failure.is_none(), "{producer:?}");
}

fn assert_bound(observed: &ObservedGraph, from: u128, to: u128) {
    let relationship = &observed.relationships[&edge(from, to)];
    assert_eq!(
        relationship.binding,
        BindingState::Bound,
        "{relationship:?}"
    );
    assert!(observed.components[&component(to)].failure.is_none());
}

async fn incompatible_edge_fails_on_its_subscriber_while_unrelated_components_bind() {
    let fixture = Fixture::new();
    let mut builder = fixture.builder();
    builder = fixture.producer(builder, 1, "volatile", None);
    builder = fixture.subscriber(builder, 2, "exactlyOnce", None);
    builder = fixture.producer(builder, 3, "durable", None);
    builder = fixture.subscriber(builder, 4, "exactlyOnce", None);
    builder = fixture.producer(builder, 5, "volatile", None);
    builder = fixture.subscriber(builder, 6, "atLeastOnce", None);
    builder = fixture.producer(builder, 7, "relay", None);
    builder = fixture.subscriber(builder, 8, "atLeastOnce", None);
    for (from, to) in [(1, 2), (3, 4), (5, 6), (7, 8)] {
        builder = connect(builder, from, to);
    }
    let graph = builder
        .build()
        .expect("an incompatible edge never rejects the graph");
    deployed(graph, |control| async move {
        let observed = control.observed();
        assert_incompatible_edge(&observed, 1, 2);
        assert_bound(&observed, 3, 4);
        assert_bound(&observed, 5, 6);
        assert_incompatible_edge(&observed, 7, 8);
        assert_eq!(
            observed.components.len(),
            8,
            "every node stays in the graph"
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn incompatible_edge_fails_on_its_subscriber_current_thread() {
    incompatible_edge_fails_on_its_subscriber_while_unrelated_components_bind().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incompatible_edge_fails_on_its_subscriber_multi_thread() {
    incompatible_edge_fails_on_its_subscriber_while_unrelated_components_bind().await;
}

async fn reconcile(control: &GraphControl, mutations: Vec<DesiredMutation>) {
    let preview = control
        .preview(control.desired_snapshot().revision, mutations)
        .await
        .expect("preview");
    control
        .reconcile(preview, TopologyBindings::default())
        .await
        .expect("reconcile")
        .ensure_committed()
        .expect("committed");
}

fn desired_subscriber(
    control: &GraphControl,
    fixture: &Fixture,
    delivery: &str,
) -> DesiredComponent {
    let mut desired = control
        .desired_snapshot()
        .select(GraphSelection::All)
        .expect("selection")
        .components
        .into_iter()
        .find(|node| node.descriptor.id() == &component(2))
        .expect("subscriber");
    desired.construction =
        ComponentConstruction::Factory(subscriber_spec(&fixture.subscribers, 2, delivery, None));
    desired
}

async fn changing_either_side_clears_the_failure() {
    // Fixing the subscriber's declaration through a managed replacement.
    let fixture = Fixture::new();
    let builder = fixture.subscriber(
        fixture.producer(fixture.builder(), 1, "volatile", None),
        2,
        "exactlyOnce",
        None,
    );
    let graph = connect(builder, 1, 2).build().expect("graph");
    deployed(graph, |control| async move {
        assert_incompatible_edge(&control.observed(), 1, 2);
        reconcile(
            &control,
            vec![DesiredMutation::ReplaceComponent(desired_subscriber(
                &control,
                &fixture,
                "atLeastOnce",
            ))],
        )
        .await;
        let observed = control.observed();
        assert_bound(&observed, 1, 2);
        assert!(observed.components[&component(2)].failure.is_none());
    })
    .await;

    // Removing the edge clears the subscriber's failure too.
    let fixture = Fixture::new();
    let builder = fixture.subscriber(
        fixture.producer(fixture.builder(), 1, "volatile", None),
        2,
        "exactlyOnce",
        None,
    );
    let graph = connect(builder, 1, 2).build().expect("graph");
    deployed(graph, |control| async move {
        assert_incompatible_edge(&control.observed(), 1, 2);
        reconcile(
            &control,
            vec![DesiredMutation::Unbind {
                edge: edge(1, 2),
                policy: RemovalPolicy::Reject,
            }],
        )
        .await;
        let observed = control.observed();
        assert!(!observed.relationships.contains_key(&edge(1, 2)));
        assert!(
            observed.components[&component(2)].failure.is_none(),
            "{:?}",
            observed.components[&component(2)]
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn changing_either_side_clears_the_failure_current_thread() {
    changing_either_side_clears_the_failure().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changing_either_side_clears_the_failure_multi_thread() {
    changing_either_side_clears_the_failure().await;
}

#[tokio::test(flavor = "current_thread")]
async fn binding_an_incompatible_edge_later_fails_without_rejecting_the_change() {
    let fixture = Fixture::new();
    let builder = fixture.subscriber(
        fixture.producer(fixture.builder(), 1, "volatile", None),
        2,
        "exactlyOnce",
        None,
    );
    let graph = builder.build().expect("graph");
    deployed(graph, |control| async move {
        reconcile(
            &control,
            vec![DesiredMutation::Bind(DesiredRelationship {
                definition: edge(1, 2),
                policy: Default::default(),
                pipe: DesiredPipe::Bounded { capacity: 2 },
            })],
        )
        .await;
        assert_incompatible_edge(&control.observed(), 1, 2);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn constructed_components_declare_through_their_instance() {
    let fixture = Fixture::new();
    let descriptor = ComponentDescriptor::try_new(
        component(1),
        vec![PortDescriptor::new(
            port("out"),
            PortDirection::Output,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
    .expect("descriptor");
    let source = Producer {
        description: producer_description(&descriptor, "volatile"),
        descriptor,
    };
    let builder = fixture
        .builder()
        .source(name("constructed"), Box::new(source))
        .bind_stream(
            Endpoint::new(component(1), port("out")),
            StreamId::try_new("constructed/out").expect("stream"),
        );
    let builder = fixture.subscriber(builder, 2, "exactlyOnce", None);
    let graph = connect(builder, 1, 2).build().expect("graph");
    deployed(graph, |control| async move {
        assert_incompatible_edge(&control.observed(), 1, 2);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn resource_bindings_are_checked_against_declared_requirements() {
    let fixture = Fixture::new();
    let store = ResourceId::try_new("store").expect("resource");
    let build = |claims: Vec<Claim>| {
        fixture
            .subscriber(fixture.builder(), 2, "unkeyed", Some("store"))
            .declare_resource(ResourceSpecification {
                id: store.clone(),
                purpose: ResourcePurpose::State,
                ownership: ResourceOwnership::Borrowed,
                binding: "store".into(),
            })
            .expect("declare")
            .provide_resource(
                store.clone(),
                ResourceHandle::new(ResourcePurpose::State, Arc::new(Store)).with_claims(claims),
            )
            .expect("provide")
            .build()
            .expect("graph")
    };
    for claims in [Vec::new(), vec![Claim::component(Capability::Secrets)]] {
        deployed(build(claims), |control| async move {
            let node = control.observed().components[&component(2)].clone();
            let failure = node.failure.expect("binding failure");
            assert_eq!(failure.phase, FailurePhase::Binding);
            assert_eq!(failure.disposition, FailureDisposition::Terminal);
            assert!(matches!(
                failure.cause.underlying(),
                GraphError::Incompatible {
                    source: Incompatibility::Resource { .. },
                    ..
                }
            ));
            assert_eq!(node.realization, RealizationState::Blocked);
        })
        .await;
    }
    deployed(
        build(vec![Claim::component(Capability::Persistence)]),
        |control| async move {
            let node = control.observed().components[&component(2)].clone();
            // Constructed and waiting only for its (absent) input binding.
            assert!(node.failure.is_none(), "{node:?}");
            assert_ne!(node.realization, RealizationState::CreationFailed);
        },
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_instance_that_differs_from_its_factory_declaration_fails_creation() {
    let fixture = Fixture::new();
    let graph = fixture
        .producer(fixture.builder(), 1, "durable", Some("volatile"))
        .build()
        .expect("graph");
    deployed(graph, |control| async move {
        let node = control.observed().components[&component(1)].clone();
        let failure = node.failure.expect("creation failure");
        assert_eq!(failure.phase, FailurePhase::Creation);
        assert_eq!(failure.disposition, FailureDisposition::Terminal);
        assert!(matches!(
            failure.cause.underlying(),
            GraphError::Incompatible {
                source: Incompatibility::InstanceDescription,
                ..
            }
        ));
        assert_eq!(node.realization, RealizationState::CreationFailed);
    })
    .await;
}

/// A factory whose declaration claims outside its kind's lists is defective:
/// the instance fails creation terminally and is never constructed.
struct UnlistedFactory(Arc<ProducerFactory>);

#[async_trait]
impl ComponentFactory for UnlistedFactory {
    fn declare(
        &self,
        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<InstanceDeclaration> {
        self.0.declare(context)
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        self.0.descriptor()
    }
    fn validate(&self, specification: &ComponentSpecification) -> anyhow::Result<()> {
        self.0.validate(specification)
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        self.0.create(context).await
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_declaration_outside_the_kinds_lists_fails_creation() {
    let fixture = Fixture::new();
    let unlisted = Arc::new(UnlistedFactory(fixture.producers.clone()));
    for (identity, created) in [("untracked", true), ("volatile", false)] {
        let graph = fixture
            .builder()
            .component(
                name("producer-1"),
                producer_spec(&fixture.producers, 1, identity, None),
                unlisted.clone(),
            )
            .build()
            .expect("graph");
        deployed(graph, |control| async move {
            let node = control.observed().components[&component(1)].clone();
            if created {
                assert!(node.failure.is_none(), "{identity}: {:?}", node.failure);
                return;
            }
            let failure = node.failure.expect("creation failure");
            assert_eq!(failure.phase, FailurePhase::Creation);
            assert_eq!(failure.disposition, FailureDisposition::Terminal);
            let message = format!("{:#}", failure.cause.underlying());
            assert!(
                message.contains("outputIdentity(volatile)"),
                "the defect names the claim: {message}"
            );
            assert_eq!(node.realization, RealizationState::CreationFailed);
        })
        .await;
    }
}

/// A query's outputs follow its index provider's declared durability: an
/// in-memory query cannot feed an exactly-once subscriber, and an
/// at-least-once subscriber accepts it.
#[tokio::test(flavor = "current_thread")]
async fn queries_declare_through_their_index_provider() {
    for (delivery, compatible) in [("exactlyOnce", false), ("atLeastOnce", true)] {
        let fixture = Fixture::new();
        let queries = query_support::query_factory();
        let mut query = queries
            .specification_from_config(
                component(10),
                json!({"query": "MATCH (n:items) RETURN n.id AS id", "stream": "query/out"}).into(),
            )
            .expect("query");
        let memory = ResourceId::try_new("memory").expect("resource");
        query
            .dependencies
            .insert("indexes".into(), vec![memory.clone()]);
        let descriptor = ComponentDescriptor::try_new(
            component(1),
            vec![PortDescriptor::new(
                port("out"),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )
        .expect("descriptor");
        let feed = Producer {
            description: producer_description(&descriptor, "untracked"),
            descriptor,
        };
        let builder = fixture
            .builder()
            .declare_resource(ResourceSpecification {
                id: memory.clone(),
                purpose: ResourcePurpose::StateStore,
                ownership: ResourceOwnership::Borrowed,
                binding: "memory".into(),
            })
            .expect("declare")
            .provide_resource(
                memory,
                QueryIndexProviderResource::handle(
                    ResourcePurpose::StateStore,
                    Arc::new(drasi_core::graph::InMemoryIndexProvider),
                ),
            )
            .expect("provide")
            .source(name("feed"), Box::new(feed))
            .bind_stream(
                Endpoint::new(component(1), port("out")),
                StreamId::try_new("feed/out").expect("stream"),
            )
            .connect(
                EdgeDefinition::new(
                    Endpoint::new(component(1), port("out")),
                    Endpoint::new(component(10), port("in")),
                ),
                Box::new(BoundedPipeConfig { capacity: 2 }),
            )
            .component(name("query"), query, queries)
            .bind_stream(
                Endpoint::new(component(10), port("out")),
                StreamId::try_new("query/out").expect("stream"),
            );
        let builder = fixture.subscriber(builder, 2, delivery, None);
        let graph = connect(builder, 10, 2).build().expect("graph");
        deployed(graph, move |control| async move {
            let observed = control.observed();
            if compatible {
                assert_bound(&observed, 10, 2);
            } else {
                assert_incompatible_edge(&observed, 10, 2);
            }
        })
        .await;
    }
}

fn relay_descriptor(id: u128) -> ComponentDescriptor {
    let data = |name, direction| {
        PortDescriptor::new(
            port(name),
            direction,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )
    };
    ComponentDescriptor::try_new(
        component(id),
        vec![data("in", PortDirection::Input), data("out", PortDirection::Output)],
    )
    .expect("relay descriptor")
}

/// A stateless continuous model whose output gives its input's starting state,
/// read through it.
struct Relay {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl Component for Relay {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared().with_relayed_starting_state(port("out"), port("in"))
    }
    fn claims(&self) -> InstanceClaims {
        InstanceClaims::new().providing(Claim::output(Capability::StartingState, port("out")))
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl ContinuousModel for Relay {
    async fn transform(&mut self, _input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        Ok(Vec::new())
    }
}

/// Check point 3 follows a relay as configuration and a start do (M1.d): a
/// subscriber that requires starting state of a relay gets it only when every
/// producer along the relay gives it, over any number of relays.
async fn binding_follows_the_relay_of_starting_state() {
    for (gives, relays) in [(true, 1), (true, 2), (false, 1), (false, 2)] {
        let producer = Producer {
            descriptor: ComponentDescriptor::try_new(
                component(1),
                vec![PortDescriptor::new(
                    port("out"),
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .expect("producer descriptor"),
            description: if gives {
                InstanceDeclaration::undeclared()
                    .providing(Claim::output(Capability::StartingState, port("out")))
            } else {
                producer_description(&subscriber_descriptor(1), "volatile")
            },
        };
        let reader = 100;
        let mut builder = Graph::builder("relays")
            .source(name("producer"), Box::new(producer))
            .bind_stream(
                Endpoint::new(component(1), port("out")),
                StreamId::try_new("producer/out").expect("stream"),
            );
        for relay in 2..2 + relays {
            builder = builder
                .continuous_model(
                    name(&format!("relay-{relay}")),
                    Box::new(Relay {
                        descriptor: relay_descriptor(relay),
                    }),
                )
                .bind_stream(
                    Endpoint::new(component(relay), port("out")),
                    StreamId::try_new(format!("relay-{relay}/out")).expect("stream"),
                );
            builder = connect(builder, relay - 1, relay);
        }
        let last = 1 + relays;
        let subscriber = subscriber_descriptor(reader);
        builder = builder.reaction(
            name("reader"),
            Box::new(Subscriber {
                description: InstanceDeclaration::undeclared()
                    .requiring_on_inputs(&subscriber, Capability::StartingState),
                descriptor: subscriber,
            }),
        );
        builder = connect(builder, last, reader);
        let graph = builder.build().expect("the graph is built");
        deployed(graph, |control| async move {
            let observed = control.observed();
            for hop in 2..=last {
                assert_bound(&observed, hop - 1, hop);
            }
            if gives {
                assert_bound(&observed, last, reader);
            } else {
                assert_incompatible_edge(&observed, last, reader);
                let failure = observed.components[&component(reader)]
                    .failure
                    .as_ref()
                    .expect("binding failure");
                let cause = failure.cause.to_string();
                assert!(
                    cause.contains("relays its input's starting state")
                        && cause.contains(&format!("reads '{}'", component(last - 1))),
                    "{relays} relays: {cause}"
                );
            }
        })
        .await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn binding_follows_the_relay_of_starting_state_current_thread() {
    binding_follows_the_relay_of_starting_state().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binding_follows_the_relay_of_starting_state_multi_thread() {
    binding_follows_the_relay_of_starting_state().await;
}
