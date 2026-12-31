// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{pin::pin, task::Poll};

use drasi_contracts::contract::ComponentType;

use super::*;

#[test]
fn the_kind_is_the_one_kind_of_a_continuous_query() -> Result<()> {
    let component = ComponentType::of::<ContinuousQuery>()?;
    assert_eq!(component.kind().to_string(), crate::QUERY_KIND);
    assert!(component.gives_state());
    Ok(())
}

#[tokio::test]
async fn an_order_comes_changes_and_goes() -> Result<()> {
    let graph = query(BIG_ORDERS).await?;
    graph.step("orders", order("7", 100)).await?;
    graph.step("orders", update("7", 150)).await?;
    graph.step("orders", update("7", 90)).await?;
    graph.step("orders", update("7", 80)).await?;
    graph.step("orders", update("7", 100)).await?;
    graph.step("orders", Change::delete("7")).await?;
    let expected = [
        [r#"+ {"id":"7","total":100}"#],
        [r#"{"id":"7","total":100} > {"id":"7","total":150}"#],
        [r#"- {"id":"7","total":150}"#],
        [r#"+ {"id":"7","total":100}"#],
        [r#"- {"id":"7","total":100}"#],
    ];
    assert_eq!(sent(&graph), expected);
    // It is the same row each time, and its key is a text of 16 digits.
    let ids: Vec<_> = graph
        .side()
        .sent(OUT)
        .iter()
        .map(|c| c.id().to_owned())
        .collect();
    assert_eq!(
        (ids[0].len(), ids.iter().all(|id| *id == ids[0])),
        (16, true)
    );
    Ok(())
}

#[tokio::test]
async fn c8_a_row_has_the_source_time_of_its_change() -> Result<()> {
    let graph = query(BIG_ORDERS).await?;
    let time = SourceTime::from_millis(5000);
    let later = SourceTime::from_millis(6000);
    let changes = vec![
        order("1", 100).at(time),
        order("2", 100),
        order("3", 100).at(later),
    ];
    graph.step("orders", changes).await?;
    // The second change names no time: it has the time of the push, and not that of the
    // change beside it.
    let pushed = SourceTime::from_millis(BEGIN.as_millis());
    let times = |rows: &[Change]| {
        let mut times: Vec<_> = rows.iter().map(Change::time).collect();
        times.sort();
        times
    };
    let expected = [Some(time), Some(later), Some(pushed)];
    assert_eq!(times(&graph.side().sent(OUT)), expected);
    let (_, present) = graph.present_state(OUT).await?;
    assert_eq!(times(&present), expected);
    Ok(())
}

#[tokio::test]
async fn c5_the_order_of_the_sender_counts_and_not_the_source_time() -> Result<()> {
    let graph = query(BIG_ORDERS).await?;
    let at = SourceTime::from_millis;
    graph.step("orders", order("7", 100).at(at(2000))).await?;
    graph.step("orders", update("7", 150).at(at(1000))).await?;
    graph
        .step("orders", Change::delete("7").at(at(500)))
        .await?;
    graph.step("orders", order("7", 200).at(at(100))).await?;
    let totals: Vec<_> = graph
        .side()
        .sent(OUT)
        .iter()
        .map(|c| c.number("total"))
        .collect();
    assert_eq!(totals, [Some(100.0), Some(150.0), None, Some(200.0)]);
    Ok(())
}

#[tokio::test]
async fn c6_a_step_that_fails_half_way_leaves_nothing_and_its_record_counts_once() -> Result<()> {
    let (mut graph, elements) = troubled(BIG_ORDERS).await?;
    let record = graph.record("orders", vec![order("6", 120), order("7", 100)]);
    elements.next_write(Trouble::Fails);
    let error = graph.step_record(record.clone()).await.unwrap_err();
    assert!(error.is_retryable(), "{error:?}");
    assert!(sent(&graph).is_empty());
    graph.start().await?;
    assert!(present(&graph).await?.is_empty());

    graph.step_record(record).await?;
    let rows = [r#"+ {"id":"6","total":120}"#, r#"+ {"id":"7","total":100}"#];
    assert_eq!(sent(&graph), [rows]);
    assert_eq!(present(&graph).await?, rows);
    Ok(())
}

#[tokio::test]
async fn c6_a_step_whose_result_is_not_taken_leaves_nothing() -> Result<()> {
    let graph = query(BIG_ORDERS).await?;
    let record = graph.record("orders", order("7", 100));
    graph.step_not_taken(record.clone()).await?;
    graph.step_record(record).await?;
    assert_eq!(sent(&graph), [[r#"+ {"id":"7","total":100}"#]]);
    Ok(())
}

#[tokio::test]
async fn c6_a_step_that_is_dropped_leaves_nothing_and_its_record_counts_once() -> Result<()> {
    let (graph, elements) = troubled(BIG_ORDERS).await?;
    graph.step("orders", order("7", 100)).await?;
    let record = graph.record("orders", update("7", 150));
    elements.next_write(Trouble::Hangs);
    {
        let mut step = pin!(graph.step_record(record.clone()));
        std::future::poll_fn(|context| {
            assert!(step.as_mut().poll(context).is_pending());
            Poll::Ready(())
        })
        .await;
    }
    assert_eq!(present(&graph).await?, [r#"+ {"id":"7","total":100}"#]);

    graph.step_record(record).await?;
    let update = r#"{"id":"7","total":100} > {"id":"7","total":150}"#;
    assert_eq!(sent(&graph)[1..], [[update]]);
    Ok(())
}

#[tokio::test]
async fn an_error_of_the_data_is_permanent_and_one_of_the_store_can_pass() -> Result<()> {
    // `trueFor` wants a condition, and a total is none.
    let text = "MATCH (o:Order) RETURN o.id AS id, drasi.trueFor(o.total, 10) AS held";
    let (mut graph, elements) = troubled(text).await?;
    let error = graph.step("orders", order("7", 100)).await.unwrap_err();
    assert!(!error.is_retryable(), "{error:?}");
    graph.start().await?;
    // So is a time that is not in milliseconds.
    let nanoseconds = SourceTime::from_millis(1_700_000_000_000_000_000);
    let error = graph.step("orders", order("7", 100).at(nanoseconds));
    assert!(!error.await.unwrap_err().is_retryable());
    graph.start().await?;

    elements.fail_after_reads(0);
    let error = graph.step("orders", order("7", 100)).await.unwrap_err();
    assert!(error.is_retryable(), "{error:?}");
    // The engine wraps an error of the store that a function meets.
    let of_a_function = |error| {
        let error = FunctionEvaluationError::EvaluationError(Box::new(error));
        EvaluationError::FunctionError(FunctionError::new("drasi.trueFor", error))
    };
    let io_error = EvaluationError::IndexError(IndexError::IoError);
    assert!(failed(of_a_function(io_error)).is_retryable());
    assert!(!failed(of_a_function(EvaluationError::DivideByZero)).is_retryable());
    Ok(())
}

#[tokio::test]
async fn an_error_of_the_store_that_always_comes_back_is_permanent() -> Result<()> {
    let (mut graph, elements) = troubled(BIG_ORDERS).await?;
    for (error, passes) in [
        (IndexError::IoError, true),
        (IndexError::connection_failed(std::fmt::Error), true),
        (IndexError::other(std::fmt::Error), true),
        (IndexError::CorruptedData, false),
        (IndexError::NotSupported, false),
        (IndexError::ArchiveNotEnabled, false),
        (IndexError::UnknownStore("disk".to_owned()), false),
    ] {
        let name = format!("{error:?}");
        elements.fail_next_read(error);
        let error = graph.step("orders", order("7", 100)).await.unwrap_err();
        assert_eq!(error.is_retryable(), passes, "{name}");
        graph.start().await?;
    }
    assert!(!of_the_store(IndexError::CorruptedData).is_retryable());
    assert!(of_the_store(IndexError::IoError).is_retryable());
    Ok(())
}

#[tokio::test]
async fn values_and_whole_nodes_keep_their_types_in_the_state() -> Result<()> {
    let text = "MATCH (o:Order) RETURN o AS item, o.placed AS placed, o.price AS price, \
                o.lines AS lines, o.nothing AS nothing";
    let placed = "2026-12-30T10:00:00+02:00";
    let placed = chrono::DateTime::parse_from_rfc3339(placed)?;
    let node = |price: f64| {
        let node = Node::new("Order", "7").set("placed", placed);
        node.set("price", price).set("lines", vec![1, 2])
    };
    let graph = query(text).await?;
    graph.step("orders", Change::insert(node(2.0))).await?;
    let (_, present) = graph.present_state(OUT).await?;
    assert_eq!(present, graph.side().sent(OUT));
    let row = &present[0];
    assert_eq!(row.get("placed"), Some(&placed.into_value()));
    assert_eq!(row.get("price"), Some(&2.0.into_value()));
    assert_eq!(row.get("lines"), Some(&vec![1, 2].into_value()));
    assert_eq!(row.get("nothing"), Some(&Value::default()));
    assert!(matches!(row.get("item"), Some(value) if !value.is_null()));

    graph.step("orders", Change::update(node(3.0))).await?;
    let sent = graph.side().sent(OUT);
    assert_eq!(sent[1].before(), row.item());
    Ok(())
}

#[tokio::test]
async fn relations_go_from_their_first_node_to_their_second() -> Result<()> {
    let text = "MATCH (c:Customer)-[p:PLACED]->(o:Order) RETURN c.id AS customer, o.id AS id";
    let graph = query_of(text, "shop").await?;
    let customer = Change::insert(Node::new("Customer", "ann").set("id", "ann"));
    let placed = Change::insert(Relation::new("PLACED", "p1", "ann", "7"));
    let backwards = Change::insert(Relation::new("PLACED", "p2", "8", "ann"));
    let changes = vec![customer, order("7", 1), order("8", 1), placed, backwards];
    graph.step("shop", changes).await?;
    assert_eq!(sent(&graph), [[r#"+ {"customer":"ann","id":"7"}"#]]);
    graph.step("shop", Change::delete("p1")).await?;
    assert_eq!(sent(&graph)[1], [r#"- {"customer":"ann","id":"7"}"#]);
    Ok(())
}

#[tokio::test]
async fn a_query_that_is_not_started_takes_no_record() -> Result<()> {
    let mut graph = query(BIG_ORDERS).await?;
    graph.step("orders", order("7", 100)).await?;
    graph.stop(StopMode::Drain).await?;
    assert!(graph.step("orders", update("7", 150)).await.is_err());
    // After a start it goes on with its data.
    graph.start().await?;
    graph.step("orders", update("7", 150)).await?;
    let update = r#"{"id":"7","total":100} > {"id":"7","total":150}"#;
    assert_eq!(sent(&graph)[1], [update]);
    Ok(())
}

#[tokio::test]
async fn a_node_is_found_by_each_of_its_labels() -> Result<()> {
    let ann = Node::new("User", "ann").set("id", "ann");
    let staff = ann.clone().and_label("Staff");
    for (pattern, of_staff, of_user) in [
        ("(u:User)", 1, 1),
        ("(u:Staff)", 1, 0),
        ("(u:Guest|Staff)", 1, 0),
        ("(u:Guest)", 0, 0),
    ] {
        let graph = query_of(&format!("MATCH {pattern} RETURN u.id AS id"), "users").await?;
        graph.step("users", Change::insert(staff.clone())).await?;
        assert_eq!(present(&graph).await?.len(), of_staff, "{pattern}");
        // She is no longer a member of the staff.
        graph.step("users", Change::update(ann.clone())).await?;
        assert_eq!(present(&graph).await?.len(), of_user, "{pattern}");
    }
    Ok(())
}

#[tokio::test]
async fn an_update_is_the_whole_item() -> Result<()> {
    let text = "MATCH (o:Order) RETURN o.id AS id, o.total AS total";
    let graph = query(text).await?;
    graph.step("orders", order("7", 100)).await?;
    let without_total = Node::new("Order", "7").set("id", "7");
    graph.step("orders", Change::update(without_total)).await?;
    assert_eq!(present(&graph).await?, [r#"+ {"id":"7","total":null}"#]);
    Ok(())
}

/// The rows that a user expects: an order without a share has no row, and an order
/// that is gone has none.
#[tokio::test]
#[ignore = "a fault of today: the engine leaves the change out without an error, so the old \
            row of order 7 stays with its old share, also after the order is deleted"]
async fn an_order_whose_total_becomes_zero_loses_its_row() -> Result<()> {
    let graph = query("MATCH (o:Order) RETURN o.id AS id, 100 / o.total AS share").await?;
    let row = |id: &str, share: f64| format!("+ {}", json!({ "id": id, "share": share }));
    // The step succeeds, and only the row of the order with 0 is left out.
    let orders = vec![order("6", 10), order("7", 10), order("8", 0)];
    graph.step("orders", orders).await?;
    assert_eq!(present(&graph).await?, [row("6", 10.0), row("7", 10.0)]);

    graph.step("orders", update("7", 0)).await?;
    let after_the_update = present(&graph).await?;
    graph.step("orders", Change::delete("7")).await?;
    let after_the_delete = present(&graph).await?;
    let only_six = vec![row("6", 10.0)];
    assert_eq!(
        (after_the_update, after_the_delete),
        (only_six.clone(), only_six)
    );
    Ok(())
}
