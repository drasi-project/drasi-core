// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

#![cfg(test)]

use crate::support as fixture_support;
use fixture_support::FixtureGraphBuilderExt as _;

use crate::support::computation as computation_support;

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use async_trait::async_trait;
use computation_support::*;
use drasi_lib::computation::v1::*;

struct SourceFactory {
    descriptor: FactoryDescriptor,
    creates: Arc<AtomicUsize>,
    fail: bool,
}

fn implementation() -> ImplementationIdentity {
    ImplementationIdentity::try_new("test/source", "1").expect("implementation")
}

fn specification(id: &drasi_core_types::ComponentId) -> ComponentSpecification {
    ComponentSpecification {
        descriptor: descriptor(id, &[], &["out"]),
        role: ComponentRole::Source,
        completion: None,
        implementation: implementation(),
        configuration_version: 1,
        configuration: BTreeMap::new(),
        dependencies: BTreeMap::new(),
    }
}

fn factory(fail: bool, creates: Arc<AtomicUsize>) -> Arc<SourceFactory> {
    Arc::new(SourceFactory {
        descriptor: FactoryDescriptor {
            implementation: implementation(),
            role: ComponentRole::Source,
            configuration_version: 1,
            configuration: ConfigurationSchema::default(),
            dependencies: BTreeMap::new(),
        },
        creates,
        fail,
    })
}

#[async_trait]
impl ComponentFactory for SourceFactory {
    fn describe(
        &self,
        _context: &drasi_lib::computation::v1::ConstructionContext,
    ) -> anyhow::Result<drasi_lib::computation::v1::ComponentDescription> {
        Ok(drasi_lib::computation::v1::ComponentDescription::undeclared())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        self.creates.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(ComponentCreationError::terminal(anyhow::anyhow!(
                "invalid external component definition"
            )));
        }
        if self
            .descriptor
            .configuration
            .fields
            .contains_key("credential")
        {
            assert_eq!(
                context.configuration().get("credential"),
                Some(&serde_json::json!("resolved-private-value"))
            );
        }
        Ok(ConstructedComponent::source(Box::new(FiniteSource::new(
            context.component_id.clone(),
            vec![output(root(&context.component_id, "deployed-source", 1, &[3]))],
        ))))
    }
}

fn graph_builder(
    spec: ComponentSpecification,
    factory: Arc<dyn ComponentFactory>,
) -> ComputationGraphBuilder {
    let id = spec.descriptor.id().clone();
    let name = fixture_support::component_name();
    ComputationGraph::builder("declarative")
        .component(name, spec, factory)
        .fixture_sink(Box::new(CollectSink::new(
            drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                .expect("fixture UUID"),
            "sink",
            &["in"],
            Received::default(),
        )))
        .bind_stream(endpoint(&id, "out"), stream("deployed-source"))
        .connect(
            edge(
                &id,
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                    .expect("fixture UUID"),
            ),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
}

#[test]
fn entire_definition_preflight_happens_before_any_factory_call() {
    for fault in [
        "version",
        "role",
        "schema",
        "unknown-field",
        "factory",
        "plugin",
        "resource-role",
        "resource-type",
        "secret-literal",
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut factory = factory(false, calls.clone());
        let mut spec = specification(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
        );
        match fault {
            "version" => spec.configuration_version = 2,
            "role" => spec.role = ComponentRole::Sink,
            "schema" => {
                spec.descriptor = ComponentDescriptor::try_new(
                    component(77),
                    vec![PortDescriptor::new(
                        port("out"),
                        PortDirection::Output,
                        named_schema("other"),
                        PipeRequirements::default(),
                    )],
                )
                .expect("descriptor")
            }
            "unknown-field" => {
                spec.configuration.insert(
                    Arc::from("unknown"),
                    ConfigurationValue::Literal(serde_json::json!(1)),
                );
            }
            "factory" => {
                spec.implementation =
                    ImplementationIdentity::try_new("missing", "1").expect("identity")
            }
            "plugin" => {
                spec.implementation.plugin = Some(PluginIdentity {
                    id: Arc::from("plugin"),
                    version: Arc::from("2"),
                })
            }
            "resource-role" | "resource-type" => {
                Arc::get_mut(&mut factory)
                    .expect("unique factory")
                    .descriptor
                    .dependencies
                    .insert(
                        Arc::from("state"),
                        ResourceRequirement::exactly_one::<usize>(ResourceRole::StateStore),
                    );
                spec.dependencies.insert(
                    Arc::from("state"),
                    vec![ResourceId::try_new("missing").expect("resource id")],
                );
            }
            "secret-literal" => {
                Arc::get_mut(&mut factory)
                    .expect("unique factory")
                    .descriptor
                    .configuration
                    .fields
                    .insert(
                        Arc::from("credential"),
                        ConfigurationField {
                            constraint: None,
                            value_type: ConfigurationType::String,
                            required: true,
                            secret: true,
                        },
                    );
                spec.configuration.insert(
                    Arc::from("credential"),
                    ConfigurationValue::Literal(serde_json::json!("must-not-be-in-desired")),
                );
            }
            _ => unreachable!(),
        }
        let mut builder = graph_builder(spec, factory);
        if matches!(fault, "resource-role" | "resource-type") {
            let id = ResourceId::try_new("missing").expect("resource id");
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: id.clone(),
                    role: if fault == "resource-role" {
                        ResourceRole::SecretStore
                    } else {
                        ResourceRole::StateStore
                    },
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from("incorrect-state"),
                })
                .expect("resource declaration");
            if fault == "resource-type" {
                builder = builder
                    .provide_resource(
                        id,
                        ResourceHandle::new(ResourceRole::StateStore, Arc::new("not a usize")),
                    )
                    .expect("resource binding");
            }
        }
        assert!(builder.build().is_err(), "{fault}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "{fault}");
    }
}

