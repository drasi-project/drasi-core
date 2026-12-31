// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Building Comfort: a room changes, then the average of its floor, then that of the
//! building, and `console-log` prints an alert for each that is not comfortable.

use drasi_lib::contract::prelude::*;
use drasi_scripted_components::{Script, Scripts};

use super::host::{
    all_printed, file, needs_fixing, printed, program, settled, shows, shut_down, sorted, started,
    ConfigurationFile, Database,
};
use crate::stores::on_disk;

fn room(floor: u8, number: u8, readings: [i64; 3]) -> Node {
    let [temperature, humidity, co2] = readings;
    let id = format!("room_01_0{floor}_0{number}");
    let node = Node::new("Room", id.as_str()).set("id", id.as_str());
    let node = node.set("name", format!("Room 0{number}"));
    let node = node.set("floor_id", format!("floor_01_0{floor}"));
    let node = node.set("temperature", temperature);
    node.set("humidity", humidity).set("co2", co2)
}

const COMFORTABLE: [i64; 3] = [70, 40, 10];
const BROKEN: [i64; 3] = [40, 20, 700];

fn building(scripts: &Scripts) -> Database {
    let building = Node::new("Building", "building_01").set("id", "building_01");
    let mut rows = vec![building.set("name", "Building 01")];
    for floor in 1..=3 {
        let id = format!("floor_01_0{floor}");
        let node = Node::new("Floor", id.as_str()).set("id", id.as_str());
        let node = node.set("name", format!("Floor 0{floor}"));
        rows.push(node.set("building_id", "building_01"));
        rows.extend((1..=3).map(|number| room(floor, number, COMFORTABLE)));
    }
    Database::behind(scripts, "building-facilities", rows)
}

fn room_alert(number: u8) -> String {
    format!(r#"{{"ComfortLevel":4.0,"RoomId":"room_01_01_0{number}","RoomName":"Room 0{number}"}}"#)
}

fn floor_alert(level: &str) -> String {
    format!(r#"{{"ComfortLevel":{level},"FloorId":"floor_01_01","FloorName":"Floor 01"}}"#)
}

const BUILDING_ALERT: &str = r#"{"BuildingId":"building_01","BuildingName":"Building 01","ComfortLevel":36.666666666666664}"#;

/// Two rooms are broken, so every kind of alert is active.
async fn two_rooms_are_broken(facilities: &mut Database, log: &Script) -> anyhow::Result<()> {
    facilities.update(room(1, 1, BROKEN)).await?;
    let first = [format!("ADD {}", floor_alert("32.0")), format!("ADD {}", room_alert(1))];
    assert_eq!(sorted(printed(log, 2).await?), first);
    facilities.update(room(1, 2, BROKEN)).await?;
    let second = [
        format!("ADD {BUILDING_ALERT}"),
        format!("ADD {}", room_alert(2)),
        format!("UPDATE {} -> {}", floor_alert("32.0"), floor_alert("18.0")),
    ];
    assert_eq!(sorted(printed(log, 5).await?.split_off(2)), second);
    Ok(())
}

/// What the log prints when the second room is comfortable again.
fn one_room_is_fixed() -> [String; 3] {
    [
        format!("DELETE {BUILDING_ALERT}"),
        format!("DELETE {}", room_alert(2)),
        format!("UPDATE {} -> {}", floor_alert("18.0"), floor_alert("32.0")),
    ]
}

// ---------------------------------------------------------------------
// Story 9: a stop and a start with a longer chain (step 4).
// ---------------------------------------------------------------------

/// The program stops its instance and starts it again. The process goes on, so every
/// component goes on from where it was.
#[tokio::test]
async fn story_9_a_room_is_fixed_while_the_instance_is_stopped() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut facilities = building(&scripts);
    let log = scripts.script("console-log");
    let program =
        program(&scripts).with_definition_file(file("building-comfort/server-config.yaml"));
    let core = started(program).await?;
    two_rooms_are_broken(&mut facilities, &log).await?;

    core.stop().await?;
    facilities.write(Change::update(room(1, 2, COMFORTABLE)));
    core.start().await?;
    settled(&core).await?;
    facilities.goes_on().await?;

    printed(&log, 8).await?;
    shows(&core, "room-alert", &[&room_alert(1)]).await?;
    shows(&core, "floor-alert", &[&floor_alert("32.0")]).await?;
    shows(&core, "building-alert", &[]).await?;
    assert_eq!(facilities.loads(), 1);
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    shut_down(core).await?;
    // The alert of the first room is not printed again.
    assert_eq!(sorted(all_printed(&log).split_off(5)), one_room_is_fixed());
    Ok(())
}

/// The process ends, and a new one goes on from what `disk` has.
#[tokio::test]
#[ignore = "waits for the logged graph under the engine (stage 7 of the plan)"]
async fn story_9_a_room_is_fixed_while_the_server_is_down() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let configuration = ConfigurationFile::default();
    let scripts = Scripts::new();
    let mut facilities = building(&scripts);
    let log = scripts.script("console-log");
    let server = || {
        let program = program(&scripts)
            .with_configuration_store(configuration.open())
            .with_state_store("durable", on_disk(folder.path(), true)?);
        anyhow::Ok(program.with_definition_file(file("building-comfort/server-config-logged.yaml")))
    };
    let core = started(server()?).await?;
    two_rooms_are_broken(&mut facilities, &log).await?;
    shut_down(core).await?;

    facilities.write(Change::update(room(1, 2, COMFORTABLE)));
    let core = started(server()?).await?;
    facilities.goes_on().await?;
    printed(&log, 8).await?;
    assert_eq!(facilities.loads(), 1);
    shows(&core, "room-alert", &[&room_alert(1)]).await?;
    shut_down(core).await?;
    assert_eq!(sorted(all_printed(&log).split_off(5)), one_room_is_fixed());
    Ok(())
}
