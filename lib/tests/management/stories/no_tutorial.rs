// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What no tutorial does: a component in the middle is removed, stopped, or fails. The
//! graph is that of Getting Started, step 4.

use std::sync::Arc;

use drasi_lib::{
    contract::prelude::*,
    graph::LifecycleState,
    management::Request,
    status::{Fix, Flow, Problem, SlowInput, Started},
    DrasiLib,
};
use drasi_scripted_components::{Hook, Script, Scripts, With};

use super::host::{
    all_printed, all_run, at_rest, definition, done, file, is_untouched, needs_fixing,
    nothing_is_missing, numbers, printed, program, settled, shows, shut_down, sorted, started,
    state, ConfigurationFile, Database,
};
use crate::stores::on_disk;

const READERS: [&str; 2] = ["hello-world-senders", "log-reaction"];

fn hello(id: i64) -> Node {
    let node = Node::new("Message", id.to_string()).set("MessageId", id);
    node.set("From", "Eve").set("Message", "Hello World")
}

/// The graph of this file, with one message in the table, and the script of the log.
async fn graph(scripts: &Scripts, name: &str) -> anyhow::Result<(DrasiLib, Database, Script)> {
    let table = Database::behind(scripts, "my-postgres", [hello(1)]);
    let core = started(program(scripts).with_definition_file(file(name))).await?;
    Ok((core, table, scripts.script("log-reaction")))
}

/// What the log prints for the message `id`, which both queries send.
fn lines(id: i64) -> [String; 2] {
    [
        format!(r#"ADD {{"From":"Eve","Message":"Hello World","MessageId":{id}}}"#),
        format!(r#"ADD {{"Id":{id},"Sender":"Eve"}}"#),
    ]
}

fn all_lines(ids: impl IntoIterator<Item = i64>) -> Vec<String> {
    sorted(ids.into_iter().flat_map(lines).collect())
}

/// How the graph has stopped this component, each time.
fn stops(component: &Script) -> Vec<With> {
    let calls = component.calls().into_iter();
    let stops = calls.filter(|call| call.hook == Hook::Stop);
    stops.map(|call| call.with).collect()
}

/// What each reader of `all-messages` does.
async fn activities(core: &DrasiLib) -> anyhow::Result<Vec<Activity>> {
    let readers = core.component("all-messages").await?.readers;
    Ok(readers.iter().map(|reader| reader.activity).collect())
}

// ---------------------------------------------------------------------
// Story 15: a query that still has readers is removed.
// ---------------------------------------------------------------------

#[tokio::test]
async fn story_15_a_query_with_readers_is_removed_and_comes_back() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, mut table, log) = graph(&scripts, "getting-started/step-4.yaml").await?;
    // What is on its way when the user removes the query is processed first.
    for id in 2..=5 {
        table.insert(hello(id)).await?;
    }
    done(&core, core.remove_component("all-messages")).await?;
    assert_eq!(sorted(all_printed(&log)), all_lines(2..=5));
    for name in READERS {
        assert_eq!(state(&core, name).await?, LifecycleState::Blocked, "{name}");
    }
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "all-messages");
    assert_eq!(causes[0].problem, Problem::NotInGraph);
    let held: Vec<_> = causes[0].holds_back.iter().map(String::as_str).collect();
    assert_eq!(
        sorted(held.iter().map(ToString::to_string).collect()),
        READERS
    );
    all_run(&core, &["my-postgres"]).await?;
    // The log has finished its work and was stopped.
    assert_eq!(stops(&log), [With::Stop(StopMode::Drain)]);
    let before = core.component("my-postgres").await?.readers;
    assert!(before.is_empty(), "{before:?}");

    // The table goes on. The new query has loaded all of it, and the log starts empty.
    table.insert(hello(6)).await?;
    let mut back = definition("getting-started/step-4.yaml")?;
    back.sources.clear();
    back.reactions.clear();
    back.continuous_models
        .retain(|name, _| name == "all-messages");
    done(&core, core.apply(Request::merge(back))).await?;
    all_run(
        &core,
        &["my-postgres", "all-messages", READERS[0], READERS[1]],
    )
    .await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    let senders: Vec<_> = (1..=6)
        .map(|id| format!(r#"{{"Id":{id},"Sender":"Eve"}}"#))
        .collect();
    let senders: Vec<_> = senders.iter().map(String::as_str).collect();
    shows(&core, "hello-world-senders", &senders).await?;
    table.insert(hello(7)).await?;
    printed(&log, 10).await?;
    is_untouched(&scripts.script("my-postgres"));
    // The query that came back is a new one, whose numbers begin again, and no two records
    // have one id.
    let records = log.records();
    let sent = records.iter().filter(|it| it.port() == "messages");
    let sent: Vec<_> = sent.map(|record| record.id()).collect();
    let numbers: Vec<_> = sent.iter().map(|id| id.position().number()).collect();
    assert_eq!(numbers, [1, 2, 3, 4, 1]);
    assert_eq!(sent[0].component(), sent[3].component());
    assert_ne!(sent[0].component(), sent[4].component());
    shut_down(core).await?;
    assert_eq!(sorted(all_printed(&log)), all_lines([2, 3, 4, 5, 7]));
    Ok(())
}

/// The same, when the user sends the whole definition without the query, and later the
/// whole definition with it.
#[tokio::test]
async fn story_15_a_whole_definition_without_a_query_that_is_read() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, mut table, log) = graph(&scripts, "getting-started/step-4.yaml").await?;
    let whole = definition("getting-started/step-4.yaml")?;
    let mut without = whole.clone();
    without.continuous_models.remove("all-messages");
    done(&core, core.apply(without)).await?;
    for name in READERS {
        assert_eq!(state(&core, name).await?, LifecycleState::Blocked, "{name}");
    }
    assert_eq!(
        needs_fixing(&core).await?,
        ["all-messages: not in the graph"]
    );

    done(&core, core.apply(whole)).await?;
    all_run(&core, &["all-messages", READERS[0], READERS[1]]).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    table.insert(hello(2)).await?;
    printed(&log, 2).await?;
    is_untouched(&scripts.script("my-postgres"));
    shut_down(core).await?;
    assert_eq!(sorted(all_printed(&log)), lines(2));
    Ok(())
}

