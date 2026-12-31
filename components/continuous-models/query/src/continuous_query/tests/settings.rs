// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::contract::{
    graph_side::{ReadOutPort, ReadPorts},
    ComponentType, Planned,
};

use super::*;

fn refusal(settings: Json) -> String {
    let (index, session) = memory();
    let graph = LoneComponent::with_index::<ContinuousQuery>(settings.clone(), index, session);
    match graph {
        Ok(_) => panic!("{settings} is taken"),
        Err(error) => {
            assert!(!error.is_retryable());
            error.to_string()
        }
    }
}

fn with(name: &str, value: Json) -> Json {
    let mut settings = json!({ "query": BIG_ORDERS });
    settings[name] = value;
    settings
}

#[test]
fn each_refusal_is_at_its_setting() {
    let key = |label: &str| json!({ "label": label, "property": "id" });
    let join = |keys: Json| json!([{ "id": "PAID_BY", "keys": keys }]);
    let twice = json!([
        { "id": "J", "keys": [key("A"), key("B")] },
        { "id": "J", "keys": [key("A"), key("C")] },
    ]);
    for (name, value) in [
        ("query", json!("MATCH (o:Order RETURN o")),
        ("query", json!("MATCH (o:Order) SET o.total = 1 RETURN o")),
        ("query", json!(7)),
        ("language", json!("sql")),
        ("joins", join(json!([key("Order")]))),
        ("joins", join(json!([key("Order"), key("")]))),
        ("joins", twice),
        ("joins", json!([{ "id": "J", "key": [] }])),
        ("labels", json!({ "orders": "Order" })),
        ("result", json!({ "label": "" })),
        ("result", json!({ "name": "Row" })),
    ] {
        let error = refusal(with(name, value.clone()));
        assert!(error.starts_with(&format!("`{name}`")), "{value}: {error}");
    }
    assert_eq!(refusal(json!({})), "`query` is missing");
}

#[test]
fn a_refusal_names_every_fault_at_its_place() -> Result<()> {
    let settings = json!({
        "query": "MATCH (o:Order RETURN o",
        "joins": [
            { "id": "A", "keys": [
                { "label": "Order", "property": "id" }, { "label": "Customer", "property": "id" },
            ]},
            { "id": "B", "keys": [{ "label": "Order", "property": "" }] },
        ],
        "result": { "label": "" },
    });
    let component = ComponentType::of::<ContinuousQuery>()?;
    let places = |settings: &Json| -> Vec<String> {
        let refused = component.ports(settings).unwrap_err();
        let faults = refused.faults().iter();
        faults.map(|fault| fault.place().to_owned()).collect()
    };
    let expected = [
        "config.joins[1].keys",
        "config.joins[1].keys[0].property",
        "config.result.label",
        "config.query",
    ];
    assert_eq!(places(&settings), expected);
    let settings = json!({ "joins": [{ "id": "A", "key": [] }], "language": "sql", "size": 1 });
    let expected = [
        "config.query",
        "config.language",
        "config.joins[0].key",
        "config.size",
    ];
    assert_eq!(places(&settings), expected);
    Ok(())
}

#[test]
fn the_settings_that_went_are_refused() {
    for name in [
        "middleware",
        "inputs",
        "stream",
        "bootstrap",
        "recovery",
        "outboxCapacity",
    ] {
        let error = refusal(with(name, json!([])));
        assert_eq!(error, format!("there is no setting `{name}`"));
    }
}

#[test]
fn each_setting_makes_the_query_begin_again() -> Result<()> {
    let component = ComponentType::of::<ContinuousQuery>()?;
    let loss = |old: Json, new: Json, inputs_changed| {
        component.loss_of(&Planned {
            instance_id: &InstanceId::new("test"),
            name: "big-orders",
            old: &old,
            new: &new,
            inputs_changed,
            transforms_changed: Vec::new(),
        })
    };
    let old = with("language", json!("cypher"));
    for (name, value) in [
        ("query", json!("MATCH (o:Order) RETURN o.id AS id")),
        ("language", json!("gql")),
        (
            "joins",
            json!([{ "id": "J", "keys": [
                { "label": "A", "property": "x" }, { "label": "B", "property": "y" }]}]),
        ),
        ("labels", json!({ "orders": ["Order"] })),
        ("result", json!({ "label": "BigOrder" })),
    ] {
        assert_eq!(
            loss(old.clone(), with(name, value), false)?,
            Loss::Data,
            "{name}"
        );
    }
    assert_eq!(loss(old.clone(), old.clone(), true)?, Loss::Data);
    // A default that is written is no change.
    let written = with("result", json!({ "label": "Result" }));
    assert_eq!(loss(old, written, false)?, Loss::None);
    Ok(())
}

/// A graph without the component has not called `build` yet.
#[test]
fn a_text_that_the_engine_does_not_run_is_refused_before_there_is_a_component() {
    for (text, why) in [
        (
            "MATCH (a:Order)-[:PART_OF*1..3]->(b:Order) RETURN a.id AS id",
            "variable-length",
        ),
        (
            "MATCH (a:Order) WITH a MATCH (b:Order) RETURN b.id AS id",
            "MATCH after WITH",
        ),
    ] {
        let error = refusal(json!({ "query": text }));
        assert!(
            error.starts_with("`query`") && error.contains(why),
            "{error}"
        );
    }
}

