// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A group has its row as long as it has a member, whatever its values come to.

use super::*;

const TOTALS: [&str; 3] = [
    "MATCH (o:Order) RETURN o.customer AS customer, sum(o.total) AS total",
    "MATCH (o:Order) WITH o.customer AS customer, sum(o.total) AS total \
     RETURN customer, total",
    "MATCH (o:Order) WITH o.customer AS customer, sum(o.total) AS total \
     WITH customer, total WHERE total < 100 RETURN customer, max(total) AS total",
];

fn of_ann(id: &str, total: impl IntoValue) -> Change {
    let order = Node::new("Order", id).set("total", total);
    Change::insert(order.set("customer", "ann"))
}

fn row(total: impl Into<Json>) -> String {
    let total: Json = total.into();
    format!("+ {}", json!({ "customer": "ann", "total": total }))
}

#[tokio::test]
async fn a_group_whose_sum_becomes_zero_keeps_its_row() -> Result<()> {
    for text in TOTALS {
        let graph = query(text).await?;
        let orders = vec![of_ann("1", 5), of_ann("2", 0), of_ann("3", 0)];
        graph.step("orders", orders).await?;
        assert_eq!(present(&graph).await?, [row(5.0)], "{text}");
        graph.step("orders", Change::delete("1")).await?;
        assert_eq!(present(&graph).await?, [row(0.0)], "{text}");
        graph.step("orders", Change::delete("2")).await?;
        assert_eq!(present(&graph).await?, [row(0.0)], "{text}");
        graph.step("orders", Change::delete("3")).await?;
        assert!(present(&graph).await?.is_empty(), "{text}");
        // It comes back with its next member.
        graph.step("orders", of_ann("4", 7)).await?;
        assert_eq!(present(&graph).await?, [row(7.0)], "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn a_group_without_members_has_no_row_whatever_is_left_of_its_sum() -> Result<()> {
    for text in TOTALS {
        let graph = query(text).await?;
        let orders = vec![of_ann("1", 0.1), of_ann("2", 0.2)];
        graph.step("orders", orders).await?;
        assert_eq!(present(&graph).await?.len(), 1, "{text}");
        for id in ["1", "2"] {
            graph.step("orders", Change::delete(id)).await?;
        }
        assert!(present(&graph).await?.is_empty(), "{text}");
    }
    Ok(())
}

/// A group of the first part is one member of the second.
#[tokio::test]
async fn an_empty_group_is_no_member_of_the_next_part() -> Result<()> {
    let text = "MATCH (o:Order) WITH o.customer AS customer, sum(o.total) AS total \
                RETURN count(customer) AS customers, 1 AS one";
    let graph = query(text).await?;
    let customers = |count: i64| format!("+ {}", json!({ "customers": count, "one": 1 }));
    let orders = vec![of_ann("1", 0.1), of_ann("2", 0.2), of_ann("3", 0)];
    graph.step("orders", orders).await?;
    assert_eq!(present(&graph).await?, [customers(1)]);
    for (id, left) in [("1", 1), ("2", 1), ("3", 0)] {
        graph.step("orders", Change::delete(id)).await?;
        assert_eq!(present(&graph).await?, [customers(left)], "{id}");
    }
    Ok(())
}

#[tokio::test]
async fn a_result_without_a_key_keeps_its_one_row() -> Result<()> {
    for (text, none) in [
        ("MATCH (o:Order) RETURN count(o) AS n", json!({ "n": 0 })),
        (
            "MATCH (o:Order) RETURN count(o) AS n, 1 AS one",
            json!({ "n": 0, "one": 1 }),
        ),
        (
            "MATCH (o:Order) RETURN count(o) AS n, 1 + 1 AS two",
            json!({ "n": 0, "two": 2 }),
        ),
    ] {
        let graph = query(text).await?;
        graph.step("orders", of_ann("1", 5)).await?;
        assert_eq!(present(&graph).await?.len(), 1, "{text}");
        graph.step("orders", Change::delete("1")).await?;
        assert_eq!(present(&graph).await?, [format!("+ {none}")], "{text}");
    }
    Ok(())
}

#[test]
fn the_name_of_the_count_of_members_is_refused_in_a_text() {
    for text in [
        "MATCH (o:Order) RETURN o.id AS `\0members`, count(o) AS n",
        "MATCH (o:Order) WITH o.id AS `a\0b` RETURN `a\0b` AS id",
    ] {
        let settings = json!({ "query": text });
        let (index, session) = memory();
        let graph = LoneComponent::with_index::<ContinuousQuery>(settings, index, session);
        let error = graph
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert_eq!(error, "`query`: the text has a NUL character");
    }
}
