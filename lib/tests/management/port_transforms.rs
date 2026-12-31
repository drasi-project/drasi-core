// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The transforms and the schema of a port (C3, C4), through the public API of DrasiLib
//! only.
//!
//! The source `orders` feeds the continuous model `big-orders` and the reaction `audit`.

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{ExportOptions, GraphDefinition, GraphDefinitionExt, TransformEntry},
    graph::LifecycleState,
    management::Request,
    status::Problem,
    Bootstrap, DrasiLib, Query,
};
use drasi_scripted_components::{Hook, Keep, Script, ScriptedBootstrapProvider, Scripts, With};
use serde_json::{json, Value as Json};

use super::{
    new_data_path::{builder, disposed_with, ids, in_time, settle},
    real_query,
};
use crate::support::wait_status;

const DEFINITION: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted, ports: { out: OUT }, config: ORDERS }
continuousModels:
  big-orders:
    { kind: test.continuous-model/scripted, bootstrap: BOOTSTRAP, inputs: [orders], ports: { in: IN } }
reactions:
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
";

const RELABEL: &str =
    "{ transforms: [{ kind: relabel, config: { labelMappings: { purchase: Order } } }] }";
const PROMOTE: &str = "{ transforms: [{ kind: promote, config: \
     { mappings: [{ path: $.price.total, targetName: total }] } }] }";
const UNWIND: &str = "{ transforms: [{ kind: unwind, config: \
     { Order: [{ selector: '$.lines[*]', label: Line, key: $.id, relation: HAS }] } }] }";
const TOTAL: &str =
    "schema: { nodes: [{ label: Order, properties: [{ name: total, dataType: float }] }] }";

/// The definition with these settings of the port `out` of `orders` and of the port `in` of
/// `big-orders`.
fn definition(out: &str, into: &str) -> String {
    DEFINITION
        .replace("OUT", out)
        .replace("IN ", &format!("{into} "))
        .replace("ORDERS", "{}")
        .replace("BOOTSTRAP", "none")
}

