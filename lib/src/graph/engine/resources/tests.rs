// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a program tells a graph of the resources and the plugin behind a component that
//! runs, on graphs of scripted sources that a test builds without DrasiLib.

use super::*;
use crate::{
    graph::*,
    test_fixtures::scripted::{graph_component, graph_source},
};
use async_trait::async_trait;
use drasi_scripted_components::{Hook, ScriptedSource, Scripts};
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

fn component(name: &str) -> ComponentId {
    crate::test_fixtures::component_id(match name {
        "first" => 1,
        "second" => 2,
        "separate-binding" => 3,
        "component" => 4,
        "observer" => 5,
        "absent" => 6,
        "declared" => 7,
        "opaque" => 8,
        "store" => 10,
        "identity" => 11,
        "other-interface" => 12,
        other => panic!("no ID for {other}"),
    })
}

fn resource(name: &str) -> ResourceId {
    ResourceId::try_new(name).unwrap()
}

/// A graph of scripted sources with these names.
fn graph(names: &[&str]) -> Graph {
    builder(names).build().unwrap()
}

fn builder(names: &[&str]) -> GraphBuilder {
    let sources = names.iter();
    sources.fold(Graph::builder("resource-observation"), |builder, name| {
        let (specification, component_type) = graph_source(component(name));
        builder.component(
            ComponentName::try_new(*name).unwrap(),
            specification,
            component_type,
        )
    })
}

/// Adds the source `name` again, which was removed.
async fn add_again(control: &GraphControl, name: &str) -> ComponentHandle {
    let (specification, _) = graph_source(component(name));
    let source =
        DesiredComponent::declaration(ComponentName::try_new(name).unwrap(), specification);
    let changes = vec![DesiredMutation::PutComponent(source)];
    let revision = control.desired_snapshot().revision;
    let preview = control.preview(revision, changes).await.unwrap();
    let bindings = TopologyBindings::default();
    assert!(
        control
            .reconcile(preview, bindings)
            .await
            .unwrap()
            .committed
    );
    control.component_handle_by_id(&component(name)).unwrap()
}

fn specification(
    name: &str,
    purpose: ResourcePurpose,
    ownership: ResourceOwnership,
) -> ResourceSpecification {
    ResourceSpecification {
        id: resource(name),
        purpose,
        ownership,
        binding: Arc::from(name),
    }
}

struct PluginBinding;

fn provider_handle(provider: &Arc<usize>) -> ResourceHandle {
    ResourceHandle::new(ResourcePurpose::State, Arc::new(PluginBinding))
        .with_shared_identity(provider.clone())
}

struct CountCleanup(Arc<AtomicUsize>);

#[async_trait]
impl ResourceCleanup for CountCleanup {
    async fn shutdown(&self) -> anyhow::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn explicit_rebinding_still_requires_a_new_binding_not_a_new_shared_provider() {
    let provider = Arc::new(7usize);
    let old_cleanup = Arc::new(AtomicUsize::new(0));
    let new_cleanup = Arc::new(AtomicUsize::new(0));
    let original =
        provider_handle(&provider).with_cleanup(Arc::new(CountCleanup(old_cleanup.clone())));
    let id = resource("owned-store");
    let mut graph = builder(&["component"])
        .declare_resource(specification(
            id.as_str(),
            ResourcePurpose::State,
            ResourceOwnership::Graph,
        ))
        .unwrap()
        .provide_resource(id.clone(), original.clone())
        .unwrap()
        .build()
        .unwrap();
    let run = graph.run().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        control.deployment_report().await.unwrap();
        let preview = control
            .preview(
                control.desired_snapshot().revision,
                vec![DesiredMutation::RebindResource(id.clone())],
            )
            .await
            .unwrap();
        let mut bindings = TopologyBindings::default();
        bindings.resources.insert(id.clone(), original);
        assert!(matches!(
            control.reconcile(preview.clone(), bindings).await,
            Err(GraphError::Topology { .. })
        ));
        assert_eq!(old_cleanup.load(Ordering::SeqCst), 0);
        let mut bindings = TopologyBindings::default();
        bindings.resources.insert(
            id.clone(),
            provider_handle(&provider).with_cleanup(Arc::new(CountCleanup(new_cleanup.clone()))),
        );
        assert!(
            control
                .reconcile(preview, bindings)
                .await
                .unwrap()
                .committed
        );
        assert_eq!(old_cleanup.load(Ordering::SeqCst), 1);
        assert_eq!(new_cleanup.load(Ordering::SeqCst), 0);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)));
    graph.dispose().await.unwrap();
    assert_eq!(old_cleanup.load(Ordering::SeqCst), 1);
    assert_eq!(new_cleanup.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn queued_reports_cannot_restore_provenance_on_a_reused_component_id() {
    let mut graph = graph(&["component"]);
    let run = graph.run().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        control.deployment_report().await.unwrap();
        let old = control
            .component_handle_by_id(&component("component"))
            .unwrap();
        let preview = control
            .preview(
                control.desired_snapshot().revision,
                vec![DesiredMutation::RemoveComponents {
                    selection: GraphSelection::Exact(vec![component("component")]),
                    policy: RemovalPolicy::Reject,
                }],
            )
            .await
            .unwrap();
        let mut removal = Box::pin(control.reconcile(preview, TopologyBindings::default()));
        assert!(futures::poll!(removal.as_mut()).is_pending());
        control
            .observe_plugin(old.id(), old.generation(), plugin("late-plugin", "1"))
            .unwrap();
        assert!(removal.await.unwrap().committed);
        let replacement = add_again(&control, "component").await;
        assert_ne!(old.generation(), replacement.generation());
        assert!(control.desired_snapshot().component_plugins.is_empty());
        assert!(matches!(
            control.observe_plugin(old.id(), old.generation(), plugin("late-plugin", "1")),
            Err(GraphError::StaleGeneration)
        ));
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)));
    graph.dispose().await.unwrap();
}

