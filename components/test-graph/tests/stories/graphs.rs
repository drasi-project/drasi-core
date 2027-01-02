// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The three graphs, with what happens outside them.

use drasi_test_graph::prelude::*;

use crate::{ends_at, End, Run, Story, Table};

// ---------------------------------------------------------------------
// Story 8: Getting Started.
// ---------------------------------------------------------------------

/// The table `Message`. The program itself knows where the senders are.
struct Messages(Table);

fn message(id: i64, from: &str, text: &str) -> Node {
    let node = Node::new("Message", id.to_string()).set("MessageId", id);
    node.set("From", from).set("Message", text)
}

impl Story for Messages {
    const FILE: &'static str = "getting-started/step-8-logged.yaml";

    fn outside(graph: &TestGraph) -> Self {
        let rows = [
            message(1, "Buzz Lightyear", "To infinity and beyond!"),
            message(2, "Brian Kernighan", "Hello World"),
            message(3, "Antoninus", "I am Spartacus"),
            message(4, "David", "I am Spartacus"),
        ];
        Self(Table::new(graph, "my-postgres", rows))
    }

    fn loads(&self) -> usize {
        self.0.loads()
    }

    /// The program sends the place again when nobody has said that the graph has it. The same
    /// place twice changes no result.
    async fn happens(&mut self, run: &Run) -> Result<()> {
        let brian = Node::new("UserLocation", "brian").set("name", "Brian Kernighan");
        let brian = brian
            .set("location", "Building A, Floor 3")
            .set("status", "online");
        run.does(async || {
            let places = run.graph.core().input("location-tracker")?;
            Ok(places.send(Change::insert(brian.clone())).await?)
        })
        .await?;
        run.rests().await?;
        for (id, from) in [(5, "Alice"), (6, "Frank")] {
            let row = Change::insert(message(id, from, "Hello World"));
            self.0.changes(run, row).await?;
            run.rests().await?;
        }
        Ok(())
    }

    fn shows(end: &End) {
        let of_brian = |row: &&String| row.contains("Building A, Floor 3");
        assert_eq!(end.rows.iter().filter(of_brian).count(), 1, "the join");
        let count = r#"{"Count":3,"MessageText":"Hello World"}"#;
        assert!(end.rows.iter().any(|row| row == count), "the count");
        assert_eq!(end.got["log-reaction.senders"].len(), 2);
    }
}

#[tokio::test]
async fn story_8_the_server_ends_at_any_write() -> Result<()> {
    ends_at::<Messages>(Script::crash_at_write, 1..).await
}

#[tokio::test]
async fn story_8_the_server_ends_after_any_write() -> Result<()> {
    ends_at::<Messages>(Script::crash_after_write, 1..).await
}

// ---------------------------------------------------------------------
// Story 9: Building Comfort.
// ---------------------------------------------------------------------

/// The tables `Building`, `Floor` and `Room`.
struct Facilities(Table);

const COMFORTABLE: [i64; 3] = [70, 40, 10];
const BROKEN: [i64; 3] = [40, 20, 700];

fn room(floor: u8, number: u8, readings: [i64; 3]) -> Node {
    let [temperature, humidity, co2] = readings;
    let id = format!("room_01_0{floor}_0{number}");
    let node = Node::new("Room", id.as_str()).set("id", id.as_str());
    let node = node.set("name", format!("Room 0{number}"));
    let node = node.set("floor_id", format!("floor_01_0{floor}"));
    let node = node.set("temperature", temperature);
    node.set("humidity", humidity).set("co2", co2)
}

impl Story for Facilities {
    const FILE: &'static str = "building-comfort/server-config-logged.yaml";

    fn outside(graph: &TestGraph) -> Self {
        let building = Node::new("Building", "building_01").set("id", "building_01");
        let mut rows = vec![building.set("name", "Building 01")];
        for floor in 1..=3 {
            let id = format!("floor_01_0{floor}");
            let node = Node::new("Floor", id.as_str()).set("id", id.as_str());
            let node = node.set("name", format!("Floor 0{floor}"));
            rows.push(node.set("building_id", "building_01"));
            rows.extend((1..=3).map(|number| room(floor, number, COMFORTABLE)));
        }
        Self(Table::new(graph, "building-facilities", rows))
    }

    fn loads(&self) -> usize {
        self.0.loads()
    }

    /// Two rooms break, and the second one is repaired.
    async fn happens(&mut self, run: &Run) -> Result<()> {
        for (number, readings) in [(1, BROKEN), (2, BROKEN), (2, COMFORTABLE)] {
            let row = Change::update(room(1, number, readings));
            self.0.changes(run, row).await?;
            run.rests().await?;
        }
        Ok(())
    }