async fn running(scripts: &Scripts, definition: &str) -> anyhow::Result<DrasiLib> {
    let builder = builder(scripts, definition).with_component::<ScriptedBootstrapProvider>();
    let core = builder.build().await?;
    in_time("the start", core.start()).await?;
    for name in ["orders", "big-orders", "audit"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    settle(&core).await?;
    Ok(core)
}

async fn applied(core: &DrasiLib, yaml: &str) -> anyhow::Result<()> {
    let request = Request::replace(GraphDefinition::from_yaml(yaml)?);
    let revision = core.apply(request).await?.revision;
    in_time("the change", core.settled(revision)).await?;
    Ok(())
}

async fn refused(definition: &str) -> String {
    match builder(&Scripts::new(), definition).build().await {
        Ok(_) => panic!("the instance was built"),
        Err(error) => format!("{error:#}"),
    }
}

async fn push(orders: &Script, changes: impl Into<Changes>) -> anyhow::Result<()> {
    orders
        .push("out", changes)
        .await
        .map_err(anyhow::Error::msg)
}

async fn waits(script: &Script, records: usize) -> anyhow::Result<()> {
    script
        .wait_records(records)
        .await
        .map_err(anyhow::Error::msg)
}

fn labels(script: &Script) -> Vec<String> {
    let changes = script.received();
    let labels = changes.iter().filter_map(|it| it.item()?.label());
    labels.map(str::to_owned).collect()
}

/// An order with these lines.
fn order(id: &str, lines: &[&str]) -> Node {
    let lines: Vec<_> = lines.iter().map(|line| json!({ "id": line })).collect();
    Node::new("Order", id).set("lines", Json::from(lines))
}

/// What each change did: `+ id`, `= id` or `- id`, with only the last part of the id of a
/// line and `rel` for the relation to it.
fn lines(script: &Script) -> Vec<String> {
    let line = |change: &Change| {
        let id = change.id();
        let (of, rel) = match id.strip_suffix("$rel") {
            Some(of) => (of, "rel "),
            None => (id, ""),
        };
        let id = of.rsplit('-').next().unwrap_or(of);
        let did = match change {
            it if it.is_insert() => '+',
            it if it.is_delete() => '-',
            _ => '=',
        };
        format!("{did} {rel}{id}")
    };
    script.received().iter().map(line).collect()
}

// ---------------------------------------------------------------------
// An OUT port (C3).
// ---------------------------------------------------------------------

#[tokio::test]
async fn c3_both_readers_get_the_record_after_the_transforms_of_the_out_port() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let core = running(&scripts, &definition(RELABEL, "{}")).await?;
    let orders = scripts.script("orders");
    let before = Node::new("purchase", "1").set("total", 10);
    push(&orders, Change::insert(before.clone())).await?;
    let after = Change::update(before.clone().set("total", 20)).with_before(before);
    push(&orders, after).await?;
    push(&orders, Change::delete("1")).await?;
    for name in ["big-orders", "audit"] {
        let script = scripts.script(name);
        waits(&script, 3).await?;
        assert_eq!(labels(&script), ["Order", "Order"], "{name}");
        let received = script.received();
        assert_eq!(received[1].number("total"), Some(20.0));
        let before = received[1].before().expect("the item as it was");
        assert_eq!(before.label(), Some("Order"));
        assert_eq!(before.number("total"), Some(10.0));
        assert!(received[2].is_delete() && received[2].id() == "1");
    }
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn c3_a_record_that_does_not_fit_after_the_transforms_is_refused_in_the_push(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let out = RELABEL.replace("] }", &format!("], {TOTAL} }}"));
    let core = running(&scripts, &definition(&out, "{}")).await?;
    let (orders, audit) = (scripts.script("orders"), scripts.script("audit"));
    let wrong = Node::new("purchase", "1").set("total", "many");
    let refused = orders.push("out", Change::insert(wrong)).await;
    let Err(PushError::DoesNotFit { place, reason }) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(place, "1");
    assert!(reason.contains("wants a number as `total`"), "{reason}");
    // The schema is the one of the record after the transforms.
    push(
        &orders,
        Change::insert(Node::new("purchase", "2").set("total", 5)),
    )
    .await?;
    waits(&audit, 1).await?;
    assert_eq!(ids(&audit), ["2"]);
    assert_eq!(audit.records()[0].schema().len(), 1);
    // The refused record took no place in the buffer.
    assert_eq!(audit.records()[0].id().position().number(), 1);
    core.shutdown().await.result?;
    Ok(())
}

/// The author of a transform chain hears which transform refused the record.
#[tokio::test]
async fn c3_a_transform_that_fails_refuses_the_push() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, &definition(PROMOTE, "{}")).await?;
    let orders = scripts.script("orders");
    let refused = orders.push("out", Change::insert(Node::new("Order", "1")));
    let refused = refused.await.expect_err("a refusal").to_string();
    assert!(refused.contains("ports.out.transforms[0]"), "{refused}");
    assert!(refused.contains("promote"), "{refused}");
    let good = Node::new("Order", "2").set("price", json!({ "total": 7 }));
    push(&orders, Change::insert(good)).await?;
    waits(&scripts.script("audit"), 1).await?;
    assert_eq!(ids(&scripts.script("audit")), ["2"]);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn c3_a_schema_in_the_definition_takes_the_place_of_the_one_in_the_code() -> anyhow::Result<()>
{
    let in_code = "{ schemas: { out: { nodes: [{ label: Invoice }] } } }";
    for (out, invoice, order) in
        [("{}".to_owned(), true, false), (format!("{{ {TOTAL} }}"), false, true)]
    {
        let scripts = Scripts::new();
        let yaml = definition(&out, "{}").replace("config: {}", &format!("config: {in_code}"));
        let core = running(&scripts, &yaml).await?;
        let orders = scripts.script("orders");
        for (label, fits) in [("Invoice", invoice), ("Order", order)] {
            let pushed = orders
                .push("out", Change::insert(Node::new(label, "1")))
                .await;
            assert_eq!(pushed.is_ok(), fits, "{out} {label}: {pushed:?}");
        }
        core.shutdown().await.result?;
    }
    Ok(())
}

