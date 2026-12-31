// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Curbside Pickup: the orders of a shop and the vehicles at its curb. `delay` has a row
//! when a driver has waited for some time, and no change of the data makes that row.

use drasi_lib::{contract::prelude::*, Entry};
use drasi_scripted_components::{Script, Scripts};

use super::host::{
    done, file, printed, program, settled, shows, shut_down, started, ConfigurationFile, Database,
};
use crate::stores::on_disk;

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

fn ava(status: &str) -> Node {
    order(3, "Ava Mitchell", "Liam Bennett", "C9876", status)
}

fn vehicle(plate: &str, make: &str, model: &str, color: &str, location: &str) -> Node {
    let node = Node::new("vehicles", plate).set("plate", plate);
    let node = node.set("make", make).set("model", model);
    node.set("color", color).set("location", location)
}

fn toyota(location: &str) -> Node {
    vehicle("A1234", "Toyota", "Camry", "Blue", location)
}

fn ford(location: &str) -> Node {
    vehicle("B5678", "Ford", "F-150", "Red", location)
}

fn honda(location: &str) -> Node {
    vehicle("C9876", "Honda", "Civic", "Black", location)
}

fn shop(scripts: &Scripts) -> (Database, Database) {
    let mason = order(2, "Mason Rivera", "Isabella Reed", "B5678", "preparing");
    let orders = [sophia("preparing"), mason, ava("preparing")];
    let vehicles = [toyota("Parking"), ford("Parking"), honda("Parking")];
    (
        Database::behind(scripts, "retail-ops", orders),
        Database::behind(scripts, "physical-ops", vehicles),
    )
}

/// Who waits too long, in the order in which the reaction was told, with what was told.
fn told(alerts: &Script) -> Vec<String> {
    let kind = |change: &Change| match (change.before(), change.item()) {
        (None, _) => "ADD",
        (_, Some(_)) => "UPDATE",
        _ => "DELETE",
    };
    let told = |change: &Change| {
        let row = change.item().or(change.before());
        let row =
            serde_json::Value::Object(row.map(|it| it.properties().into()).unwrap_or_default());
        let customer = row["customerName"].as_str().unwrap_or_default();
        format!("{} {customer}", kind(change))
    };
    alerts.received().iter().map(told).collect()
}

// ---------------------------------------------------------------------
// Story 10: a timer is pending (step 4).
// ---------------------------------------------------------------------

/// A driver waits, and nothing else changes: the row comes by itself. It also comes when
/// the instance was stopped and started in the meantime, and for no one twice.
#[tokio::test]
async fn story_10_a_timer_is_pending_while_the_instance_is_stopped() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (mut orders, mut vehicles) = shop(&scripts);
    let program =
        program(&scripts).with_definition_file(file("curbside-pickup/server-config.yaml"));
    let core = started(program).await?;
    let reaction = Entry::kind("test.reaction/scripted").input("delay");
    done(&core, core.add_reaction("alerts", reaction)).await?;
    let alerts = scripts.script("alerts");
    let sophia_waits = "ADD Sophia Carter";
    let mason_waits = "ADD Mason Rivera";

    // Ava's order is ready at once, so her timer is cancelled. Sophia's driver waits.
    vehicles.update(honda("Curbside")).await?;
    orders.update(ava("ready")).await?;
    vehicles.update(toyota("Curbside")).await?;
    printed(&alerts, 1).await?;
    assert_eq!(told(&alerts), [sophia_waits]);

    vehicles.update(ford("Curbside")).await?;
    core.stop().await?;
    assert_eq!(told(&alerts), [sophia_waits]);
    core.start().await?;
    settled(&core).await?;
    printed(&alerts, 2).await?;
    assert_eq!(told(&alerts), [sophia_waits, mason_waits]);

    orders.goes_on().await?;
    orders.update(sophia("ready")).await?;
    printed(&alerts, 3).await?;
    shut_down(core).await?;
    let sophia_is_served = "DELETE Sophia Carter";
    assert_eq!(told(&alerts), [sophia_waits, mason_waits, sophia_is_served]);
    Ok(())
}

/// The same when the process ends while the timer is pending.
#[tokio::test]
#[ignore = "waits for the logged graph under the engine (stage 7 of the plan)"]
async fn story_10_a_timer_is_pending_while_the_server_is_down() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let configuration = ConfigurationFile::default();
    let scripts = Scripts::new();
    let (_orders, mut vehicles) = shop(&scripts);
    let server = || {
        let program = program(&scripts)
            .with_configuration_store(configuration.open())
            .with_state_store("durable", on_disk(folder.path(), true)?);
        anyhow::Ok(program.with_definition_file(file("curbside-pickup/server-config-logged.yaml")))
    };
    let core = started(server()?).await?;
    let reaction = Entry::kind("test.reaction/scripted").input("delay");
    done(&core, core.add_reaction("alerts", reaction)).await?;
    let alerts = scripts.script("alerts");
    vehicles.update(toyota("Curbside")).await?;
    shut_down(core).await?;
    assert_eq!(told(&alerts), [""; 0]);

    let core = started(server()?).await?;
    printed(&alerts, 1).await?;
    shows(&core, "vehicles-curbside", &[
        r#"{"color":"Blue","id":"A1234","location":"Curbside","make":"Toyota","model":"Camry","plate":"A1234"}"#,
    ])
    .await?;
    shut_down(core).await?;
    assert_eq!(told(&alerts), ["ADD Sophia Carter"]);
    Ok(())
}