#[tokio::test]
async fn missing_resource_waits_without_calling_the_factory() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut factory = factory(false, calls.clone());
    Arc::get_mut(&mut factory)
        .expect("unique factory")
        .descriptor
        .dependencies
        .insert(
            Arc::from("state"),
            ResourceRequirement::exactly_one::<usize>(ResourceRole::StateStore),
        );
    let resource = ResourceId::try_new("later-state").expect("resource id");
    let mut spec = specification(
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
    );
    spec.dependencies
        .insert(Arc::from("state"), vec![resource.clone()]);
    let mut graph = graph_builder(spec, factory)
        .build()
        .expect("missing resources are valid deferred declarations");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let run = graph.run().expect("controller");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        let deployment = control.deployment_report().await.expect("deployment");
        assert!(matches!(
            deployment.components[&component(77)],
            CreationOutcome::Blocked { .. }
        ));
        let observed = control.observed();
        let source = &observed.components[&component(77)];
        assert!(source.failure.is_none());
        assert!(source.waiting_for.contains(&DependencyWait::Resource {
            id: resource.clone()
        }));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)));
    graph.dispose().await.expect("cleanup");
}

#[tokio::test]
async fn valid_specs_are_constructed_and_bound_before_activation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut graph = graph_builder(
        specification(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
        ),
        factory(false, calls.clone()),
    )
    .build()
    .expect("valid graph");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        graph.observed().components[&component(77)].realization,
        RealizationState::Pending
    );
    let run = graph.run().expect("controller");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        let deployed = control.deployment_report().await.expect("deployment");
        assert_eq!(deployed.summary, OperationSummary::Completed);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(matches!(
            deployed.components[&component(77)],
            CreationOutcome::Created
        ));
        assert_eq!(
            control.observed().components[&component(77)].lifecycle,
            ComponentLifecycle::Stopped
        );
        assert_eq!(
            control.observed().relationships[&edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                    .expect("fixture UUID")
            )]
                .binding,
            BindingState::Bound
        );
        let startup = control
            .start_components(GraphRevision(1), GraphSelection::All)
            .await
            .expect("start");
        assert_eq!(startup.summary, OperationSummary::Completed);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)));
}

#[tokio::test]
async fn failed_creation_retains_desired_spec_and_independent_instances() {
    let bad_calls = Arc::new(AtomicUsize::new(0));
    let good_calls = Arc::new(AtomicUsize::new(0));
    let received = Received::default();
    let mut graph = graph_builder(
        specification(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001c5")
                .expect("fixture UUID"),
        ),
        factory(true, bad_calls.clone()),
    )
    .component(
        ComponentName::try_new("good").expect("fixture name"),
        specification(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001cf")
                .expect("fixture UUID"),
        ),
        factory(false, good_calls.clone()),
    )
    .fixture_sink(Box::new(CollectSink::new(
        drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-0000000002d7")
            .expect("fixture UUID"),
        "good-sink",
        &["in"],
        received.clone(),
    )))
    .bind_stream(
        endpoint(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001cf")
                .expect("fixture UUID"),
            "out",
        ),
        stream("good"),
    )
    .connect(
        edge(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001cf")
                .expect("fixture UUID"),
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000002d7")
                .expect("fixture UUID"),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .build()
    .expect("valid declarations");
    let run = graph.run().expect("controller");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        let deployed = control
            .deployment_report()
            .await
            .expect("deployment results");
        let CreationOutcome::CreationFailed(failure) = &deployed.components[&component(453)] else {
            panic!("explicit failure");
        };
        assert_eq!(failure.disposition, FailureDisposition::Terminal);
        assert!(matches!(
            deployed.components[&component(101)],
            CreationOutcome::Blocked { .. }
        ));
        assert!(matches!(
            deployed.components[&component(463)],
            CreationOutcome::Created
        ));
        assert_eq!(control.desired_snapshot().specifications.len(), 2);
        let started = control
            .start_components(GraphRevision(1), GraphSelection::All)
            .await
            .expect("partial startup");
        assert!(matches!(
            started.components[&component(453)],
            StartOutcome::NotCreated
        ));
        assert!(matches!(
            started.components[&component(463)],
            StartOutcome::Started
        ));
        assert_eq!(bad_calls.load(Ordering::SeqCst), 1);
        assert_eq!(good_calls.load(Ordering::SeqCst), 1);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)));
    assert_eq!(graph.snapshot().specifications.len(), 2);
}

