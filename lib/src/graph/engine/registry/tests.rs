// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use super::*;
use crate::graph::*;
use async_trait::async_trait;

struct Idle(ComponentDescriptor);
#[async_trait]
impl Component for Idle {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0
    }
    crate::passive_component_lifecycle!();
}
#[async_trait]
impl Service for Idle {
    async fn run(&mut self) -> anyhow::Result<()> {
        std::future::pending().await
    }
}

fn graph() -> Graph {
    Graph::builder("registry")
        .service(
            ComponentName::try_new("component").unwrap(),
            Box::new(Idle(
                ComponentDescriptor::try_new(
                    ComponentId::from_uuid(uuid::Uuid::from_u128(1)),
                    vec![],
                )
                .unwrap(),
            )),
        )
        .build()
        .unwrap()
}

#[test]
#[ignore = "manual publication scaling measurement"]
#[allow(clippy::print_stdout)]
fn publication_status_scaling() {
    for count in [16, 1024, 4096] {
        let mut builder = Graph::builder("publication-scaling");
        for index in 0..count {
            builder = builder.service(
                ComponentName::try_new(format!("component-{index:05}")).unwrap(),
                Box::new(Idle(
                    ComponentDescriptor::try_new(
                        ComponentId::from_uuid(uuid::Uuid::from_u128(index + 1)),
                        vec![],
                    )
                    .unwrap(),
                )),
            );
        }
        let graph = builder.build().unwrap();
        let id = ComponentId::from_uuid(uuid::Uuid::from_u128(1));
        let began = std::time::Instant::now();
        for index in 0..128 {
            super::super::controller::update(&graph, |state| {
                let component = state.components.get_mut(&id).unwrap();
                component.operation = OperationEpoch(index);
                component.lifecycle = if index % 2 == 0 {
                    ComponentLifecycle::Running
                } else {
                    ComponentLifecycle::Stopped
                };
            });
        }
        println!(
            "publication nodes={count}, updates=128, elapsed_us={}",
            began.elapsed().as_micros()
        );
    }
}

#[test]
fn configuration_comparison_ignores_status_but_fences_changed_owners_and_values() {
    let graph = graph();
    let original = graph.registry.borrow().clone();
    let id = ComponentId::from_uuid(uuid::Uuid::from_u128(1));
    let mut status = (*original).clone();
    let observed = Arc::make_mut(&mut status.observed);
    let component = observed.components.get_mut(&id).unwrap();
    component.health = ComponentHealth::Healthy;
    component.started = true;
    component.operation = OperationEpoch(component.operation.0 + 1);
    assert!(original.same_configuration_as(&status));

    let mut definition = status.clone();
    Arc::make_mut(&mut definition.desired).revision =
        GraphRevision(original.desired.revision.0 + 1);
    assert!(!original.same_configuration_as(&definition));

    let mut values = status.clone();
    values.configurations.insert(
        id.clone(),
        CapturedComponentConfiguration::Available {
            values: serde_json::json!({"changed": true}),
        },
    );
    assert!(!original.same_configuration_as(&values));

    let mut replacement = status.clone();
    let component = Arc::make_mut(&mut replacement.observed)
        .components
        .get_mut(&id)
        .unwrap();
    component.generation = ComponentGeneration(component.generation.0 + 1);
    assert!(!original.same_configuration_as(&replacement));

    let mut restarted = status;
    Arc::make_mut(&mut restarted.observed).run_epoch += 1;
    assert!(!original.same_configuration_as(&restarted));
}

