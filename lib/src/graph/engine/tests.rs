// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a graph checks before it builds a component, and the coupling of a connection,
//! on graphs of scripted components that a test builds without DrasiLib.

use super::*;
use crate::{
    graph::{
        GraphSelection, LifecycleState, OperationSummary, SchemaDescriptor, SchemaId,
        SchemaVersion, StartOutcome,
    },
    test_fixtures::{
        component_id as id,
        scripted::{
            failure, graph_component, graph_edge, graph_model, graph_reaction, graph_source,
            GraphComponent,
        },
    },
};
use bytes::Bytes;
use drasi_scripted_components::{Hook, ScriptedReaction, Scripts};

mod connection_nodes;

const SOURCE: u128 = 1;
const REACTION: u128 = 2;
const MODEL: u128 = 3;
const SECOND: u128 = 4;

fn name(name: &str) -> ComponentName {
    ComponentName::try_new(name).unwrap()
}

fn end(component: u128, port: &str) -> Endpoint {
    Endpoint::new(id(component), PortId::try_new(port).unwrap())
}

fn stream(name: &str) -> StreamId {
    StreamId::try_new(name).unwrap()
}

/// The builder of a graph with these components.
fn graph(
    id: &str,
    components: impl IntoIterator<Item = (&'static str, GraphComponent)>,
) -> GraphBuilder {
    let components = components.into_iter();
    components.fold(Graph::builder(id), |builder, (called, component)| {
        let (specification, component_type) = component;
        builder.component(name(called), specification, component_type)
    })
}

/// The ports of the component carry what no other component understands.
fn of_another_schema(mut component: GraphComponent) -> GraphComponent {
    let schema = SchemaDescriptor::try_new(
        SchemaId::try_new("test.empty").unwrap(),
        SchemaVersion::try_new(1).unwrap(),
        "empty",
        Bytes::from_static(b"different full definition"),
    )
    .unwrap();
    let descriptor = &component.0.descriptor;
    let ports = descriptor.ports().iter().map(|port| {
        let (id, direction) = (port.id().clone(), port.direction());
        PortDescriptor::new(
            id,
            direction,
            schema.clone(),
            drasi_contracts::PipeRequirements::default(),
        )
        .with_kind(port.kind())
    });
    let ports = ports.collect();
    component.0.descriptor = ComponentDescriptor::try_new(descriptor.id().clone(), ports).unwrap();
    component
}

#[test]
fn an_invalid_structure_is_refused_before_a_component_is_built() {
    for case in [
        "valid",
        "duplicate-node",
        "unknown-node",
        "unknown-port",
        "wrong-direction",
        "wrong-schema",
        "role",
        "duplicate-edge",
        "missing-stream",
        "duplicate-stream",
        "input-binding",
        "cycle",
        "self-loop",
        "graph-id",
    ] {
        let scripts = Scripts::new();
        let mut reaction = graph_reaction(id(REACTION));
        if case == "wrong-schema" {
            reaction = of_another_schema(reaction);
        }
        if case == "role" {
            reaction.0.role = ComponentRole::Source;
        }
        let graph_id = match case {
            "graph-id" => "invalid id",
            _ => scripts.instance().as_str(),
        };
        let source = ("source", graph_source(id(SOURCE)));
        let mut builder = graph(graph_id, [source, ("reaction", reaction)]);
        if case == "duplicate-node" {
            let (specification, component_type) = graph_source(id(SOURCE));
            builder = builder.component(name("another"), specification, component_type);
        }
        if case != "missing-stream" {
            let bound = match case {
                "input-binding" => end(REACTION, "in"),
                _ => end(SOURCE, "out"),
            };
            builder = builder.bind_stream(bound, stream("source/out"));
        }
        if case == "duplicate-stream" {
            builder = builder.bind_stream(end(SOURCE, "out"), stream("source/out"));
        }
        let edge = match case {
            "unknown-node" => EdgeDefinition::new(end(9, "out"), end(REACTION, "in")),
            "unknown-port" => EdgeDefinition::new(end(SOURCE, "unknown"), end(REACTION, "in")),
            "wrong-direction" => EdgeDefinition::new(end(REACTION, "in"), end(SOURCE, "out")),
            _ => graph_edge(&id(SOURCE), &id(REACTION)),
        };
        builder = builder.connect(edge.clone());
        if case == "duplicate-edge" {
            builder = builder.connect(edge);
        }
        if matches!(case, "cycle" | "self-loop") {
            for (called, number) in [("model", MODEL), ("second", SECOND)] {
                let (specification, component_type) = graph_model(id(number));
                builder = builder
                    .component(name(called), specification, component_type)
                    .bind_stream(end(number, "out"), stream(&format!("{called}/out")));
            }
            let edges = match case {
                "cycle" => [(MODEL, SECOND), (SECOND, MODEL)],
                _ => [(MODEL, MODEL), (SECOND, SECOND)],
            };
            for (from, to) in edges {
                builder = builder.connect(graph_edge(&id(from), &id(to)));
            }
        }
        let built = builder.build();
        // A connection to a component that is not declared waits for it.
        let is_valid = matches!(case, "valid" | "unknown-node");
        assert_eq!(built.is_ok(), is_valid, "{case}: {:?}", built.err());
        for component in ["source", "reaction", "model", "second"] {
            assert!(scripts.script(component).calls().is_empty(), "{case}");
        }
    }
}

#[test]
fn one_output_cannot_feed_two_inputs_of_one_component() {
    let scripts = Scripts::new();
    let inputs = serde_json::json!({ "inputs": ["left", "right"] });
    let reaction = graph_component::<ScriptedReaction>(id(REACTION), inputs);
    let source = ("source", graph_source(id(SOURCE)));
    let id = scripts.instance().as_str();
    let mut builder = graph(id, [source, ("reaction", reaction)])
        .bind_stream(end(SOURCE, "out"), stream("source/out"));
    for input in ["left", "right"] {
        let edge = EdgeDefinition::new(end(SOURCE, "out"), end(REACTION, input));
        builder = builder.connect(edge);
    }
    assert!(matches!(builder.build(), Err(GraphError::Topology { .. })));
    assert!(scripts.script("source").calls().is_empty());
}

#[tokio::test]
async fn a_failed_start_of_a_producer_does_not_block_its_reader() {
    let scripts = Scripts::new();
    let failed = failure("the source does not start");
    scripts.script("source").fail_next(Hook::Start, failed);
    let source = ("source", graph_source(id(SOURCE)));
    let reaction = ("reaction", graph_reaction(id(REACTION)));
    let edge = graph_edge(&id(SOURCE), &id(REACTION));
    let mut graph = graph(scripts.instance().as_str(), [source, reaction])
        .bind_stream(edge.from.clone(), stream("source/out"))
        .connect(edge)
        .build()
        .unwrap();
    let run = graph.run().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        control.deployment_report().await.unwrap();
        let started = control
            .start_components(GraphRevision(1), GraphSelection::All)
            .await
            .unwrap();
        assert_eq!(started.summary, OperationSummary::CompletedWithFailures);
        let reaction = &started.components[&id(REACTION)];
        assert!(
            !matches!(reaction, StartOutcome::Blocked { .. }),
            "{reaction:?}"
        );
        assert_eq!(scripts.script("reaction").count(Hook::Start), 1);
        let mut observed = control.inspector().subscribe();
        let failed = LifecycleState::Failed;
        let observed = observed.wait_for(|graph| {
            let source = &graph.observed.components[&id(SOURCE)];
            source.state() == failed
        });
        observed.await.unwrap();
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)));
}
