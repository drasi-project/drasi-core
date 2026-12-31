// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a reader of a query gets while everything runs: rows of one input, of another
//! query, of a join and of a count.

use std::time::Duration;

use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_contracts::{
    contract::{prelude::*, ComponentType},
    Role,
};
use drasi_graph_runner::ComponentPlan;
use serde_json::json;

use crate::{
    graph::*,
    host::{id, Host, BEGIN},
    index_store::{in_memory, in_memory_with},
};

#[tokio::test(start_paused = true)]
async fn c3_c6_an_order_comes_changes_and_goes_as_rows_with_their_label_and_schema() {
    let mut host = line(big_orders(), in_memory()).await;
    push(&host, insert("7", 150)).await;
    push(&host, insert("8", 100)).await;
    push(&host, update("7", 250)).await;
    push(&host, update("7", 90)).await;
    push(&host, update("7", 80)).await;
    push(&host, insert("9", 300)).await;
    push(&host, Change::delete("9")).await;
    push(&host, Change::delete("8")).await;
    // A step without a change of a row sends no record.
    let expected = [
        [r#"+ BigOrder {"id":"7","total":150}"#],
        [r#"BigOrder {"id":"7","total":150} > {"id":"7","total":250}"#],
        [r#"- BigOrder {"id":"7","total":250}"#],
        [r#"+ BigOrder {"id":"9","total":300}"#],
        [r#"- BigOrder {"id":"9","total":300}"#],
    ];
    assert_eq!(got(&host, "email"), expected);

    let row = RowSchema {
        label: "BigOrder".to_owned(),
        properties: ["id", "total"].map(PropertySchema::new).to_vec(),
    };
    for record in host.script("email").records() {
        assert_eq!(record.schema(), [Schema::Row(row.clone())]);
        assert_eq!(record.port(), "in");
    }
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c1_a_query_reads_the_rows_of_a_query_and_a_row_keeps_its_id() {
    let mut host = Host::new();
    host.source("orders", BUFFER).await;
    query(&mut host, "big-orders", &["orders"], big_orders()).await;
    query(&mut host, "rush-orders", &["big-orders"], rush_orders()).await;
    reaction(&mut host, "email", "rush-orders").await;
    reaction(&mut host, "audit", "big-orders").await;
    push(&host, insert("7", 2000)).await;
    push(&host, insert("8", 500)).await;
    // The rows of `rush-orders` have no total, so this changes none of them.
    push(&host, update("7", 3000)).await;
    push(&host, update("8", 1500)).await;
    // Out of `rush-orders`, and then out of both.
    push(&host, update("7", 400)).await;
    push(&host, update("8", 50)).await;
    push(&host, update("7", 4000)).await;
    let expected = [
        [r#"+ RushOrder {"id":"7"}"#],
        [r#"+ RushOrder {"id":"8"}"#],
        [r#"- RushOrder {"id":"7"}"#],
        [r#"- RushOrder {"id":"8"}"#],
        [r#"+ RushOrder {"id":"7"}"#],
    ];
    assert_eq!(got(&host, "email"), expected);

    // Order 7 is the same row each time, in both results, and order 8 another one.
    let is_of = |change: &&Change, order: &str| {
        let row = change.item().or(change.before()).expect("a row");
        row.properties()["id"] == order.into_value()
    };
    for (reader, seven, eight) in [("email", 3, 2), ("audit", 4, 3)] {
        let received = host.script(reader).received();
        let ids = |order: &str| -> Vec<&str> {
            let of_order = received.iter().filter(|change| is_of(change, order));
            of_order.map(Change::id).collect()
        };
        let (sevens, eights) = (ids("7"), ids("8"));
        assert_eq!((sevens.len(), eights.len()), (seven, eight), "{reader}");
        assert!(sevens.iter().all(|id| *id == sevens[0]), "{sevens:?}");
        assert!(eights.iter().all(|id| *id == eights[0]), "{eights:?}");
        assert_ne!(sevens[0], eights[0]);
    }
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c5_a_join_of_two_inputs_has_a_row_while_both_sides_are_there() {
    let settings = json!({
        "query": "MATCH (o:Order)-[:PLACED_BY]->(c:Customer) \
                  RETURN o.id AS id, c.name AS customer",
        "joins": [{ "id": "PLACED_BY", "keys": [
            { "label": "Order", "property": "customer" },
            { "label": "Customer", "property": "id" },
        ]}],
        "result": { "label": "Placed" },
    });
    let customer = |name: &str| {
        Node::new("Customer", "ann")
            .set("id", "ann")
            .set("name", name)
    };
    let mut host = Host::new();
    host.source("orders", BUFFER).await;
    host.source("customers", BUFFER).await;
    query(&mut host, "placed", &["orders", "customers"], settings).await;
    reaction(&mut host, "email", "placed").await;

    // The order is first.
    push(&host, insert_of("ann", "7", 1)).await;
    assert!(got(&host, "email").is_empty());
    push_from(&host, "customers", Change::insert(customer("Ann"))).await;
    // The customer is first.
    push(&host, insert_of("ann", "8", 1)).await;
    push(&host, insert_of("bob", "9", 1)).await;
    // One side goes, and then the other.
    push(&host, Change::delete("7")).await;
    push_from(&host, "customers", Change::update(customer("Anna"))).await;
    push_from(&host, "customers", Change::delete("ann")).await;
    // And it comes back.
    push_from(&host, "customers", Change::insert(customer("Ann"))).await;
    let expected = [
        [r#"+ Placed {"customer":"Ann","id":"7"}"#],
        [r#"+ Placed {"customer":"Ann","id":"8"}"#],
        [r#"- Placed {"customer":"Ann","id":"7"}"#],
        [r#"Placed {"customer":"Ann","id":"8"} > {"customer":"Anna","id":"8"}"#],
        [r#"- Placed {"customer":"Anna","id":"8"}"#],
        [r#"+ Placed {"customer":"Ann","id":"8"}"#],
    ];
    assert_eq!(got(&host, "email"), expected);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c6_the_count_of_a_customer_moves_with_the_orders() {
    let mut host = line(by_customer(), in_memory()).await;
    push(&host, insert_of("ann", "1", 10)).await;
    push(&host, insert_of("ann", "2", 20)).await;
    push(&host, insert_of("bob", "3", 5)).await;
    push(&host, update_of("ann", "1", 30)).await;
    let ann = |orders: i64, total: f64| {
        json!({ "customer": "ann", "orders": orders, "total": total }).to_string()
    };
    let expected = [
        [format!("+ Customer {}", ann(1, 10.0))],
        [format!("Customer {} > {}", ann(1, 10.0), ann(2, 30.0))],
        [r#"+ Customer {"customer":"bob","orders":1,"total":5.0}"#.to_owned()],
        [format!("Customer {} > {}", ann(2, 30.0), ann(2, 50.0))],
    ];
    assert_eq!(got(&host, "email"), expected);

    push(&host, Change::delete("1")).await;
    push(&host, Change::delete("2")).await;
    push(&host, insert_of("ann", "4", 7)).await;
    // The row goes with the last order, and the next one makes it anew.
    let later = [
        [format!("Customer {} > {}", ann(2, 50.0), ann(1, 20.0))],
        [format!("- Customer {}", ann(1, 20.0))],
        [format!("+ Customer {}", ann(1, 7.0))],
    ];
    assert_eq!(got(&host, "email")[4..], later);
    let bob = r#"{"customer":"bob","orders":1,"total":5.0}"#.to_owned();
    assert_eq!(holds(&host, "email"), [ann(1, 7.0), bob]);
    host.no_event().await;
}

/// K4, C7: a query over the past needs an archive, and no other query gets one.
#[tokio::test(start_paused = true)]
async fn k4_c7_a_query_over_the_past_reads_it_from_its_archive() {
    let at_first = format!(
        "drasi.getVersionByTimestamp(o, {})",
        BEGIN.as_millis() + 5000
    );
    let settings = json!({
        "query": format!("MATCH (o:Order) RETURN o.id AS id, {at_first}.total AS before"),
        "result": { "label": "Before" },
    });
    let ports = ComponentType::of::<ContinuousQuery>()
        .and_then(|kind| kind.ports(&settings))
        .expect("the ports");
    let mut plan = ComponentPlan::new(id("before"), "before", Role::ContinuousModel, ports);
    plan.index = Some(in_memory());
    let refused = Host::new().runner.add(plan).expect_err("no archive");
    let text = "`before` needs an index store with an archive, and its plan has none";
    assert_eq!(refused.to_string(), text);

    let mut host = line(settings, in_memory_with(true)).await;
    push(&host, insert("7", 150)).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    push(&host, update("7", 250)).await;
    push(&host, insert("8", 90)).await;
    let rows = holds(&host, "email");
    assert_eq!(rows[0], r#"{"before":150,"id":"7"}"#);
    host.no_event().await;
}