/// With transforms and no schema in the definition, the form after them is not checked.
#[tokio::test]
async fn c3_the_schema_in_the_code_is_not_that_of_the_record_after_the_transforms(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let in_code = "{ schemas: { out: { nodes: [{ label: purchase }] } } }";
    let yaml = definition(RELABEL, "{}").replace("config: {}", &format!("config: {in_code}"));
    let core = running(&scripts, &yaml).await?;
    push(
        &scripts.script("orders"),
        Change::insert(Node::new("purchase", "1")),
    )
    .await?;
    let audit = scripts.script("audit");
    waits(&audit, 1).await?;
    assert_eq!(labels(&audit), ["Order"]);
    assert_eq!(audit.records()[0].schema(), []);
    core.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// An IN port (C4).
// ---------------------------------------------------------------------

#[tokio::test]
async fn c4_only_the_reader_with_the_transform_gets_the_promoted_property() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, &definition("{}", PROMOTE)).await?;
    let order = Node::new("Order", "1").set("price", json!({ "total": 150 }));
    push(&scripts.script("orders"), Change::insert(order)).await?;
    let totals = |script: &Script| script.received()[0].number("total");
    let (big_orders, audit) = (scripts.script("big-orders"), scripts.script("audit"));
    waits(&big_orders, 1).await?;
    waits(&audit, 1).await?;
    assert_eq!(totals(&big_orders), Some(150.0));
    assert_eq!(totals(&audit), None);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn c4_one_record_gives_several_changes_in_order() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, &definition("{}", UNWIND)).await?;
    let many = ["c", "a", "d", "b", "e", "h", "g", "f"];
    push(&scripts.script("orders"), Change::insert(order("1", &many))).await?;
    let big_orders = scripts.script("big-orders");
    waits(&big_orders, 1).await?;
    let mut expected: Vec<_> = many
        .iter()
        .flat_map(|line| [format!("+ {line}"), format!("+ rel {line}")])
        .collect();
    expected.push("+ 1".to_owned());
    assert_eq!(lines(&big_orders), expected);
    // They are one record: one step, one Source Time.
    let records = big_orders.records();
    assert_eq!(records.len(), 1);
    let time = Some(records[0].source_time());
    assert!(records[0]
        .changes()
        .iter()
        .all(|change| change.time() == time));
    core.shutdown().await.result?;
    Ok(())
}

/// `unwind` remembers the order as it was, and a step that was undone changes nothing in
/// what it remembers.
#[tokio::test]
async fn c4_an_update_takes_away_the_lines_that_are_gone_also_after_an_undone_step(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, &definition("{}", UNWIND)).await?;
    let (orders, big_orders) = (scripts.script("orders"), scripts.script("big-orders"));
    push(&orders, Change::insert(order("1", &["a", "b"]))).await?;
    waits(&big_orders, 1).await?;
    // The step with this record fails once, and the graph starts the component again.
    big_orders.fail_next(Hook::Step, Error::retryable("a busy database"));
    push(&orders, Change::update(order("1", &["b"]))).await?;
    waits(&big_orders, 2).await?;
    push(&orders, Change::delete("1")).await?;
    waits(&big_orders, 3).await?;
    assert_eq!(
        lines(&big_orders),
        [
            "+ a", "+ rel a", "+ b", "+ rel b", "+ 1", // the insert
            "= b", "= rel b", "- a", "- rel a", "= 1", // the update
            "- b", "- rel b", "- 1", // the delete
        ]
    );
    core.shutdown().await.result?;
    Ok(())
}

/// An order that does not meet the condition any more has no lines.
#[tokio::test]
async fn c4_an_update_that_no_longer_meets_the_condition_takes_away_the_lines() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let only_open = UNWIND.replace("relation: HAS", "condition: \"$[?(@.state == 'open')]\"");
    let core = running(&scripts, &definition("{}", &only_open)).await?;
    let (orders, big_orders) = (scripts.script("orders"), scripts.script("big-orders"));
    let order = |state: &str| order("1", &["a", "b"]).set("state", state);
    push(&orders, Change::insert(order("open"))).await?;
    push(&orders, Change::update(order("closed"))).await?;
    waits(&big_orders, 2).await?;
    assert_eq!(
        lines(&big_orders),
        ["+ a", "+ b", "+ 1", "- a", "- b", "= 1"]
    );
    core.shutdown().await.result?;
    Ok(())
}

/// The transforms of an input of a query that is written in code.
#[tokio::test]
async fn c4_a_query_in_code_reads_what_its_transforms_make() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let total: TransformEntry = serde_json::from_value(json!({
        "kind": "promote",
        "config": { "mappings": [{ "path": "$.price.total", "targetName": "total" }] },
    }))?;
    let query = Query::cypher(real_query::BIG_ORDERS)
        .input("orders")
        .bootstrap(Bootstrap::None)
        .transforms("orders", [total.clone()]);
    let definition = "