#[test]
fn status_publication_shares_metadata_reports_and_unchanged_observations() {
    let graph = graph();
    super::super::controller::update(&graph, |state| {
        state.deployment = Some(Arc::new(DeploymentReport {
            revision: state.revision,
            summary: OperationSummary::Completed,
            components: im::OrdMap::new(),
            resources: im::OrdMap::new(),
        }));
        state.startup = Some(Arc::new(StartReport {
            revision: state.revision,
            summary: OperationSummary::Completed,
            components: BTreeMap::new(),
        }));
    });
    let before = graph.registry.borrow().clone();
    let inspection = graph.inspector.snapshot();
    let id = crate::test_fixtures::component_id(1);
    super::super::controller::update(&graph, |state| {
        state.components.get_mut(&id).unwrap().health = ComponentHealth::Healthy;
    });
    let after = graph.registry.borrow().clone();
    assert_eq!(
        before.observed.components[&id].health,
        ComponentHealth::Unknown
    );
    assert_eq!(
        after.observed.components[&id].health,
        ComponentHealth::Healthy
    );
    assert!(Arc::ptr_eq(&before.desired, &after.desired));
    assert!(Arc::ptr_eq(
        &inspection.desired,
        &graph.inspector.snapshot().desired
    ));
    assert!(before.configurations.ptr_eq(&after.configurations));
    assert!(before.query_apis.ptr_eq(&after.query_apis));
    assert!(before
        .source_schema_readers
        .ptr_eq(&after.source_schema_readers));
    assert!(before.output_readers.ptr_eq(&after.output_readers));
    assert!(before.primary_ports.ptr_eq(&after.primary_ports));
    assert!(before.resources.ptr_eq(&after.resources));
    assert!(before
        .observed
        .relationships
        .ptr_eq(&after.observed.relationships));
    assert!(before.observed.resources.ptr_eq(&after.observed.resources));
    assert!(Arc::ptr_eq(
        before.observed.deployment.as_ref().unwrap(),
        after.observed.deployment.as_ref().unwrap(),
    ));
    assert!(Arc::ptr_eq(
        before.observed.startup.as_ref().unwrap(),
        after.observed.startup.as_ref().unwrap(),
    ));
}

#[tokio::test]
async fn component_waits_require_the_coherent_registry_publication() {
    for (started, unpublished_component) in [(false, true), (true, true), (true, false)] {
        let mut graph = graph();
        let observed = graph.observed.clone();
        let registry = graph.registry.clone();
        let run = graph.start().unwrap();
        let control = run.control();
        let id = crate::test_fixtures::component_id(1);
        let handle = control.component_handle_by_id(&id).unwrap();
        if unpublished_component {
            let mut prior = (*control.registry_snapshot().observed).clone();
            prior.components.remove(&id);
            publish_observed(&registry, Arc::new(prior));
        }
        observed.send_modify(|snapshot| {
            let component = Arc::make_mut(snapshot).components.get_mut(&id).unwrap();
            component.realization = RealizationState::Created;
            component.started = started;
        });
        let mut waiting = Box::pin(async {
            if started {
                handle.wait_started().await
            } else {
                handle.wait_created().await
            }
        });
        assert!(
            futures::poll!(&mut waiting).is_pending(),
            "a component observation must not precede its public read/configuration facets"
        );
        publish_observed(&registry, observed.borrow().clone());
        tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
            .await
            .unwrap()
            .unwrap();
        drop(run);
        graph.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn dropping_a_run_publishes_cleanup_observations_to_the_host_registry() {
    let mut graph = graph();
    let mut run = Box::pin(graph.start().unwrap());
    let control = run.control();
    tokio::select! {
        result = &mut run => panic!("idle graph ended: {result:?}"),
        report = control.startup_report() => assert_eq!(report.unwrap().summary, OperationSummary::Completed),
    }
    drop(run);
    assert_eq!(graph.state(), GraphState::CleanupRequired);
    assert!(Arc::ptr_eq(
        &control.registry_snapshot().observed,
        &control.observed()
    ));
    graph.shutdown().await.unwrap();
}

#[test]
fn registry_and_inspection_publications_do_not_keep_resource_instances_alive() {
    let id = ResourceId::try_new("resource").unwrap();
    let instance = Arc::new(123usize);
    let weak = Arc::downgrade(&instance);
    let mut graph = Graph::builder("registry")
        .declare_resource(ResourceSpecification {
            id: id.clone(),
            purpose: ResourcePurpose::Component,
            ownership: ResourceOwnership::Borrowed,
            binding: "resource".into(),
        })
        .unwrap()
        .provide_resource(
            id.clone(),
            ResourceHandle::new(ResourcePurpose::Component, instance),
        )
        .unwrap()
        .build()
        .unwrap();
    publish(&graph);
    let publication = graph.registry.borrow().clone();
    let inspection = graph.inspector();
    assert_eq!(
        *publication.resource(&id).unwrap().get::<usize>().unwrap(),
        123
    );
    graph.resource_handles.remove(&id);
    assert!(weak.upgrade().is_none());
    assert!(
        matches!(publication.resource(&id), Err(GraphError::StaleGeneration)),
        "never substitute a newer binding"
    );
    drop(graph);
    assert!(weak.upgrade().is_none());
    assert_eq!(inspection.snapshot().desired.id.as_ref(), "registry");
}
