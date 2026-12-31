// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! High Risk Containers: `high-risk-containers` joins the images of the Pods with a list
//! of images that are a risk. `dashboard` shows its rows, and `discord-alerts` sends a
//! message for each change to a service that can be offline.

use anyhow::Context;
use drasi_lib::{
    application::RowChange,
    contract::prelude::*,
    definition::PortEntry,
    graph::LifecycleState,
    status::{Fix, LogSelector, Problem, SlowInput},
    DrasiLib,
};
use drasi_scripted_components::{Hook, Scripts};
use futures::StreamExt;
use serde_json::{json, Value as Json};

use super::host::{
    all_printed, all_run, at_rest, definition, file, in_time, logged, needs_fixing, printed,
    program, settled, shows, shut_down, sorted, started, state, ConfigurationFile, Database,
};

const FINDINGS: &str = "high-risk-containers";

fn risk(id: i64, image: &str, reason: &str) -> Node {
    let node = Node::new("RiskyImage", id.to_string()).set("Id", id);
    let node = node.set("Image", image).set("Reason", reason);
    node.set("Mitigation", "Update it")
}

fn risks(scripts: &Scripts) -> Database {
    let rows = [
        risk(1, "ghcr.io/drasi-project/my-app:0.1", "Security Risk"),
        risk(
            2,
            "docker.io/library/redis:6.2.3-alpine",
            "Compliance Issue",
        ),
    ];
    Database::behind(scripts, "devops", rows)
}

/// The relay of the tutorial sends the two Pods, `my-app-1` and `my-app-2`.
async fn relay_the_pods(core: &DrasiLib) -> anyhow::Result<()> {
    let k8s = core.input("k8s")?;
    for number in [1, 2] {
        let pod = format!("my-app-{number}");
        let image = format!("ghcr.io/drasi-project/my-app:0.{number}");
        let node = Node::new("Pod", pod.as_str()).set("name", pod.as_str());
        let node = node.set("namespace", "demo").set("phase", "Running");
        let node = node.set("containers", json!([{ "name": "app", "image": image }]));
        k8s.send(Change::insert(node)).await?;
    }
    Ok(())
}

fn finding(pod: u8, reason: &str) -> String {
    let image = format!("ghcr.io/drasi-project/my-app:0.{pod}");
    let row = json!({
        "pod": format!("my-app-{pod}"), "namespace": "demo", "container": "app",
        "image": image, "reason": reason, "mitigation": "Update it",
    });
    row.to_string()
}

fn bug(number: u8) -> Node {
    let reason = format!("Bug {number}");
    risk(101, "ghcr.io/drasi-project/my-app:0.2", &reason)
}

// ---------------------------------------------------------------------
// Story 11: a reaction cannot deliver.
// ---------------------------------------------------------------------

/// The receiver is offline for some attempts, and then it is back. The user does nothing.
#[tokio::test]
async fn story_11_a_reaction_tries_its_delivery_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut devops = risks(&scripts);
    let discord = scripts.script("discord-alerts");
    let program =
        program(&scripts).with_definition_file(file("high-risk-containers/server-config.yaml"));
    let core = started(program).await?;
    relay_the_pods(&core).await?;
    let first = finding(1, "Security Risk");
    assert_eq!(printed(&discord, 1).await?, [format!("ADD {first}")]);

    let offline = || Error::retryable("the receiver is offline");
    discord.fail_step(1, offline());
    discord.fail_step(2, offline());
    devops.insert(bug(1)).await?;
    // `dashboard` has the row, whatever `discord-alerts` does.
    shows(&core, FINDINGS, &[&first, &finding(2, "Bug 1")]).await?;
    let steps = discord.wait_count(Hook::Step, 4).await;
    steps.map_err(anyhow::Error::msg)?;
    settled(&core).await?;
    all_run(&core, &["discord-alerts", "dashboard", FINDINGS]).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    devops.delete("101").await?;
    let steps = discord.wait_count(Hook::Step, 5).await;
    steps.map_err(anyhow::Error::msg)?;
    shut_down(core).await?;
    let bug = finding(2, "Bug 1");
    let expected = ["ADD", "ADD", "DELETE"].iter().zip([&first, &bug, &bug]);
    let expected: Vec<_> = expected
        .map(|(what, row)| format!("{what} {row}"))
        .collect();
    assert_eq!(all_printed(&discord), expected);
    // Each attempt had the same change, and the next change came after it.
    let steps = discord
        .calls()
        .into_iter()
        .filter(|call| call.hook == Hook::Step);
    let attempts: Vec<_> = steps
        .filter_map(|call| Some(call.record()?.changes().first()?.id().to_owned()))
        .collect();
    assert_eq!(attempts.len(), 5);
    assert_ne!(attempts[0], attempts[1]);
    assert!(
        attempts[1..].iter().all(|id| *id == attempts[1]),
        "{attempts:?}"
    );
    Ok(())
}