version: 1
sources: { orders: { kind: test.source/scripted } }
reactions: { email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] } }
";
    let builder = real_query::builder(&scripts, definition);
    let core = builder
        .with_continuous_model("big-orders", query)
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let order = |id: &str, total: i64| {
        let order = Node::new("Order", id).set("id", id);
        order.set("price", json!({ "total": total }))
    };
    let orders = scripts.script("orders");
    push(&orders, Change::insert(order("7", 150))).await?;
    push(&orders, Change::insert(order("8", 50))).await?;
    push(&orders, Change::insert(order("9", 200))).await?;
    let email = scripts.script("email");
    waits(&email, 2).await?;
    let rows = real_query::lines(&email);
    assert_eq!(
        rows,
        [r#"+ {"id":"7","total":150}"#, r#"+ {"id":"9","total":200}"#]
    );
    // It is written where a definition has it.
    let written = core.export_definition(ExportOptions::default()).await?;
    let ports = &written.continuous_models["big-orders"].ports;
    assert_eq!(ports["orders"].transforms, [total]);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn c4_a_record_with_nothing_left_is_done_without_the_component() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let only_orders = "{ transforms: [{ kind: map, config: { Order: { insert: [{ label: Order, \
         properties: { total: $.total } }] } } }] }";
    let core = running(&scripts, &definition("{}", only_orders)).await?;
    let (orders, big_orders) = (scripts.script("orders"), scripts.script("big-orders"));
    push(&orders, Change::insert(Node::new("Customer", "1"))).await?;
    push(
        &orders,
        Change::insert(Node::new("Order", "2").set("total", 3)),
    )
    .await?;
    waits(&big_orders, 1).await?;
    assert_eq!(ids(&big_orders), ["2"]);
    // It has read both.
    settle(&core).await?;
    let readers = core.component("orders").await?.readers;
    let lag = readers.iter().find(|reader| reader.name == "big-orders");
    assert_eq!(lag.map(|reader| reader.behind), Some(0));
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn c4_a_transform_that_fails_fails_the_component_and_names_the_port() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, &definition("{}", PROMOTE)).await?;
    push(
        &scripts.script("orders"),
        Change::insert(Node::new("Order", "1")),
    )
    .await?;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    settle(&core).await?;
    let causes = core.needs_fixing().await?;
    let cause = causes.iter().find(|cause| cause.component == "big-orders");
    let said = cause.expect("a cause").to_string();
    for part in ["ports.in.transforms[0]", "promote", "$.price.total"] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!matches!(
        cause.expect("a cause").problem,
        Problem::TooSlow { .. }
    ));
    // `audit` reads the same port, and goes on.
    waits(&scripts.script("audit"), 1).await?;
    assert!(scripts.script("big-orders").received().is_empty());
    core.shutdown().await.result?;
    Ok(())
}

/// B2: what a reader starts with is the state of its input, as its ports give it. B3: the
/// data of a bootstrap provider is not transformed.
#[tokio::test]
async fn b2_starting_data_of_an_input_goes_through_the_transforms() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let present = [Change::insert(Node::new("purchase", "1").set("price", json!({ "total": 9 })))];
    scripts.script("orders").present_state(present.clone());
    let yaml = definition(RELABEL, PROMOTE).replacen("bootstrap: none, ", "", 1);
    let core = running(&scripts, &yaml).await?;
    let big_orders = scripts.script("big-orders");
    waits(&big_orders, 1).await?;
    assert_eq!(labels(&big_orders), ["Order"]);
    assert_eq!(big_orders.received()[0].number("total"), Some(9.0));
    core.shutdown().await.result?;

    let scripts = Scripts::new();
    scripts.script("shop").provide(present);
    let yaml = definition(RELABEL, PROMOTE).replacen(
        "bootstrap: none",
        "bootstrap: { provider: shop }",
        1,
    ) + "bootstrapProviders:\n  shop: { kind: test.bootstrap-provider/scripted }\n";
    let core = running(&scripts, &yaml).await?;
    let big_orders = scripts.script("big-orders");
    waits(&big_orders, 1).await?;
    assert_eq!(labels(&big_orders), ["purchase"]);
    assert_eq!(big_orders.received()[0].number("total"), None);
    core.shutdown().await.result?;
    Ok(())
}