// ---------------------------------------------------------------------
// Story 16: a query in the middle is stopped, and started again.
// ---------------------------------------------------------------------

#[tokio::test]
async fn story_16_a_query_is_stopped_and_goes_on() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, mut table, log) = graph(&scripts, "getting-started/step-4.yaml").await?;
    // These wait when the user stops the query, which processes them first.
    for id in 2..=4 {
        table.insert(hello(id)).await?;
    }
    core.stop_component("all-messages").await?;
    at_rest(&core).await?;
    assert_eq!(state(&core, "all-messages").await?, LifecycleState::Stopped);
    all_run(&core, &["my-postgres", READERS[0], READERS[1]]).await?;
    assert_eq!(activities(&core).await?, [Activity::WaitingForSender; 2]);
    // The query has sent all three. `log-reaction` has what `all-messages` sent before it
    // stopped, and from `hello-world-senders` what it could take before it waited.
    assert_eq!(numbers(&log, "messages").len(), 3);
    // The user stopped the query, so nothing needs fixing, and the source goes on.
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    let before = all_printed(&log);
    for id in 5..=7 {
        table.insert(hello(id)).await?;
    }
    at_rest(&core).await?;
    assert_eq!(all_printed(&log), before);

    core.start_component("all-messages").await?;
    at_rest(&core).await?;
    all_run(
        &core,
        &["my-postgres", "all-messages", READERS[0], READERS[1]],
    )
    .await?;
    assert_eq!(activities(&core).await?, [Activity::Processing; 2]);
    assert_eq!(table.loads(), 1);
    is_untouched(&log);
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    // It went on from where it was: the numbers of its records go on too.
    nothing_is_missing(&log, "messages");
    nothing_is_missing(&log, "senders");
    shut_down(core).await?;
    assert_eq!(sorted(all_printed(&log)), all_lines(2..=7));
    Ok(())
}

/// The user stops only the data (F1). The query stays Running, and it finishes what
/// waited when it was told to drain.
#[tokio::test]
async fn story_16_the_flow_of_a_query_is_stopped_and_goes_on() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, mut table, log) = graph(&scripts, "getting-started/step-4.yaml").await?;
    table.insert(hello(2)).await?;
    table.insert(hello(3)).await?;
    core.set_flow("all-messages", Flow::Drain).await?;
    at_rest(&core).await?;
    assert_eq!(core.component("all-messages").await?.flow, Flow::Off);
    for id in 4..=6 {
        table.insert(hello(id)).await?;
    }
    all_run(
        &core,
        &["my-postgres", "all-messages", READERS[0], READERS[1]],
    )
    .await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    assert_eq!(activities(&core).await?, [Activity::WaitingForSender; 2]);
    // The log waits for `all-messages` too, so the lines that the other query made after
    // the drain can come later. None of the new messages has come.
    let early = all_printed(&log);
    assert!(
        early.iter().all(|line| all_lines([2, 3]).contains(line)),
        "{early:?}"
    );

    core.set_flow("all-messages", Flow::On).await?;
    printed(&log, 10).await?;
    assert_eq!(table.loads(), 1);
    is_untouched(&log);
    shut_down(core).await?;
    assert_eq!(sorted(all_printed(&log)), all_lines(2..=6));
    Ok(())
}

