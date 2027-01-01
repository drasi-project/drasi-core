// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The transforms of a port (C3, C4), and what the graph remembers for `unwind` in the
//! state of a component.

use drasi_contracts::{contract::prelude::*, definition::TransformEntry};
use drasi_graph_runner::{ComponentPlan, Failure, RunnerError, Start, StartedBy, TRANSFORMS};
use drasi_scripted_components::{Hook, ScriptedModel, ScriptedReaction, ScriptedSource};
use futures_util::StreamExt;
use serde_json::{json, Value as Json};

use crate::host::{id, quiet, Host};

pub fn transform(kind: &str, config: Json) -> TransformEntry {
    let transform = json!({ "kind": kind, "config": config });
    serde_json::from_value(transform).expect("a transform")
}

fn unwind() -> TransformEntry {
    let lines = json!([{ "selector": "$.lines[*]", "label": "Line", "key": "$.id" }]);
    transform("unwind", json!({ "Order": lines }))
}

fn order(id: &str, lines: &[&str]) -> Node {
    let lines: Vec<_> = lines.iter().map(|line| json!({ "id": line })).collect();
    Node::new("Order", id).set("lines", Json::from(lines))
}

/// The last part of each id that a component got, with `-` before one that is gone.
fn got(host: &Host, name: &str) -> Vec<String> {
    let received = host.script(name).received();
    let of = |change: &Change| {
        let id = change.id().rsplit('-').next().unwrap_or_default();
        format!("{}{id}", if change.is_delete() { "-" } else { "" })
    };
    received.iter().map(of).collect()
}

async fn pushes(host: &Host, sender: &str, change: Change) {
    let pushed = host.script(sender).push("out", change).await;
    pushed.expect("a push");
    quiet().await;
}

/// `orders`, which feeds `email` with these transforms at its port `in`.
async fn reads_through(transforms: Vec<TransformEntry>) -> Host {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.add_with::<ScriptedReaction>("email", 1, json!({}), |plan| {
        plan.start = Start::Empty;
        plan.transforms.insert("in".to_owned(), transforms);
    });
    host.connect("email", "orders");
    host.begins("email").await;
    host
}

/// Reads and writes in the map of its state that the setting names.
#[derive(Settings)]
struct Curious {
    map: String,
    writes: bool,
}

#[component("example/curious")]
impl Reaction for Curious {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn step(&self, _: Record, step: &mut Step<'_>) -> Result<()> {
        let mut map = step.state().map(&self.map);
        if self.writes {
            return map.put("1", 1).await;
        }
        let entries: Vec<Result<(String, Json)>> = map.entries().collect().await;
        for entry in entries {
            entry?;
        }
        map.get::<Json>("1").await.map(drop)
    }
}

#[tokio::test(start_paused = true)]
async fn c4_what_unwind_remembers_is_not_for_the_component() {
    for writes in [false, true] {
        let mut host = Host::new();
        host.source("orders", 10).await;
        let map = "\0ports.in.transforms[0]";
        let settings = json!({ "map": map, "writes": writes });
        host.add_with::<Curious>("email", 1, settings, |plan| {
            plan.start = Start::Empty;
            plan.transforms.insert("in".to_owned(), vec![unwind()]);
        });
        host.connect("email", "orders");
        host.begins("email").await;
        pushes(&host, "orders", Change::insert(order("1", &["a"]))).await;
        let failure = host.failure("email").await;
        let Failure::Step { error, .. } = &failure else {
            panic!("{failure:?}");
        };
        assert!(!error.is_retryable());
        assert!(
            error.to_string().contains("is for the graph alone"),
            "{error}"
        );
    }
}

/// A step that failed left nothing: the next one sees the lines of the step before it.
#[tokio::test(start_paused = true)]
async fn c4_what_unwind_remembers_goes_with_the_step() {
    let mut host = reads_through(vec![unwind()]).await;
    pushes(&host, "orders", Change::insert(order("1", &["a", "b"]))).await;
    let email = host.script("email");
    email.fail_next(Hook::Step, Error::retryable("busy"));
    pushes(&host, "orders", Change::update(order("1", &["b"]))).await;
    assert!(host.failure("email").await.is_retryable());
    host.fail("email").await;
    host.start_as("email", StartedBy::Graph).await;
    assert_eq!(got(&host, "email"), ["a", "b", "1", "b", "-a", "1"]);
}