/// The definition with these transforms of the port `in` of `big-orders`.
fn reads_through(transforms: &[&Json]) -> String {
    definition("{}", &json!({ "transforms": transforms }).to_string())
}

/// Each transform gets what the one before it made. In another order the first has nothing
/// to read.
#[tokio::test]
async fn c4_the_transforms_run_in_the_order_of_the_list() -> anyhow::Result<()> {
    let decode = json!({ "kind": "decoder", "config": {
        "encodingType": "base64", "targetProperty": "encoded",
        "outputProperty": "decoded", "onError": "fail" } });
    let parse = json!({ "kind": "parseJson", "config": {
        "targetProperty": "decoded", "outputProperty": "parsed", "onError": "fail" } });
    let promote = json!({ "kind": "promote", "config": {
        "mappings": [{ "path": "$.parsed.value", "targetName": "value" }],
        "onConflict": "overwrite", "onError": "fail" } });
    let relabel = json!({ "kind": "relabel", "config": { "labelMappings": { "Raw": "Reading" } } });
    let raw = Node::new("Raw", "item").set("encoded", "eyJ2YWx1ZSI6NDJ9");
    let raw = raw.set("value", -1);

    let scripts = Scripts::new();
    let in_order = reads_through(&[&decode, &parse, &promote, &relabel]);
    let core = running(&scripts, &in_order).await?;
    push(&scripts.script("orders"), Change::insert(raw.clone())).await?;
    let big_orders = scripts.script("big-orders");
    waits(&big_orders, 1).await?;
    let reading = Node::new("Reading", "item").set("encoded", "eyJ2YWx1ZSI6NDJ9");
    let reading = reading.set("decoded", "{\"value\":42}");
    let reading = reading.set("parsed", json!({ "value": 42 }));
    let received = big_orders.received();
    assert_eq!(received[0].item(), Some(&reading.set("value", 42).into()));
    // The other reader of the port has the record as it was sent.
    let audit = scripts.script("audit");
    waits(&audit, 1).await?;
    assert_eq!(audit.received()[0].item(), Some(&raw.clone().into()));
    core.shutdown().await.result?;

    let scripts = Scripts::new();
    let core = running(
        &scripts,
        &reads_through(&[&promote, &parse, &decode, &relabel]),
    )
    .await?;
    push(&scripts.script("orders"), Change::insert(raw)).await?;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    settle(&core).await?;
    let causes = core.needs_fixing().await?;
    let cause = causes.iter().find(|cause| cause.component == "big-orders");
    let said = cause.expect("a cause").to_string();
    for part in ["ports.in.transforms[0]", "promote", "$.parsed.value"] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(scripts.script("big-orders").received().is_empty());
    core.shutdown().await.result?;
    Ok(())
}

/// One reading becomes two, and the transform after `map` gets both, in their order.
#[tokio::test]
async fn c4_a_later_transform_gets_each_item_that_an_earlier_one_made() -> anyhow::Result<()> {
    let relabel = |from: &str, to: &str| json!({ "kind": "relabel", "config": { "labelMappings": { from: to } } });
    let (before, after) = (relabel("Raw", "Reading"), relabel("Mapped", "Final"));
    let half =
        |id: &str| json!({ "id": id, "label": "Mapped", "properties": { "value": "$.value" } });
    let map = json!({ "kind": "map", "config": {
        "Reading": { "insert": [half("$.left"), half("$.right")] } } });
    let reading = |label: &str, left: &str, right: &str| {
        let node = Node::new(label, "item").set("left", left);
        Change::insert(node.set("right", right).set("value", 8))
    };
    // With `map` before the first `relabel`, a `Raw` is nothing that it knows.
    let orders = [
        (
            reads_through(&[&before, &map, &after]),
            ["1", "2", "3", "4"].as_slice(),
        ),
        (
            reads_through(&[&map, &before, &after]),
            ["3", "4"].as_slice(),
        ),
    ];
    for (yaml, expected) in orders {
        let scripts = Scripts::new();
        let core = running(&scripts, &yaml).await?;
        let orders = scripts.script("orders");
        push(&orders, reading("Raw", "1", "2")).await?;
        push(&orders, reading("Reading", "3", "4")).await?;
        let big_orders = scripts.script("big-orders");
        waits(&big_orders, expected.len() / 2).await?;
        assert_eq!(ids(&big_orders), expected);
        for change in big_orders.received() {
            assert!(change.is_insert(), "{change:?}");
            let last = Node::new("Final", change.id()).set("value", 8);
            assert_eq!(change.item(), Some(&last.into()));
        }
        core.shutdown().await.result?;
    }
    Ok(())
}

