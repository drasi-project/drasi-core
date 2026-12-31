// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::contract::{
    graph_side::{self, GraphSide, MarkRecord, ReadInPort, ReadPorts},
    testing::TestSide,
    ComponentObject, ComponentType,
};
use drasi_core::interface::SessionGuard;

use super::*;

/// The orders that have been big for half an hour.
const HELD: &str = "MATCH (o:Order) \
                    WHERE drasi.trueFor(o.total >= 100, duration({ minutes: 30 })) \
                    RETURN o.id AS id";

const fn minutes(minutes: u64) -> Duration {
    Duration::from_secs(60 * minutes)
}

fn row(id: &str) -> String {
    format!("+ {}", json!({ "id": id }))
}

/// A value that the engine does not have yet is null, also inside a list or an object,
/// and the inner form of the engine reaches no reader.
#[tokio::test]
async fn c10_a_value_that_is_not_there_yet_is_null_until_it_is() -> Result<()> {
    let graph = query(
        "MATCH (o:Order) \
         WITH o.id AS id, drasi.trueFor(o.total >= 100, duration({ minutes: 30 })) AS held \
         RETURN id, held, [held, 1] AS list, { held: held } AS object",
    )
    .await?;
    graph.step("orders", order("7", 100)).await?;
    let before = json!({ "id": "7", "held": null, "list": [null, 1], "object": { "held": null } });
    assert_eq!(sent(&graph), [[format!("+ {before}")]]);
    assert_eq!(present(&graph).await?, [format!("+ {before}")]);
    // The same again changes nothing.
    graph.step("orders", update("7", 100)).await?;
    assert_eq!(sent(&graph).len(), 1);

    graph.advance(minutes(30)).await?;
    let after = json!({ "id": "7", "held": true, "list": [true, 1], "object": { "held": true } });
    assert_eq!(sent(&graph)[1..], [[format!("{before} > {after}")]]);
    Ok(())
}

/// A notice that comes although nothing is due.
async fn stray_notice(graph: &LoneComponent) -> Result<()> {
    graph.step_notice(DUE, FIRST).await
}

