// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The stop of the instance (`stop` in `spec/drasilib_unit.qnt`), as the graph gets it: with the
//! source `orders` and the reaction `email`.

use std::{collections::BTreeMap, time::Duration};

use drasi_contracts::{ComponentName, FlowSettings, StartsFrom};
use drasi_scripted_components::{Hook, Scripts};

use crate::{
    graph::*,
    test_fixtures::{
        component_id as id,
        scripted::{failure, graph_component, graph_edge, graph_source},
    },
};

const ORDERS: u128 = 1;
const EMAIL: u128 = 2;

async fn in_time<T>(what: &str, work: impl std::future::Future<Output = T>) -> T {
    let waited = tokio::time::timeout(Duration::from_secs(20), work).await;
    waited.unwrap_or_else(|_| panic!("{what} did not end"))
}

/// The graph runs, and has no component yet.
async fn empty(scripts: &Scripts) -> (GraphControl, tokio::task::JoinHandle<()>) {
    let mut graph = Graph::builder(scripts.instance().as_str())
        .retry_limit(0)
        .build()
        .expect("an empty graph");
    let (sender, control) = tokio::sync::oneshot::channel();
    let run = tokio::spawn(async move {
        let run = graph.run().expect("it runs");
        assert!(sender.send(run.control()).is_ok());
        // The end of each test cancels it.
        match run.await {
            Err(GraphError::Cancelled) => {}
            ended => panic!("it ends by itself: {ended:?}"),
        }
    });
    let control = control.await.expect("the control");
    control.deployment_report().await.expect("it is deployed");
    (control, run)
}

/// A change adds `orders` and `email`, which are to run.
async fn adds_both(control: &GraphControl) {
    let previous = control.desired_snapshot();
    let previous = previous.select(GraphSelection::All).expect("all of it");
    let mut desired = previous.clone();
    let mut bindings = TopologyBindings::default();
    let source = graph_source(id(ORDERS));
    let reaction = graph_component::<drasi_scripted_components::ScriptedReaction>(
        id(EMAIL),
        serde_json::json!({}),
    );
    for (name, (mut specification, component_type)) in [("orders", source), ("email", reaction)] {
        bindings
            .component_types
            .insert(component_type)
            .expect("a type");
        if name == "email" {
            specification.descriptor = specification.descriptor.with_flow(FlowSettings {
                starts_from: StartsFrom::Nothing,
                ..Default::default()
            });
        }
        let name = ComponentName::try_new(name).expect("a name");
        let mut entry = DesiredComponent::declaration(name, specification);
        entry.lifecycle = LifecyclePolicy { auto_start: true };
        if *entry.descriptor.id() == id(ORDERS) {
            entry.streams = [(
                PortId::try_new("out").expect("a port"),
                StreamId::try_new("orders/out").expect("a stream"),
            )]
            .into();
        }
        desired.components.push(entry);
    }
    desired.relationships.push(DesiredRelationship {
        definition: graph_edge(&id(ORDERS), &id(EMAIL)),
        policy: RelationshipPolicy::default(),
    });
    let given = control.reconcile_components(
        previous,
        desired,
        bindings,
        Default::default(),
        Default::default(),
        Default::default(),
    );
    let report = in_time("the change", given).await.expect("it is taken");
    assert!(report.committed, "{:?}", report.failures);
}

async fn reaches(control: &GraphControl, component: u128, state: LifecycleState) {
    let mut changes = control.subscribe_observed();
    let reached = changes.wait_for(|observed| {
        let node = observed.components.get(&id(component));
        node.is_some_and(|node| node.state() == state)
    });
    let reached = in_time("the state", reached).await;
    drop(reached.expect("the graph runs"));
}

#[tokio::test]
async fn u1_a_stop_of_no_member_stops_the_instance() {
    let scripts = Scripts::new();
    let (control, run) = empty(&scripts).await;
    let report = in_time("the stop", control.stop_members(BTreeMap::new())).await;
    let report = report.expect("it is answered");
    assert_eq!(report.summary, OperationSummary::Completed);
    adds_both(&control).await;
    for component in [ORDERS, EMAIL] {
        reaches(&control, component, LifecycleState::Stopped).await;
    }
    control.caught_up().await.expect("the graph runs");
    let observed = control.observed();
    for (name, component) in [("orders", ORDERS), ("email", EMAIL)] {
        let node = &observed.components[&id(component)];
        assert_eq!((node.state(), node.to_run), (LifecycleState::Stopped, true));
        assert_eq!(scripts.script(name).count(Hook::Start), 0);
    }
    run.abort();
}

#[tokio::test]
async fn u1_the_two_stops_end_a_failure_differently() {
    let scripts = Scripts::new();
    let (control, run) = empty(&scripts).await;
    let email = scripts.script("email");
    email.fail_next(Hook::Start, failure("no mail server"));
    adds_both(&control).await;
    reaches(&control, ORDERS, LifecycleState::Running).await;
    reaches(&control, EMAIL, LifecycleState::Failed).await;
    let before = control.observed().components[&id(EMAIL)].clone();

    let members = control.observed().components.clone().into_iter();
    let members = members.map(|(id, node)| (id, node.generation)).collect();
    let report = in_time("the stop", control.stop_members(members)).await;
    let report = report.expect("it is answered");
    assert_eq!(report.summary, OperationSummary::Completed);
    let now = control.observed().components[&id(EMAIL)].clone();
    assert_eq!(now.state(), LifecycleState::Failed);
    assert_eq!(now.failure, before.failure);
    assert!(now.to_run);
    reaches(&control, ORDERS, LifecycleState::Stopped).await;

    let handle = control.component_handle_by_id(&id(EMAIL));
    let handle = handle.expect("it is in the graph");
    in_time("the stop of email", handle.stop())
        .await
        .expect("it ends the failure");
    let now = control.observed().components[&id(EMAIL)].clone();
    assert_eq!(now.state(), LifecycleState::Stopped);
    assert_eq!(now.failure, None);
    assert!(!now.to_run);
    assert_eq!(email.count(Hook::Stop), 1);
    run.abort();
}