/// The second `unwind` takes apart what the first one made, and each remembers its own
/// lists: what is gone goes from the inside to the outside.
#[tokio::test]
async fn c4_two_unwinds_take_apart_a_list_inside_a_list() -> anyhow::Result<()> {
    let unwind = |of: &str, selector: &str, label: &str| {
        let list =
            json!([{ "selector": selector, "label": label, "key": "$.id", "relation": "HAS" }]);
        json!({ "kind": "unwind", "config": { of: list } })
    };
    let boxes = unwind("Order", "$.boxes[*]", "Box");
    let lines_of_box = unwind("Box", "$.lines[*]", "Line");
    let scripts = Scripts::new();
    let core = running(&scripts, &reads_through(&[&boxes, &lines_of_box])).await?;
    let (orders, big_orders) = (scripts.script("orders"), scripts.script("big-orders"));
    let order = |lines: &[&str]| {
        let lines: Vec<_> = lines.iter().map(|line| json!({ "id": line })).collect();
        Node::new("Order", "1").set("boxes", json!([{ "id": "box", "lines": lines }]))
    };
    let mut before = 0;
    for (number, (change, expected)) in [
        (
            Change::insert(order(&["a"])),
            ["+ a", "+ rel a", "+ box", "+ rel box", "+ 1"].as_slice(),
        ),
        (
            Change::update(order(&[])),
            ["- a", "- rel a", "= box", "= rel box", "= 1"].as_slice(),
        ),
        // It compares with the empty list, and not with the one before that.
        (
            Change::update(order(&["b"])),
            ["= b", "= rel b", "= box", "= rel box", "= 1"].as_slice(),
        ),
        (
            Change::delete("1"),
            ["- b", "- rel b", "- box", "- rel box", "- 1"].as_slice(),
        ),
        (Change::delete("1"), ["- 1"].as_slice()),
    ]
    .into_iter()
    .enumerate()
    {
        push(&orders, change).await?;
        waits(&big_orders, number + 1).await?;
        let all = lines(&big_orders);
        assert_eq!(&all[before..], expected, "record {}", number + 1);
        before = all.len();
    }
    core.shutdown().await.result?;
    Ok(())
}

/// The changes of one record go through one after the other: `unwind` knows at each what
/// the one before it did.
#[tokio::test]
async fn c4_unwind_remembers_the_earlier_changes_of_the_same_record() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, &definition("{}", UNWIND)).await?;
    let (orders, big_orders) = (scripts.script("orders"), scripts.script("big-orders"));
    let one_record = vec![
        Change::insert(order("1", &["a", "b"])),
        Change::update(order("1", &["b"])),
        Change::delete("1"),
    ];
    push(&orders, one_record).await?;
    waits(&big_orders, 1).await?;
    push(&orders, Change::delete("1")).await?;
    waits(&big_orders, 2).await?;
    assert_eq!(
        lines(&big_orders),
        [
            "+ a", "+ rel a", "+ b", "+ rel b", "+ 1", // the insert
            "= b", "= rel b", "- a", "- rel a", "= 1", // the update
            "- b", "- rel b", "- 1", // the delete
            "- 1", // the second record: nothing is left of the order
        ]
    );
    assert_eq!(big_orders.records()[0].changes().len(), 13);
    core.shutdown().await.result?;
    Ok(())
}

