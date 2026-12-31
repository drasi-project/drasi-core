// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How a test graph is built: around one component, or from a definition.

use drasi_test_graph::{prelude::*, UNDER_TEST};

use crate::{
    components::{total_of, AtLeast, CustomerTotals, OrderFile, Report},
    merge, order, state,
};

/// B2, C3: the reaction on an OUT port with a schema gets the present state too.
#[tokio::test]
async fn a_model_with_state_gives_it_to_a_reader_that_starts() -> Result<()> {
    let graph = TestGraph::of::<CustomerTotals>(json!({})).await?;
    let of = |id: &str, customer: &str, total: i64| {
        let order = Node::new("Order", id).set("customer", customer);
        Change::insert(order.set("total", total))
    };
    let first = vec![of("1", "ann", 5), of("2", "bob", 7), of("3", "ann", 10)];
    graph.send("orders", first).await?;
    graph.send("orders", Change::delete("2")).await?;
    graph.settled().await?;
    assert_eq!(
        graph.sent("totals"),
        [
            total_of("ann", 15.0),
            total_of("bob", 7.0),
            Change::delete("bob")
        ]
    );
    // The reaction goes and comes: a new component, which starts from the state of now.
    graph.core().remove_component("totals").await?;
    graph.settled().await?;
    let again = "version: 1\nreactions: { again: { kind: test.reaction/scripted, \
                 inputs: [under-test] } }";
    merge(&graph, again).await?;
    graph.settled().await?;
    assert_eq!(graph.sent("again"), [total_of("ann", 15.0)]);
    // What a component received is still there after it has left the graph.
    assert_eq!(graph.sent("totals").len(), 3);
    Ok(())
}

/// B3: a bootstrap provider of the author, in a definition.
#[tokio::test]
async fn b3_a_provider_under_test_gives_the_starting_data() -> Result<()> {
    let path = std::env::temp_dir().join(format!("test-graph-orders-{}", std::process::id()));
    std::fs::write(&path, "1,250\n2,20.5\n")?;
    let definition = json!({
        "version": 1,
        "sources": { "orders": { "kind": "test.source/scripted" } },
        "bootstrapProviders": {
            "file": { "kind": "example.bootstrap-provider/order-file", "config": { "path": path } }
        },
        "reactions": {
            "audit": {
                "kind": "test.reaction/scripted", "bootstrap": { "provider": "file" }, "inputs": ["orders"]
            }
        }
    });
    let graph = TestGraph::from_yaml(definition.to_string());
    let graph = graph.with_component::<OrderFile>().await?;
    std::fs::remove_file(&path)?;
    let given = |id: &str, total: f64| Change::insert(Node::new("Order", id).set("total", total));
    assert_eq!(graph.sent("audit"), [given("1", 250.0), given("2", 20.5)]);
    assert_eq!(state(&graph, "audit").await?, LifecycleState::Running);
    Ok(())
}

/// K3: a component that takes the inputs of the definition.
#[tokio::test]
async fn a_component_with_the_inputs_of_the_definition_gets_them_from_the_test() -> Result<()> {
    let refused = TestGraph::of::<Report>(json!({})).await;
    let refused = refused.expect_err("nobody names the inputs").to_string();
    assert!(refused.contains(".with_inputs("), "{refused}");
    let graph = TestGraph::of::<Report>(json!({}))
        .with_inputs(["orders", "payments"])
        .await?;
    graph.send("orders", order("1", 1)).await?;
    graph.settled().await?;
    graph.send("payments", order("1", 1)).await?;
    graph.settled().await?;
    graph.send("orders", order("2", 1)).await?;
    graph.settled().await?;
    let count = |port: &str, count: i64| Change::update(Row::new(port).set("count", count));
    assert_eq!(
        graph.sent("out"),
        [count("orders", 1), count("payments", 1), count("orders", 2)]
    );
    Ok(())
}

/// The way to write the script of the first start.
#[tokio::test]
async fn a_graph_that_is_not_started_starts_later_and_says_what_needs_fixing() -> Result<()> {
    let settings = || json!({ "property": "total", "min": 100.0 });
    let graph = TestGraph::of::<AtLeast>(settings()).not_started().await?;
    assert_eq!(state(&graph, UNDER_TEST).await?, LifecycleState::Stopped);
    graph.settled().await?;
    graph.script("in").present_state([order("1", 250)]);
    let out = graph.script("out");
    out.fail_next(Hook::Start, Error::permanent("no such address"));
    let error = graph
        .start()
        .await
        .expect_err("it does not start")
        .to_string();
    assert!(error.contains("`out`") || error.contains("out"), "{error}");
    assert!(error.contains("no such address"), "{error}");
    graph.core().start_component("out").await?;
    graph.send("in", order("2", 300)).await?;
    graph.settled().await?;
    assert_eq!(graph.sent("out"), [order("2", 300)]);
    Ok(())
}

#[tokio::test]
async fn a_mistake_of_a_test_is_an_error_that_says_so() -> Result<()> {
    let graph = TestGraph::of::<AtLeast>(json!({ "property": "total", "min": 100.0 })).await?;
    let error = graph.send(UNDER_TEST, order("1", 1)).await;
    let error = error.expect_err("no test source").to_string();
    assert_eq!(error, "`under-test` is no test source");
    assert!(graph.send("orders", order("1", 1)).await.is_err());

    let wrong = TestGraph::of::<AtLeast>(json!({ "property": "total" })).await;
    let wrong = wrong.expect_err("a setting is missing").to_string();
    assert!(wrong.contains("min"), "{wrong}");
    let provider = TestGraph::of::<OrderFile>(json!({ "path": "orders" })).await;
    let provider = provider.expect_err("no ports").to_string();
    assert!(provider.contains("TestGraph::from_yaml"), "{provider}");
    Ok(())
}

#[tokio::test]
#[should_panic(expected = "the graph has no component `outt`; it has `in`, `out`, `under-test`")]
async fn a_name_that_nobody_has_is_no_empty_list() {
    let graph = TestGraph::of::<AtLeast>(json!({ "property": "total", "min": 100.0 })).await;
    graph.expect("a graph").sent("outt");
}