/// The receiver stays offline. The reaction has failed after the last attempt, and when
/// the user starts it, it goes on with the message that it could not deliver.
#[tokio::test]
async fn story_11_a_reaction_fails_and_goes_on_after_a_start() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut devops = risks(&scripts);
    let discord = scripts.script("discord-alerts");
    let program =
        program(&scripts).with_definition_file(file("high-risk-containers/server-config.yaml"));
    let core = started(program).await?;
    relay_the_pods(&core).await?;
    printed(&discord, 1).await?;

    discord.fail_step(1, Error::permanent("the receiver is offline"));
    devops.insert(bug(1)).await?;
    at_rest(&core).await?;
    assert_eq!(
        state(&core, "discord-alerts").await?,
        LifecycleState::Failed
    );
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "discord-alerts");
    assert!(
        matches!(causes[0].problem, Problem::Failed { .. }),
        "{causes:?}"
    );
    assert!(
        causes[0].to_string().contains("the receiver is offline"),
        "{causes:?}"
    );
    devops.update(bug(2)).await?;
    let [first, second] = [finding(1, "Security Risk"), finding(2, "Bug 2")];
    shows(&core, FINDINGS, &[&first, &second]).await?;
    all_run(&core, &["dashboard", FINDINGS]).await?;

    let before = discord.received().len();
    core.start_component("discord-alerts").await?;
    settled(&core).await?;
    printed(&discord, before + 2).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    shut_down(core).await?;
    let bug = finding(2, "Bug 1");
    let expected = [format!("ADD {bug}"), format!("UPDATE {bug} -> {second}")];
    assert_eq!(all_printed(&discord)[before..], expected);
    Ok(())
}

/// The tutorial tells the user to read the failed deliveries in the log of the reaction.
#[tokio::test]
async fn story_11_a_failed_delivery_is_in_the_log() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let _devops = risks(&scripts);
    let discord = scripts.script("discord-alerts");
    let program =
        program(&scripts).with_definition_file(file("high-risk-containers/server-config.yaml"));
    let core = started(program).await?;
    discord.fail_step(1, Error::permanent("the receiver is offline"));
    relay_the_pods(&core).await?;
    at_rest(&core).await?;
    assert_eq!(
        state(&core, "discord-alerts").await?,
        LifecycleState::Failed
    );
    let log = core.logs(LogSelector::Component("discord-alerts".to_owned()));
    let mut log = std::pin::pin!(log.await?);
    let line = in_time("a line", async { log.next().await.context("no line") }).await?;
    assert!(line.message.contains("the receiver is offline"), "{line:?}");
    shut_down(core).await
}

/// The receiver hangs, and the buffer of the query has room for two changes. The query does
/// not wait (S3): only the slow reaction has failed (G9), and `dashboard` gets every change.
#[tokio::test]
async fn story_11_a_reaction_that_hangs_holds_up_nobody() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut devops = risks(&scripts);
    let discord = scripts.script("discord-alerts");
    let mut graph = definition("high-risk-containers/server-config.yaml")?;
    let findings = graph.continuous_models.get_mut(FINDINGS);
    let port = PortEntry {
        buffer: Some(2),
        ..Default::default()
    };
    { findings.expect("the query") }
        .ports
        .insert("out".to_owned(), port);
    let core = started(program(&scripts).with_definition(graph)).await?;
    relay_the_pods(&core).await?;
    printed(&discord, 1).await?;
    let first = finding(1, "Security Risk");

    let dashboard = core.results_view("dashboard")?;
    let rows: Vec<Json> = dashboard.rows().await?;
    assert_eq!(
        rows.iter().map(Json::to_string).collect::<Vec<_>>(),
        std::slice::from_ref(&first)
    );
    let mut shown = dashboard.changes::<Json>();

    let hangs = discord.hold_step();
    devops.insert(bug(1)).await?;
    hangs.entered().await.map_err(anyhow::Error::msg)?;
    for number in 2..=4 {
        devops.update(bug(number)).await?;
        let now = finding(2, &format!("Bug {number}"));
        shows(&core, FINDINGS, &[&first, &now]).await?;
    }
    // `dashboard` has shown every change, in order.
    let bugs = [1, 2, 3, 4].map(|number| finding(2, &format!("Bug {number}")));
    for (number, bug) in bugs.iter().enumerate() {
        let change = in_time("a change", async {
            shown.next().await.context("no change")
        });
        let (before, after) = match change.await?? {
            RowChange::Added(after) => (None, after),
            RowChange::Updated { before, after } => (Some(before.to_string()), after),
            RowChange::Removed(row) => panic!("{row} was removed"),
        };
        assert_eq!(
            before.as_ref(),
            number.checked_sub(1).map(|last| &bugs[last])
        );
        assert_eq!(after.to_string(), *bug);
    }
    // The graph has said that the reaction is slow before it failed (S4).
    logged(&core, "discord-alerts", "is slow to process").await?;
    hangs.release();
    at_rest(&core).await?;
    let discord_now = core.component("discord-alerts").await?;
    assert_eq!(discord_now.state, LifecycleState::Failed);
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "discord-alerts");
    let slow = SlowInput {
        port: "in".to_owned(),
        from: FINDINGS.to_owned(),
        buffer: format!("continuousModels.{FINDINGS}.ports.out.buffer"),
    };
    assert_eq!(causes[0].problem, Problem::TooSlow { inputs: vec![slow] });
    assert_eq!(causes[0].fix, Fix::Start);
    assert_eq!(causes[0].holds_back, ["discord-alerts"]);
    // The graph does not start it again by itself.
    assert_eq!(discord.count(Hook::Start), 1);
    all_run(&core, &["dashboard", FINDINGS]).await?;

    // It starts completely, and `bootstrap: none` says with nothing. So the messages for
    // what came in the meantime are never sent.
    let before = discord.received().len();
    core.start_component("discord-alerts").await?;
    at_rest(&core).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    assert_eq!(
        state(&core, "discord-alerts").await?,
        LifecycleState::Running
    );
    devops.update(bug(5)).await?;
    printed(&discord, before + 1).await?;
    shut_down(core).await?;
    let [fourth, fifth] = [finding(2, "Bug 4"), finding(2, "Bug 5")];
    assert_eq!(
        all_printed(&discord)[before..],
        [format!("UPDATE {fourth} -> {fifth}")]
    );
    Ok(())
}