struct Resolver;

#[async_trait]
impl ConfigurationResolver for Resolver {
    fn validate_reference(&self, key: &str) -> anyhow::Result<()> {
        if key == "credential" {
            Ok(())
        } else {
            anyhow::bail!("unknown secret reference")
        }
    }

    async fn resolve(&self, _: &str) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!("resolved-private-value"))
    }
}

#[tokio::test]
async fn secret_resolution_is_runtime_only_and_missing_resource_stays_visible() {
    for supplied in [false, true] {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut factory = factory(false, calls.clone());
        Arc::get_mut(&mut factory)
            .expect("unique factory")
            .descriptor
            .configuration
            .fields
            .insert(
                Arc::from("credential"),
                ConfigurationField {
                    constraint: None,
                    value_type: ConfigurationType::String,
                    required: true,
                    secret: true,
                },
            );
        let id = ResourceId::try_new("secrets").expect("resource");
        let mut spec = specification(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
        );
        spec.configuration.insert(
            Arc::from("credential"),
            ConfigurationValue::Reference {
                resource: id.clone(),
                key: Arc::from("credential"),
                secret: true,
            },
        );
        let mut builder = graph_builder(spec, factory)
            .declare_resource(ResourceSpecification {
                id: id.clone(),
                role: ResourceRole::SecretStore,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from("external-secret-store"),
            })
            .expect("declare resource");
        if supplied {
            builder = builder
                .provide_resource(
                    id.clone(),
                    ResourceHandle::new(
                        ResourceRole::SecretStore,
                        Arc::new(ConfigurationResolverResource(Arc::new(Resolver))),
                    ),
                )
                .expect("supply resource");
        }
        let mut graph = builder.build().expect("preflight");
        let run = graph.run().expect("controller");
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            let deployment = control.deployment_report().await.expect("deployment");
            assert_eq!(calls.load(Ordering::SeqCst), usize::from(supplied));
            if supplied {
                assert!(matches!(
                    deployment.components[&component(77)],
                    CreationOutcome::Created
                ));
                assert_eq!(deployment.resources[&id], ResourceRealization::Created);
            } else {
                assert!(matches!(
                    deployment.components[&component(77)],
                    CreationOutcome::Blocked { .. }
                ));
                assert_eq!(deployment.resources[&id], ResourceRealization::Pending);
            }
            assert!(!format!("{:?}", control.desired_snapshot()).contains("resolved-private-value"));
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)));
    }
}

struct CleanupCounter(Arc<AtomicUsize>);

#[async_trait]
impl ResourceCleanup for CleanupCounter {
    async fn shutdown(&self) -> anyhow::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn explicit_disposal_cleans_owned_resources_but_never_borrowed_resources() {
    let owned = Arc::new(AtomicUsize::new(0));
    let borrowed = Arc::new(AtomicUsize::new(0));
    let mut builder = graph_builder(
        specification(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
        ),
        factory(false, Arc::new(AtomicUsize::new(0))),
    );
    for (id, ownership, counter) in [
        ("owned", ResourceOwnership::Graph, owned.clone()),
        ("borrowed", ResourceOwnership::Borrowed, borrowed.clone()),
    ] {
        let id = ResourceId::try_new(id).expect("id");
        builder = builder
            .declare_resource(ResourceSpecification {
                id: id.clone(),
                role: ResourceRole::StateStore,
                ownership,
                binding: Arc::from(id.as_str()),
            })
            .expect("specification")
            .provide_resource(
                id,
                ResourceHandle::new(ResourceRole::StateStore, Arc::new(7usize))
                    .with_cleanup(Arc::new(CleanupCounter(counter))),
            )
            .expect("resource");
    }
    let mut graph = builder.build().expect("graph");
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        graph.start().expect("scope"),
    )
    .await
    .expect("finite graph must finish")
    .expect("finite drain");
    graph.dispose().await.expect("explicit resource disposal");
    graph.dispose().await.expect("idempotent disposal");
    assert_eq!(owned.load(Ordering::SeqCst), 1);
    assert_eq!(borrowed.load(Ordering::SeqCst), 0);
    assert!(matches!(
        graph.start(),
        Err(GraphError::InvalidState { .. })
    ));
}

