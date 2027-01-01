// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How many rows the state says that there are. The metric `live_results` shows that number.

use std::collections::BTreeMap;

use drasi_contracts::contract::graph_side::StepWrites;

use super::*;

async fn live_rows(graph: &LoneComponent) -> Result<Option<u64>> {
    graph.state().get("live_rows").await
}

/// The store refuses it, for example. The record comes again then.
#[tokio::test]
async fn a_step_that_fails_leaves_the_number_of_rows() -> Result<()> {
    let graph = query(BIG_ORDERS).await?;
    graph.step("orders", order("1", 150)).await?;
    let record = graph.record("orders", order("2", 200));
    graph.step_not_taken(record.clone()).await?;
    assert_eq!(live_rows(&graph).await?, Some(1));
    graph.step_record(record).await?;
    assert_eq!(live_rows(&graph).await?, Some(2));
    Ok(())
}

/// Its first step does, also one that only changes a row.
#[tokio::test]
async fn a_query_with_rows_of_an_earlier_build_counts_them_once() -> Result<()> {
    for (first, rows) in [(order("3", 300), 3), (update("1", 160), 2)] {
        let mut graph = query(BIG_ORDERS).await?;
        let orders = vec![order("1", 150), order("2", 200)];
        graph.step("orders", orders).await?;
        graph.stop(StopMode::Drain).await?;
        let entry = (String::new(), "live_rows".to_owned());
        graph.side().take(StepWrites {
            state: BTreeMap::from([(entry, None)]),
            ..StepWrites::default()
        })?;
        assert_eq!(live_rows(&graph).await?, None);
        graph.start().await?;
        graph.step("orders", first).await?;
        assert_eq!(live_rows(&graph).await?, Some(rows));
        graph.step("orders", Change::delete("1")).await?;
        assert_eq!(live_rows(&graph).await?, Some(rows - 1));
    }
    Ok(())
}

#[tokio::test]
async fn a_group_that_becomes_empty_is_a_row_less() -> Result<()> {
    let graph = query("MATCH (o:Order) RETURN o.city AS city, count(o) AS orders").await?;
    let order = |id: &str, city: &str| Change::insert(order_node(id, 100).set("city", city));
    let orders = vec![order("1", "Oslo"), order("2", "Oslo"), order("3", "Rome")];
    graph.step("orders", orders).await?;
    for (gone, rows) in [("1", 2), ("2", 1)] {
        graph.step("orders", Change::delete(gone)).await?;
        assert_eq!(live_rows(&graph).await?, Some(rows), "{gone}");
    }
    Ok(())
}