    /// The building has an alert only while both rooms are broken.
    fn shows(end: &End) {
        let of = |input: &str| end.got[&format!("console-log.{input}")].len();
        assert_eq!(["room", "floor", "building"].map(of), [3, 3, 2]);
    }
}

#[tokio::test]
async fn story_9_the_server_ends_at_any_write_first_half() -> Result<()> {
    ends_at::<Facilities>(Script::crash_at_write, (1..).step_by(4)).await
}

#[tokio::test]
async fn story_9_the_server_ends_at_any_write_second_half() -> Result<()> {
    ends_at::<Facilities>(Script::crash_at_write, (3..).step_by(4)).await
}

#[tokio::test]
async fn story_9_the_server_ends_after_any_write_first_half() -> Result<()> {
    ends_at::<Facilities>(Script::crash_after_write, (1..).step_by(4)).await
}

#[tokio::test]
async fn story_9_the_server_ends_after_any_write_second_half() -> Result<()> {
    ends_at::<Facilities>(Script::crash_after_write, (3..).step_by(4)).await
}

// ---------------------------------------------------------------------
// Story 10: Curbside Pickup.
// ---------------------------------------------------------------------

/// The orders of a shop and the vehicles at its curb.
struct Shop {
    orders: Table,
    vehicles: Table,
}

fn order(id: i64, customer: &str, driver: &str, plate: &str, status: &str) -> Node {
    let node = Node::new("orders", id.to_string()).set("id", id);
    let node = node
        .set("customer_name", customer)
        .set("driver_name", driver);
    node.set("plate", plate).set("status", status)
}

fn sophia(status: &str) -> Node {
    order(1, "Sophia Carter", "Elijah Brooks", "A1234", status)
}

fn vehicle(plate: &str, make: &str, model: &str, color: &str, location: &str) -> Node {
    let node = Node::new("vehicles", plate).set("plate", plate);
    let node = node.set("make", make).set("model", model);
    node.set("color", color).set("location", location)
}

fn toyota(location: &str) -> Node {
    vehicle("A1234", "Toyota", "Camry", "Blue", location)
}

impl Story for Shop {
    const FILE: &'static str = "curbside-pickup/server-config-logged.yaml";
    const MORE: &'static str = "  alerts: { kind: test.reaction/scripted, inputs: [delay] }\n";

    fn outside(graph: &TestGraph) -> Self {
        let orders = [
            sophia("preparing"),
            order(2, "Mason Rivera", "Isabella Reed", "B5678", "preparing"),
        ];
        let ford = vehicle("B5678", "Ford", "F-150", "Red", "Parking");
        Self {
            orders: Table::new(graph, "retail-ops", orders),
            vehicles: Table::new(graph, "physical-ops", [toyota("Parking"), ford]),
        }
    }

    fn loads(&self) -> usize {
        self.orders.loads() + self.vehicles.loads()
    }

    /// Sophia's driver waits at the curb. After one second `alerts` is told, and then the order
    /// gets ready.
    async fn happens(&mut self, run: &Run) -> Result<()> {
        let curbside = Change::update(toyota("Curbside"));
        self.vehicles.changes(run, curbside).await?;
        run.rests().await?;
        run.graph.advance(Duration::from_millis(900)).await?;
        run.rests().await?;
        assert!(run.graph.sent("alerts").is_empty(), "before its time");
        run.graph.advance(Duration::from_millis(200)).await?;
        run.rests().await?;
        let ready = Change::update(sophia("ready"));
        self.orders.changes(run, ready).await?;
        run.rests().await
    }

    fn shows(end: &End) {
        let waits = r#"{"customerName":"Sophia Carter","orderId":1}"#;
        let alerts = [format!("+ {waits}"), format!("- {waits}")];
        assert_eq!(end.got["alerts.in"], alerts);
    }
}

#[tokio::test]
async fn story_10_the_server_ends_while_a_timer_is_pending_first_half() -> Result<()> {
    ends_at::<Shop>(Script::crash_at_write, (1..).step_by(4)).await
}

#[tokio::test]
async fn story_10_the_server_ends_while_a_timer_is_pending_second_half() -> Result<()> {
    ends_at::<Shop>(Script::crash_at_write, (3..).step_by(4)).await
}

#[tokio::test]
async fn story_10_the_server_ends_after_a_write_while_a_timer_is_pending_first_half() -> Result<()>
{
    ends_at::<Shop>(Script::crash_after_write, (1..).step_by(4)).await
}

#[tokio::test]
async fn story_10_the_server_ends_after_a_write_while_a_timer_is_pending_second_half() -> Result<()>
{
    ends_at::<Shop>(Script::crash_after_write, (3..).step_by(4)).await
}