fn plugin(id: &str, version: &str) -> PluginIdentity {
    PluginIdentity {
        id: Arc::from(id),
        version: Arc::from(version),
    }
}

#[tokio::test]
async fn plugin_provenance_is_validated_before_queuing_and_again_at_publication() {
    let declared = plugin("declared-plugin", "1");
    let (mut specification, component_type) = graph_source(component("declared"));
    let descriptor = specification.descriptor.clone();
    specification.descriptor = descriptor.with_plugin_identity(declared.clone()).unwrap();
    let name = ComponentName::try_new("declared").unwrap();
    let mut graph = builder(&["opaque"])
        .component(name, specification, component_type)
        .build()
        .unwrap();
    let run = graph.run().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        control.deployment_report().await.unwrap();
        let known = control
            .component_handle_by_id(&component("declared"))
            .unwrap();
        assert!(matches!(
            control.observe_plugin(
                known.id(),
                known.generation(),
                plugin("declared-plugin", "2")
            ),
            Err(GraphError::Validation { .. })
        ));
        for invalid in [plugin("", "1"), plugin("valid", "bad version")] {
            assert!(matches!(
                control.observe_plugin(known.id(), known.generation(), invalid),
                Err(GraphError::Contract(_))
            ));
        }
        control
            .observe_plugin(known.id(), known.generation(), declared.clone())
            .unwrap();
        let opaque = control
            .component_handle_by_id(&component("opaque"))
            .unwrap();
        let first = plugin("reported-plugin", "1");
        control
            .observe_plugin(opaque.id(), opaque.generation(), first.clone())
            .unwrap();
        control
            .observe_plugin(
                opaque.id(),
                opaque.generation(),
                plugin("reported-plugin", "2"),
            )
            .unwrap();
        let mut changes = control.subscribe_observed();
        tokio::time::timeout(
            Duration::from_secs(2),
            changes.wait_for(|state| state.components[opaque.id()].failure.is_some()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            control.observed().components[opaque.id()]
                .failure
                .as_ref()
                .unwrap()
                .phase,
            FailurePhase::Validation
        );
        let desired = control.desired_snapshot();
        assert_eq!(desired.component_plugins[known.id()], declared);
        assert_eq!(desired.component_plugins[opaque.id()], first);
        assert!(desired
            .nodes
            .iter()
            .find(|node| node.descriptor.id() == opaque.id())
            .unwrap()
            .descriptor
            .plugin_identity()
            .is_none());
        assert!(matches!(
            control.observe_plugin(
                opaque.id(),
                opaque.generation(),
                plugin("reported-plugin", "2")
            ),
            Err(GraphError::Validation { .. })
        ));
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)));
    graph.dispose().await.unwrap();
}

#[tokio::test]
async fn observation_admission_is_nonblocking_and_reports_full_or_closed_queues() {
    let mut graph = graph(&["component"]);
    let run = graph.run().unwrap();
    let control = run.control();
    let handle = control
        .component_handle_by_id(&component("component"))
        .unwrap();
    let mut accepted = 0;
    loop {
        match control.observe_plugin(handle.id(), handle.generation(), plugin("plugin", "1")) {
            Ok(()) => accepted += 1,
            Err(GraphError::ObservationQueueFull) => break,
            Err(error) => panic!("unexpected queue error: {error}"),
        }
        assert!(accepted < 1024, "observation queue must remain bounded");
    }
    assert!(accepted > 0);
    drop(run);
    assert!(matches!(
        control.observe_plugin(handle.id(), handle.generation(), plugin("plugin", "1")),
        Err(GraphError::ControllerClosed)
    ));
    graph.dispose().await.unwrap();
}