struct PendingFactory {
    descriptor: FactoryDescriptor,
    entered: Arc<tokio::sync::Notify>,
    active: Arc<AtomicUsize>,
}

struct ActiveConstruction(Arc<AtomicUsize>);
impl Drop for ActiveConstruction {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl ComponentFactory for PendingFactory {
    fn describe(
        &self,
        _context: &drasi_lib::computation::v1::ConstructionContext,
    ) -> anyhow::Result<drasi_lib::computation::v1::ComponentDescription> {
        Ok(drasi_lib::computation::v1::ComponentDescription::undeclared())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        _: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        self.active.fetch_add(1, Ordering::SeqCst);
        let _active = ActiveConstruction(self.active.clone());
        self.entered.notify_one();
        std::future::pending().await
    }
}

#[tokio::test(flavor = "current_thread")]
async fn dropping_a_pending_construction_retains_desired_state_and_cancels_scoped_work() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let active = Arc::new(AtomicUsize::new(0));
    let descriptor = factory(false, Arc::new(AtomicUsize::new(0)))
        .descriptor
        .clone();
    let mut graph = graph_builder(
        specification(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
        ),
        Arc::new(PendingFactory {
            descriptor,
            entered: entered.clone(),
            active: active.clone(),
        }),
    )
    .build()
    .expect("graph");
    let mut run = Box::pin(graph.run().expect("scope"));
    let control = run.control();
    tokio::select! {
        result = &mut run => panic!("construction must stay pending: {result:?}"),
        _ = entered.notified() => {}
    }
    assert_eq!(
        control.observed().components[&component(77)].realization,
        RealizationState::Creating
    );
    assert_eq!(active.load(Ordering::SeqCst), 1);
    drop(run);
    assert_eq!(
        active.load(Ordering::SeqCst),
        1,
        "dropping the controller requests cancellation; the graph still owns the constructor task"
    );
    assert!(matches!(
        control.deployment_report().await,
        Err(GraphError::ControllerClosed)
    ));
    assert!(matches!(
        control.startup_report().await,
        Err(GraphError::ControllerClosed)
    ));
    graph
        .shutdown()
        .await
        .expect("cleanup cancelled construction");
    assert_eq!(active.load(Ordering::SeqCst), 0);
    assert_eq!(graph.snapshot().specifications.len(), 1);
}

struct FailingCleanup(Arc<AtomicUsize>);
#[async_trait]
impl ResourceCleanup for FailingCleanup {
    async fn shutdown(&self) -> anyhow::Result<()> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            anyhow::bail!("retryable cleanup failure");
        }
        Ok(())
    }
}

#[tokio::test]
async fn failed_resource_cleanup_is_visible_and_explicitly_retryable() {
    let counter = Arc::new(AtomicUsize::new(0));
    let resource = ResourceId::try_new("state").expect("id");
    let mut graph = graph_builder(
        specification(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
        ),
        factory(false, Arc::new(AtomicUsize::new(0))),
    )
    .declare_resource(ResourceSpecification {
        id: resource.clone(),
        role: ResourceRole::StateStore,
        ownership: ResourceOwnership::Graph,
        binding: Arc::from("state"),
    })
    .expect("declaration")
    .provide_resource(
        resource.clone(),
        ResourceHandle::new(ResourceRole::StateStore, Arc::new(1usize))
            .with_cleanup(Arc::new(FailingCleanup(counter.clone()))),
    )
    .expect("resource")
    .build()
    .expect("graph");
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        graph.start().expect("scope"),
    )
    .await
    .expect("finite graph must finish")
    .expect("drain");
    assert!(matches!(
        graph.dispose().await,
        Err(GraphError::Cleanup { .. })
    ));
    assert_eq!(
        graph.observed().resources[&resource].realization,
        ResourceRealization::CleanupRequired
    );
    assert!(graph.observed().resources[&resource].failure.is_some());
    graph.dispose().await.expect("explicit retry");
    assert_eq!(counter.load(Ordering::SeqCst), 2);
    assert_eq!(
        graph.observed().resources[&resource].realization,
        ResourceRealization::Released
    );
}
