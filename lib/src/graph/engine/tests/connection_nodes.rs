// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A connection that is declared and not bound is a node of the graph, also when one of its
//! two ends has left.

use super::{graph, stream, REACTION, SOURCE};
use crate::{
    contract::{Item, Value},
    graph::*,
    test_fixtures::{
        component_id as id,
        scripted::{graph_edge, graph_reaction, graph_source},
    },
};
use drasi_core::models::ElementValue;
use drasi_scripted_components::Scripts;
use std::collections::BTreeMap;

fn text(text: &str) -> Value {
    Value::from(ElementValue::String(text.into()))
}

type Items = BTreeMap<String, Item>;

fn labelled<'a>(items: &'a Items, label: &str) -> Vec<&'a Item> {
    let labelled = |item: &&Item| match item {
        Item::Node(node) => node.labels().any(|own| own == label),
        _ => item.label() == Some(label),
    };
    items.values().filter(labelled).collect()
}

async fn commit(control: &GraphControl, change: DesiredMutation) {
    let revision = control.desired_snapshot().revision;
    let preview = control.preview(revision, vec![change]).await.unwrap();
    let bindings = TopologyBindings::default();
    let report = control.reconcile(preview, bindings).await.unwrap();
    report.ensure_committed().unwrap();
}

#[tokio::test]
async fn an_unbound_connection_stays_in_the_graph_when_one_of_its_ends_has_left() {
    let scripts = Scripts::new();
    let source = ("source", graph_source(id(SOURCE)));
    let reaction = ("reaction", graph_reaction(id(REACTION)));
    let edge = graph_edge(&id(SOURCE), &id(REACTION));
    let optional = RelationshipPolicy {
        orphan_permitted: true,
        ..Default::default()
    };
    let mut graph = graph(scripts.instance().as_str(), [source, reaction])
        .bind_stream(edge.from.clone(), stream("source"))
        .connect(edge.clone())
        .relationship_policy(edge.clone(), optional)
        .build()
        .unwrap();
    let inspector = graph.inspector();
    let observed = || inspector.snapshot().observed.clone();
    let binding = |observed: &ObservedGraph| observed.relationships[&edge].binding;
    assert_eq!(binding(&observed()), BindingState::Declared);
    let depends = GraphEntityLink {
        from: GraphEntityId::Component(id(REACTION)),
        to: GraphEntityId::Component(id(SOURCE)),
        kind: GraphEntityLinkKind::DependsOnData,
    };
    let items = || topology_items(&inspector.snapshot());
    let count = |items: &Items, label: &str| labelled(items, label).len();
    let run = graph.run().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        control.deployment_report().await.unwrap();
        let bound = items();
        let flows = labelled(&bound, "FLOWS_TO");
        assert_eq!(flows.len(), 1);
        let flow = flows[0].properties();
        assert_eq!(flow.get("fromPort"), Some(&text("out")));
        assert_eq!(flow.get("toPort"), Some(&text("in")));
        assert_eq!(count(&bound, "DEPENDS_ON_DATA"), 1);
        assert_eq!(binding(&observed()), BindingState::Bound);

        let unbind = DesiredMutation::Unbind {
            edge: edge.clone(),
            policy: RemovalPolicy::Orphan,
        };
        commit(&control, unbind).await;
        assert_eq!(binding(&observed()), BindingState::Declared);
        assert!(inspector.topology().links.contains(&depends));
        let unbound = items();
        assert_eq!(count(&unbound, "FLOWS_TO"), 0);
        assert_eq!(count(&unbound, "Relationship"), 1);

        let remove = DesiredMutation::RemoveComponents {
            selection: GraphSelection::Exact(vec![id(SOURCE)]),
            policy: RemovalPolicy::Orphan,
        };
        commit(&control, remove).await;
        let topology = inspector.topology();
        let producer = GraphEntityId::Component(id(SOURCE));
        assert!(!topology.nodes.contains_key(&producer));
        assert!(topology.links.contains(&depends));
        let orphaned = items();
        assert_eq!(count(&orphaned, "DEPENDS_ON_DATA"), 0);
        assert_eq!(count(&orphaned, "FROM_COMPONENT"), 0);
        assert_eq!(count(&orphaned, "TO_COMPONENT"), 1);
        let from = text(id(SOURCE).as_str());
        let waiting = labelled(&orphaned, "Relationship");
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].properties().get("fromComponent"), Some(&from));
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)));
    graph.dispose().await.unwrap();
}