/// The order that is gone and comes again has no earlier lines, and an insert of one that
/// is there takes away its earlier ones.
#[tokio::test(start_paused = true)]
async fn c4_unwind_forgets_what_is_gone() {
    let host = reads_through(vec![unwind()]).await;
    pushes(&host, "orders", Change::insert(order("1", &["a"]))).await;
    pushes(&host, "orders", Change::insert(order("1", &["b"]))).await;
    pushes(&host, "orders", Change::delete("1")).await;
    pushes(&host, "orders", Change::insert(order("1", &["c"]))).await;
    // What `unwind` does not know goes on as it is.
    pushes(&host, "orders", Change::insert(Node::new("Customer", "7"))).await;
    pushes(&host, "orders", Change::delete("7")).await;
    assert_eq!(
        got(&host, "email"),
        ["a", "1", "b", "-a", "1", "-b", "-1", "c", "1", "7", "-7"]
    );
}

/// The same order comes through two ports: each has a memory of its own.
#[tokio::test(start_paused = true)]
async fn c4_each_in_port_has_its_own_memory() {
    let mut host = Host::new();
    for sender in ["left", "right"] {
        host.source(sender, 10).await;
    }
    let settings = json!({ "inputs": ["l", "r"] });
    host.add_with::<ScriptedModel>("joined", 10, settings, |plan| {
        plan.start = Start::Empty;
        for port in ["l", "r"] {
            plan.transforms.insert(port.to_owned(), vec![unwind()]);
        }
    });
    host.connect_to("joined", "l", "left");
    host.connect_to("joined", "r", "right");
    host.begins("joined").await;
    pushes(&host, "left", Change::insert(order("1", &["a"]))).await;
    pushes(&host, "right", Change::insert(order("1", &["b"]))).await;
    pushes(&host, "left", Change::delete("1")).await;
    assert_eq!(got(&host, "joined"), ["a", "1", "b", "1", "-a", "-1"]);
}

/// G6: with an object that keeps the data `unwind` remembers, and with one that begins again
/// it does not.
#[tokio::test(start_paused = true)]
async fn g6_what_unwind_remembers_is_kept_and_lost_with_the_data() {
    for keeps in [true, false] {
        let mut host = reads_through(vec![unwind()]).await;
        pushes(&host, "orders", Change::insert(order("1", &["a"]))).await;
        host.runner.pauses(&id("email")).expect("a pause");
        host.gets_back("email").await;
        let hooks = host.object("email").hooks();
        hooks.pause().await.expect("`pause`");
        host.build("email", keeps);
        host.start("email").await;
        quiet().await;
        let before = got(&host, "email").len();
        pushes(&host, "orders", Change::update(order("1", &["b"]))).await;
        let after = &got(&host, "email")[before..];
        let expected: &[&str] = if keeps {
            &["b", "-a", "1"]
        } else {
            &["b", "1"]
        };
        assert_eq!(after, expected, "keeps: {keeps}");
    }
}

