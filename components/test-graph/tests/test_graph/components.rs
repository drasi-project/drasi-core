// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The components of section 1 of the page of call sites that the tests put in a graph.

use std::collections::BTreeMap;

use drasi_test_graph::prelude::*;
use tokio::{
    fs::File,
    io::{AsyncBufReadExt, BufReader},
};
use tokio_stream::wrappers::LinesStream;

/// Sends one new order at each interval (1.1).
#[derive(Settings)]
pub struct Counter {
    /// The time between two orders, in milliseconds.
    #[setting(default = 1000, keeps_data)]
    every_ms: u64,
}

#[component("example/counter")]
impl Source for Counter {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("orders");
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let mut last: u64 = out.state().get("last").await?.unwrap_or(0);
        loop {
            sleep(Duration::from_millis(self.every_ms)).await;
            last += 1;
            let order = Node::new("Order", last.to_string()).set("total", last * 10);
            out.push("orders", Change::insert(order))
                .with_state("last", last)
                .await?;
        }
    }
}

/// Passes on each order whose `property` is at least `min` (1.2).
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

/// Gives the orders of a text file, one `id,total` on each line (1.4).
#[derive(Settings)]
pub struct OrderFile {
    /// The file to read.
    path: String,
}

#[component("example/order-file")]
impl BootstrapProvider for OrderFile {
    async fn provide(&self, request: &StartRequest) -> Result<ChangeStream> {
        if !request.wants("Order") {
            return Ok(ChangeStream::empty());
        }
        let lines = BufReader::new(File::open(&self.path).await?).lines();
        Ok(ChangeStream::from(
            LinesStream::new(lines).map(|line| order(&line?)),
        ))
    }
}

fn order(line: &str) -> Result<Change> {
    let (id, total) = line
        .split_once(',')
        .ok_or_else(|| Error::permanent("a line is `id,total`"))?;
    let total: f64 = total.parse().map_err(Error::permanent)?;
    Ok(Change::insert(Node::new("Order", id).set("total", total)))
}

/// The running total of each customer (1.5).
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

pub fn total_of(customer: &str, sum: f64) -> Change {
    Change::update(
        Row::new(customer)
            .set("customer", customer)
            .set("total", sum),
    )
}

/// Reports an order that is not paid in time (1.8).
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

/// Counts the records of each input that the definition gives it.
#[derive(Settings)]
pub struct Report {}

#[component("example/report")]
impl ContinuousModel for Report {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.inputs();
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let count = step.state().get::<i64>(record.port()).await?.unwrap_or(0) + 1;
        step.state().put(record.port(), count).await?;
        let row = Row::new(record.port()).set("count", count);
        step.push("out", Change::update(row))?;
        Ok(())
    }
}
