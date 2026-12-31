// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.2 The smallest continuous model.

use drasi_contracts::contract::testing::LoneComponent;

use drasi_plugin_sdk::prelude::*;

/// Passes on each order whose `property` is at least `min`.
#[derive(Settings)]
pub struct AtLeast {
    /// The property to look at.
    property: String,
    /// The smallest value that is passed on.
    min: f64,
}

#[component("example/at-least")]
impl ContinuousModel for AtLeast {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let one = |order: &Change| match order.number(&self.property) {
            Some(value) if value >= self.min => order.clone(),
            _ => Change::delete(order.id()),
        };
        let changes: Vec<Change> = record.changes().iter().map(one).collect();
        step.push("out", changes)?;
        Ok(())
    }
}

fn order(id: &str, total: i64) -> Change {
    Change::insert(Node::new("Order", id).set("total", total))
}

#[tokio::test]
async fn passes_on_big_orders() -> Result<()> {
    let settings = serde_json::json!({ "property": "total", "min": 100.0 });
    let graph = LoneComponent::started::<AtLeast>(settings).await?;
    graph.step("in", order("1", 250)).await?;
    graph
        .step("in", vec![order("2", 20), order("3", 100)])
        .await?;
    graph.step("in", Change::delete("1")).await?;

    // A change that goes on keeps its time: here the Graph Time of the test.
    let time = SourceTime::default();
    let expected = [
        order("1", 250).at(time),
        Change::delete("2"),
        order("3", 100).at(time),
        Change::delete("1"),
    ];
    assert_eq!(graph.side().sent("out"), expected);
    let records = graph.side().records("out");
    let sizes: Vec<_> = records.iter().map(Vec::len).collect();
    assert_eq!(sizes, [1, 2, 1]);
    Ok(())
}

#[derive(Settings)]
struct Twice {}

#[component("example/twice")]
impl ContinuousModel for Twice {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        step.state().put("seen", true).await?;
        step.push("out", record.changes().to_vec())?;
        step.push("out", record.changes().to_vec())?;
        Ok(())
    }
}

#[tokio::test]
async fn c6_a_second_push_to_a_port_undoes_the_step() -> Result<()> {
    let graph = LoneComponent::started::<Twice>(serde_json::json!({})).await?;
    let error = graph.step("in", order("1", 1)).await.unwrap_err();
    assert!(matches!(error.as_push(), Some(PushError::SecondPush { port }) if port == "out"));
    let text = "`out`: a step sends at most one record to each OUT port";
    assert_eq!(error.to_string(), text);
    assert!(!error.is_retryable());
    assert!(graph.side().sent("out").is_empty());
    assert_eq!(graph.state().get::<bool>("seen").await?, None);
    Ok(())
}

#[test]
fn c8_changes_without_a_time_get_the_time_of_the_push() -> Result<()> {
    let graph = LoneComponent::of::<Twice>(serde_json::json!({}))?;
    let now = GraphTime::from_millis(5000);
    graph.side().set_graph_time(now);
    let given = SourceTime::from_millis(70);
    let timed = || vec![order("1", 1), order("2", 2).at(given)];

    let live = graph.record("in", order("1", 1));
    assert_eq!(live.source_time().as_millis(), now.as_millis());
    assert!(!live.is_starting_data());
    // The time of its first change, which is not that of the second.
    assert_eq!(graph.record("in", timed()).source_time().as_millis(), 5000);

    // B2: 0 when the time is not known, else the real one, and a record for each time.
    let starting = graph.starting_records("in", timed());
    let times: Vec<_> = starting.iter().map(Record::source_time).collect();
    assert_eq!(times, [SourceTime::default(), given]);
    assert!(starting.iter().all(Record::is_starting_data));
    Ok(())
}
