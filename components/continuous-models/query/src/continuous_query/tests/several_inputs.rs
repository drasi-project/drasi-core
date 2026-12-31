// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::contract::{
    graph_side::{ReadInPort, ReadPorts},
    ComponentType,
};

use super::*;

const PAID: &str = "MATCH (o:Order)-[:PAID_BY]->(p:Payment) RETURN o.id AS id, p.amount AS amount";

fn paid_by() -> Json {
    json!([{ "id": "PAID_BY", "keys": [
        { "label": "Order", "property": "id" },
        { "label": "Payment", "property": "order" },
    ]}])
}

/// The labels that each of the inputs `left` and `right` is asked for.
fn labels(settings: Json) -> Result<[Vec<String>; 2]> {
    let ports = ComponentType::of::<ContinuousQuery>()?.ports(&settings)?;
    let ports = ports.in_ports_for(&["left", "right"])?;
    Ok([0, 1].map(|at| ports[at].wanted_labels().to_vec()))
}

#[test]
fn an_input_is_asked_for_the_labels_of_the_text() -> Result<()> {
    let every: [&str; 0] = [];
    for (text, expected) in [
        ("MATCH (n:Person) RETURN n", &["Person"][..]),
        (
            "MATCH (n:Person|Employee) RETURN n",
            &["Employee", "Person"],
        ),
        (
            "MATCH (a:Person)-[r:KNOWS]->(b:Person) RETURN a, b",
            &["KNOWS", "Person"],
        ),
        (
            "MATCH (p:Person)-[r:WORKS_AT]->(c:Company) \
             OPTIONAL MATCH (p)-[f:FRIEND_OF]->(friend:Person) \
             WHERE c.name = 'Acme Corp' RETURN p, c, friend",
            &every,
        ),
        ("MATCH (n) RETURN n", &every),
        ("MATCH (a:Person)-[r]->(b:Person) RETURN a, b", &every),
        ("MATCH (a:Person)-[:KNOWS]->(b) RETURN a, b", &every),
    ] {
        let labels = labels(json!({ "query": text }))?;
        assert_eq!(labels, [expected, expected], "{text}");
    }
    Ok(())
}

#[test]
fn a_join_and_the_setting_labels_change_what_an_input_is_asked_for() -> Result<()> {
    // No sender has the relation of a join.
    let settings = json!({ "query": PAID, "joins": paid_by() });
    assert_eq!(
        labels(settings)?,
        [["Order", "Payment"], ["Order", "Payment"]]
    );
    let one = json!({ "query": PAID, "joins": paid_by(), "labels": { "right": ["Payment"] } });
    assert_eq!(labels(one)?, [vec!["Order", "Payment"], vec!["Payment"]]);
    let every = json!({ "query": PAID, "labels": { "right": [] } });
    assert!(labels(every)?[1].is_empty());
    let unknown = json!({ "query": PAID, "labels": { "middle": ["Order"] } });
    let error = labels(unknown).unwrap_err().to_string();
    assert_eq!(
        error,
        "`labels`, at `config.labels.middle`: the definition gives no input with this name"
    );
    Ok(())
}

#[tokio::test]
async fn a_join_finds_equal_properties_of_two_inputs() -> Result<()> {
    let payment = |amount: i64| {
        let payment = Node::new("Payment", "p1");
        payment.set("order", "7").set("amount", amount)
    };
    let row = |amount: i64| json!({ "id": "7", "amount": amount });
    for order_first in [true, false] {
        let settings = json!({ "query": PAID, "joins": paid_by() });
        let graph = with_settings(settings, &["orders", "payments"]).await?;
        let mut steps = vec![
            ("orders", order("7", 100)),
            ("payments", Change::insert(payment(40))),
        ];
        if !order_first {
            steps.reverse();
        }
        for (port, change) in steps {
            assert!(sent(&graph).is_empty());
            graph.step(port, change).await?;
        }
        graph.step("orders", order("8", 100)).await?;
        graph.step("payments", Change::update(payment(50))).await?;
        graph.step("orders", Change::delete("7")).await?;
        let expected = [
            format!("+ {}", row(40)),
            format!("{} > {}", row(40), row(50)),
            format!("- {}", row(50)),
        ];
        assert_eq!(sent(&graph), expected.map(|change| [change]));
    }
    Ok(())
}

#[tokio::test]
async fn the_same_order_through_two_inputs_is_two_items() -> Result<()> {
    let settings = json!({ "query": BIG_ORDERS });
    let graph = with_settings(settings, &["big-orders", "rush-orders"]).await?;
    graph.step("big-orders", order("7", 100)).await?;
    graph.step("rush-orders", order("7", 100)).await?;
    let row = r#"+ {"id":"7","total":100}"#;
    assert_eq!(present(&graph).await?, [row, row]);
    graph.step("big-orders", Change::delete("7")).await?;
    assert_eq!(present(&graph).await?, [row]);
    Ok(())
}

#[tokio::test]
async fn c6_an_item_that_becomes_a_relation_is_refused_with_its_whole_record() -> Result<()> {
    let mut graph = query(BIG_ORDERS).await?;
    graph.step("orders", order("7", 100)).await?;
    let relation = Change::insert(Relation::new("PLACED", "7", "a", "b"));
    let error = graph.step("orders", vec![update("7", 150), relation]).await;
    assert!(!error.unwrap_err().is_retryable());
    graph.start().await?;
    assert_eq!(present(&graph).await?, [r#"+ {"id":"7","total":100}"#]);
    // The first change of that record was undone too.
    graph.step("orders", update("7", 150)).await?;
    assert_eq!(sent(&graph).len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_row_that_goes_is_before_the_one_that_takes_its_place() -> Result<()> {
    let text = "MATCH (o:Order) OPTIONAL MATCH (o)-[:PAID_BY]->(p:Payment) \
                RETURN o.id AS id, p.id AS payment";
    for id in ["1", "2", "3", "4", "5", "6"] {
        let graph = query_of(text, "shop").await?;
        let payment = Change::insert(Node::new("Payment", "p").set("id", "p"));
        graph.step("shop", vec![order(id, 100), payment]).await?;
        let paid = Change::insert(Relation::new("PAID_BY", "r", id, "p"));
        graph.step("shop", paid).await?;
        let [unpaid, gone, paid] = &graph.side().sent(OUT)[..] else {
            panic!("a row, and then one for the other");
        };
        assert!(gone.is_delete() && paid.is_insert());
        assert_eq!(gone.id(), unpaid.id());
    }
    Ok(())
}