#[tokio::test]
async fn c10_a_row_comes_when_its_time_has_come_and_not_before() -> Result<()> {
    let graph = query(HELD).await?;
    graph.step("orders", order("7", 100)).await?;
    graph.advance(minutes(29)).await?;
    assert!(sent(&graph).is_empty());
    graph.advance(minutes(1)).await?;
    assert_eq!(sent(&graph), [[row("7")]]);
    // The Source Time of the row is the time at which it was due.
    let time = SourceTime::from_millis((BEGIN + minutes(30)).as_millis());
    assert_eq!(graph.side().sent(OUT)[0].time(), Some(time));
    graph.advance(minutes(60)).await?;
    assert_eq!(sent(&graph).len(), 1);
    // The row goes as any other.
    graph.step("orders", update("7", 90)).await?;
    assert!(present(&graph).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn c10_an_order_that_drops_before_its_time_gives_no_row() -> Result<()> {
    let graph = query(HELD).await?;
    graph.step("orders", order("7", 100)).await?;
    graph.advance(minutes(20)).await?;
    graph.step("orders", update("7", 90)).await?;
    graph.advance(minutes(20)).await?;
    // The half hour begins again.
    graph.step("orders", update("7", 100)).await?;
    graph.advance(minutes(29)).await?;
    assert!(sent(&graph).is_empty());
    graph.advance(minutes(1)).await?;
    assert_eq!(sent(&graph), [[row("7")]]);
    Ok(())
}

#[tokio::test]
async fn c10_one_notice_handles_everything_that_is_due() -> Result<()> {
    let graph = query(HELD).await?;
    graph
        .step("orders", vec![order("1", 100), order("2", 100)])
        .await?;
    graph.advance(minutes(10)).await?;
    graph.step("orders", order("3", 100)).await?;
    graph.advance(minutes(5)).await?;
    graph.step("orders", order("4", 100)).await?;
    graph.advance(minutes(15)).await?;
    assert_eq!(sent(&graph), [[row("1"), row("2")]]);
    // The clock jumps past the other two.
    graph.advance(minutes(60)).await?;
    assert_eq!(sent(&graph)[1..], [[row("3"), row("4")]]);
    Ok(())
}

#[tokio::test]
async fn c10_an_earlier_entry_moves_the_notice() -> Result<()> {
    let graph = query(HELD).await?;
    graph.step("orders", order("7", 100)).await?;
    // This one has been big for twenty minutes already.
    let time = SourceTime::from_millis((BEGIN - minutes(20)).as_millis());
    graph.step("orders", order("8", 100).at(time)).await?;
    graph.advance(minutes(10)).await?;
    assert_eq!(sent(&graph), [[row("8")]]);
    graph.advance(minutes(20)).await?;
    assert_eq!(sent(&graph)[1..], [[row("7")]]);
    Ok(())
}

#[tokio::test]
async fn c10_a_notice_whose_step_fails_comes_again() -> Result<()> {
    let (mut graph, elements) = troubled(HELD).await?;
    graph
        .step("orders", vec![order("1", 100), order("2", 100)])
        .await?;
    // The first entry is done, and the second one fails.
    elements.fail_after_reads(1);
    assert!(graph.advance(minutes(30)).await.is_err());
    assert!(sent(&graph).is_empty());
    graph.start().await?;
    graph.advance(Duration::ZERO).await?;
    assert_eq!(sent(&graph), [[row("1"), row("2")]]);
    Ok(())
}

#[tokio::test]
async fn c10_delayed_work_of_a_step_that_failed_is_not_there() -> Result<()> {
    let (mut graph, elements) = troubled(HELD).await?;
    graph.step("orders", order("7", 100)).await?;
    let time = SourceTime::from_millis((BEGIN - minutes(20)).as_millis());
    let record = graph.record("orders", vec![order("8", 100).at(time), order("9", 100)]);
    elements.fail_after_reads(1);
    assert!(graph.step_record(record).await.is_err());
    graph.start().await?;
    // Nothing remembers that the entry of 8 was the first one.
    graph.step("orders", order("6", 10)).await?;
    assert_eq!(graph.state().get(ASKED).await?, Some(BEGIN + minutes(30)));
    graph.advance(minutes(29)).await?;
    assert!(sent(&graph).is_empty());
    graph.advance(minutes(1)).await?;
    assert_eq!(sent(&graph), [[row("7")]]);
    Ok(())
}

#[tokio::test]
async fn c10_a_notice_finds_nothing_when_nothing_is_due() -> Result<()> {
    let graph = query(HELD).await?;
    stray_notice(&graph).await?;
    graph.step("orders", order("7", 100)).await?;
    stray_notice(&graph).await?;
    graph.step("orders", update("7", 90)).await?;
    // The entry was withdrawn, and its notice was on its way.
    graph.side().set_graph_time(BEGIN + minutes(30));
    stray_notice(&graph).await?;
    assert!(sent(&graph).is_empty());

    // A stray notice does not use up the one that is still to come.
    graph.step("orders", update("7", 100)).await?;
    stray_notice(&graph).await?;
    graph.advance(minutes(30)).await?;
    assert_eq!(sent(&graph), [[row("7")]]);
    Ok(())
}

#[tokio::test]
async fn c10_delayed_work_stays_over_a_stop_and_goes_when_the_query_begins_again() -> Result<()> {
    let settings = json!({ "query": HELD });
    let mut graph = with_settings(settings.clone(), &["orders"]).await?;
    graph.step("orders", order("7", 100)).await?;
    graph.stop(StopMode::Drain).await?;
    graph.rebuild(settings.clone())?;
    graph.start().await?;
    graph.advance(minutes(30)).await?;
    assert_eq!(sent(&graph), [[row("7")]]);

    graph.step("orders", order("8", 100)).await?;
    graph.begin_again(settings).await?;
    graph.start().await?;
    assert!(present(&graph).await?.is_empty());
    graph.advance(minutes(30)).await?;
    stray_notice(&graph).await?;
    assert_eq!(sent(&graph).len(), 1);
    // And the query asks for a notice again.
    graph.step("orders", order("9", 100)).await?;
    graph.advance(minutes(30)).await?;
    assert_eq!(sent(&graph)[1..], [[row("9")]]);
    Ok(())
}

#[tokio::test]
async fn b2_a_condition_over_time_counts_from_the_time_of_the_starting_data() -> Result<()> {
    let graph = query(HELD).await?;
    let now = GraphTime::from_millis(1_700_000_000_000);
    graph.side().set_graph_time(now);
    let ten_minutes_ago = SourceTime::from_millis(now.as_millis() - 600_000);
    let starting = vec![
        order("1", 100),
        order("2", 90),
        order("3", 100).at(ten_minutes_ago),
    ];
    graph.load("orders", starting).await?;
    // Without a time it has the time 0, so its row comes at once.
    graph.advance(Duration::ZERO).await?;
    assert_eq!(sent(&graph), [[row("1")]]);
    // The real time counts when the sender gives it.
    graph.advance(minutes(19)).await?;
    assert_eq!(sent(&graph).len(), 1);
    graph.advance(minutes(1)).await?;
    assert_eq!(sent(&graph)[1..], [[row("3")]]);
    Ok(())
}

#[tokio::test]
async fn c10_entries_that_are_due_at_once_give_one_net_change() -> Result<()> {
    let text = "MATCH (o:Order) \
                WITH o, drasi.trueFor(o.total >= 100, duration({ minutes: 30 })) AS held \
                RETURN count(CASE WHEN held THEN 1 ELSE NULL END) AS held";
    let graph = query(text).await?;
    let orders = vec![order("1", 100), order("2", 100), order("3", 90)];
    graph.step("orders", orders).await?;
    graph.advance(minutes(30)).await?;
    let expected = [r#"+ {"held":0}"#, r#"{"held":0} > {"held":2}"#];
    assert_eq!(sent(&graph), expected.map(|change| [change]));
    Ok(())
}

#[tokio::test]
async fn c10_a_step_handles_a_limited_number_of_entries() -> Result<()> {
    let graph = query(HELD).await?;
    let orders: Changes = (0..MOST_ENTRIES + 5)
        .map(|id| order(&id.to_string(), 100))
        .collect();
    graph.step("orders", orders).await?;
    // The rest comes with a notice of its own, and no time goes by.
    graph.advance(minutes(30)).await?;
    let sizes: Vec<_> = sent(&graph).iter().map(Vec::len).collect();
    assert_eq!(sizes, [MOST_ENTRIES, 5]);
    Ok(())
}

/// The clock of the machine can be set back over a restart. A notice that was on its
/// way then comes before the time that the query asked for, and it is used up.
#[tokio::test]
async fn c10_a_notice_that_comes_too_early_is_asked_for_again() -> Result<()> {
    let (index, session) = memory();
    let settings = json!({ "query": HELD });
    let lone = started(
        settings.clone(),
        &["orders"],
        index.clone(),
        session.clone(),
    )
    .await?;
    let ComponentObject::ContinuousModel(object) = lone.object() else {
        panic!("a query is a continuous model");
    };
    let ports = ComponentType::of::<ContinuousQuery>()?.ports(&settings)?;
    let side = Arc::new(TestSide::new(ports).with_index(index));
    side.set_graph_time(BEGIN);
    let graph: Arc<dyn GraphSide> = side.clone();

    let first = (
        (DUE.to_owned(), FIRST.to_owned()),
        Some(BEGIN + minutes(30)),
    );
    for record in [
        lone.record("orders", order("7", 100)),
        lone.record(DUE, Change::insert(Row::new(FIRST))).notice(),
    ] {
        let session = SessionGuard::begin(session.clone()).await?;
        let mut step = graph_side::step(&graph);
        object.step(record, &mut step).await?;
        let writes = graph_side::writes_of(step);
        session.commit().await?;
        assert_eq!(writes.notices, [first.clone()].into());
        side.take(writes)?;
    }
    Ok(())
}

/// A user names an input `due`, as the query names its notices.
#[tokio::test]
async fn c1_c10_an_input_can_have_the_name_of_the_notices() -> Result<()> {
    let settings = json!({ "query": HELD, "labels": { "due": ["Order", "Late"] } });
    let ports = ComponentType::of::<ContinuousQuery>()?.ports(&settings)?;
    let inputs = ports.in_ports_for(&["due"])?;
    assert_eq!(inputs[0].wanted_labels(), ["Order", "Late"]);
    let graph = with_settings(settings, &["due"]).await?;
    graph.step("due", order("7", 100)).await?;
    graph.advance(minutes(30)).await?;
    assert_eq!(sent(&graph), [[row("7")]]);
    Ok(())
}
