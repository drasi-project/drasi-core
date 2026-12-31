// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A query that reads the rows of another one: `huge-orders` reads `big-orders`.

use drasi_contracts::contract::graph_side::{ReadOutPort, ReadPorts};

use super::*;

const HUGE_ORDERS: &str = "MATCH (b:BigOrder) WHERE b.total >= 500 RETURN b.id AS id";

async fn big_orders() -> Result<LoneComponent> {
    with_settings(
        json!({ "query": BIG_ORDERS, "result": { "label": "BigOrder" } }),
        &["orders"],
    )
    .await
}

/// A query that reads `big_orders`, through the IN port `big-orders`.
async fn reader(text: &str, big_orders: &LoneComponent) -> Result<LoneComponent> {
    let reader = query_of(text, "big-orders").await?;
    let ports = big_orders.side().ports();
    let carried = ports.out_ports()[0].schemas();
    reader
        .side()
        .set_input_schema("big-orders", carried.to_vec());
    Ok(reader)
}

/// The change of an order goes through `big-orders` and then through each reader.
async fn pass<const N: usize>(
    big_orders: &LoneComponent,
    readers: [&LoneComponent; N],
    order: Change,
) -> Result<()> {
    let seen = big_orders.side().records(OUT).len();
    big_orders.step("orders", order).await?;
    for rows in &big_orders.side().records(OUT)[seen..] {
        for reader in readers {
            reader.step("big-orders", rows.clone()).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_insert_an_update_and_a_delete_pass_through_both() -> Result<()> {
    let big_orders = big_orders().await?;
    let huge_orders = reader(HUGE_ORDERS, &big_orders).await?;
    let with_total = "MATCH (b:BigOrder) WHERE b.total >= 500 RETURN b.id AS id, b.total AS total";
    let with_total = reader(with_total, &big_orders).await?;
    for change in [
        order("7", 600),
        order("8", 200),
        // The rows of `huge-orders` have no total, so this changes none of them.
        update("7", 700),
        // Out of `huge-orders`, and not out of `big-orders`.
        update("7", 400),
        update("8", 500),
        // Out of both.
        update("8", 50),
        update("7", 900),
        Change::delete("7"),
    ] {
        pass(&big_orders, [&huge_orders, &with_total], change).await?;
    }
    let [seven, eight] = [r#"{"id":"7"}"#, r#"{"id":"8"}"#];
    let expected = [
        format!("+ {seven}"),
        format!("- {seven}"),
        format!("+ {eight}"),
        format!("- {eight}"),
        format!("+ {seven}"),
        format!("- {seven}"),
    ];
    assert_eq!(sent(&huge_orders), expected.map(|change| [change]));
    let update = r#"{"id":"7","total":600} > {"id":"7","total":700}"#;
    assert_eq!(sent(&with_total)[1], [update]);
    assert!(present(&huge_orders).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn b2_the_present_state_of_a_query_starts_another_one() -> Result<()> {
    let big_orders = big_orders().await?;
    let live = reader(HUGE_ORDERS, &big_orders).await?;
    for change in [
        order("1", 600),
        order("2", 200),
        order("3", 500),
        order("4", 90),
        order("5", 800),
        update("3", 300),
        update("2", 900),
    ] {
        pass(&big_orders, [&live], change).await?;
    }

    let started = reader(HUGE_ORDERS, &big_orders).await?;
    let (_, rows) = big_orders.present_state(OUT).await?;
    started.load("big-orders", rows).await?;

    // The same rows, with the same keys.
    let by_key = |mut rows: Changes| {
        rows.sort_by(|a, b| a.id().cmp(b.id()));
        rows
    };
    let (_, of_live) = live.present_state(OUT).await?;
    let (_, of_started) = started.present_state(OUT).await?;
    assert_eq!(short(&of_live).len(), 3);
    assert_eq!(by_key(of_started), by_key(of_live));

    // A later change finds the row that the starting data brought.
    pass(&big_orders, [&live, &started], Change::delete("5")).await?;
    let gone = [r#"- {"id":"5"}"#.to_owned()];
    assert_eq!(sent(&live).last(), Some(&gone.to_vec()));
    assert_eq!(sent(&started).last(), Some(&gone.to_vec()));
    Ok(())
}

#[tokio::test]
async fn the_label_of_the_rows_is_the_one_that_the_sender_names() -> Result<()> {
    let row = Change::insert(Row::new("k").set("id", "7").set("total", 600));
    for (label, rows) in [("BigOrder", 1), ("Result", 0)] {
        let graph = query_of(HUGE_ORDERS, "big-orders").await?;
        graph
            .side()
            .set_input_schema("big-orders", [Schema::row(label)]);
        graph.step("big-orders", row.clone()).await?;
        assert_eq!(sent(&graph).len(), rows, "{label}");
    }

    // A sender that names none is told to the user, instead of matching nothing.
    let mut graph = query_of(HUGE_ORDERS, "big-orders").await?;
    let error = graph.step("big-orders", row).await.unwrap_err();
    assert!(!error.is_retryable());
    assert!(error.to_string().contains("names no label"), "{error}");
    graph.start().await?;
    // The row goes by its key, for which no label is needed.
    graph.step("big-orders", Change::delete("k")).await?;
    Ok(())
}
