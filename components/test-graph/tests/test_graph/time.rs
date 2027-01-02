// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Graph Time, which only the test moves (C5, C8, C10).

use drasi_test_graph::{prelude::*, BEGINNING};

use crate::{components::Unpaid, ids, order};

const MINUTE: Duration = Duration::from_secs(60);

#[tokio::test]
async fn c8_the_graph_time_begins_at_a_fixed_moment_and_stands_still() -> Result<()> {
    assert_eq!(BEGINNING, "2020-01-01T00:00:00Z".parse()?);
    let graph = TestGraph::of::<Unpaid>(json!({ "withinMs": 1000 })).await?;
    let late = graph.set_graph_time("2019-12-31T00:00:00Z".parse()?).await;
    let late = late.expect_err("it never goes back");
    assert_eq!(
        late.to_string(),
        "the Graph Time is 2020-01-01T00:00:00.000Z and never goes back: it cannot be \
         2019-12-31T00:00:00.000Z"
    );
    // The time that the graph gives to a change that has none is the time of the test.
    let time = |orders: &Script| orders.records().last().map(Record::source_time);
    let graph = TestGraph::from_yaml(
        "
version: 1
sources: { orders: { kind: test.source/scripted } }
reactions: { audit: { kind: test.reaction/scripted, inputs: [orders] } }
",
    )
    .await?;
    let audit = graph.script("audit");
    graph.send("orders", order("1", 1)).await?;
    graph.settled().await?;
    assert_eq!(time(&audit), Some("2020-01-01T00:00:00Z".parse()?));
    graph.advance(30 * MINUTE).await?;
    graph.send("orders", order("2", 1)).await?;
    graph.settled().await?;
    assert_eq!(time(&audit), Some("2020-01-01T00:30:00Z".parse()?));
    // A change that says its time keeps it, and is equal only to one that says the same.
    let at = "2026-05-01T00:00:00Z".parse()?;
    graph.send("orders", order("3", 1).at(at)).await?;
    graph.settled().await?;
    assert_eq!(graph.sent("audit")[2..], [order("3", 1).at(at)]);
    let all = [order("1", 1), order("2", 1), order("3", 1).at(BEGIN)];
    assert_ne!(graph.sent("audit"), all);
    Ok(())
}

const BEGIN: SourceTime = SourceTime::from_millis(BEGINNING.as_millis());

/// C10: a due notice belongs to the work, and one for later does not.
#[tokio::test]
async fn c10_a_notice_comes_when_the_test_moves_the_time() -> Result<()> {
    let settings = json!({ "withinMs": 30 * 60_000 });
    let graph = TestGraph::of::<Unpaid>(settings).await?;
    for id in ["1", "2"] {
        graph.send("orders", order(id, 250)).await?;
    }
    graph.settled().await?;
    graph.advance(20 * MINUTE).await?;
    graph.send("orders", order("3", 250)).await?;
    let payment = Change::insert(Node::new("Payment", "p").set("order", "1"));
    graph.send("payments", payment).await?;
    graph.settled().await?;
    assert!(graph.sent("unpaid").is_empty());

    graph.advance(10 * MINUTE).await?;
    graph.settled().await?;
    assert_eq!(ids(&graph, "unpaid"), ["2"]);
    graph.set_graph_time(BEGINNING + 50 * MINUTE).await?;
    graph.settled().await?;
    assert_eq!(ids(&graph, "unpaid"), ["2", "3"]);
    Ok(())
}

/// Without `settled`, a notice comes at once too, and not when the graph happens to look.
#[tokio::test]
async fn c10_a_move_of_the_time_wakes_who_waits_for_it() -> Result<()> {
    let graph = TestGraph::of::<Unpaid>(json!({ "withinMs": 1000 })).await?;
    let began = std::time::Instant::now();
    for round in 1..=20 {
        graph.send("orders", order("1", 250)).await?;
        graph.settled().await?;
        graph.advance(Duration::from_secs(1)).await?;
        graph.wait_for("unpaid", round).await?;
    }
    // A look of the graph by itself is up to a second away.
    let took = began.elapsed();
    assert!(took < Duration::from_secs(10), "{took:?}");
    Ok(())
}

const JOINED: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
  payments: { kind: test.source/scripted }
reactions:
  audit:
    kind: test.reaction/scripted
    config: { inputs: [orders, payments] }
    inputs: [{ from: orders, toPort: orders }, { from: payments, toPort: payments }]
    reorderWindowMs: 60000
";

/// The moment this many seconds after the beginning.
fn at(seconds: u64) -> SourceTime {
    SourceTime::from_millis(BEGIN.as_millis() + 1000 * seconds)
}

/// C5: a join with a window holds a record back for the other input, and only the time or
/// a record of that input lets it go.
#[tokio::test]
async fn c5_a_record_waits_its_window_until_the_test_moves_the_time() -> Result<()> {
    let graph = TestGraph::from_yaml(JOINED).await?;
    graph.send("orders", order("2", 1).at(at(2))).await?;
    graph.settled().await?;
    assert!(graph.sent("audit").is_empty());
    graph.send("payments", order("1", 1).at(at(1))).await?;
    graph.settled().await?;
    assert_eq!(ids(&graph, "audit"), ["1"]);
    graph.advance(MINUTE).await?;
    graph.settled().await?;
    assert_eq!(ids(&graph, "audit"), ["1", "2"]);
    Ok(())
}

/// C5: what the order waited in the process before does not count, when `payments` is back
/// before `audit` works again.
#[tokio::test]
async fn c5_a_record_waits_its_window_again_after_a_crash() -> Result<()> {
    let graph = TestGraph::from_yaml(JOINED).logged().await?;
    graph.send("orders", order("2", 1).at(at(2))).await?;
    graph.advance(MINUTE / 2).await?;
    graph.settled().await?;
    graph.script("disk").crash_at_write(1);
    let lost = graph.send("payments", order("lost", 1)).await;
    assert!(lost.is_err());

    let gate = graph.script("audit").hold(Hook::Start);
    let (restarted, back) = tokio::join!(graph.restart(), async {
        gate.entered().await?;
        for source in ["orders", "payments"] {
            graph.script(source).wait_run().await?;
        }
        gate.release();
        Ok::<_, Error>(())
    });
    back?;
    restarted?;
    graph.advance(MINUTE / 2).await?;
    graph.settled().await?;
    assert!(graph.sent("audit").is_empty());
    graph.advance(MINUTE).await?;
    graph.settled().await?;
    assert_eq!(ids(&graph, "audit"), ["2"]);
    Ok(())
}