/// The buffer of `my-postgres` holds two messages, and three come while the query is
/// stopped. The first start ends in an error (G9): the query has lost its place, and the
/// user must say that it begins again.
#[tokio::test]
async fn story_16_a_query_is_stopped_for_too_long() -> anyhow::Result<()> {
    is_stopped_for_too_long("").await
}

/// The same in a graph that logs its data: the buffer of a port has a size there too.
#[tokio::test]
async fn story_16_a_query_of_a_logged_graph_is_stopped_for_too_long() -> anyhow::Result<()> {
    is_stopped_for_too_long(
        "
graph: { kind: logged, stateStore: disk }
stateStores: { disk: { kind: drasi.state-store/application } }
",
    )
    .await
}

/// `graph` stands at the end of the definition.
async fn is_stopped_for_too_long(graph: &str) -> anyhow::Result<()> {
    /// The time of the clock. The epochs of the outputs are the even numbers from twice this time
    /// (`drasi_graph_runner`, `Epochs`), so a component that begins again is two further.
    const TIME: u64 = 1_900_000_000_000;
    let scripts = Scripts::new();
    let mut table = Database::behind(&scripts, "my-postgres", [hello(1)]);
    let folder = tempfile::tempdir()?;
    let definition = std::fs::read_to_string(file("no-tutorial/small-buffer.yaml"))?;
    let program = program(&scripts)
        .with_configuration_store(ConfigurationFile::default().open())
        .with_state_store("disk", on_disk(folder.path(), true)?)
        .with_definition_yaml(definition + graph);
    let clock = Arc::new(|| GraphTime::from_millis(TIME));
    let core = started(program.with_graph_clock(clock)).await?;
    at_rest(&core).await?;
    let log = scripts.script("log-reaction");
    table.insert(hello(2)).await?;
    printed(&log, 2).await?;
    core.stop_component("all-messages").await?;
    settled(&core).await?;
    for id in 3..=5 {
        table.insert(hello(id)).await?;
    }

    // The call says that the query has failed, and why (G9).
    let started = core.start_component("all-messages").await;
    let why = started.expect_err("it lost its place").to_string();
    assert!(why.contains("too slow to keep up"), "{why}");
    assert!(why.contains("my-postgres"), "{why}");
    at_rest(&core).await?;
    assert_eq!(state(&core, "all-messages").await?, LifecycleState::Failed);
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "all-messages");
    let slow = SlowInput {
        port: "my-postgres".to_owned(),
        from: "my-postgres".to_owned(),
        buffer: "sources.my-postgres.ports.out.buffer".to_owned(),
    };
    assert_eq!(causes[0].problem, Problem::TooSlow { inputs: vec![slow] });
    assert_eq!(causes[0].fix, Fix::Start);
    all_run(&core, &READERS).await?;
    assert_eq!(table.loads(), 1);

    let started = core.start_component("all-messages").await?;
    assert_eq!(started, Started::Running);
    settled(&core).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    let senders = [1, 2, 3, 4, 5].map(|id| format!(r#"{{"Id":{id},"Sender":"Eve"}}"#));
    let senders = senders.each_ref().map(String::as_str);
    shows(&core, "hello-world-senders", &senders).await?;
    assert_eq!(table.loads(), 2);
    table.insert(hello(6)).await?;
    printed(&log, 4).await?;
    shut_down(core).await?;
    // The query and the log have begun again: the numbers do in a new epoch.
    assert_eq!(
        numbers(&log, "messages"),
        [(2 * TIME, 1), (2 * TIME + 2, 1)]
    );
    // The log starts empty too, so nobody printed what came in the meantime.
    assert_eq!(sorted(all_printed(&log)), all_lines([2, 6]));
    Ok(())
}

// ---------------------------------------------------------------------
// Story 17: a query fails.
// ---------------------------------------------------------------------

/// The failure passes by itself: nobody does anything, and nothing is lost.
#[tokio::test]
async fn story_17_a_query_fails_for_a_time() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, mut table, log) = graph(&scripts, "no-tutorial/scripted-model.yaml").await?;
    let model = scripts.script("all-messages");
    model.fail_step(1, Error::retryable("no connection"));
    model.fail_step(2, Error::retryable("no connection"));
    for id in 2..=4 {
        table.insert(hello(id)).await?;
    }
    printed(&log, 6).await?;
    settled(&core).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    all_run(&core, &["all-messages", READERS[0], READERS[1]]).await?;
    assert_eq!(table.loads(), 1);
    is_untouched(&log);
    // Each failure stopped it at once, without a drain.
    assert_eq!(
        stops(&model),
        [With::Stop(StopMode::Abort), With::Stop(StopMode::Abort)]
    );
    nothing_is_missing(&log, "messages");
    nothing_is_missing(&log, "senders");
    shut_down(core).await?;
    let line = |id| format!(r#"ADD {{"From":"Eve","Message":"Hello World","MessageId":{id}}}"#);
    let twice: Vec<_> = (2..=4).flat_map(|id| [line(id), line(id)]).collect();
    assert_eq!(sorted(all_printed(&log)), twice);
    Ok(())
}

