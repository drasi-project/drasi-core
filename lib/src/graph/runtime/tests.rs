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

use super::*;
use crate::definition::InputEntry;
use crate::test_fixtures::creation::{BuilderFixtures, CoreFixtures};
use crate::test_fixtures::scripted::{self, handle};
use crate::Query;
use async_trait::async_trait;
use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_scripted_components::{Hook, Outcome, Scripts};
use std::time::Duration;

mod group_lifecycle;

mod lifecycle;

#[tokio::test]
async fn graph_registry_is_authoritative_for_owned_components() {
    let core = scripted::builder(&Scripts::new())
        .with_source("source", scripted::source(true))
        .with_component::<ContinuousQuery>()
        .with_continuous_model("query", query("source"))
        .with_reaction("reaction", scripted::reaction(&["query"], false))
        .build()
        .await
        .unwrap();
    let reaction = handle(&core, "reaction");
    let source_id = handle(&core, "source").id().clone();
    let query_id = handle(&core, "query").id().clone();
    let reaction_id = reaction.id().clone();
    for name in ["source", "query", "reaction"] {
        handle(&core, name).wait_created().await.unwrap();
    }
    let runtime = core.graph_runtime.as_ref();
    let desired = runtime.control().unwrap().desired_snapshot();
    assert!(desired
        .nodes
        .iter()
        .any(|node| node.descriptor.id() == &reaction_id));
    assert_eq!(
        desired.specifications[&query_id]
            .implementation
            .name
            .as_ref(),
        "drasi.continuous-model/query"
    );
    assert!(core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::Source
        ))
        .await
        .unwrap()
        .iter()
        .any(|entry| entry.id == source_id));
    let queries = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel,
        ))
        .await
        .unwrap();
    assert_eq!(queries.len(), 1);
    assert_eq!(queries[0].id, query_id);
    assert_eq!(queries[0].name, "query");
    assert_eq!(queries[0].state, crate::graph::LifecycleState::Stopped);
    let reactions = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::Reaction,
        ))
        .await
        .unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].id, reaction_id);
    assert_eq!(reactions[0].name, "reaction");
    assert_eq!(reactions[0].state, crate::graph::LifecycleState::Stopped);
    assert_eq!(core.component("source").await.unwrap().id, source_id);
    let query = core.component("query").await.unwrap();
    assert_eq!(query.id, query_id);
    assert_eq!(query.state, crate::graph::LifecycleState::Stopped);
    assert_eq!(core.component("reaction").await.unwrap().id, reaction_id);
    assert_ne!(query.role, crate::ComponentRole::Source);
    assert_eq!(
        producers(&core, &query_id),
        std::slice::from_ref(&source_id)
    );
    let metrics = core.component_metrics("query").await.unwrap();
    assert_eq!(metrics.inputs[0].from, "source");
    for name in ["source", "query", "reaction"] {
        let _lines = core
            .logs(crate::status::LogSelector::Component(name.into()))
            .await
            .unwrap();
    }
    let graph = core.graph().await.unwrap();
    assert!(graph.components.iter().any(|it| it.id == source_id));
    let connections: Vec<_> = graph.connections.iter().map(ToString::to_string).collect();
    assert!(connections.contains(&"source.out -> query.source: connected".to_owned()));
    core.start().await.unwrap();
    core.start_component("query").await.unwrap();
    core.start_component("reaction").await.unwrap();
    reaction.wait_started().await.unwrap();
    assert_eq!(producers(&core, &query_id), [source_id]);
    core.remove_settled("reaction").await.unwrap();
    core.remove_settled("query").await.unwrap();
    core.remove_settled("source").await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn public_operations_share_the_single_graph_runtime() {
    let core = scripted::builder(&Scripts::new())
        .with_source("source", scripted::source(true))
        .with_continuous_model("query", scripted::model(&["source"], false))
        .with_reaction("reaction", scripted::reaction(&["query"], false))
        .build()
        .await
        .unwrap();
    for name in ["source", "query", "reaction"] {
        handle(&core, name).wait_created().await.unwrap();
    }
    assert_eq!(
        core.graph_control()
            .unwrap()
            .inspector()
            .topology()
            .graph_id
            .as_ref(),
        "__drasi_lib_runtime__"
    );
    core.components(crate::status::ComponentFilter::role(
        crate::ComponentRole::Source,
    ))
    .await
    .unwrap();
    core.components(crate::status::ComponentFilter::role(
        crate::ComponentRole::ContinuousModel,
    ))
    .await
    .unwrap();
    core.components(crate::status::ComponentFilter::role(
        crate::ComponentRole::Reaction,
    ))
    .await
    .unwrap();
    core.component("source").await.unwrap();
    core.component("query").await.unwrap();
    core.component("reaction").await.unwrap();
    core.component_schema("source").await.unwrap();
    core.graph().await.unwrap();
    core.configuration().unwrap();
    let metrics = core.component_metrics("query").await.unwrap();
    assert_eq!(metrics.inputs[0].from, "source");
    let _lines = core
        .logs(crate::status::LogSelector::Component("source".into()))
        .await
        .unwrap();
    let _lines = core
        .logs(crate::status::LogSelector::Component("query".into()))
        .await
        .unwrap();
    let _lines = core
        .logs(crate::status::LogSelector::Component("reaction".into()))
        .await
        .unwrap();
    let _status = core.watch();
    core.start().await.unwrap();
    core.start_component("query").await.unwrap();
    core.graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .unwrap()
        .wait_started()
        .await
        .unwrap();
    core.start_component("reaction").await.unwrap();
    core.stop().await.unwrap();
    let unchanged = scripted::model(&["source"], false);
    core.update_component("query", |_| unchanged).await.unwrap();
    core.remove_settled("reaction").await.unwrap();
    core.remove_settled("query").await.unwrap();
    core.remove_settled("source").await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn a_cloned_instance_shares_its_query() {
    let core = scripted::builder(&Scripts::new())
        .with_source("source", scripted::source(true))
        .with_component::<ContinuousQuery>()
        .with_continuous_model("query", query("source"))
        .build()
        .await
        .unwrap();
    let query = handle(&core, "query");
    query.wait_created().await.unwrap();
    let clone = core.clone();
    let topology = clone.graph_control().unwrap().inspector().topology();
    assert_eq!(topology.graph_id.as_ref(), "__drasi_lib_runtime__");
    let shared = handle(&clone, "query");
    assert_eq!(shared.id(), query.id());
    assert_eq!(shared.generation(), query.generation());
    core.start().await.unwrap();
    clone.start_component("query").await.unwrap();
    assert!(query.observed().unwrap().started);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn graph_activation_policy_controls_default_startup_and_configuration_reads() {
    let scripts = Scripts::new();
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
        .with_continuous_model("query", scripted::model(&[], true))
        .build()
        .await
        .unwrap();
    for name in ["source", "query"] {
        handle(&core, name).wait_created().await.unwrap();
    }
    let mut current = core.configuration().unwrap();
    for component in &mut current.desired.topology.components {
        component.lifecycle.auto_start = false;
    }
    crate::test_fixtures::apply_desired(
        core.management().unwrap(),
        current.revision,
        "disable-auto-start".into(),
        current.desired,
    )
    .await
    .unwrap();
    let report = core.management().unwrap().reconcile().await.unwrap();
    assert!(report.applied, "{report:?}");
    assert!(report.error.is_none(), "{report:?}");
    core.start().await.unwrap();
    assert_eq!(scripts.script("source").count(Hook::Start), 0);
    assert!(!handle(&core, "query").observed().unwrap().started);
    let (_, entry) = core.component_entry("query").unwrap();
    assert_eq!(entry.auto_start, Some(false));
    let (_, entry) = core.component_entry("source").unwrap();
    assert_eq!(entry.auto_start, Some(false));
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn replacement_preserves_declared_autostart_without_starting_a_stopped_instance() {
    let scripts = Scripts::new();
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(false))
        .build()
        .await
        .unwrap();
    handle(&core, "source").wait_created().await.unwrap();
    core.remove_settled("source").await.unwrap();
    let source = scripted::add_source(&core, "source", true).await.unwrap();
    source.wait_created().await.unwrap();
    assert!(
        core.graph_control()
            .unwrap()
            .desired_snapshot()
            .lifecycle_policies[source.id()]
        .auto_start
    );
    let calls = scripts.script("source");
    assert_eq!(calls.count(Hook::Start), 0);
    core.start().await.unwrap();
    source.wait_started().await.unwrap();
    assert_eq!(calls.count(Hook::Start), 1);
    assert_eq!(calls.objects().len(), 2);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn subscriptions_are_declared_with_nodes_and_enforce_graph_removal_policy() {
    let core = scripted::builder(&Scripts::new()).build().await.unwrap();
    let query = scripted::add_model(&core, "query", &["later"], false)
        .await
        .unwrap();
    let control = core.graph_control().unwrap();
    let later = crate::ComponentName::try_new("later").unwrap();
    assert_waiting_for(&core, &query, &later).await;
    let (_, entry) = core.component_entry("query").unwrap();
    assert_eq!(entry.inputs, [InputEntry::Name("later".into())]);
    let unrelated = scripted::add_source(&core, "unrelated", true)
        .await
        .unwrap();
    unrelated.wait_created().await.unwrap();
    core.remove_settled("unrelated").await.unwrap();
    let source = scripted::add_source(&core, "later", true).await.unwrap();
    source.wait_created().await.unwrap();
    let status = core.management().unwrap().reconcile().await.unwrap();
    assert!(status.error.is_none(), "{status:?}");
    let query = control.component_handle_by_id(query.id()).unwrap();
    query.wait_created().await.unwrap();
    let source_id = source.id().clone();
    assert!(control.desired_snapshot().edges.iter().any(|edge| {
        edge.definition.from.component == source_id && &edge.definition.to.component == query.id()
    }));
    let exported = control
        .desired_snapshot()
        .select(GraphSelection::All)
        .unwrap();
    let imported = DesiredTopology::from_json(&exported.to_json().unwrap()).unwrap();
    assert!(imported.relationships.iter().any(|edge| {
        edge.definition.from.component == source_id && &edge.definition.to.component == query.id()
    }));
    assert!(control
        .preview(
            control.desired_snapshot().revision,
            vec![DesiredMutation::RemoveComponents {
                selection: GraphSelection::Exact(vec![source_id.clone()]),
                policy: RemovalPolicy::Reject,
            }],
        )
        .await
        .is_err());
    let closure = control
        .desired_snapshot()
        .select(GraphSelection::Dependencies(vec![query.id().clone()]))
        .unwrap();
    assert!(closure
        .components
        .iter()
        .any(|node| node.descriptor.id() == &source_id));
    let downstream = control
        .desired_snapshot()
        .select(GraphSelection::Dependents(vec![source_id.clone()]))
        .unwrap();
    assert!(downstream
        .components
        .iter()
        .any(|node| node.descriptor.id() == query.id()));
    let cascade = control
        .preview(
            control.desired_snapshot().revision,
            vec![DesiredMutation::RemoveComponents {
                selection: GraphSelection::Exact(vec![source_id.clone()]),
                policy: RemovalPolicy::Cascade,
            }],
        )
        .await
        .unwrap();
    assert!(cascade.removed().contains(query.id()));
    core.remove_settled("query").await.unwrap();
    core.remove_settled("later").await.unwrap();
    core.shutdown().await.result.unwrap();
}
fn builder() -> crate::DrasiLibBuilder {
    DrasiLib::builder().with_external_ids()
}
/// A Continuous Query that does not start by itself.
fn query(source: &str) -> Query {
    Query::cypher("MATCH (n:Person) RETURN n.name AS name")
        .bootstrap(crate::Bootstrap::None)
        .auto_start(false)
        .input(source)
}

/// The stores of the program that the queries of these tests name.
const DECLARED_STORES: &str = "version: 1
stateStores:
  primary: { kind: drasi.state-store/application }
  secondary: { kind: drasi.state-store/application }
";

/// The producers that the connections of a component come from.
fn producers(core: &DrasiLib, reader: &ComponentId) -> Vec<ComponentId> {
    let desired = core.graph_control().unwrap().desired_snapshot();
    let edges = desired.edges.iter().map(|edge| &edge.definition);
    edges
        .filter(|edge| &edge.to.component == reader)
        .map(|edge| edge.from.component.clone())
        .collect()
}

async fn component_handle(
    core: &DrasiLib,
    name: &crate::ComponentName,
    kind: &'static str,
) -> ComponentHandle {
    let handle = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(name)
        .unwrap();
    let runtime = core.graph_runtime.as_ref();
    let control = runtime.control().unwrap();
    runtime
        .component_observation_at(&control.registry_snapshot(), handle.id(), kind)
        .unwrap();
    handle
}

fn component_id_by_name(core: &DrasiLib, name: &str) -> ComponentId {
    core.graph_control()
        .unwrap()
        .component_handle_by_name(&ComponentName::try_new(name).unwrap())
        .unwrap()
        .id()
        .clone()
}

async fn assert_creation_failed(_core: &DrasiLib, handle: &ComponentHandle, message: &str) {
    tokio::time::timeout(Duration::from_secs(3), handle.wait_created())
        .await
        .expect("creation must complete with a failure")
        .expect_err("failed initialization must not be reported as ready");
    let observed = handle.observed().unwrap();
    assert_eq!(observed.realization, RealizationState::CreationFailed);
    let failure = format!("{:#}", observed.failure.as_ref().unwrap().cause);
    assert!(failure.contains(message), "{failure}");
}

async fn assert_waiting_for(
    core: &DrasiLib,
    handle: &ComponentHandle,
    dependency: &crate::ComponentName,
) {
    let mut changes = core.graph_control().unwrap().subscribe_registry();
    tokio::time::timeout(
        Duration::from_secs(3),
        changes.wait_for(|snapshot| {
            snapshot.observed.components.get(handle.id()).is_some_and(|node| {
                node.generation == handle.generation()
                    && (node.failure.is_some()
                        || node.waiting_for.iter().any(|waiting| {
                            matches!(waiting, DependencyWait::ComponentName { name } if name == dependency)
                        }))
            })
        }),
    )
    .await
    .expect("dependency observation must be published")
    .unwrap();
    let observed = handle.observed().unwrap();
    assert!(matches!(
        observed.realization,
        RealizationState::Pending | RealizationState::Blocked
    ));
    assert!(observed.failure.is_none(), "{observed:?}");
    assert!(
        observed.waiting_for.iter().any(|waiting| {
            matches!(waiting, DependencyWait::ComponentName { name } if name == dependency)
        }),
        "{observed:?}"
    );
}

#[tokio::test]
async fn a_failed_query_retains_its_declared_configuration() {
    let scripts = Scripts::new();
    let error = scripted::failure("this is not a query");
    scripts.script("invalid").fail_next(Hook::Initialize, error);
    let core = scripted::builder(&scripts).build().await.unwrap();
    let invalid = scripted::model(&[], false).edit(|entry| {
        entry.description = Some("a query that is never built".into());
    });
    core.add_continuous_model("invalid", invalid).await.unwrap();
    let name = ComponentName::try_new("invalid").unwrap();
    let handle = component_handle(&core, &name, "continuousModel").await;
    assert_creation_failed(&core, &handle, "this is not a query").await;
    let (_, entry) = core.component_entry("invalid").unwrap();
    assert_eq!(entry.kind, scripted::MODEL);
    assert_eq!(
        entry.description.as_deref(),
        Some("a query that is never built")
    );
    assert_eq!(
        core.component("invalid").await.unwrap().state,
        crate::graph::LifecycleState::CreationFailed
    );
    let runtime = core.graph_runtime.as_ref();
    let snapshot = runtime.control().unwrap().inspector().snapshot();
    assert_eq!(
        snapshot.desired.specifications[handle.id()]
            .implementation
            .name
            .as_ref(),
        scripted::MODEL
    );
    let independent = scripted::add_source(&core, "independent", false).await;
    independent.unwrap().wait_created().await.unwrap();
    core.remove_settled("invalid").await.unwrap();
    assert!(core.component_entry("invalid").is_err());
    assert!(matches!(
        handle.observed(),
        Err(GraphError::StaleGeneration)
    ));
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn query_validation_failures_remain_on_declared_nodes() {
    let invalid = [("syntax", "this is not a query"), ("other", "missing-backend")];
    let scripts = Scripts::new();
    let mut builder = scripted::builder(&scripts)
        .with_continuous_model("valid", scripted::model(&[], false))
        .with_continuous_model("dependency", scripted::model(&["missing-source"], false));
    for (name, message) in invalid {
        let error = scripted::failure(message);
        scripts.script(name).fail_next(Hook::Initialize, error);
        builder = builder.with_continuous_model(name, scripted::model(&[], false));
    }
    let core = builder
        .build()
        .await
        .expect("a failed creation does not fail the build of the instance");
    assert_waiting_for(
        &core,
        &handle(&core, "dependency"),
        &ComponentName::try_new("missing-source").unwrap(),
    )
    .await;
    for (name, message) in invalid {
        let component = handle(&core, name);
        assert_creation_failed(&core, &component, message).await;
        let (_, entry) = core.component_entry(name).unwrap();
        assert_eq!(entry.kind, scripted::MODEL);
        assert_eq!(entry.id.as_ref(), Some(component.id()));
        tokio::time::timeout(Duration::from_secs(3), core.remove_settled(name))
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "removing {name} stalled: {error}; node={:?}",
                    component.observed()
                )
            })
            .unwrap();
    }
    let valid = handle(&core, "valid");
    core.start().await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        valid.wait_created().await.unwrap();
        core.start_component("valid").await.unwrap();
        valid.wait_started().await.unwrap();
    })
    .await
    .unwrap_or_else(|error| {
        panic!(
            "valid query stalled: {error}; graph={:?}",
            core.graph_control().unwrap().observed()
        )
    });
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn query_constructor_validation_happens_after_declaration() {
    let scripts = Scripts::new();
    scripts
        .script("query")
        .fail_next(Hook::Initialize, scripted::failure("this is not a query"));
    let core = scripted::builder(&scripts).build().await.unwrap();
    let handle = scripted::add_model(&core, "query", &[], false)
        .await
        .unwrap();
    assert_creation_failed(&core, &handle, "this is not a query").await;
    assert_eq!(
        core.component("query").await.unwrap().state,
        crate::graph::LifecycleState::CreationFailed
    );
    core.remove_settled("query").await.unwrap();
    let replacement = scripted::add_model(&core, "query", &[], false)
        .await
        .unwrap();
    replacement.wait_created().await.unwrap();
    assert_ne!(handle.id(), replacement.id());
    assert!(matches!(
        handle.wait_created().await,
        Err(GraphError::StaleGeneration)
    ));
    core.start().await.unwrap();
    core.start_component("query").await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn missing_dependencies_wait_and_are_created_when_available() {
    let core = scripted::builder(&Scripts::new()).build().await.unwrap();
    let source_name = ComponentName::try_new("source").unwrap();
    let query = scripted::add_model(&core, "query", &["source"], false)
        .await
        .unwrap();
    assert_waiting_for(&core, &query, &source_name).await;
    let graph = core.graph().await.expect("the graph");
    assert!(graph.components.iter().all(|it| it.name != "source"));

    scripted::add_source(&core, "source", false)
        .await
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    let status = core.management().unwrap().reconcile().await.unwrap();
    assert!(status.error.is_none(), "{status:?}");
    let query = core
        .graph_control()
        .unwrap()
        .component_handle_by_id(query.id())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), query.wait_created())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        query.observed().unwrap().lifecycle,
        ComponentLifecycle::Stopped
    );
    scripted::add_model(&core, "missing-query", &[], false)
        .await
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    core.start().await.unwrap();
    core.start_component("missing-query").await.unwrap();
    let status = core.management().unwrap().reconcile().await.unwrap();
    assert!(status.error.is_none(), "{status:?}");
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn failed_initialization_requires_a_new_object_and_never_retries_in_a_loop() {
    let scripts = Scripts::new();
    let control = scripts.script("source");
    let core = scripted::builder(&scripts).build().await.unwrap();
    for call in 1..=2 {
        let error = scripted::failure("injected initialization failure");
        control.nth(Hook::Initialize, call, Outcome::Fail(error));
    }
    let handle = scripted::add_source(&core, "source", false).await.unwrap();
    assert_creation_failed(&core, &handle, "injected initialization failure").await;
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    assert_eq!(control.count(Hook::Initialize), 1);
    // A start is refused after a failed creation (P9).
    assert!(matches!(
        core.start_component("source").await,
        Err(crate::DrasiError::RequestRefused {
            state: crate::graph::LifecycleState::CreationFailed,
            ..
        })
    ));
    assert_eq!(control.count(Hook::Initialize), 1);
    // A retry request builds a new object: the failed one is not initialized again.
    let error = core.retry_component("source").await.unwrap_err();
    assert!(format!("{error:#}").contains("injected initialization failure"));
    assert_eq!(control.count(Hook::Initialize), 2);
    assert_eq!(control.objects().len(), 2);
    assert_eq!(control.count(Hook::Start), 0);
    core.remove_settled("source").await.unwrap();
    let fresh = scripted::add_source(&core, "source", false).await.unwrap();
    fresh.wait_created().await.unwrap();
    core.start().await.unwrap();
    fresh.start().await.unwrap();
    fresh.wait_started().await.unwrap();
    assert_ne!(handle.id(), fresh.id());
    assert_eq!(control.count(Hook::Initialize), 3);
    assert!(matches!(
        handle.wait_started().await,
        Err(GraphError::StaleGeneration)
    ));
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_initialization_does_not_block_addition_or_removal() {
    let scripts = Scripts::new();
    let control = scripts.script("pending");
    let gate = control.hold(Hook::Initialize);
    let core = scripted::builder(&scripts).build().await.unwrap();
    let handle = tokio::time::timeout(
        Duration::from_secs(3),
        scripted::add_source(&core, "pending", false),
    )
    .await
    .expect("addition must not wait for initialization")
    .unwrap();
    gate.entered().await.unwrap();
    let invalid = tokio::time::timeout(
        Duration::from_secs(3),
        scripted::declared(
            &core,
            "invalid-dependency",
            core.add_continuous_model(
                "invalid-dependency",
                scripted::model(&[], false)
                    .setting("inputs", ["a", "b"])
                    .edit(|entry| {
                        entry.inputs = serde_json::from_value(serde_json::json!([
                            { "from": "pending", "toPort": "a" },
                            { "from": "missing", "toPort": "b" },
                        ]))
                        .unwrap();
                    }),
            ),
        ),
    )
    .await
    .expect("a pending initializer must not block accepting another definition")
    .unwrap();
    assert_waiting_for(
        &core,
        &invalid,
        &drasi_core_types::ComponentName::try_new("missing").expect("fixture component name"),
    )
    .await;
    // The pending initializer keeps the graph from settling: wait for the
    // removed component only.
    core.remove_gone("invalid-dependency").await.unwrap();
    let independent = tokio::time::timeout(
        Duration::from_secs(3),
        scripted::add_source(&core, "independent", false),
    )
    .await
    .expect("one initializer must not hold a global addition lock")
    .unwrap();
    independent.wait_created().await.unwrap();
    assert_eq!(scripts.script("independent").count(Hook::Initialize), 1);
    tokio::time::timeout(Duration::from_secs(3), core.remove_gone("pending"))
        .await
        .expect("removal must cancel the pending initializer")
        .unwrap();
    assert!(matches!(
        handle.wait_created().await,
        Err(GraphError::StaleGeneration)
    ));
    assert_eq!(control.count(Hook::Stop), 0);
    assert_eq!(scripted::erased(&control), 1);
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_wait_does_not_cancel_controller_owned_creation() {
    let scripts = Scripts::new();
    let control = scripts.script("source");
    let gate = control.hold(Hook::Initialize);
    let core = scripted::builder(&scripts).build().await.unwrap();
    let handle = scripted::add_source(&core, "source", false).await.unwrap();
    let wait = tokio::spawn({
        let handle = handle.clone();
        async move { handle.wait_created().await }
    });
    gate.entered().await.unwrap();
    wait.abort();
    assert!(wait.await.unwrap_err().is_cancelled());
    gate.release();
    handle.wait_created().await.unwrap();
    core.start().await.unwrap();
    handle.start().await.unwrap();
    handle.wait_started().await.unwrap();
    assert_eq!(control.count(Hook::Initialize), 1);
    assert_eq!(control.count(Hook::Start), 1);
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instance_stop_cancels_pending_auto_start_and_a_new_object_can_restart() {
    let scripts = Scripts::new();
    let control = scripts.script("source");
    let gate = control.hold(Hook::Initialize);
    let core = scripted::builder(&scripts).build().await.unwrap();
    core.start().await.unwrap();
    let handle = scripted::add_source(&core, "source", true).await.unwrap();
    gate.entered().await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), core.stop())
        .await
        .expect("instance stop must cancel a pending initializer")
        .unwrap();
    assert!(handle.wait_created().await.is_err());
    assert!(!handle.observed().unwrap().started);
    assert_eq!(control.count(Hook::Start), 0);
    assert_eq!(control.count(Hook::Initialize), 1);
    core.remove_settled("source").await.unwrap();
    let fresh = scripted::add_source(&core, "source", true).await.unwrap();
    fresh.wait_created().await.unwrap();
    core.start().await.unwrap();
    fresh.wait_started().await.unwrap();
    assert_ne!(fresh.id(), handle.id());
    // The one start is of the new object.
    let objects = control.objects();
    let starts: Vec<_> = control
        .hooks()
        .into_iter()
        .filter(|(hook, _)| *hook == Hook::Start)
        .collect();
    assert_eq!(starts, [(Hook::Start, objects[1])]);
    assert!(matches!(
        handle.wait_started().await,
        Err(GraphError::StaleGeneration)
    ));
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_cancels_pending_creation_and_fences_existing_waiters() {
    let scripts = Scripts::new();
    let control = scripts.script("source");
    let gate = control.hold(Hook::Initialize);
    let core = scripted::builder(&scripts).build().await.unwrap();
    let old = scripted::add_source(&core, "source", true).await.unwrap();
    let old_owned = core
        .graph_control()
        .unwrap()
        .management_control()
        .component_handle_by_id(old.id())
        .unwrap();
    gate.entered().await.unwrap();
    let wait = tokio::spawn({
        let old = old.clone();
        async move { old.wait_created().await }
    });
    tokio::time::timeout(Duration::from_secs(3), core.remove_component("source"))
        .await
        .unwrap_or_else(|error| {
            panic!(
            "retirement must cancel the obsolete initializer: {error}; node={:?}; accepted={:?}",
            old.observed(),
            core.configuration()
        )
        })
        .unwrap();
    let replacement = scripted::add_source(&core, "source", true).await.unwrap();
    let wait_error = wait.await.unwrap().unwrap_err();
    assert!(matches!(
        wait_error.underlying(),
        GraphError::Cancelled | GraphError::StaleGeneration
    ));
    assert!(matches!(
        old.start().await,
        Err(GraphError::StaleGeneration)
    ));
    assert!(matches!(
        old_owned
            .rename(ComponentName::try_new("another").unwrap())
            .await,
        Err(GraphError::StaleGeneration)
    ));
    let current = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        "source",
    )
    .await;
    assert_eq!(current.id(), replacement.id());
    assert_ne!(old.id(), current.id());
    current.wait_created().await.unwrap();
    assert_eq!(control.count(Hook::Start), 0);
    core.start().await.unwrap();
    current.start().await.unwrap();
    // The one start is of the new object.
    let objects = control.objects();
    assert_eq!(objects.len(), 2);
    assert_eq!(control.count(Hook::Start), 1);
    assert!(control.hooks().contains(&(Hook::Start, objects[1])));
    core.remove_settled("source").await.unwrap();
    let readded = scripted::add_source(&core, "source", false).await.unwrap();
    readded.wait_created().await.unwrap();
    assert_ne!(current.id(), readded.id());
    assert!(matches!(
        current.observed(),
        Err(GraphError::StaleGeneration)
    ));
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn duplicate_additions_are_rejected_without_replacing_the_declared_node() {
    let scripts = Scripts::new();
    let core = scripted::builder(&scripts).build().await.unwrap();
    let query = scripted::add_model(&core, "query", &[], false)
        .await
        .unwrap();
    query.wait_created().await.unwrap();
    let runtime = core.graph_runtime.as_ref();
    let revision = runtime
        .control()
        .unwrap()
        .inspector()
        .snapshot()
        .desired
        .revision;
    assert!(scripted::add_model(&core, "query", &[], false)
        .await
        .is_err());
    assert!(scripted::add_source(&core, "query", false).await.is_err());
    assert_eq!(scripts.script("query").count(Hook::Initialize), 1);
    assert_eq!(
        runtime
            .control()
            .unwrap()
            .inspector()
            .snapshot()
            .desired
            .revision,
        revision
    );
    assert_eq!(
        component_handle(
            &core,
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            "continuousModel"
        )
        .await
        .generation(),
        query.generation()
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn rejected_query_errors_retain_graph_owned_cleanup() {
    let core = scripted::builder(&Scripts::new()).build().await.unwrap();
    let existing = scripted::add_source(&core, "taken", false).await.unwrap();
    existing.wait_created().await.unwrap();
    let query = scripted::add_model(&core, "taken", &[], false)
        .await
        .unwrap_err();
    assert!(
        matches!(&query, crate::DrasiError::NameTaken { name } if name == "taken"),
        "{query:#}"
    );
    assert_eq!(&component_id_by_name(&core, "taken"), existing.id());
    assert!(core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel
        ))
        .await
        .unwrap()
        .is_empty());
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn configured_state_stores_are_borrowed_resources_with_the_original_handles() {
    let primary: Arc<dyn drasi_core::graph::StateStore> = Arc::new(DeferredPersistentProvider);
    let secondary: Arc<dyn drasi_core::graph::StateStore> = Arc::new(DeferredPersistentProvider);
    let core = builder()
        .with_state_store("primary", primary.clone())
        .with_state_store("archive / secondary", secondary.clone())
        .build()
        .await
        .unwrap();
    let control = core.graph_control().unwrap();
    let snapshot = control.inspector().snapshot();
    let publication = control.registry_snapshot();
    for (name, given) in [("primary", primary), ("archive / secondary", secondary)] {
        let encoded: String = name.bytes().map(|byte| format!("{byte:02x}")).collect();
        let id = ResourceId::try_new(format!("instance.index/{encoded}")).unwrap();
        let declaration = &snapshot.desired.resources[&id];
        assert_eq!(declaration.purpose, ResourcePurpose::StateStore);
        assert_eq!(declaration.ownership, ResourceOwnership::Borrowed);
        assert_eq!(declaration.binding.as_ref(), id.as_str());
        assert_eq!(
            snapshot.observed.resources[&id].realization,
            ResourceRealization::Created
        );
        let bound = publication.resource(&id).unwrap();
        let bound = bound
            .get::<crate::graph::QueryStateStoreResource>()
            .unwrap();
        assert!(Arc::ptr_eq(&bound.0, &given));
    }
    assert_eq!(
        snapshot
            .desired
            .resources
            .values()
            .filter(|resource| resource.purpose == ResourcePurpose::StateStore
                && resource.id.as_str().starts_with("instance.index/"))
            .count(),
        2
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn index_aliases_share_one_node_and_query_dependencies_follow_reconfiguration() {
    let files = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [primary, secondary] =
        files
            .each_ref()
            .map(|files| -> Arc<dyn drasi_core::graph::StateStore> {
                crate::test_fixtures::rocks_provider(files.path())
            });
    let core = scripted::builder(&Scripts::new())
        .with_component::<ContinuousQuery>()
        .with_source("source", scripted::source(true))
        .with_definition_yaml(DECLARED_STORES)
        .with_state_store("primary", primary.clone())
        .with_state_store("alias", primary.clone())
        .with_state_store("secondary", secondary)
        .with_continuous_model("query", query("source").state_store("primary"))
        .build()
        .await
        .unwrap();
    let query_id = handle(&core, "query").id().clone();
    handle(&core, "query").wait_created().await.unwrap();
    let control = core.graph_control().unwrap();
    let alias_id = index_resource_id("alias").unwrap();
    let [primary_id, secondary_id] = ["primary", "secondary"]
        .map(|name| ResourceId::try_new(format!("state-store/{name}")).unwrap());
    let publication = control.registry_snapshot();
    assert_eq!(
        publication
            .desired
            .resources
            .values()
            .filter(|resource| resource.purpose == ResourcePurpose::StateStore
                && resource.id.as_str().starts_with("instance.index/"))
            .count(),
        2
    );
    let bound = publication
        .resource(&alias_id)
        .unwrap()
        .get::<crate::graph::QueryStateStoreResource>()
        .unwrap();
    assert!(Arc::ptr_eq(&bound.0, &primary));
    assert_eq!(
        publication.desired.specifications[&query_id].dependencies["state"],
        vec![primary_id.clone()]
    );
    assert!(control
        .preview(
            control.desired_snapshot().revision,
            vec![DesiredMutation::RemoveResource {
                resource: primary_id.clone(),
                policy: RemovalPolicy::Reject
            }]
        )
        .await
        .is_err());
    // Moving the query to another store is a state change: the query is
    // built again over the new store, with its data reset (7.3).
    let replacement = query("source").state_store("secondary");
    let accepted = core
        .update_component("query", |_| replacement.into())
        .await
        .unwrap();
    core.settled(accepted.revision).await.unwrap();
    let desired = control.desired_snapshot();
    assert_eq!(
        desired.specifications[&query_id].dependencies["state"],
        vec![secondary_id]
    );
    // Nothing uses the first store, so the graph does not have it any more.
    assert!(!desired
        .resources
        .values()
        .any(|resource| resource.id == primary_id));
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn inventory_includes_all_scopes_without_aliasing_names_or_retaining_removed_queries() {
    let independent_query_id = crate::test_fixtures::component_id(46);
    let extra_id = "lib-query/7175657279";
    let plugin = PluginIdentity {
        id: "known-source-plugin".into(),
        version: "1.2.3".into(),
    };
    let independent_core = scripted::builder(&Scripts::of(extra_id))
        .with_external_ids()
        .build()
        .await
        .unwrap();
    let extra = scripted::source(false).edit(|entry| entry.id = Some(independent_query_id.clone()));
    independent_core.add_source("query", extra).await.unwrap();
    independent_core
        .graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    let files = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    // The source of the plugin stays alone; the query reads a scripted one.
    let scripts = Scripts::new();
    let core = scripted::builder(&scripts)
        .with_external_ids()
        .with_component::<ContinuousQuery>()
        .with_definition_yaml(DECLARED_STORES)
        .with_state_store(
            "primary",
            crate::test_fixtures::rocks_provider(files[0].path()),
        )
        .with_state_store(
            "secondary",
            crate::test_fixtures::rocks_provider(files[1].path()),
        )
        .with_source("input", scripted::source(true))
        .with_continuous_model("query", query("input").state_store("primary"))
        .with_continuous_model("unresolved", query("missing").state_store("primary"))
        .with_source("source", scripted::source(false))
        .build()
        .await
        .unwrap();
    let handle = handle(&core, "query");
    handle.wait_created().await.unwrap();
    let query_id = handle.id().clone();
    assert_waiting_for(
        &core,
        &core
            .graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("unresolved")
                    .expect("fixture component name"),
            )
            .unwrap(),
        &drasi_core_types::ComponentName::try_new("missing").expect("fixture component name"),
    )
    .await;
    let control = core.graph_control().unwrap();
    let source = scripted::handle(&core, "source");
    let mut observed = control.inspector().subscribe();
    let before = observed.borrow_and_update().desired.revision;
    control
        .observe_plugin(source.id(), source.generation(), plugin.clone())
        .unwrap();
    observed
        .wait_for(|graph| graph.desired.revision > before)
        .await
        .unwrap();
    let inventory = control.inspector().topology();
    let independent = independent_core
        .graph_control()
        .unwrap()
        .inspector()
        .topology();
    assert_ne!(core.settings().id, independent_core.settings().id);
    assert_eq!(inventory.graph_id.as_ref(), "__drasi_lib_runtime__");
    assert_eq!(independent.graph_id.as_ref(), "__drasi_lib_runtime__");
    assert!(independent
        .nodes
        .contains_key(&GraphEntityId::Component(independent_query_id.clone())));
    assert!(!inventory
        .nodes
        .contains_key(&GraphEntityId::Component(independent_query_id.clone())));
    assert_eq!(
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("query").expect("fixture component name")
            )
            .unwrap()
            .generation(),
        handle.generation()
    );
    assert!(inventory
        .nodes
        .contains_key(&GraphEntityId::Component(query_id.clone())));
    assert!(inventory
        .links
        .iter()
        .any(|link| link.kind == GraphEntityLinkKind::DependsOnData));
    assert!(inventory
        .nodes
        .contains_key(&GraphEntityId::Component(component_id_by_name(
            &core,
            "unresolved"
        ))));
    let GraphEntity::Plugin(from_plugin) = &inventory.nodes[&GraphEntityId::Plugin(plugin)] else {
        panic!("expected the plugin");
    };
    assert_eq!(
        from_plugin.dependent_components,
        std::collections::BTreeSet::from([component_id_by_name(&core, "source")])
    );
    assert_eq!(
        control.desired_snapshot().specifications[&query_id].dependencies["state"],
        vec![ResourceId::try_new("state-store/primary").unwrap()]
    );
    assert!(inventory.links.iter().all(|link| link.from != link.to));
    // This inventory fixture retains processing state when withdrawing its definition.
    core.remove_settled(&crate::test_fixtures::name_of(&core, &query_id).await)
        .await
        .unwrap();
    let after = control.inspector().topology();
    assert_eq!(after.graph_id, inventory.graph_id);
    assert!(!after
        .nodes
        .contains_key(&GraphEntityId::Component(query_id.clone())));
    assert!(independent_core
        .graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name")
        )
        .unwrap()
        .observed()
        .is_ok());
    let gone = GraphEntityId::Component(query_id.clone());
    assert!(!after
        .links
        .iter()
        .any(|link| link.from == gone || link.to == gone));
    assert!(
        inventory
            .nodes
            .contains_key(&GraphEntityId::Component(query_id)),
        "earlier snapshots remain immutable"
    );
    core.shutdown().await.result.unwrap();
    independent_core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn instance_root_identity_is_rejected_by_admission_with_cleanup_ownership() {
    let id = ComponentId::generate();
    let scripts = Scripts::of(id.as_str());
    let core = scripted::builder(&scripts)
        .with_external_ids()
        .build()
        .await
        .unwrap();
    let entry = scripted::source(false).edit(|entry| entry.id = Some(id.clone()));
    let error = core.add_source("source", entry).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("instance identity is reserved"),
        "{error:#}"
    );
    assert!(core.component("source").await.is_err());
    assert!(core
        .graph_control()
        .unwrap()
        .inspector()
        .snapshot()
        .observed
        .components
        .values()
        .all(|component| component.failure.is_none()));
    core.shutdown().await.result.unwrap();
    // No object was made of it.
    assert!(scripts.script("source").calls().is_empty());
}

#[tokio::test]
async fn auto_start_is_requested_only_for_a_running_instance_and_failures_stay_on_nodes() {
    let scripts = Scripts::new();
    let control = scripts.script("source");
    let core = scripted::builder(&scripts).build().await.unwrap();
    let source = scripted::add_source(&core, "source", true).await.unwrap();
    source.wait_created().await.unwrap();
    assert_eq!(control.count(Hook::Start), 0);
    let runtime = core.graph_runtime.as_ref();
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    let snapshot = runtime.control().unwrap().inspector().snapshot();
    assert!(snapshot.desired.lifecycle_policies[source.id()].auto_start);
    core.start().await.unwrap();
    source.wait_started().await.unwrap();
    assert_eq!(control.count(Hook::Start), 1);
    scripts
        .script("bad")
        .fail_next(Hook::Start, scripted::failure("injected start failure"));
    scripted::add_source(&core, "bad", true).await.unwrap();
    let bad = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("bad").expect("fixture component name"),
        "source",
    )
    .await;
    bad.wait_created().await.unwrap();
    assert!(bad.wait_started().await.is_err());
    scripted::wait_state(&core, "bad", crate::graph::LifecycleState::Failed).await;
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn components_share_instance_lifecycle_without_starting_manual_components() {
    let scripts = Scripts::new();
    let core = scripted::builder(&scripts).build().await.unwrap();
    let mut counts = Vec::new();
    for (name, auto_start) in [("automatic", true), ("manual", false)] {
        let handle = scripted::add_source(&core, name, auto_start).await.unwrap();
        handle.wait_created().await.unwrap();
        let calls = scripts.script(name);
        assert_eq!(calls.count(Hook::Start), 0);
        counts.push((handle, calls));
    }
    for expected in 1..=2 {
        core.start().await.unwrap();
        counts[0].0.wait_started().await.unwrap();
        assert_eq!(counts[0].1.count(Hook::Start), expected);
        assert_eq!(counts[1].1.count(Hook::Start), 0);
        core.stop().await.unwrap();
        assert_eq!(counts[0].1.count(Hook::Stop), expected);
        assert_eq!(counts[1].1.count(Hook::Stop), 0);
    }
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn startup_starts_an_unconnected_source_and_reports_only_real_failures() {
    let scripts = Scripts::new();
    let core = scripted::builder(&scripts)
        .with_source("unstarted", scripted::source(false))
        .build()
        .await
        .unwrap();
    let runtime = core.graph_runtime.as_ref();
    scripts.script("plugin-failed").fail_next(
        Hook::Initialize,
        scripted::failure("injected creation failure"),
    );
    for name in ["plugin-ready", "plugin-failed"] {
        scripted::add_source(&core, name, true).await.unwrap();
    }
    let unconnected = scripted::add_source(&core, "plugin-unconnected", true)
        .await
        .unwrap();
    let error = tokio::time::timeout(
        Duration::from_secs(3),
        runtime.start_graph_components(false),
    )
    .await
    .expect("an unused output or a failed sibling must not leave startup waiting")
    .unwrap_err();
    let message = format!("{error:#}");
    assert!(!message.contains("plugin-unconnected"), "{message}");
    assert!(message.contains("injected creation failure"), "{message}");
    let failures = error
        .downcast_ref::<crate::error::OperationFailures>()
        .unwrap();
    assert_eq!(failures.failures().len(), 1);
    assert!(failures.failures().iter().any(|error| error
        .chain()
        .any(|cause| cause.downcast_ref::<LifecycleError>().is_some())));
    let observed = unconnected.observed().unwrap();
    assert_eq!(observed.realization, RealizationState::Created);
    assert!(
        observed.started && observed.waiting_for.is_empty(),
        "{observed:?}"
    );
    assert_eq!(scripts.script("plugin-ready").count(Hook::Start), 1);
    assert_eq!(scripts.script("unstarted").count(Hook::Start), 0);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn default_builder_is_and_preserves_public_result_signatures() {
    let scripts = Scripts::new();
    let core = scripted::builder(&scripts).build().await.unwrap();
    scripted::add_source(&core, "added-by-default", false)
        .await
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    assert_eq!(
        scripts.script("added-by-default").count(Hook::Initialize),
        1
    );
    for call in 1..=2 {
        let error = scripted::failure("this is not a query");
        let invalid = scripts.script("invalid");
        invalid.nth(Hook::Initialize, call, Outcome::Fail(error));
    }
    let result = scripted::add_model(&core, "invalid", &[], false)
        .await
        .map(|_| ());
    result.unwrap();
    assert!(core.start_component("invalid").await.is_err());
    core.remove_settled("invalid").await.unwrap();
    let missing = scripted::add_model(&core, "missing", &["source"], false)
        .await
        .unwrap();
    assert_waiting_for(
        &core,
        &missing,
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .await;
    core.remove_settled("missing").await.unwrap();
    assert!(core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel
        ))
        .await
        .unwrap()
        .is_empty());
    scripted::add_source(&core, "source", false)
        .await
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    scripted::add_model(&core, "query", &["source"], false)
        .await
        .unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn transient_start_failure_can_be_retried_without_replacing_the_source() {
    let scripts = Scripts::new();
    let control = scripts.script("source");
    control.fail_next(Hook::Start, scripted::failure("injected start failure"));
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(false))
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    assert!(core.start_component("source").await.is_err());
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Failed
    );
    core.start_component("source").await.unwrap();
    assert_eq!(control.count(Hook::Start), 2);
    assert_eq!(control.objects().len(), 1);
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Running
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_interrupts_a_pending_component_start() {
    let scripts = Scripts::new();
    let gate = scripts.script("source").hold(Hook::Start);
    let core = Arc::new(
        scripted::builder(&scripts)
            .with_source("source", scripted::source(false))
            .build()
            .await
            .unwrap(),
    );
    core.start().await.unwrap();
    let start = tokio::spawn({
        let core = core.clone();
        async move { core.start_component("source").await }
    });
    gate.entered().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), core.stop_component("source"))
        .await
        .expect("stop must reach the controller while start is pending")
        .unwrap();
    assert!(start.await.unwrap().is_err());
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_component_stops_queue_behind_an_in_flight_stop() {
    let scripts = Scripts::new();
    let [first_control, second_control, third_control] =
        ["first", "second", "third"].map(|name| scripts.script(name));
    let core = Arc::new(
        scripted::builder(&scripts)
            .with_source("first", scripted::source(false))
            .with_source("second", scripted::source(false))
            .with_source("third", scripted::source(false))
            .build()
            .await
            .unwrap(),
    );
    core.start().await.unwrap();
    for id in ["first", "second", "third"] {
        core.start_component(id).await.unwrap();
    }
    let gate = first_control.hold(Hook::Stop);
    let first_stop = tokio::spawn({
        let core = core.clone();
        async move { core.stop_component("first").await }
    });
    gate.entered().await.unwrap();

    // Only overlapping requests queue; unrelated components remain serviceable.
    let first_handle = handle(&core, "first");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), first_handle.stop())
            .await
            .is_err(),
        "a same-component stop waits for the existing cleanup owner"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), first_handle.start())
            .await
            .is_err(),
        "an abandoned queued start must not revive the stopped component later"
    );
    let second_stop = tokio::spawn({
        let first_handle = first_handle.clone();
        async move { first_handle.stop().await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !second_stop.is_finished(),
        "the second stop must queue, not fail"
    );
    assert_eq!(second_control.count(Hook::Stop), 0);
    assert_eq!(first_control.count(Hook::Stop), 1);
    tokio::time::timeout(Duration::from_secs(2), core.stop_component("second"))
        .await
        .expect("an unrelated component must stop while the first cleanup is pending")
        .unwrap();

    gate.release();
    first_stop.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(5), second_stop)
        .await
        .expect("the queued stop runs once the in-flight stop completes")
        .unwrap()
        .unwrap();
    for (id, status) in [
        ("first", crate::graph::LifecycleState::Stopped),
        ("second", crate::graph::LifecycleState::Stopped),
        ("third", crate::graph::LifecycleState::Running),
    ] {
        assert_eq!(core.component(id).await.unwrap().state, status, "{id}");
    }
    assert_eq!(first_control.count(Hook::Start), 1);
    assert_eq!(first_control.count(Hook::Stop), 1);
    assert_eq!(second_control.count(Hook::Stop), 1);
    assert_eq!(third_control.count(Hook::Stop), 0);
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn component_starts_queue_and_a_later_stop_supersedes_a_queued_start() {
    let scripts = Scripts::new();
    let [hung_control, superseded_control, queued_control] =
        ["hung", "superseded", "queued"].map(|name| scripts.script(name));
    let gate = hung_control.hold(Hook::Start);
    let core = Arc::new(
        scripted::builder(&scripts)
            .with_source("hung", scripted::source(false))
            .with_source("superseded", scripted::source(false))
            .with_source("queued", scripted::source(false))
            .build()
            .await
            .unwrap(),
    );
    core.start().await.unwrap();
    let start = |id: &'static str| {
        let core = core.clone();
        tokio::spawn(async move { core.start_component(id).await })
    };
    let hung_start = start("hung");
    gate.entered().await.unwrap();
    let hung_handle = handle(&core, "hung");
    let superseded_start = tokio::spawn({
        let hung_handle = hung_handle.clone();
        async move { hung_handle.start().await }
    });
    let queued_start = start("queued");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !superseded_start.is_finished(),
        "a same-component start must queue, not fail"
    );
    tokio::time::timeout(Duration::from_secs(2), queued_start)
        .await
        .expect("an unrelated start must progress independently")
        .unwrap()
        .unwrap();

    // A stop of a component that rests in Stopped is refused.
    let refused = core.stop_component("superseded").await;
    assert!(
        matches!(
            refused,
            Err(crate::DrasiError::RequestRefused {
                state: crate::graph::LifecycleState::Stopped,
                ..
            })
        ),
        "{refused:?}"
    );
    handle(&core, "superseded").stop().await.unwrap();
    // A stop that reaches the controller supersedes the queued start without
    // waiting for the hung one.
    tokio::time::timeout(Duration::from_secs(2), hung_handle.stop())
        .await
        .expect("a stop is not queued behind an in-flight start")
        .unwrap();
    let error = superseded_start.await.unwrap().unwrap_err();
    assert!(
        format!("{error:#}").contains("superseded by a later stop"),
        "{error:#}"
    );
    assert_eq!(superseded_control.count(Hook::Start), 0);
    assert_eq!(hung_control.count(Hook::Start), 1);
    assert_eq!(hung_control.count(Hook::Stop), 1);
    assert!(hung_start.await.unwrap().is_err());
    for (id, status) in [
        ("hung", crate::graph::LifecycleState::Stopped),
        ("superseded", crate::graph::LifecycleState::Stopped),
        ("queued", crate::graph::LifecycleState::Running),
    ] {
        assert_eq!(core.component(id).await.unwrap().state, status, "{id}");
    }
    assert_eq!(queued_control.count(Hook::Start), 1);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn recreated_subscribers_release_the_retired_source_and_query_dependencies() {
    let core = scripted::builder(&Scripts::new())
        .with_source("a", scripted::source(false))
        .with_source("b", scripted::source(false))
        .with_continuous_model("q1", scripted::model(&["a"], false))
        .with_continuous_model("q2", scripted::model(&["b"], false))
        .with_reaction("reaction", scripted::reaction(&["q1"], false))
        .build()
        .await
        .unwrap();
    let old_reaction = component_id_by_name(&core, "reaction");
    let old_q1 = component_id_by_name(&core, "q1");
    core.remove_settled("reaction").await.unwrap();
    core.remove_settled("q1").await.unwrap();
    let q1 = scripted::add_model(&core, "q1", &["b"], false)
        .await
        .unwrap();
    q1.wait_created().await.unwrap();
    assert_ne!(q1.id(), &old_q1);
    core.remove_settled("a").await.unwrap();
    let reaction = scripted::add_reaction(&core, "reaction", &["q2"], false)
        .await
        .unwrap();
    reaction.wait_created().await.unwrap();
    assert_ne!(reaction.id(), &old_reaction);
    core.remove_settled("q1").await.unwrap();
    scripted::add_source(&core, "a", false).await.unwrap();
    scripted::add_model(&core, "q1", &["a"], false)
        .await
        .unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn committed_creation_failure_remains_addressable_for_awaited_cleanup() {
    let scripts = Scripts::new();
    let control = scripts.script("source");
    control.fail_next(
        Hook::Initialize,
        scripted::failure("injected initialization failure"),
    );
    let core = scripted::builder(&scripts).build().await.unwrap();
    scripted::add_source(&core, "source", false).await.unwrap();
    let handle = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        "source",
    )
    .await;
    assert_creation_failed(&core, &handle, "injected initialization failure").await;
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::CreationFailed
    );
    // A disposed failed object cannot erase owned state; removal releases it.
    core.remove_settled("source").await.unwrap();
    assert!(handle.observed().is_err());
    assert_eq!(control.count(Hook::Stop), 0);
    assert_eq!(scripted::erased(&control), 0);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn failed_retirement_retains_the_actual_owner_for_deprovisioning() {
    let scripts = Scripts::new();
    let control = scripts.script("source");
    control.fail_next(Hook::Start, scripted::failure("injected start failure"));
    // The stop after the failure of the start, and the stop of the removal.
    for call in 1..=2 {
        let error = scripted::failure("injected stop failure");
        control.nth(Hook::Stop, call, Outcome::Fail(error));
    }
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(false))
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    assert!(core.start_component("source").await.is_err());
    // The removal waits for a `stop` that only a request calls again, and that is told at the
    // component: it is no error of the change (P12, P13).
    let removed = core.remove_component("source").await.unwrap();
    let settled = core.settled(removed.revision).await.unwrap();
    assert!(
        format!("{:?}", settled.needs_fixing).contains("injected stop failure"),
        "{settled:?}"
    );
    assert_eq!(control.count(Hook::Stop), 1);
    assert_eq!(scripted::erased(&control), 0);
    // A new component with its name is accepted, and waits until this one has left (T3).
    let added = core.add_source("source", scripted::source(false)).await;
    let added = added.unwrap();
    let settled = core.settled(added.revision).await.unwrap();
    assert!(
        format!("{:?}", settled.needs_fixing).contains("injected stop failure"),
        "{settled:?}"
    );
    assert_eq!(control.objects().len(), 1);
    assert_eq!(control.count(Hook::Initialize), 1);
    let error = core.retry_component("source").await.unwrap_err();
    assert!(
        format!("{error:#}").contains("injected stop failure"),
        "{error:#}"
    );
    assert_eq!(control.count(Hook::Stop), 2);
    assert_eq!(scripted::erased(&control), 0);
    assert_eq!(control.objects().len(), 1);
    core.retry_component("source").await.unwrap();
    assert_eq!(scripted::erased(&control), 1);
    core.settled(added.revision).await.unwrap();
    assert_eq!(control.objects().len(), 2);
    assert_eq!(control.count(Hook::Initialize), 2);
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    assert_eq!(scripted::erased(&control), 1);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn cancelled_replacement_caller_still_selects_the_committed_instance() {
    let scripts = Scripts::new();
    let control = scripts.script("source");
    let core = Arc::new(
        scripted::builder(&scripts)
            .with_source("source", scripted::source(false))
            .build()
            .await
            .unwrap(),
    );
    let old_handle = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        "source",
    )
    .await;
    old_handle.wait_created().await.unwrap();
    let gate = control.hold(Hook::Initialize);
    let update = tokio::spawn({
        let core = core.clone();
        async move {
            core.remove_settled("source").await?;
            let added = scripted::add_source(&core, "source", false).await?;
            added.wait_created().await.map_err(anyhow::Error::from)?;
            crate::Result::Ok(())
        }
    });
    gate.entered().await.unwrap();
    let replacement = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        "source",
    )
    .await;
    assert_ne!(replacement.generation(), old_handle.generation());
    update.abort();
    if let Err(error) = update.await {
        assert!(error.is_cancelled());
    }
    gate.release();
    assert!(old_handle.observed().is_err());
    replacement.wait_created().await.unwrap();
    assert_eq!(control.count(Hook::Initialize), 2);
    core.remove_settled("source").await.unwrap();
    // The replacement is a removal and an addition: both erase.
    assert_eq!(scripted::erased(&control), 2);
    core.shutdown().await.result.unwrap();
}