/// The port has the form of the item before the change too, so a delete has its label.
#[tokio::test(start_paused = true)]
async fn c4_map_takes_a_delete_only_with_the_item_as_it_was() {
    let mapping = json!([{ "label": "Sale", "properties": { "sum": "$.total" } }]);
    let config = json!({ "Order": { "insert": mapping, "update": mapping, "delete": mapping } });
    let mut host = reads_through(vec![transform("map", config)]).await;
    let order = |total: i64| Node::new("Order", "1").set("total", total);
    pushes(&host, "orders", Change::insert(order(1))).await;
    pushes(
        &host,
        "orders",
        Change::update(order(2)).with_before(order(1)),
    )
    .await;
    pushes(&host, "orders", Change::delete("1").with_before(order(2))).await;
    let received = host.script("email").received();
    let sums = received.iter().map(|change| {
        let sum = |item: &Item| item.whole_number("sum");
        (change.before().and_then(sum), change.item().and_then(sum))
    });
    let sums: Vec<_> = sums.collect();
    assert_eq!(sums, [(None, Some(1)), (Some(1), Some(2)), (Some(2), None)]);

    pushes(&host, "orders", Change::delete("1")).await;
    let failure = host.failure("email").await;
    let said = failure.to_string();
    for part in ["ports.in.transforms[0]", "`map`", "Change::with_before"] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

/// Rows of a sender that names no form go through what changes properties, and stay rows.
#[tokio::test(start_paused = true)]
async fn c4_rows_go_only_through_what_changes_properties() {
    let total = json!({ "mappings": [{ "path": "$.price.total", "targetName": "total" }] });
    let host = reads_through(vec![transform("promote", total)]).await;
    let row = Row::new("1").set("price", json!({ "total": 5 }));
    pushes(&host, "orders", Change::insert(row.clone())).await;
    let received = host.script("email").received();
    assert!(matches!(received[0].item(), Some(Item::Row(_))));
    assert_eq!(received[0].number("total"), Some(5.0));

    let labels = json!({ "labelMappings": { "a": "B" } });
    let mut host = reads_through(vec![transform("relabel", labels)]).await;
    pushes(&host, "orders", Change::insert(row)).await;
    let said = host.failure("email").await.to_string();
    assert!(said.contains("this port carries rows"), "{said}");
}

/// The values keep their types, and a node its other labels.
#[tokio::test(start_paused = true)]
async fn c4_an_item_is_whole_after_a_transform() {
    let labels = transform(
        "relabel",
        json!({ "labelMappings": { "PLACED": "BOUGHT" } }),
    );
    let host = reads_through(vec![labels]).await;
    let placed = SourceTime::from_millis(1_700_000_000_123);
    let node = Node::new("Order", "1").and_label("Big");
    let node = node.set("placed", placed).set("lines", vec![1, 2]);
    let relation = Relation::new("PLACED", "r", "c1", "1").set("by", "phone");
    let both = vec![
        Change::insert(node.clone()).at(placed),
        Change::insert(relation).at(placed),
    ];
    let pushed = host.script("orders").push("out", both).await;
    pushed.expect("a push");
    quiet().await;
    let received = host.script("email").received();
    assert_eq!(received[0], Change::insert(node).at(placed));
    let bought = Relation::new("BOUGHT", "r", "c1", "1").set("by", "phone");
    assert_eq!(received[1], Change::insert(bought).at(placed));
}

/// Nothing goes onto the buffer when nothing is left of a record.
#[tokio::test(start_paused = true)]
async fn c3_a_record_with_nothing_left_takes_no_place_in_the_buffer() {
    let mut host = Host::new();
    let only = json!({ "Order": { "insert": [{}] } });
    host.add_with::<ScriptedSource>("orders", 10, json!({}), |plan| {
        plan.transforms
            .insert("out".to_owned(), vec![transform("map", only)]);
    });
    host.begins("orders").await;
    host.reaction("email", "orders").await;
    pushes(&host, "orders", Change::insert(Node::new("Customer", "1"))).await;
    pushes(&host, "orders", Change::insert(Node::new("Order", "2"))).await;
    let records = host.script("email").records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id().position().number(), 1);
}

#[tokio::test(start_paused = true)]
async fn t1_a_plan_with_a_transform_that_a_port_cannot_have_is_refused() {
    let host = Host::new();
    let plan = |port: &str, transform: TransformEntry| {
        let transforms = [(port.to_owned(), vec![transform])];
        Host::plan::<ScriptedModel>("big-orders", 1, &json!({}), |plan: &mut ComponentPlan| {
            plan.transforms = transforms.into();
        })
    };
    let refused = host.runner.add(plan("out", unwind()));
    let Err(RunnerError::RefusedTransform { place, .. }) = &refused else {
        panic!("{refused:?}");
    };
    assert_eq!(place, "ports.out.transforms[0]");
    let refused = host.runner.add(plan("nowhere", unwind()));
    assert!(
        matches!(refused, Err(RunnerError::NoSuchPort { .. })),
        "{refused:?}"
    );
    let refused = host.runner.add(plan("in", transform("shout", json!({}))));
    let refused = refused.expect_err("a refusal").to_string();
    assert!(
        TRANSFORMS.iter().all(|kind| refused.contains(kind)),
        "{refused}"
    );
    host.runner.add(plan("in", unwind())).expect("a good plan");
    assert!(host.runner.graph_side(&id("big-orders")).is_ok());
}

/// In a build with the feature: `JQ_LIB_DIR` names the directory of libjq.
#[cfg(feature = "jq")]
#[tokio::test(start_paused = true)]
async fn c4_jq_makes_what_its_query_says() {
    let mapping = json!([{ "query": "{ sum: (.total * 2) }", "haltOnError": true }]);
    let host = reads_through(vec![transform(
        "jq",
        json!({ "Order": { "insert": mapping } }),
    )]);
    let host = host.await;
    pushes(
        &host,
        "orders",
        Change::insert(Node::new("Order", "1").set("total", 4)),
    )
    .await;
    let received = host.script("email").received();
    assert_eq!(received[0].number("sum"), Some(8.0));
}