#[test]
fn the_out_port_names_the_label_of_the_rows() -> Result<()> {
    let label = |settings: Json| {
        let ports = ComponentType::of::<ContinuousQuery>()?.ports(&settings)?;
        let [Schema::Row(rows)] = ports.out_ports()[0].schemas() else {
            panic!("the port has rows");
        };
        Ok::<_, Error>(rows.label.clone())
    };
    let named = with("result", json!({ "label": "BigOrder" }));
    assert_eq!(label(named)?, "BigOrder");
    assert_eq!(label(json!({ "query": BIG_ORDERS }))?, "Result");
    Ok(())
}

#[tokio::test]
async fn the_out_port_names_the_columns_that_the_rows_have() -> Result<()> {
    for text in [
        "MATCH (o:Order) RETURN o.id, o, o.total * 2 AS twice, toUpper(o.id)",
        "MATCH (o:Order) RETURN o.id AS id, count(o), max(o.total) AS most",
        "MATCH (o:Order) RETURN o.total + 1, CASE WHEN o.total > 1 THEN 1 ELSE 2 END, [1, 2]",
        "MATCH (o:Order) WITH o.id AS id, o.total AS total WHERE total > 1 RETURN id, total",
    ] {
        let component = ComponentType::of::<ContinuousQuery>()?;
        let ports = component.ports(&json!({ "query": text }))?;
        let [Schema::Row(rows)] = ports.out_ports()[0].schemas() else {
            panic!("the port has rows");
        };
        let mut columns: Vec<_> = rows
            .properties
            .iter()
            .map(|column| column.name.clone())
            .collect();
        columns.sort();
        columns.dedup();
        let graph = query(text).await?;
        graph.step("orders", order("7", 100)).await?;
        let row = graph.side().sent(OUT)[0]
            .item()
            .map(|row| Json::Object(row.properties().into()));
        let row = row.unwrap_or_default();
        let names: Vec<_> = row
            .as_object()
            .into_iter()
            .flat_map(|row| row.keys())
            .collect();
        assert_eq!(names, columns.iter().collect::<Vec<_>>(), "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn a_query_can_be_written_in_gql() -> Result<()> {
    let text =
        "MATCH (o:Order) RETURN o.customer AS customer, count(o) AS orders GROUP BY customer";
    let graph = with_settings(json!({ "query": text, "language": "gql" }), &["orders"]).await?;
    let order = Change::insert(order_node("7", 100).set("customer", "ann"));
    graph.step("orders", order).await?;
    assert_eq!(sent(&graph), [[r#"+ {"customer":"ann","orders":1}"#]]);
    Ok(())
}

/// The query of the design page with all its settings, and the two of its complete graph.
#[tokio::test]
async fn the_queries_of_the_design_page_run() -> Result<()> {
    let customer =
        |id: &str, name: &str| Change::insert(Node::new("Customer", id).set("name", name));
    let order = |id: &str, total: i64| {
        let order = Node::new("Order", id).set("customer", "c1");
        Change::insert(order.set("total", total))
    };
    let with_customers = json!({
        "query": "MATCH (o:Order)-[:PLACED_BY]->(c:Customer) WHERE o.total >= 100 \
                  RETURN elementId(o) AS id, o.total AS total, c.name AS customer",
        "language": "cypher",
        "joins": [{ "id": "PLACED_BY", "keys": [
            { "label": "Order", "property": "customer" },
            { "label": "Customer", "property": "id" },
        ] }],
        "labels": { "customers": ["Customer"] },
        "result": { "label": "BigOrder" },
    });
    let graph = with_settings(with_customers, &["orders", "customers"]).await?;
    let ann = Node::new("Customer", "c1")
        .set("id", "c1")
        .set("name", "Ann");
    graph.step("customers", customer("c2", "Bob")).await?;
    graph.step("customers", Change::insert(ann)).await?;
    graph.step("orders", order("7", 150)).await?;
    let row = r#"+ {"customer":"Ann","id":"7","total":150}"#;
    assert_eq!(sent(&graph), [[row]]);

    let big_orders = json!({
        "query": "MATCH (o:Order) WHERE o.total >= 100 RETURN elementId(o) AS id, o.total AS total",
        "result": { "label": "BigOrder" },
    });
    let big_orders = with_settings(big_orders, &["orders"]).await?;
    big_orders.load("orders", order("1", 250)).await?;
    let all = json!({ "query": "MATCH (o:BigOrder|Order) RETURN coalesce(o.id, elementId(o)) AS id, o.total AS total" });
    let all_orders = with_settings(all, &["big-orders", "rush-orders"]).await?;
    let ports = big_orders.side().ports();
    let carried = ports.out_ports()[0].schemas().to_vec();
    all_orders.side().set_input_schema("big-orders", carried);
    // It starts with what `history` gave to `big-orders`.
    let (_, rows) = big_orders.present_state(OUT).await?;
    all_orders.load("big-orders", rows).await?;
    all_orders.step("rush-orders", order("2", 20)).await?;
    let mut rows = present(&all_orders).await?;
    rows.sort();
    assert_eq!(
        rows,
        [r#"+ {"id":"1","total":250}"#, r#"+ {"id":"2","total":20}"#]
    );
    Ok(())
}