/// The mapping of the old label takes the lines away.
#[tokio::test]
async fn c4_an_order_that_gets_another_label_loses_its_lines() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, &definition("{}", UNWIND)).await?;
    let (orders, big_orders) = (scripts.script("orders"), scripts.script("big-orders"));
    push(&orders, Change::insert(order("1", &["a"]))).await?;
    let archived = Node::new("Archived", "1").set("status", "archived");
    push(&orders, Change::update(archived.clone())).await?;
    push(&orders, Change::delete("1")).await?;
    waits(&big_orders, 3).await?;
    assert_eq!(
        lines(&big_orders),
        [
            "+ a", "+ rel a", "+ 1", // the insert
            "- a", "- rel a", "= 1", // the other label
            "- 1", // the delete
        ]
    );
    assert_eq!(big_orders.received()[5].item(), Some(&archived.into()));
    core.shutdown().await.result?;
    Ok(())
}

/// The component gets a record whole or not at all.
#[tokio::test]
async fn c4_a_record_whose_later_change_fails_in_a_transform_gives_nothing() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, &definition("{}", PROMOTE)).await?;
    let good = Node::new("Order", "1").set("price", json!({ "total": 7 }));
    let both = vec![Change::insert(good), Change::insert(Node::new("Order", "2"))];
    push(&scripts.script("orders"), both).await?;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    settle(&core).await?;
    assert!(scripts.script("big-orders").received().is_empty());
    waits(&scripts.script("audit"), 1).await?;
    assert_eq!(ids(&scripts.script("audit")), ["1", "2"]);
    core.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// The definition (T1, G6).
// ---------------------------------------------------------------------

#[tokio::test]
async fn t1_what_a_port_cannot_have_is_refused_at_its_place() {
    let rows = "config: { schemas: { out: { rows: [{ label: BigOrder }] } } }";
    let cases = [
        // (`orders.ports`, `big-orders.ports`, the settings of `orders`, the place, the reason)
        (
            "{ out: { transforms: [{ kind: relabel, config: { labelMappings: { a: B } } }, { kind: shout }] } }",
            "{}",
            "config: {}",
            "sources.orders.ports.out.transforms[1]",
            "`shout` is not a transform",
        ),
        (
            "{ out: { transforms: [{ kind: relabel, config: { labels: 1 } }] } }",
            "{}",
            "config: {}",
            "sources.orders.ports.out.transforms[0]",
            "`relabel` refuses its `config`",
        ),
        (
            "{ nowhere: { transforms: [{ kind: relabel, config: { labelMappings: { a: B } } }] } }",
            "{}",
            "config: {}",
            "sources.orders.ports.nowhere",
            "has no port `nowhere`",
        ),
        (
            "{}",
            "{ in: { buffer: 5 } }",
            "config: {}",
            "continuousModels.big-orders.ports.in.buffer",
            "a buffer belongs to an output port",
        ),
        (
            "{}",
            "{ in: { schema: { nodes: [{ label: Order }] } } }",
            "config: {}",
            "continuousModels.big-orders.ports.in.schema",
            "a schema belongs to an output port",
        ),
        (
            "{ out: { schema: { rows: [{ label: A }, { label: B }] } } }",
            "{}",
            "config: {}",
            "sources.orders.ports.out.schema.rows",
            "all rows of a port have one label",
        ),
        (
            "{ out: { transforms: [{ kind: unwind, config: { Order: [] } }] } }",
            "{}",
            "config: {}",
            "sources.orders.ports.out.transforms[0]",
            "put it on the IN port of each reader",
        ),
        (
            "{ out: { transforms: [{ kind: map, config: { Order: { insert: [{ op: Update }] } } }] } }",
            "{}",
            "config: {}",
            "sources.orders.ports.out.transforms[0]",
            "write `op: Replace`",
        ),
        (
            "{ out: { transforms: [{ kind: promote, config: { mappings: [{ path: '$.a', targetName: '${env:HOME}' }] } }] } }",
            "{}",
            "config: {}",
            "sources.orders.ports.out.transforms[0]",
            "takes no reference",
        ),
        // Rows have no label of their own, at either end.
        (
            "{ out: { transforms: [{ kind: relabel, config: { labelMappings: { a: B } } }] } }",
            "{}",
            rows,
            "sources.orders.ports.out.transforms[0]",
            "this port carries rows",
        ),
        (
            "{}",
            "{ in: { transforms: [{ kind: relabel, config: { labelMappings: { a: B } } }] } }",
            rows,
            "continuousModels.big-orders.ports.in.transforms[0]",
            "this port carries rows",
        ),
        (
            "{ out: { schema: { rows: [{ label: BigOrder }] } } }",
            "{ in: { transforms: [{ kind: unwind, config: { Order: [] } }] } }",
            "config: {}",
            "continuousModels.big-orders.ports.in.transforms[0]",
            "this port carries rows",
        ),
    ];
    for (out, into, config, place, reason) in cases {
        let yaml = definition("OUT", "INTO")
            .replace("{ out: OUT }", out)
            .replace("{ in: INTO }", into)
            .replace("config: {}", config);
        let error = refused(&yaml).await;
        assert!(error.contains(&format!("{place}: ")), "{place}: {error}");
        assert!(error.contains(reason), "{reason}: {error}");
        assert!(!error.contains("problems)"), "{error}");
    }
}

