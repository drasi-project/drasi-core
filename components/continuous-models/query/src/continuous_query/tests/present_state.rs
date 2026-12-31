// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::collections::BTreeMap;

use super::*;

const BY_CUSTOMER: &str = "MATCH (o:Order) RETURN o.customer AS customer, count(o) AS orders, \
                           sum(o.total) AS total, min(o.total) AS least";

fn order_of(id: &str, customer: &str, total: i64) -> Node {
    order_node(id, total).set("customer", customer)
}

/// The rows that a reader has who applied every change. Each change must fit the
/// rows that it changes.
fn added_up(changes: &[Change]) -> BTreeMap<String, Item> {
    let mut rows = BTreeMap::new();
    for change in changes {
        let before = match change.item() {
            Some(row) => rows.insert(change.id().to_owned(), row.clone()),
            None => rows.remove(change.id()),
        };
        assert_eq!(before.as_ref(), change.before());
        assert_eq!(change.is_insert(), before.is_none());
    }
    rows
}

#[tokio::test]
async fn b2_the_present_state_is_all_changes_added_up() -> Result<()> {
    let with_filter = "MATCH (o:Order) WITH o.customer AS customer, count(o) AS orders \
                       WHERE orders > 1 RETURN customer, orders";
    for text in [BIG_ORDERS, BY_CUSTOMER, with_filter] {
        let (mut graph, elements) = troubled(text).await?;
        let mut orders: BTreeMap<String, (String, i64)> = BTreeMap::new();
        let mut random = 7_u64;
        let mut next = |below: u64| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (random >> 33) % below
        };
        let mut failures = 0;
        for _ in 0..300 {
            let mut changes = Changes::new();
            for _ in 0..=next(3) {
                let id = next(12).to_string();
                if next(4) == 0 {
                    orders.remove(&id);
                    changes.push(Change::delete(id));
                    continue;
                }
                let customer = ["ann", "bob", "cid"][next(3) as usize];
                let total = 80 + 10 * next(6) as i64;
                let node = order_of(&id, customer, total);
                let is_new = orders.insert(id, (customer.to_owned(), total)).is_none();
                changes.push(if is_new {
                    Change::insert(node)
                } else {
                    Change::update(node)
                });
            }
            let record = graph.record("orders", changes);
            if next(5) == 0 {
                elements.next_write(Trouble::Fails);
                if graph.step_record(record.clone()).await.is_ok() {
                    // It wrote no element.
                    elements.no_trouble();
                    continue;
                }
                failures += 1;
                graph.start().await?;
            }
            graph.step_record(record).await?;
        }
        assert!(failures > 30, "{failures} steps failed");

        let (_, present) = graph.present_state(OUT).await?;
        assert!(present.iter().all(Change::is_insert));
        assert_eq!(added_up(&present), added_up(&graph.side().sent(OUT)));

        // And it is right.
        let mut expected: Vec<Json> = Vec::new();
        if text == BIG_ORDERS {
            let big = orders.iter().filter(|(_, (_, total))| *total >= 100);
            expected.extend(big.map(|(id, (_, total))| json!({ "id": id, "total": total })));
        } else {
            for customer in ["ann", "bob", "cid"] {
                let totals = orders.values().filter(|(of, _)| of == customer);
                let totals: Vec<_> = totals.map(|(_, total)| *total).collect();
                let count = totals.len();
                if text == BY_CUSTOMER && count > 0 {
                    let (sum, least) = (totals.iter().sum::<i64>(), totals.iter().min());
                    expected.push(json!({
                        "customer": customer, "orders": count, "total": sum as f64,
                        "least": least.map(|least| *least as f64),
                    }));
                } else if text == with_filter && count > 1 {
                    expected.push(json!({ "customer": customer, "orders": count }));
                }
            }
        }
        let mut expected: Vec<_> = expected.iter().map(|row| format!("+ {row}")).collect();
        expected.sort();
        // The engine gives `least` now as an integer and now as a float.
        let numbers = |rows: Vec<String>| rows.join(" ").replace(".0", "");
        assert_eq!(numbers(short(&present)), numbers(expected), "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn c6_one_record_gives_the_net_change() -> Result<()> {
    let graph = query(BIG_ORDERS).await?;
    // No row before, and none after.
    let changes = vec![order("7", 100), update("7", 150), update("7", 90)];
    graph.step("orders", changes).await?;
    assert!(sent(&graph).is_empty());
    let changes = vec![update("7", 100), update("7", 150)];
    graph.step("orders", changes).await?;
    let changes = vec![update("7", 200), Change::delete("7"), order("7", 300)];
    graph.step("orders", changes).await?;
    // Back to the row of before: nothing.
    let changes = vec![Change::delete("7"), order("7", 300)];
    graph.step("orders", changes).await?;
    let expected = [
        [r#"+ {"id":"7","total":150}"#],
        [r#"{"id":"7","total":150} > {"id":"7","total":300}"#],
    ];
    assert_eq!(sent(&graph), expected);
    assert_eq!(present(&graph).await?, [r#"+ {"id":"7","total":300}"#]);
    Ok(())
}

#[tokio::test]
async fn c6_an_aggregate_is_right_after_a_step_that_was_undone() -> Result<()> {
    let (mut graph, elements) = troubled(BY_CUSTOMER).await?;
    let changes = vec![
        Change::insert(order_of("1", "ann", 100)),
        Change::insert(order_of("2", "ann", 50)),
    ];
    graph.step("orders", changes).await?;
    // The first change is evaluated, and the second one fails.
    let record = graph.record(
        "orders",
        vec![
            Change::insert(order_of("3", "ann", 10)),
            Change::delete("2"),
        ],
    );
    elements.fail_after_reads(1);
    assert!(graph.step_record(record.clone()).await.is_err());
    graph.start().await?;
    graph.step_record(record).await?;
    // The order moves to another customer: two rows change.
    graph
        .step("orders", Change::update(order_of("1", "bob", 100)))
        .await?;
    let row = |customer: &str, orders: u32, total: f64, least: f64| json!({ "customer": customer, "orders": orders, "total": total, "least": least });
    // The engine gives this `least` as an integer.
    let one_left = json!({ "customer": "ann", "orders": 1, "total": 10.0, "least": 10 });
    let ann = [
        row("ann", 2, 150.0, 50.0),
        row("ann", 2, 110.0, 10.0),
        one_left,
    ];
    let expected = [
        vec![format!("+ {}", ann[0])],
        vec![format!("{} > {}", ann[0], ann[1])],
        vec![
            format!("+ {}", row("bob", 1, 100.0, 100.0)),
            format!("{} > {}", ann[1], ann[2]),
        ],
    ];
    assert_eq!(sent(&graph), expected);
    // Now it gives it as a float, and the row is the same.
    let changes = vec![
        Change::insert(order_of("4", "ann", 10)),
        Change::delete("4"),
    ];
    graph.step("orders", changes).await?;
    assert_eq!(sent(&graph).len(), expected.len());
    Ok(())
}

#[tokio::test]
async fn b2_a_group_goes_with_its_last_item() -> Result<()> {
    let text = "MATCH (o:Order) RETURN o.customer AS customer, sum(o.total) AS total";
    let graph = query(text).await?;
    let of = |id: &str, total| Change::insert(order_of(id, "ann", total));
    let row = |total: f64| json!({ "customer": "ann", "total": total });
    // A total of 0 does not say that there are no orders.
    graph
        .step("orders", vec![of("1", 5), of("2", 0), of("3", 0)])
        .await?;
    graph.step("orders", Change::delete("1")).await?;
    graph.step("orders", Change::delete("2")).await?;
    assert_eq!(present(&graph).await?, [format!("+ {}", row(0.0))]);
    graph.step("orders", Change::delete("3")).await?;
    assert!(present(&graph).await?.is_empty());
    graph.step("orders", of("4", 7)).await?;
    // The order moves: one group goes, and another comes.
    let moved = Change::update(order_of("4", "bob", 7));
    graph.step("orders", moved).await?;
    let bob = json!({ "customer": "bob", "total": 7.0 });
    let expected = [
        vec![format!("+ {}", row(5.0))],
        vec![format!("{} > {}", row(5.0), row(0.0))],
        vec![format!("- {}", row(0.0))],
        vec![format!("+ {}", row(7.0))],
        vec![format!("+ {bob}"), format!("- {}", row(7.0))],
    ];
    assert_eq!(sent(&graph), expected);
    Ok(())
}

#[tokio::test]
async fn b2_a_group_goes_when_one_change_takes_all_its_items() -> Result<()> {
    let text = "MATCH (c:Customer)-[:PLACED]->(o:Order) \
                RETURN c.id AS customer, count(o) AS orders";
    let graph = query_of(text, "shop").await?;
    let ann = Change::insert(Node::new("Customer", "ann").set("id", "ann"));
    let placed = |id: &str, order: &str| Change::insert(Relation::new("PLACED", id, "ann", order));
    let all = vec![
        ann,
        order("1", 1),
        order("2", 1),
        placed("a", "1"),
        placed("b", "2"),
    ];
    graph.step("shop", all).await?;
    assert_eq!(
        present(&graph).await?,
        [r#"+ {"customer":"ann","orders":2}"#]
    );
    graph.step("shop", Change::delete("ann")).await?;
    assert!(present(&graph).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn b2_the_one_row_of_an_aggregate_without_groups_stays() -> Result<()> {
    let graph = query("MATCH (o:Order) RETURN count(o) AS orders").await?;
    graph.step("orders", order("1", 5)).await?;
    graph.step("orders", Change::delete("1")).await?;
    assert_eq!(present(&graph).await?, [r#"+ {"orders":0}"#]);
    Ok(())
}
