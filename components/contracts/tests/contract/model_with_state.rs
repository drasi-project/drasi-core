// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.5 A continuous model that keeps state.

use drasi_contracts::contract::{
    graph_side::{ReadOutPort, ReadPorts},
    testing::LoneComponent,
    ComponentType,
};

use std::collections::BTreeMap;

use drasi_plugin_sdk::prelude::*;

/// The running total of each customer.
#[derive(Settings)]
pub struct CustomerTotals {}

#[component("example/customer-totals")]
impl ContinuousModel for CustomerTotals {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("orders");
        ports.output("totals").schema(Schema::row("CustomerTotal"));
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let mut orders = step.state().map("orders"); // the customer and the total of each order
        let mut totals = step.state().map("totals"); // how many orders a customer has, and their sum
        let mut changed = BTreeMap::new();
        for order in record.changes() {
            // What the order added before goes, also when its customer is another one now.
            let before: Option<(String, f64)> = orders.get(order.id()).await?;
            let now = order.text("customer").zip(order.number("total"));
            match now {
                Some(now) => orders.put(order.id(), now).await?,
                None => orders.remove(order.id()).await?, // a delete says only the id
            }
            let before = before
                .iter()
                .map(|(customer, total)| (customer.as_str(), -1, -total));
            let now = now.map(|(customer, total)| (customer, 1, total));
            for (customer, one, part) in before.chain(now) {
                let (count, sum): (i64, f64) = totals.get(customer).await?.unwrap_or_default();
                let total = (count + one, sum + part);
                match total {
                    (0, _) => totals.remove(customer).await?, // no order is left
                    _ => totals.put(customer, total).await?,
                }
                changed.insert(customer.to_owned(), total);
            }
        }
        let rows = changed.iter().map(|(customer, total)| match total {
            (0, _) => Change::delete(customer),
            (_, sum) => total_of(customer, *sum),
        });
        step.push("totals", rows.collect::<Vec<_>>())?;
        Ok(())
    }

    async fn present_state(&self, _: &str, state: &StateView) -> Result<Present> {
        let totals = state.map("totals").entries::<(i64, f64)>();
        Ok(Present::from(
            totals.map_ok(|(customer, (_, sum))| total_of(&customer, sum)),
        ))
    }
}

fn total_of(customer: &str, sum: f64) -> Change {
    Change::update(
        Row::new(customer)
            .set("customer", customer)
            .set("total", sum),
    )
}

fn order(id: &str, customer: &str, total: i64) -> Change {
    Change::insert(
        Node::new("Order", id)
            .set("customer", customer)
            .set("total", total),
    )
}

#[tokio::test]
async fn keeps_a_total_and_gives_it_to_a_reader() -> Result<()> {
    let graph = LoneComponent::started::<CustomerTotals>(serde_json::json!({})).await?;
    graph
        .step(
            "orders",
            vec![
                order("1", "ann", 5),
                order("2", "bob", 7),
                order("3", "ann", 10),
            ],
        )
        .await?;
    graph.step("orders", order("4", "ann", 1)).await?;
    graph.step("orders", Change::delete("4")).await?;

    let expected = [
        total_of("ann", 15.0),
        total_of("bob", 7.0),
        total_of("ann", 16.0),
        total_of("ann", 15.0),
    ];
    assert_eq!(graph.side().sent("totals"), expected);
    let (position, present) = graph.present_state("totals").await?;
    assert_eq!(position, None);
    assert_eq!(present, [total_of("ann", 15.0), total_of("bob", 7.0)]);
    Ok(())
}

#[tokio::test]
async fn a_total_follows_the_changes_of_an_order() -> Result<()> {
    let graph = LoneComponent::started::<CustomerTotals>(serde_json::json!({})).await?;
    let present = async || -> Result<Vec<Change>> { Ok(graph.present_state("totals").await?.1) };
    let totals = async |change: Change| -> Result<Vec<(String, Option<f64>)>> {
        let sent = graph.side().sent("totals").len();
        graph.step("orders", change).await?;
        let new = graph.side().sent("totals").split_off(sent);
        let new = new
            .iter()
            .map(|row| (row.id().to_owned(), row.number("total")));
        Ok(new.collect())
    };
    let total = |customer: &str, total: f64| (customer.to_owned(), Some(total));
    assert_eq!(totals(order("7", "ann", 100)).await?, [total("ann", 100.0)]);
    assert_eq!(totals(order("7", "ann", 150)).await?, [total("ann", 150.0)]);
    // A customer without an order has no total, and a reader that starts gets none either.
    let gone = |customer: &str| (customer.to_owned(), None);
    assert_eq!(totals(Change::delete("7")).await?, [gone("ann")]);
    assert_eq!(present().await?, []);
    // To another customer.
    totals(order("8", "ann", 20)).await?;
    let moved = [gone("ann"), total("bob", 30.0)];
    assert_eq!(totals(order("8", "bob", 30)).await?, moved);
    assert_eq!(present().await?, [total_of("bob", 30.0)]);
    assert_eq!(totals(Change::delete("9")).await?, []);
    Ok(())
}

/// Keeps the open orders, and reports each large one as an event.
#[derive(Settings)]
struct OpenOrders {}

#[component("example/open-orders")]
impl ContinuousModel for OpenOrders {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("orders");
        ports.output("open");
        ports.output("alerts").without_present_state();
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        Ok(Present::of([order("1", "ann", 5), order("2", "bob", 7)]))
    }
}

#[tokio::test]
async fn b2_a_port_of_events_gives_no_present_state() -> Result<()> {
    let gives = |component: ComponentType| -> Result<Vec<bool>> {
        let ports = component.ports(&serde_json::json!({}))?;
        Ok(ports
            .out_ports()
            .iter()
            .map(|port| port.gives_state())
            .collect())
    };
    let open = ComponentType::of::<OpenOrders>()?;
    assert!(open.gives_state());
    assert_eq!(gives(open)?, [true, false]);
    // A type without `present_state` gives none on any port.
    let counter = ComponentType::of::<crate::source::Counter>()?;
    assert!(!counter.gives_state());
    assert_eq!(gives(counter)?, [false]);

    let graph = LoneComponent::started::<OpenOrders>(serde_json::json!({})).await?;
    let expected = vec![order("1", "ann", 5), order("2", "bob", 7)];
    assert_eq!(graph.present_state("open").await?, (None, expected));
    assert_eq!(graph.present_state("alerts").await?, (None, vec![]));
    Ok(())
}