#[cfg(not(feature = "jq"))]
#[tokio::test]
async fn t1_a_build_without_jq_says_so() {
    let jq = "{ transforms: [{ kind: jq, config: { Order: {} } }] }";
    let error = refused(&definition(jq, "{}")).await;
    assert!(
        error.contains("sources.orders.ports.out.transforms[0]: "),
        "{error}"
    );
    assert!(
        error.contains("this build of DrasiLib has no `jq`"),
        "{error}"
    );
}

/// The example of section 4.4 of the page of call sites, with the kinds and the ports of
/// the scripted components.
#[tokio::test]
async fn t1_the_example_of_the_page_is_accepted_and_exported_as_it_is_written() -> anyhow::Result<()>
{
    let yaml = "
version: 1
sources:
  orders:
    kind: test.source/scripted
    config: { outputs: [orders] }
    ports:
      orders:                        # an OUT port
        buffer: 5000                 # records
        transforms:
          - { kind: relabel, config: { labelMappings: { purchase: Order } } }
        schema:
          nodes:
            - label: Order
              properties: [{ name: total, dataType: float }, { name: placed, dataType: timestamp }]
          relations:
            - { label: PLACED_BY, from: Order, to: Customer }
continuousModels:
  big-orders:
    kind: test.continuous-model/scripted
    inputs: [orders]
    ports:
      in:                            # an IN port
        transforms:
          - { kind: promote, config: { mappings: [{ path: $.price.total, targetName: total }] } }
";
    let core = builder(&Scripts::new(), yaml).build().await?;
    let exported = core.export_definition(ExportOptions::default()).await?;
    let written = GraphDefinition::from_yaml(yaml)?;
    assert_eq!(
        exported.sources["orders"].ports,
        written.sources["orders"].ports
    );
    let models = |of: &GraphDefinition| of.continuous_models["big-orders"].ports.clone();
    assert_eq!(models(&exported), models(&written));
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn g6_other_transforms_make_the_component_begin_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let big_orders = scripts.script("big-orders");
    big_orders.keep(Keep::Count);
    let core = running(&scripts, &definition("{}", PROMOTE)).await?;
    let orders = scripts.script("orders");
    let order = |id: &str| {
        let price = json!({ "total": 1, "tax": 2 });
        Change::insert(Node::new("Order", id).set("price", price))
    };
    push(&orders, order("1")).await?;
    waits(&big_orders, 1).await?;

    let other = PROMOTE.replace("$.price.total", "$.price.tax");
    applied(&core, &definition("{}", &other)).await?;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    push(&orders, order("2")).await?;
    waits(&big_orders, 2).await?;
    let totals: Vec<_> = big_orders
        .received()
        .iter()
        .map(|it| it.number("total"))
        .collect();
    assert_eq!(totals, [Some(1.0), Some(2.0)]);
    assert_eq!(big_orders.objects().len(), 2);
    assert_eq!(disposed_with(&big_orders), [Data::Keep]);
    // The component is asked what the change loses, and hears which ports it is about.
    let asked = big_orders
        .calls()
        .into_iter()
        .filter_map(|call| match call.with {
            With::Change {
                transforms_changed, ..
            } => Some(transforms_changed),
            _ => None,
        });
    let asked: Vec<_> = asked.collect();
    assert!(asked.iter().all(|ports| *ports == ["in"]), "{asked:?}");
    assert!(!asked.is_empty());
    // The source and the other reader are as they were.
    assert_eq!(orders.objects().len(), 1);
    assert_eq!(scripts.script("audit").objects().len(), 1);
    core.shutdown().await.result?;
    Ok(())
}