struct DeferredPersistentProvider;
#[async_trait]
impl drasi_core::graph::StateStore for DeferredPersistentProvider {
    async fn create_indexes(
        &self,
        graph: &str,
        component: &drasi_core_types::ComponentId,
    ) -> std::result::Result<drasi_core::graph::IndexBundle, drasi_core::interface::IndexError>
    {
        drasi_core::graph::InMemoryStateStore
            .create_indexes(graph, component)
            .await
    }

    fn durability(&self) -> drasi_core::interface::StorageDurability {
        drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART
    }
}

#[tokio::test]
async fn early_query_activation_failure_is_visible_and_bulk_stop_allows_another_attempt() {
    let scripts = Scripts::new();
    for start in 1..=2 {
        let error = scripted::failure("does not support complete atomic output");
        let query = scripts.script("query");
        query.nth(Hook::Start, start, Outcome::Fail(error));
    }
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
        .with_continuous_model("query", scripted::model(&["source"], true))
        .build()
        .await
        .unwrap();
    let error = core
        .start()
        .await
        .expect_err("failed query activation is reported");
    assert!(error
        .downcast_ref::<crate::error::PartialStartError>()
        .is_some());
    assert!(core.status().await.expect("status").running);
    assert_eq!(
        core.component("query").await.unwrap().state,
        crate::graph::LifecycleState::Failed
    );
    let handle = handle(&core, "query");
    let first = handle.observed().unwrap();
    assert!(
        format!("{:#}", first.failure.as_ref().unwrap().cause)
            .contains("does not support complete atomic output"),
        "{:#}",
        first.failure.as_ref().unwrap().cause
    );
    // The stop and the next start of the instance leave the failure as it is.
    core.stop().await.unwrap();
    assert_eq!(handle.observed().unwrap().failure, first.failure);
    let error = core
        .start()
        .await
        .expect_err("the second start still reports the failure");
    assert!(error
        .downcast_ref::<crate::error::PartialStartError>()
        .is_some());
    assert_eq!(handle.observed().unwrap().failure, first.failure);
    assert_eq!(scripts.script("query").count(Hook::Start), 1);
    // A stop of the one component ends it, and allows another attempt.
    core.stop_component("query").await.unwrap();
    assert!(handle.observed().unwrap().failure.is_none());
    core.start_component("query")
        .await
        .expect_err("the second attempt fails too");
    let second = handle.observed().unwrap();
    assert!(second.operation.0 > first.operation.0);
    assert!(format!("{:#}", second.failure.as_ref().unwrap().cause)
        .contains("does not support complete atomic output"));
    core.shutdown().await.result.unwrap();
}

struct NoCreationCheck;

impl crate::graph::CreationCheck for NoCreationCheck {
    fn check(&self, _component: &ComponentId, _of_the_change: bool) -> anyhow::Result<()> {
        Ok(())
    }
}

#[test]
fn installing_a_creation_check_in_a_poisoned_slot_fails() {
    let runtime = Runtime::new(
        crate::test_fixtures::instance::settings("drasi-lib"),
        Arc::new(crate::observability::ComponentLogRegistry::default()),
        Default::default(),
    );
    runtime
        .set_creation_check(Arc::new(NoCreationCheck))
        .expect("an unpoisoned slot takes the check");
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _slot = runtime.creation_check.write().unwrap();
        panic!("injected creation-check failure");
    }))
    .is_err());
    let error = runtime
        .set_creation_check(Arc::new(NoCreationCheck))
        .expect_err("a poisoned slot is reported");
    assert_eq!(error.what, "creation check");
}