/// The graph gives up after the last of its attempts, says what needs fixing, and the
/// user starts the query again.
#[tokio::test]
async fn story_17_a_query_fails_until_a_person_starts_it() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, mut table, log) = graph(&scripts, "no-tutorial/scripted-model.yaml").await?;
    let model = scripts.script("all-messages");
    let before = model.count(Hook::Step);
    for attempt in 1..=6 {
        model.fail_step(attempt, Error::retryable("no connection"));
    }
    // The second message waits when the query fails at the first.
    table.insert(hello(2)).await?;
    table.insert(hello(3)).await?;
    let attempts = model.wait_count(Hook::Step, before + 6).await;
    attempts.map_err(anyhow::Error::msg)?;
    at_rest(&core).await?;
    assert_eq!(state(&core, "all-messages").await?, LifecycleState::Failed);
    // The first attempt and five retries, each stopped without a drain, all at one message.
    assert_eq!(model.count(Hook::Step), before + 6);
    assert_eq!(stops(&model), vec![With::Stop(StopMode::Abort); 6]);
    let causes = core.needs_fixing().await?;
    assert_eq!(causes[0].component, "all-messages");
    assert!(
        matches!(causes[0].problem, Problem::Failed { .. }),
        "{causes:?}"
    );
    assert_eq!(activities(&core).await?, [Activity::WaitingForSender; 2]);
    let said = needs_fixing(&core).await?;
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("all-messages") && said[0].contains("no connection"),
        "{said:?}"
    );
    all_run(&core, &READERS).await?;
    assert_eq!(all_printed(&log), [""; 0]);

    core.start_component("all-messages").await?;
    at_rest(&core).await?;
    all_run(
        &core,
        &["my-postgres", "all-messages", READERS[0], READERS[1]],
    )
    .await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    assert_eq!(table.loads(), 1);
    shut_down(core).await?;
    // Each query passes a message on as it is.
    let line = |id| format!(r#"ADD {{"From":"Eve","Message":"Hello World","MessageId":{id}}}"#);
    assert_eq!(
        sorted(all_printed(&log)),
        [line(2), line(2), line(3), line(3)]
    );
    Ok(())
}

/// A real query fails at a message that it cannot compute, and it never can. The others
/// go on running, and the message is not skipped.
#[tokio::test]
async fn story_17_a_query_cannot_compute_a_row() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, mut table, log) = graph(&scripts, "no-tutorial/fragile-query.yaml").await?;
    table.insert(hello(2)).await?;
    printed(&log, 2).await?;
    table.insert(hello(8)).await?;
    at_rest(&core).await?;
    assert_eq!(state(&core, "all-messages").await?, LifecycleState::Failed);
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "all-messages");
    assert!(
        matches!(causes[0].problem, Problem::Failed { .. }),
        "{causes:?}"
    );
    all_run(&core, &["my-postgres", READERS[0], READERS[1]]).await?;
    assert_eq!(activities(&core).await?, [Activity::WaitingForSender; 2]);

    // The user gives the query a text that can compute the row, and it begins again.
    let mut fixed = definition("getting-started/step-4.yaml")?;
    fixed.sources.clear();
    fixed.reactions.clear();
    fixed
        .continuous_models
        .retain(|name, _| name == "all-messages");
    done(&core, core.apply(Request::merge(fixed))).await?;
    all_run(
        &core,
        &["my-postgres", "all-messages", READERS[0], READERS[1]],
    )
    .await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    let eight = r#"{"Id":8,"Sender":"Eve"}"#;
    let others = [r#"{"Id":1,"Sender":"Eve"}"#, r#"{"Id":2,"Sender":"Eve"}"#];
    shows(&core, "hello-world-senders", &[others[0], others[1], eight]).await?;
    table.insert(hello(9)).await?;
    printed(&log, 4).await?;
    shut_down(core).await?;
    let got = all_printed(&log);
    assert_eq!(got.len(), 4, "{got:?}");
    assert_eq!(sorted(got[2..].to_vec()), lines(9));
    Ok(())
}
