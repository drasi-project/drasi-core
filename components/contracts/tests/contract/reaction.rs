// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.3 The smallest reaction.

use std::sync::Mutex;

use drasi_contracts::{contract::testing::LoneComponent, sync::MutexExt};

use drasi_plugin_sdk::prelude::*;
use tokio::{fs::File, io::AsyncWriteExt};

/// Writes each record as one line of a file.
#[derive(Settings)]
pub struct OrderLog {
    /// The file to write to.
    path: String,
}

#[component("example/order-log")]
impl Reaction for OrderLog {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        let line = format!(
            "{} {}\n",
            record.id(),
            serde_json::to_string(record.changes())?
        );
        let mut file = File::options()
            .create(true)
            .append(true)
            .open(&self.path)
            .await?;
        file.write_all(line.as_bytes()).await?;
        file.flush().await?;
        Ok(())
    }
}

#[tokio::test]
async fn writes_a_line_for_each_record() -> Result<()> {
    let path = std::env::temp_dir().join(format!("order-log-{}", std::process::id()));
    let graph = LoneComponent::started::<OrderLog>(serde_json::json!({ "path": path })).await?;
    let order = Node::new("Order", "1").set("total", 250);
    graph.step("in", Change::insert(order.clone())).await?;
    graph
        .step("in", Change::delete("1").with_before(order))
        .await?;

    let written = std::fs::read_to_string(&path)?;
    std::fs::remove_file(&path)?;
    let lines: Vec<_> = written
        .lines()
        .filter_map(|line| line.split_once(' '))
        .collect();
    assert!(lines[0].0.ends_with("/out/1/1"));
    assert!(lines[1].0.ends_with("/out/1/2"));
    let item = r#""label":"Order","id":"1","properties":{"total":250}"#;
    let time = r#""time":"1970-01-01T00:00:00.000Z""#; // the Graph Time of the test
    assert_eq!(
        lines[0].1,
        format!(r#"[{{"change":"insert",{item},{time}}}]"#)
    );
    assert_eq!(
        lines[1].1,
        format!(r#"[{{"change":"delete","id":"1","before":{{{item}}},{time}}}]"#)
    );
    Ok(())
}

/// What `Mail` did outside the graph: the id of the record of each mail.
static OUTSIDE: Mutex<Vec<RecordId>> = Mutex::new(Vec::new());

/// Sends a mail for each record, and counts them in its state.
#[derive(Settings)]
struct Mail {}

#[component("example/mail")]
impl Reaction for Mail {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        OUTSIDE.lock_recover().push(record.id().clone());
        let count = step.state().get::<u64>("mails").await?.unwrap_or(0) + 1;
        step.state().put("mails", count).await
    }
}

#[tokio::test]
async fn c6_a_finished_step_that_the_graph_did_not_take_comes_again_with_its_id() -> Result<()> {
    let graph = LoneComponent::started::<Mail>(serde_json::json!({})).await?;
    let record = graph.record("in", Change::delete("1"));
    // A stop falls between the end of the step and the graph taking its result.
    graph.step_not_taken(record.clone()).await?;
    assert_eq!(graph.state().get::<u64>("mails").await?, None);

    graph.step_record(record.clone()).await?;
    assert_eq!(graph.state().get::<u64>("mails").await?, Some(1));
    let id = record.id().clone();
    assert_eq!(*OUTSIDE.lock_recover(), [id.clone(), id]);
    Ok(())
}
