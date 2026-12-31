// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.8 A component with delayed work.

use drasi_contracts::contract::{
    graph_side::{ReadInPort, ReadPorts},
    testing::LoneComponent,
};

use drasi_plugin_sdk::prelude::*;

/// Reports an order that is not paid in time.
#[derive(Settings)]
pub struct Unpaid {
    /// How long a customer has to pay, in milliseconds.
    within_ms: u64,
}

#[component("example/unpaid")]
impl ContinuousModel for Unpaid {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("orders").labels(["Order"]);
        ports.input("payments").labels(["Payment"]);
        ports.notice("overdue");
        ports.output("unpaid");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        match record.port() {
            "orders" => {
                let at = step.graph_time() + Duration::from_millis(self.within_ms);
                for order in record.changes() {
                    step.state().map("unpaid").put(order.id(), at).await?;
                    step.notify_at("overdue", order.id(), at).await?;
                }
            }
            "payments" => {
                for order in record
                    .changes()
                    .iter()
                    .filter_map(|payment| payment.text("order"))
                {
                    step.state().map("unpaid").remove(order).await?;
                    step.withdraw_notice("overdue", order).await?;
                }
            }
            "overdue" => {
                let now = step.graph_time();
                let mut late = Vec::new();
                for notice in record.changes() {
                    let mut unpaid = step.state().map("unpaid");
                    let due: Option<GraphTime> = unpaid.get(notice.id()).await?;
                    if due.is_some_and(|due| due <= now) {
                        unpaid.remove(notice.id()).await?;
                        late.push(Change::insert(Row::new(notice.id())));
                    }
                }
                step.push("unpaid", late)?;
            }
            other => return Err(Error::permanent(format!("no port `{other}`"))),
        }
        Ok(())
    }
}

fn order(id: &str) -> Change {
    Change::insert(Node::new("Order", id))
}

fn payment(id: &str, order: &str) -> Change {
    Change::insert(Node::new("Payment", id).set("order", order))
}

#[tokio::test]
async fn c10_a_notice_comes_through_its_port() -> Result<()> {
    let graph = LoneComponent::started::<Unpaid>(serde_json::json!({ "withinMs": 1000 })).await?;
    graph.step("orders", vec![order("1"), order("2")]).await?;
    graph.advance(Duration::from_millis(600)).await?;
    graph.step("payments", payment("p", "1")).await?;
    graph.step("orders", order("3")).await?;
    graph.advance(Duration::from_millis(600)).await?;
    assert_eq!(graph.side().sent("unpaid"), [Change::insert(Row::new("2"))]);

    graph.advance(Duration::from_millis(600)).await?;
    assert_eq!(graph.side().sent("unpaid").len(), 2);
    Ok(())
}

async fn unpaid() -> Result<LoneComponent> {
    LoneComponent::started::<Unpaid>(serde_json::json!({ "withinMs": 1000 })).await
}

#[tokio::test]
async fn c10_a_withdrawn_notice_that_still_comes_finds_nothing_to_do() -> Result<()> {
    let graph = unpaid().await?;
    graph.step("orders", vec![order("1"), order("2")]).await?;
    graph.step("payments", payment("p", "1")).await?;
    graph.step_notice("overdue", "1").await?;
    // One that comes before its new time finds nothing to do either.
    graph.step_notice("overdue", "2").await?;
    assert_eq!(graph.side().sent("unpaid"), []);
    graph.advance(Duration::from_secs(1)).await?;
    assert_eq!(graph.side().sent("unpaid"), [Change::insert(Row::new("2"))]);
    Ok(())
}

#[tokio::test]
async fn c10_the_notices_are_kept_and_lost_with_the_state() -> Result<()> {
    let settings = || serde_json::json!({ "withinMs": 1000 });
    let mut graph = unpaid().await?;
    graph.step("orders", vec![order("1"), order("2")]).await?;
    graph.side().switch_off("maintenance");
    graph.advance(Duration::from_secs(1)).await?;
    assert_eq!(graph.side().calls(), []);
    // A new object goes on with the data.
    graph.rebuild(settings())?;
    graph.start().await?;
    graph.side().switch_on();
    graph.advance(Duration::ZERO).await?;
    let both = ["1", "2"].map(|id| Change::insert(Row::new(id)));
    assert_eq!(graph.side().sent("unpaid"), both);

    graph.step("orders", order("3")).await?;
    graph.begin_again(settings()).await?;
    graph.start().await?;
    let map = graph.state().map("unpaid");
    assert_eq!(map.get::<GraphTime>("3").await?, None);
    graph.advance(Duration::from_secs(2)).await?;
    assert_eq!(graph.side().calls().len(), 2);
    Ok(())
}

/// Asks for a notice at the time `at` of each change, and passes on the notices.
/// The notice `first` withdraws `second`, and asks for `third` at a time that has
/// passed.
#[derive(Settings)]
struct Alarms {}

#[component("example/alarms")]
impl ContinuousModel for Alarms {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.notice("due");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        for change in record.changes() {
            if !record.is_notice() {
                let at = change.whole_number("at").unwrap_or_default();
                let at = GraphTime::from_millis(at.unsigned_abs());
                step.notify_at("due", change.id(), at).await?;
            } else if change.id() == "first" {
                step.withdraw_notice("due", "second").await?;
                step.notify_at("due", "third", GraphTime::default()).await?;
            }
        }
        if record.port() == "due" {
            step.push("out", record.changes().to_vec())?;
        }
        Ok(())
    }
}

#[tokio::test]
async fn c10_a_notice_for_a_time_that_has_passed_comes_at_once() -> Result<()> {
    let graph = LoneComponent::started::<Alarms>(serde_json::json!({})).await?;
    graph.side().set_graph_time(GraphTime::from_millis(1000));
    let alarm = |id: &str, at: u64| Change::insert(Row::new(id).set("at", at));
    let asked = vec![
        alarm("second", 20),
        alarm("first", 10),
        alarm("later", 1001),
    ];
    graph.step("in", asked).await?;
    assert_eq!(graph.side().sent("out"), []);
    graph.advance(Duration::ZERO).await?;
    // `second` was due when `first` withdrew it, and it was not on its way yet.
    let ids = |port| {
        let sent = graph.side().sent(port);
        sent.iter()
            .map(|due| due.id().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids("out"), ["first", "third"]);
    graph.advance(Duration::from_millis(1)).await?;
    assert_eq!(ids("out"), ["first", "third", "later"]);
    Ok(())
}

#[test]
fn the_ports_say_which_labels_they_want() -> Result<()> {
    let ports = drasi_contracts::contract::ComponentType::of::<Unpaid>()?
        .ports(&serde_json::json!({ "withinMs": 1 }))?;
    let wanted: Vec<_> = ports
        .in_ports()
        .iter()
        .map(|port| port.wanted_labels())
        .collect();
    assert_eq!(wanted, [["Order"], ["Payment"]]);
    assert_eq!(ports.notice_ports(), ["overdue"]);
    Ok(())
}