#[tokio::test]
async fn weak_graph_publications_do_not_retain_shared_identity_owners() {
    let owner = Arc::new(7usize);
    let weak = Arc::downgrade(&owner);
    let mut graph = builder(&["component"])
        .declare_resource(specification(
            "provider",
            ResourcePurpose::State,
            ResourceOwnership::Borrowed,
        ))
        .unwrap()
        .provide_resource(
            resource("provider"),
            ResourceHandle::new(ResourcePurpose::State, Arc::new(0usize))
                .with_shared_identity(owner),
        )
        .unwrap()
        .build()
        .unwrap();
    let inspector = graph.inspector();
    let history = inspector.snapshot();
    let run = graph.run().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        control.deployment_report().await.unwrap();
        assert!(weak.upgrade().is_some());
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)));
    graph.dispose().await.unwrap();
    assert!(
        weak.upgrade().is_some(),
        "the borrowed binding still exists"
    );
    drop(graph);
    assert!(weak.upgrade().is_none());
    assert!(control
        .desired_snapshot()
        .resources
        .contains_key(&resource("provider")));
    assert!(history
        .desired
        .resources
        .contains_key(&resource("provider")));
    assert!(inspector
        .snapshot()
        .desired
        .resources
        .contains_key(&resource("provider")));
}

#[tokio::test]
async fn resource_recipes_survive_component_updates_but_never_follow_a_rebound_provider() {
    let scripts = Scripts::new();
    let configured = |setting: &str| {
        let settings = serde_json::json!({ "liveSetting": setting });
        graph_component::<ScriptedSource>(component("component"), settings)
    };
    let id = resource("provider");
    let setting = serde_json::json!({ "setting": "old-provider" });
    let recipe = ResourceEntry::custom("test.lib/example", setting).unwrap();
    let handle = |value: usize| ResourceHandle::new(ResourcePurpose::State, Arc::new(value));
    let (before, component_type) = configured("before");
    let mut graph = Graph::builder(scripts.instance().as_str())
        .component(
            ComponentName::try_new("configured").unwrap(),
            before,
            component_type,
        )
        .declare_resource(specification(
            id.as_str(),
            ResourcePurpose::State,
            ResourceOwnership::Borrowed,
        ))
        .unwrap()
        .resource_configuration(id.clone(), recipe.clone())
        .unwrap()
        .provide_resource(id.clone(), handle(1))
        .unwrap()
        .build()
        .unwrap();
    let run = graph.run().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        control.deployment_report().await.unwrap();
        let revision = control.desired_snapshot().revision;
        let started = control.start_requested(revision, GraphSelection::All);
        assert_eq!(started.await.unwrap().summary, OperationSummary::Completed);
        let desired = || {
            control
                .desired_snapshot()
                .select(GraphSelection::All)
                .unwrap()
        };
        let before = desired();
        let mut changed = before.components[0].clone();
        changed.construction = ComponentConstruction::Factory(configured("after").0);
        let update = vec![DesiredMutation::UpdateComponent(changed)];
        let preview = control.preview(before.revision, update);
        let update = control.reconcile(preview.await.unwrap(), TopologyBindings::default());
        update.await.unwrap().ensure_committed().unwrap();
        // The object that runs has taken the change.
        let script = scripts.script("configured");
        assert_eq!(script.count(Hook::SettingsChanged), 1);
        assert_eq!(script.objects().len(), 1);
        let updated = desired();
        assert_eq!(updated.resource_configurations[&id], recipe);
        let rebind = vec![DesiredMutation::RebindResource(id.clone())];
        let preview = control.preview(updated.revision, rebind);
        let preview = preview.await.unwrap();
        let recipes = &preview.desired().resource_configurations;
        assert!(!recipes.contains_key(&id));
        let mut bindings = TopologyBindings::default();
        bindings.resources.insert(id.clone(), handle(2));
        let rebound = control.reconcile(preview, bindings).await.unwrap();
        rebound.ensure_committed().unwrap();
        let rebound = desired();
        let recipes = &rebound.resource_configurations;
        assert!(!recipes.contains_key(&id));
        assert_eq!(before.resource_configurations[&id], recipe);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)));
    graph.dispose().await.unwrap();
}