// ---------------------------------------------------------------------
// Story 12: a restart with queries in memory.
// ---------------------------------------------------------------------

/// Nothing of the graph is on disk. After the restart the relay sends the Pods again, and
/// a finding that was reported before is reported as a new one.
#[tokio::test]
async fn story_12_a_restart_reports_every_finding_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut devops = risks(&scripts);
    let discord = scripts.script("discord-alerts");
    let server = || {
        let config = file("high-risk-containers/server-config.yaml");
        started(program(&scripts).with_definition_file(config))
    };
    let core = server().await?;
    relay_the_pods(&core).await?;
    printed(&discord, 1).await?;
    devops.insert(bug(1)).await?;
    printed(&discord, 2).await?;
    shut_down(core).await?;

    let core = server().await?;
    assert_eq!(devops.loads(), 2);
    shows(&core, FINDINGS, &[]).await?;
    relay_the_pods(&core).await?;
    printed(&discord, 4).await?;
    let [first, second] = [finding(1, "Security Risk"), finding(2, "Bug 1")];
    shows(&core, FINDINGS, &[&first, &second]).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    shut_down(core).await?;
    let [first, second] = [format!("ADD {first}"), format!("ADD {second}")];
    assert_eq!(
        all_printed(&discord),
        [&first, &second, &first, &second].map(String::clone)
    );
    Ok(())
}

/// A reaction that takes starting data gets every row again after the restart, those of the
/// first list too, which nobody has sent again.
#[tokio::test]
async fn story_12_a_reaction_with_starting_data_gets_all_rows_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut devops = risks(&scripts);
    let report = scripts.script("report");
    let mut graph = definition("high-risk-containers/server-config.yaml")?;
    let more = definition("high-risk-containers/report.yaml")?;
    graph.continuous_models.extend(more.continuous_models);
    graph.reactions.extend(more.reactions);
    let server = || started(program(&scripts).with_definition(graph.clone()));
    let core = server().await?;
    devops.insert(bug(1)).await?;
    at_rest(&core).await?;
    let row = |id: i64| format!(r#"ADD {{"id":{id}}}"#);
    let all = sorted([1, 2, 101].map(row).to_vec());
    assert_eq!(sorted(all_printed(&report)), all);
    shut_down(core).await?;

    let core = server().await?;
    at_rest(&core).await?;
    let got = all_printed(&report);
    assert_eq!(sorted(got[3..].to_vec()), all);
    shut_down(core).await
}

/// The configuration is kept, so each component is the one that it was. Its output begins
/// again in a new epoch, so no two records have one id.
#[tokio::test]
async fn story_12_every_component_begins_a_new_epoch() -> anyhow::Result<()> {
    let configuration = ConfigurationFile::default();
    let scripts = Scripts::new();
    let mut devops = risks(&scripts);
    let discord = scripts.script("discord-alerts");
    let server = || {
        let config = file("high-risk-containers/server-config.yaml");
        let program = program(&scripts).with_configuration_store(configuration.open());
        started(program.with_definition_file(config))
    };
    let core = server().await?;
    relay_the_pods(&core).await?;
    at_rest(&core).await?;
    shut_down(core).await?;
    let core = server().await?;
    devops.begins_again().await?;
    relay_the_pods(&core).await?;
    at_rest(&core).await?;
    shut_down(core).await?;

    let records = discord.records();
    assert_eq!(records.len(), 2);
    let [first, second] = [records[0].id(), records[1].id()];
    assert_eq!(first.component(), second.component());
    assert!(
        second.position().epoch() > first.position().epoch(),
        "one id for two records: {first} and {second}"
    );
    Ok(())
}
