// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Getting Started: `my-postgres` has the table of messages, `all-messages` reads it,
//! and `log-reaction` prints what changes.

use std::sync::{
    atomic::{AtomicU64, Ordering::SeqCst},
    Arc,
};

use anyhow::Context;
use drasi_lib::{
    application::{on_change, RowChange},
    contract::prelude::*,
    definition::{ExportOptions, GraphDefinition, PortEntry},
    graph::LifecycleState,
    management::Request,
    status::{Flow, Problem, SlowInput},
    Bootstrap, DrasiError, DrasiLib, Entry, Query,
};
use drasi_scripted_components::{Hook, Scripts, With};
use serde_json::Value as Json;

use super::host::{
    all_printed, all_run, at_rest, definition, done, file, in_time, is_untouched, needs_fixing,
    nothing_is_missing, numbers, printed, program, shows, shut_down, sorted, started, state,
    ConfigurationFile, Database,
};
use crate::stores::on_disk;

fn message(id: i64, from: &str, text: &str) -> Node {
    let node = Node::new("Message", id.to_string()).set("MessageId", id);
    node.set("From", from).set("Message", text)
}

/// The table `Message` as the tutorial creates it.
fn messages(scripts: &Scripts) -> Database {
    let rows = [
        message(1, "Buzz Lightyear", "To infinity and beyond!"),
        message(2, "Brian Kernighan", "Hello World"),
        message(3, "Antoninus", "I am Spartacus"),
        message(4, "David", "I am Spartacus"),
    ];
    Database::behind(scripts, "my-postgres", rows)
}

fn location(id: &str, name: &str, place: &str, status: &str) -> Node {
    let node = Node::new("UserLocation", id).set("name", name);
    node.set("location", place).set("status", status)
}

const FIRST_FOUR: [&str; 4] = [
    r#"{"From":"Antoninus","Message":"I am Spartacus","MessageId":3}"#,
    r#"{"From":"Brian Kernighan","Message":"Hello World","MessageId":2}"#,
    r#"{"From":"Buzz Lightyear","Message":"To infinity and beyond!","MessageId":1}"#,
    r#"{"From":"David","Message":"I am Spartacus","MessageId":4}"#,
];
const STEP_3: [&str; 3] = ["my-postgres", "all-messages", "log-reaction"];

/// What each reader of the component `name` does.
async fn readers_of(core: &DrasiLib, name: &str) -> anyhow::Result<Vec<Activity>> {
    let readers = core.component(name).await?.readers;
    Ok(readers.iter().map(|reader| reader.activity).collect())
}

// ---------------------------------------------------------------------
// Story 1: the graph starts (step 3).
// ---------------------------------------------------------------------

#[tokio::test]
async fn story_1_the_graph_starts() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let core = started(program(&scripts).with_definition_file(file("getting-started/step-3.yaml")))
        .await?;
    all_run(&core, &STEP_3).await?;
    assert_eq!(core.component("my-postgres").await?.flow, Flow::On);
    assert_eq!(needs_fixing(&core).await?, [""; 0]);

    // The query has the rows that were there, and the log prints only what comes after.
    shows(&core, "all-messages", &FIRST_FOUR).await?;
    table.insert(message(5, "You", "My first message!")).await?;
    table
        .update(message(5, "You", "My first UPDATED message!"))
        .await?;
    table.delete("5").await?;
    let first = r#"{"From":"You","Message":"My first message!","MessageId":5}"#;
    let second = r#"{"From":"You","Message":"My first UPDATED message!","MessageId":5}"#;
    let expected = [
        format!("ADD {first}"),
        format!("UPDATE {first} -> {second}"),
        format!("DELETE {second}"),
    ];
    assert_eq!(printed(&log, 3).await?, expected);
    shows(&core, "all-messages", &FIRST_FOUR).await?;

    shut_down(core).await?;
    assert_eq!(all_printed(&log), expected);
    Ok(())
}

/// The reaction comes first and the source comes last. No order is needed, and what
/// waits says what it waits for.
#[tokio::test]
async fn story_1_the_components_come_in_any_order() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let core = started(program(&scripts)).await?;

    let printer = Entry::kind("test.reaction/scripted").bootstrap(Bootstrap::None);
    let printer = printer.input("all-messages");
    done(&core, core.add_reaction("log-reaction", printer)).await?;
    assert_eq!(state(&core, "log-reaction").await?, LifecycleState::Blocked);
    assert_eq!(
        needs_fixing(&core).await?,
        ["all-messages: not in the graph"]
    );

    let query = Query::gql(
        "MATCH (m:Message)
         RETURN m.MessageId AS MessageId, m.From AS From, m.Message AS Message",
    );
    let query = query.result_label("Message").input("my-postgres");
    done(&core, core.add_continuous_model("all-messages", query)).await?;
    // Its sender is in the graph now. It does not have to run.
    assert_eq!(state(&core, "log-reaction").await?, LifecycleState::Running);
    assert_eq!(state(&core, "all-messages").await?, LifecycleState::Blocked);
    let waits = [Activity::WaitingForSender];
    assert_eq!(readers_of(&core, "all-messages").await?, waits);
    assert_eq!(
        needs_fixing(&core).await?,
        ["my-postgres: not in the graph"]
    );

    let postgres = Entry::kind("test.source/scripted");
    done(&core, core.add_source("my-postgres", postgres)).await?;
    all_run(&core, &STEP_3).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    shows(&core, "all-messages", &FIRST_FOUR).await?;
    assert_eq!(
        readers_of(&core, "all-messages").await?,
        [Activity::Processing]
    );

    table.insert(message(5, "You", "My first message!")).await?;
    let expected = [r#"ADD {"From":"You","Message":"My first message!","MessageId":5}"#];
    assert_eq!(printed(&log, 1).await?, expected);
    shut_down(core).await?;
    assert_eq!(all_printed(&log), expected);
    Ok(())
}

/// Each of the six orders in which three components can be added. A component runs when
/// what it reads is in the graph, and every order ends in the same graph with the same rows.
#[tokio::test]
async fn story_1_every_order_of_adding_gives_the_same() -> anyhow::Result<()> {
    let whole = definition("getting-started/step-3.yaml")?;
    let [source, query, log] = STEP_3;
    for order in [
        [source, query, log],
        [source, log, query],
        [query, source, log],
        [query, log, source],
        [log, source, query],
        [log, query, source],
    ] {
        let scripts = Scripts::new();
        let mut table = messages(&scripts);
        let core = started(program(&scripts)).await?;
        for (number, name) in order.iter().enumerate() {
            let mut one = whole.clone();
            one.sources.retain(|it, _| it == name);
            one.continuous_models.retain(|it, _| it == name);
            one.reactions.retain(|it, _| it == name);
            done(&core, core.apply(Request::merge(one))).await?;
            let added = &order[..=number];
            let mut missing = Vec::new();
            for (reader, sender) in [(query, source), (log, query)] {
                if !added.contains(&reader) {
                    continue;
                }
                let is_there = added.contains(&sender);
                let expected = match is_there {
                    true => LifecycleState::Running,
                    false => LifecycleState::Blocked,
                };
                assert_eq!(state(&core, reader).await?, expected, "{added:?}: {reader}");
                if !is_there {
                    missing.push(format!("{sender}: not in the graph"));
                }
            }
            assert_eq!(
                sorted(needs_fixing(&core).await?),
                sorted(missing),
                "{added:?}"
            );
        }
        all_run(&core, &STEP_3).await?;
        shows(&core, query, &FIRST_FOUR).await?;
        table.insert(message(5, "You", "My first message!")).await?;
        at_rest(&core).await?;
        let you = r#"ADD {"From":"You","Message":"My first message!","MessageId":5}"#;
        let log = scripts.script(log);
        assert_eq!(all_printed(&log), [you], "{order:?}");
        assert_eq!(table.loads(), 1, "{order:?}");
        is_untouched(&scripts.script(source));
        is_untouched(&log);
        shut_down(core).await?;
    }
    Ok(())
}

/// The table changes while the query loads it. The rows of the table have the message of
/// You already, and the change that made it comes afterwards: it counts once.
#[tokio::test]
async fn story_1_a_row_that_comes_during_the_load_comes_once() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    table.write(Change::insert(message(5, "You", "In the table")));
    let log = scripts.script("log-reaction");
    let loading = scripts.script("my-postgres").hold(Hook::DataEnd);
    let core = started(program(&scripts).with_definition_file(file("getting-started/step-3.yaml")))
        .await?;
    loading.entered().await.map_err(anyhow::Error::msg)?;
    assert_eq!(readers_of(&core, "my-postgres").await?, [Activity::Loading]);
    // This sends the change of You too, which the source had not sent yet.
    table.insert(message(6, "Eve", "After the table")).await?;
    loading.release();
    at_rest(&core).await?;

    let you = r#"{"From":"You","Message":"In the table","MessageId":5}"#;
    let eve = r#"{"From":"Eve","Message":"After the table","MessageId":6}"#;
    let mut rows = FIRST_FOUR.to_vec();
    rows.extend([you, eve]);
    shows(&core, "all-messages", &rows).await?;
    assert_eq!(all_printed(&log), [format!("ADD {eve}")]);
    assert_eq!(table.loads(), 1);
    shut_down(core).await
}

// ---------------------------------------------------------------------
// Story 2: a reaction is added for a time, and removed.
// ---------------------------------------------------------------------

#[tokio::test]
async fn story_2_a_reaction_is_added_for_a_time() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let core = started(program(&scripts).with_definition_file(file("getting-started/step-3.yaml")))
        .await?;

    let stream = Entry::kind("test.reaction/scripted").input("all-messages");
    done(&core, core.add_reaction("stream", stream)).await?;
    all_run(&core, &["stream"]).await?;
    let stream = scripts.script("stream");
    let mut expected: Vec<_> = FIRST_FOUR.map(|row| format!("ADD {row}")).into();
    assert_eq!(sorted(printed(&stream, 4).await?), expected);
    // It has messages to print when it is removed, and it prints them first.
    let printing = stream.hold_step();
    for id in 5..=7 {
        table.insert(message(id, "Eve", "Hello World")).await?;
    }
    let row = |id| format!(r#"ADD {{"From":"Eve","Message":"Hello World","MessageId":{id}}}"#);
    printing.entered().await.map_err(anyhow::Error::msg)?;
    let removed = core.remove_component("stream").await?;
    printing.release();
    core.settled(removed.revision).await?;
    expected.extend((5..=7).map(row));
    let got = all_printed(&stream);
    assert_eq!(sorted(got[..4].to_vec()), expected[..4]);
    assert_eq!(got[4..], expected[4..]);
    let gone = core.component("stream").await;
    assert!(matches!(gone, Err(DrasiError::NotFound { .. })), "{gone:?}");
    let readers = core.component("all-messages").await?.readers;
    let readers: Vec<_> = readers.iter().map(|reader| reader.name.as_str()).collect();
    assert_eq!(readers, ["log-reaction"]);

    // The others did not change, and nobody sends to it any more.
    table.insert(message(8, "Eve", "Hello World")).await?;
    let expected: Vec<_> = (5..=8).map(row).collect();
    assert_eq!(printed(&log, 4).await?, expected);
    assert_eq!(table.loads(), 1);
    all_run(&core, &STEP_3).await?;
    is_untouched(&scripts.script("my-postgres"));
    is_untouched(&log);
    shut_down(core).await?;
    assert_eq!(all_printed(&stream).len(), 7);
    assert_eq!(all_printed(&log), expected);
    nothing_is_missing(&log, "in");
    Ok(())
}

/// Messages come while the reaction loads. Nobody waits for it, and it has each row once.
#[tokio::test]
async fn story_2_a_row_that_comes_while_the_reaction_loads() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let core = started(program(&scripts).with_definition_file(file("getting-started/step-3.yaml")))
        .await?;
    at_rest(&core).await?;

    let stream = scripts.script("stream");
    let loading = stream.hold_step();
    let entry = Entry::kind("test.reaction/scripted").input("all-messages");
    done(&core, core.add_reaction("stream", entry)).await?;
    loading.entered().await.map_err(anyhow::Error::msg)?;
    for id in 5..=7 {
        table.insert(message(id, "Eve", "Hello World")).await?;
    }
    let row = |id| format!(r#"ADD {{"From":"Eve","Message":"Hello World","MessageId":{id}}}"#);
    let new: Vec<_> = (5..=7).map(row).collect();
    assert_eq!(printed(&log, 3).await?, new);
    assert_eq!(all_printed(&stream), [""; 0]);
    let readers = core.component("all-messages").await?.readers;
    let stream_now = readers.iter().find(|reader| reader.name == "stream");
    assert_eq!(stream_now.map(|it| it.activity), Some(Activity::Loading));

    loading.release();
    at_rest(&core).await?;
    let mut expected: Vec<_> = FIRST_FOUR.map(|row| format!("ADD {row}")).into();
    expected.extend(new.clone());
    let got = all_printed(&stream);
    assert_eq!(sorted(got[..4].to_vec()), expected[..4]);
    assert_eq!(got[4..], expected[4..]);
    all_run(&core, &STEP_3).await?;
    shut_down(core).await?;
    assert_eq!(all_printed(&log), new);
    Ok(())
}

/// The same with a buffer of two messages, and three come. The query does not wait for the
/// reaction that loads (S3): the reaction has lost its place, and only it has failed (G9).
#[tokio::test]
async fn story_2_a_reaction_that_loads_too_slowly_holds_up_nobody() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let mut graph = definition("getting-started/step-3.yaml")?;
    let query = graph.continuous_models.get_mut("all-messages");
    let port = PortEntry {
        buffer: Some(2),
        ..Default::default()
    };
    query
        .context("the query")?
        .ports
        .insert("out".to_owned(), port);
    let core = started(program(&scripts).with_definition(graph)).await?;
    at_rest(&core).await?;

    let stream = scripts.script("stream");
    let loading = stream.hold_step();
    let entry = Entry::kind("test.reaction/scripted").input("all-messages");
    done(&core, core.add_reaction("stream", entry)).await?;
    loading.entered().await.map_err(anyhow::Error::msg)?;
    let row = |id| format!(r#"ADD {{"From":"Eve","Message":"Hello World","MessageId":{id}}}"#);
    for (number, id) in (5..=7).enumerate() {
        table.insert(message(id, "Eve", "Hello World")).await?;
        // The log has it at once, so the query has not waited.
        assert_eq!(printed(&log, number + 1).await?.last(), Some(&row(id)));
    }
    loading.release();
    at_rest(&core).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "stream");
    let slow = SlowInput {
        port: "in".to_owned(),
        from: "all-messages".to_owned(),
        buffer: "continuousModels.all-messages.ports.out.buffer".to_owned(),
    };
    assert_eq!(causes[0].problem, Problem::TooSlow { inputs: vec![slow] });
    assert_eq!(state(&core, "stream").await?, LifecycleState::Failed);
    all_run(&core, &STEP_3).await?;
    is_untouched(&log);
    shut_down(core).await?;
    assert_eq!(all_printed(&log), (5..=7).map(row).collect::<Vec<_>>());
    Ok(())
}

// ---------------------------------------------------------------------
// Story 3: a query is added that reads a query (step 4).
// ---------------------------------------------------------------------

#[tokio::test]
async fn story_3_a_query_is_added_that_reads_a_query() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let core = started(program(&scripts).with_definition_file(file("getting-started/step-3.yaml")))
        .await?;

    let added = definition("getting-started/hello-world-senders.yaml")?;
    done(&core, core.apply(Request::merge(added))).await?;
    all_run(&core, &STEP_3).await?;
    all_run(&core, &["hello-world-senders"]).await?;
    let brian = r#"{"Id":2,"Sender":"Brian Kernighan"}"#;
    shows(&core, "hello-world-senders", &[brian]).await?;

    table.insert(message(5, "Alice", "Hello World")).await?;
    table.insert(message(6, "Bob", "Goodbye World")).await?;
    let expected = [
        r#"ADD {"From":"Alice","Message":"Hello World","MessageId":5}"#,
        r#"ADD {"From":"Bob","Message":"Goodbye World","MessageId":6}"#,
    ];
    assert_eq!(printed(&log, 2).await?, expected);
    let alice = r#"{"Id":5,"Sender":"Alice"}"#;
    shows(&core, "hello-world-senders", &[brian, alice]).await?;
    // `all-messages` did not load the table again, and the log is the same object.
    assert_eq!(table.loads(), 1);
    is_untouched(&log);
    shut_down(core).await?;
    assert_eq!(all_printed(&log), expected);
    Ok(())
}

// ---------------------------------------------------------------------
// Story 4: a reaction gets a new object (step 4).
// ---------------------------------------------------------------------

#[tokio::test]
async fn story_4_the_log_reads_another_query_too() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let core = started(program(&scripts).with_definition_file(file("getting-started/step-3.yaml")))
        .await?;
    let senders = definition("getting-started/hello-world-senders.yaml")?;
    done(&core, core.apply(Request::merge(senders))).await?;
    table.insert(message(5, "You", "Hello World")).await?;
    let you = r#"ADD {"From":"You","Message":"Hello World","MessageId":5}"#;
    assert_eq!(printed(&log, 1).await?, [you]);

    let both = definition("getting-started/log-reaction.yaml")?;
    done(&core, core.apply(Request::merge(both))).await?;
    all_run(&core, &STEP_3).await?;
    all_run(&core, &["hello-world-senders"]).await?;
    assert_eq!(log.objects().len(), 2);
    assert_eq!(table.loads(), 1);
    is_untouched(&scripts.script("my-postgres"));

    // Alice comes from both queries, and Bob from one. Nothing of the past is printed.
    table.insert(message(6, "Alice", "Hello World")).await?;
    printed(&log, 3).await?;
    table.insert(message(7, "Bob", "Goodbye World")).await?;
    printed(&log, 4).await?;
    shut_down(core).await?;
    let got = all_printed(&log);
    assert_eq!(got[0], you);
    let alice = [
        r#"ADD {"From":"Alice","Message":"Hello World","MessageId":6}"#,
        r#"ADD {"Id":6,"Sender":"Alice"}"#,
    ];
    assert_eq!(sorted(got[1..3].to_vec()), alice);
    let bob = r#"ADD {"From":"Bob","Message":"Goodbye World","MessageId":7}"#;
    assert_eq!(got[3..], [bob]);
    Ok(())
}

/// The log has messages to print when it is replaced, and a message comes while the graph
/// has no log. `setting` is new. Returns what the log printed.
async fn the_log_is_replaced(setting: &'static str) -> anyhow::Result<Vec<String>> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let (log, stream) = (scripts.script("log-reaction"), scripts.script("stream"));
    let core = started(program(&scripts).with_definition_file(file("getting-started/step-4.yaml")))
        .await?;
    let entry = Entry::kind("test.reaction/scripted").input("hello-world-senders");
    done(&core, core.add_reaction("stream", entry)).await?;
    at_rest(&core).await?;
    assert_eq!(all_printed(&log), [""; 0]);

    let printing = log.hold_step();
    table.insert(message(5, "Alice", "Hello World")).await?;
    table.insert(message(6, "Bob", "Hello World")).await?;
    // Brian was there, and each message has come through both queries now.
    printed(&stream, 3).await?;
    printing.entered().await.map_err(anyhow::Error::msg)?;
    let stopping = log.hold(Hook::Stop);
    let change = move |entry: Entry| entry.setting(setting, 1);
    let revision = core
        .update_component("log-reaction", change)
        .await?
        .revision;
    printing.release();
    stopping.entered().await.map_err(anyhow::Error::msg)?;
    assert_eq!(all_printed(&log).len(), 4, "the old log prints what waited");
    table.insert(message(7, "Carol", "Hello World")).await?;
    printed(&stream, 4).await?;
    stopping.release();
    in_time("the change", core.settled(revision)).await?;
    at_rest(&core).await?;
    table.insert(message(8, "Dave", "Hello World")).await?;
    at_rest(&core).await?;

    // The old object has stopped with a drain, after the new one was built, and is disposed
    // after the start of the new one.
    assert!(
        log.count(Hook::Loses) > 0,
        "nobody asked what the change loses"
    );
    let [first, second] = log.objects()[..] else {
        panic!("two objects: {:?}", log.objects());
    };
    let start = |object| [Hook::Build, Hook::Initialize, Hook::Start].map(|it| (it, object));
    let mut hooks = start(first).to_vec();
    let [built, initialized, started] = start(second);
    hooks.extend([built, initialized, (Hook::Stop, first)]);
    hooks.extend([started, (Hook::Dispose, first)]);
    assert_eq!(log.hooks(), hooks);
    let stops = log.calls().into_iter().filter(|it| it.hook == Hook::Stop);
    let stops: Vec<_> = stops.map(|it| it.with).collect();
    assert_eq!(stops, [With::Stop(StopMode::Drain)]);
    // Nobody else has changed.
    all_run(&core, &STEP_3).await?;
    all_run(&core, &["hello-world-senders", "stream"]).await?;
    assert_eq!(table.loads(), 1);
    is_untouched(&scripts.script("my-postgres"));
    is_untouched(&stream);
    nothing_is_missing(&stream, "in");
    shut_down(core).await?;
    let mut lines = all_printed(&log);
    lines[..4].sort();
    lines[4..].sort();
    Ok(lines)
}

/// What the log prints for these messages, which both queries send.
fn both_lines(messages: &[(i64, &str)]) -> Vec<String> {
    let lines = messages.iter().flat_map(|(id, from)| {
        [
            format!(r#"ADD {{"From":"{from}","Message":"Hello World","MessageId":{id}}}"#),
            format!(r#"ADD {{"Id":{id},"Sender":"{from}"}}"#),
        ]
    });
    sorted(lines.collect())
}

/// The log cannot keep its data, so the new one starts empty: it does not know of Carol.
#[tokio::test]
async fn story_4_a_log_that_loses_its_data_begins_again() -> anyhow::Result<()> {
    let printed = the_log_is_replaced("setting").await?;
    assert_eq!(printed[..4], both_lines(&[(5, "Alice"), (6, "Bob")]));
    assert_eq!(printed[4..], both_lines(&[(8, "Dave")]));
    Ok(())
}

/// The log can keep its data, so the new one goes on from where the old one stopped. It
/// prints Carol, once, and nothing of before.
#[tokio::test]
async fn story_4_a_log_that_keeps_its_data_goes_on() -> anyhow::Result<()> {
    let printed = the_log_is_replaced("keptSetting").await?;
    assert_eq!(printed[..4], both_lines(&[(5, "Alice"), (6, "Bob")]));
    assert_eq!(printed[4..], both_lines(&[(7, "Carol"), (8, "Dave")]));
    Ok(())
}

/// The same with a function of the program as the log: the user adds an input to it. The
/// function that the program gave stays, and nobody gives it again.
#[tokio::test]
async fn story_4_a_function_of_the_program_reads_another_query_too() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let program = program(&scripts).with_definition_file(file("getting-started/step-3.yaml"));
    let core = started(program).await?;
    let senders = definition("getting-started/hello-world-senders.yaml")?;
    done(&core, core.apply(Request::merge(senders))).await?;

    let (told, mut lines) = tokio::sync::mpsc::unbounded_channel();
    let print = on_change(move |change: RowChange<Json>| {
        let told = told.clone();
        async move {
            let line = match change {
                RowChange::Added(row) => format!("ADD {row}"),
                RowChange::Updated { before, after } => format!("UPDATE {before} -> {after}"),
                RowChange::Removed(row) => format!("DELETE {row}"),
            };
            told.send(line).map_err(Error::permanent)
        }
    });
    let print = print.input("all-messages").bootstrap(Bootstrap::None);
    done(&core, core.add_reaction("print", print)).await?;
    table.insert(message(5, "You", "Hello World")).await?;
    let mut next =
        async || in_time("a line", async { lines.recv().await.context("no line") }).await;
    let you = r#"ADD {"From":"You","Message":"Hello World","MessageId":5}"#;
    assert_eq!(next().await?, you);

    let both = |print: Entry| print.input("hello-world-senders");
    done(&core, core.update_component("print", both)).await?;
    all_run(&core, &["print"]).await?;
    table.insert(message(6, "Alice", "Hello World")).await?;
    let alice = [
        r#"ADD {"From":"Alice","Message":"Hello World","MessageId":6}"#,
        r#"ADD {"Id":6,"Sender":"Alice"}"#,
    ];
    assert_eq!(sorted(vec![next().await?, next().await?]), alice);
    shut_down(core).await?;
    // The program's end of the channel has gone with the reaction, and it was told no more.
    assert_eq!(lines.recv().await, None);
    Ok(())
}

// ---------------------------------------------------------------------
// Story 5: a source and a join are added (step 7).
// ---------------------------------------------------------------------

#[tokio::test]
async fn story_5_a_source_and_a_join_are_added() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let core = started(program(&scripts).with_definition_file(file("getting-started/step-3.yaml")))
        .await?;
    let added = definition("getting-started/location.yaml")?;
    done(&core, core.apply(Request::merge(added))).await?;
    all_run(&core, &["location-tracker", "messages-with-location"]).await?;
    let joined = "messages-with-location";
    shows(&core, joined, &[]).await?;

    let printer = Entry::kind("test.reaction/scripted").input(joined);
    done(&core, core.add_reaction("stream", printer)).await?;
    let stream = scripts.script("stream");
    let locations = core.input("location-tracker")?;
    let brian = |place, status| location("brian", "Brian Kernighan", place, status);
    locations
        .send(Change::insert(brian("Building A, Floor 3", "online")))
        .await?;
    locations
        .send(Change::update(brian("Conference Room B", "away")))
        .await?;
    printed(&stream, 2).await?;

    // Carol has no location at first. Then either side completes and changes her row.
    table.insert(message(5, "Carol", "Good morning!")).await?;
    let carol = location("carol", "Carol", "Home Office", "online");
    locations.send(Change::insert(carol)).await?;
    printed(&stream, 3).await?;
    table.update(message(5, "Carol", "Good afternoon!")).await?;
    printed(&stream, 4).await?;

    // A message goes through one query more than a location, so it can be late by itself.
    let late = core.component(joined).await?.late;
    // The time of this location is long past, so the record is late. It counts all the same.
    let david = location("david", "David", "Building B", "online");
    let long_ago = SourceTime::from_millis(1);
    locations.send(Change::insert(david).at(long_ago)).await?;
    let row = |id, place: &str, text: &str, sender: &str, status: &str| {
        format!(
            r#"{{"Id":{id},"Location":"{place}","Message":"{text}","Sender":"{sender}","Status":"{status}"}}"#
        )
    };
    let brian = |place, status| row(2, place, "Hello World", "Brian Kernighan", status);
    let carol = |text| row(5, "Home Office", text, "Carol", "online");
    let david = row(4, "Building B", "I am Spartacus", "David", "online");
    let (first, then) = (
        brian("Building A, Floor 3", "online"),
        brian("Conference Room B", "away"),
    );
    let (morning, afternoon) = (carol("Good morning!"), carol("Good afternoon!"));
    let expected = [
        format!("ADD {first}"),
        format!("UPDATE {first} -> {then}"),
        format!("ADD {morning}"),
        format!("UPDATE {morning} -> {afternoon}"),
        format!("ADD {david}"),
    ];
    assert_eq!(printed(&stream, 5).await?, expected);
    assert_eq!(core.component(joined).await?.late, late + 1);
    shows(&core, joined, &[&then, &afternoon, &david]).await?;
    shut_down(core).await?;
    assert_eq!(all_printed(&stream), expected);
    Ok(())
}

/// A location is ahead of the messages, so the join of the two holds it back, and the
/// message that comes later with an earlier time goes first. The row of both is there when
/// this many windows are over, and not a millisecond before the first is over.
async fn a_location_is_ahead(windows: usize) -> anyhow::Result<()> {
    const WINDOW: u64 = 60_000;
    let time = Arc::new(AtomicU64::new(1_900_000_000_000));
    let read = time.clone();
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let program = program(&scripts).with_definition_file(file("getting-started/step-3.yaml"));
    let clock = move || GraphTime::from_millis(read.load(SeqCst));
    let core = started(program.with_graph_clock(Arc::new(clock))).await?;
    let joined = "messages-with-location";
    let mut added = definition("getting-started/location.yaml")?;
    let join = added
        .continuous_models
        .get_mut(joined)
        .context("the join")?;
    join.reorder_window_ms = Some(WINDOW);
    done(&core, core.apply(Request::merge(added))).await?;
    let printer = Entry::kind("test.reaction/scripted").input(joined);
    done(&core, core.add_reaction("stream", printer)).await?;
    at_rest(&core).await?;

    // This location is a day ahead of every message.
    let ahead = std::time::UNIX_EPOCH.elapsed()?.as_millis() + 86_400_000;
    let ahead = SourceTime::from_millis(u64::try_from(ahead)?);
    let carol = location("carol", "Carol", "Home Office", "online");
    let locations = core.input("location-tracker")?;
    locations.send(Change::insert(carol).at(ahead)).await?;
    at_rest(&core).await?;
    table.insert(message(5, "Carol", "Good morning!")).await?;
    at_rest(&core).await?;
    let stream = scripts.script("stream");
    assert_eq!(all_printed(&stream), [""; 0]);

    time.fetch_add(WINDOW - 1, SeqCst);
    at_rest(&core).await?;
    assert_eq!(all_printed(&stream), [""; 0]);
    time.fetch_add(1, SeqCst);
    at_rest(&core).await?;
    for _ in 1..windows {
        time.fetch_add(WINDOW, SeqCst);
        at_rest(&core).await?;
    }
    let carol = r#"ADD {"Id":5,"Location":"Home Office","Message":"Good morning!","Sender":"Carol","Status":"online"}"#;
    assert_eq!(all_printed(&stream), [carol]);
    assert_eq!(core.component(joined).await?.late, 0);
    shut_down(core).await
}

/// The join keeps the order of time: the location waits, and the message is not late.
#[tokio::test]
async fn story_5_the_join_keeps_the_order_of_time() -> anyhow::Result<()> {
    a_location_is_ahead(2).await
}

/// The join waits for the sender that lags, and for nothing else. The message waits for
/// nobody, because the join has the location already, and the location waits one window.
#[tokio::test]
#[ignore = "finding 1: with a window, a query waits the whole window for each record, also when no input lags"]
async fn story_5_the_join_waits_only_for_the_sender_that_lags() -> anyhow::Result<()> {
    a_location_is_ahead(1).await
}

// ---------------------------------------------------------------------
// Story 6: a change that is refused (step 8a).
// ---------------------------------------------------------------------

/// The user sends a definition with two mistakes. The tutorial makes another one, which
/// is none in the design: a query on disk may read a source that keeps nothing.
#[tokio::test]
async fn story_6_a_change_that_is_refused_changes_nothing() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let configuration = ConfigurationFile::default();
    let server = || {
        program(&scripts)
            .with_configuration_store(configuration.open())
            .with_definition_file(file("getting-started/step-4.yaml"))
    };
    let core = started(server()).await?;
    let before = core.configuration()?.revision;
    let exported = core.export_definition(ExportOptions::default()).await?;

    let mistaken = definition("getting-started/step-8a.yaml")?;
    let faults = core.validate(&mistaken).await?.faults;
    let refused = core.apply(mistaken).await;
    let Err(DrasiError::Refused(refused)) = refused else {
        panic!("not refused: {refused:?}");
    };
    assert_eq!(refused.issues, faults);
    // Both mistakes in one answer, each with its place.
    let places: Vec<_> = { refused.issues.iter() }
        .map(|issue| issue.location.as_str())
        .collect();
    assert_eq!(
        places,
        [
            "sources.my-postgres.ports.out.buffer",
            "reactions.log-reaction.inputs[0].toPort",
        ],
        "{refused}"
    );

    assert_eq!(core.configuration()?.revision, before);
    let after = core.export_definition(ExportOptions::default()).await?;
    assert_eq!(after, exported);
    table.insert(message(5, "Bob", "Goodbye World")).await?;
    let bob = r#"ADD {"From":"Bob","Message":"Goodbye World","MessageId":5}"#;
    assert_eq!(printed(&log, 1).await?, [bob]);
    is_untouched(&log);
    is_untouched(&scripts.script("my-postgres"));
    assert_eq!(table.loads(), 1);
    all_run(&core, &STEP_3).await?;
    all_run(&core, &["hello-world-senders"]).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    shut_down(core).await?;
    assert_eq!(all_printed(&log), [bob]);

    // The store has the configuration from before the refused request.
    let core = server().build().await?;
    assert_eq!(core.configuration()?.revision, before);
    let stored = core.export_definition(ExportOptions::default()).await?;
    assert_eq!(stored, exported);
    shut_down(core).await
}

/// Unit rule 7: a definition is refused with every fault and its place.
#[tokio::test]
async fn story_6_a_cycle_is_refused_at_its_place() -> anyhow::Result<()> {
    let core = program(&Scripts::new()).build().await?;
    let cycle = definition("getting-started/cycle.yaml")?;
    let faults = core.validate(&cycle).await?.faults;
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(
        faults[0].location,
        "continuousModels.hello-world-senders.inputs[0]"
    );
    let order = "`hello-world-senders` reads `all-messages`, which reads `hello-world-senders`.";
    assert!(faults[0].message.starts_with(order), "{faults:?}");
    shut_down(core).await
}

// ---------------------------------------------------------------------
// Story 7: the queries move to a store on disk (step 8b).
// ---------------------------------------------------------------------

/// The row of the join when it knows where Brian is.
const BRIAN: &str = r#"{"Id":2,"Location":"Building A, Floor 3","Message":"Hello World","Sender":"Brian Kernighan","Status":"online"}"#;
const COUNTS: [&str; 3] = [
    r#"{"Count":1,"MessageText":"Hello World"}"#,
    r#"{"Count":1,"MessageText":"To infinity and beyond!"}"#,
    r#"{"Count":2,"MessageText":"I am Spartacus"}"#,
];

/// In a graph that logs no data, each query can name a store for its indexes. It has the
/// table again after the move, and not what `disk` had: that is what the logged graph adds.
#[tokio::test]
async fn story_7_the_queries_move_to_a_store_on_disk() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let program = program(&scripts)
        .with_definition_file(file("getting-started/step-7.yaml"))
        .with_state_store("durable", on_disk(folder.path(), true)?);
    let core = started(program).await?;
    let locations = core.input("location-tracker")?;
    let brian = location("brian", "Brian Kernighan", "Building A, Floor 3", "online");
    locations.send(Change::insert(brian.clone())).await?;
    let ids = |core: &DrasiLib| core.component_entry("all-messages").map(|it| it.1.id);
    let id = ids(&core)?;

    let next = definition("getting-started/step-8.yaml")?;
    done(&core, core.apply(next)).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    assert_eq!(ids(&core)?, id);
    // Every query has loaded again. The join has too, because what it reads began again,
    // and `location-tracker` keeps nothing that it could give a second time.
    assert_eq!(table.loads(), 2);
    shows(&core, "message-counts", &COUNTS).await?;
    shows(&core, "messages-with-location", &[]).await?;
    locations.send(Change::insert(brian)).await?;
    table.insert(message(5, "Alice", "Hello World")).await?;
    printed(&log, 2).await?;
    shows(&core, "messages-with-location", &[BRIAN]).await?;
    shut_down(core).await?;
    // The log starts empty, so it prints nothing of the rows that were loaded again.
    let alice = [
        r#"ADD {"From":"Alice","Message":"Hello World","MessageId":5}"#,
        r#"ADD {"Id":5,"Sender":"Alice"}"#,
    ];
    assert_eq!(sorted(all_printed(&log)), alice);
    Ok(())
}

/// A component that begins again begins a new epoch, and its numbers begin again in it. The
/// tutorial says that they go on.
#[tokio::test]
async fn story_7_the_numbers_begin_again_after_the_move() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let program = program(&scripts)
        .with_definition_file(file("getting-started/step-7.yaml"))
        .with_state_store("durable", on_disk(folder.path(), true)?);
    let core = started(program).await?;
    at_rest(&core).await?;
    for id in 5..=7 {
        table.insert(message(id, "Alice", "Hello World")).await?;
    }
    at_rest(&core).await?;
    done(
        &core,
        core.apply(definition("getting-started/step-8.yaml")?),
    )
    .await?;
    at_rest(&core).await?;
    for id in 8..=9 {
        table.insert(message(id, "Alice", "Hello World")).await?;
    }
    at_rest(&core).await?;
    for port in ["messages", "senders"] {
        let numbers = numbers(&log, port);
        let [a, b, c, d, e] = numbers[..] else {
            panic!("five records at `{port}`: {numbers:?}");
        };
        let next = |of: (u64, u64)| (of.0, of.1 + 1);
        assert_eq!([b, c], [next(a), next(b)], "{port}");
        assert_eq!(e, next(d), "{port}");
        assert!(d.0 > c.0, "a new epoch at `{port}`: {numbers:?}");
        assert_eq!(d.1, a.1, "the numbers of `{port}` begin again: {numbers:?}");
    }
    shut_down(core).await
}

/// The step `name` with the query of the tutorial's step 6, and a reaction for each query.
fn with_watchers(name: &str) -> anyhow::Result<GraphDefinition> {
    let mut step = definition(name)?;
    let watchers = definition("getting-started/watchers.yaml")?;
    step.continuous_models.extend(watchers.continuous_models);
    step.reactions.extend(watchers.reactions);
    assert_eq!(step.continuous_models.len(), 5);
    Ok(step)
}

/// Each of the five queries begins again, the join in memory too, because what it reads
/// has begun again. A reaction gets all rows a second time only when its query has.
#[tokio::test]
async fn story_7_every_query_begins_again() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let table = messages(&scripts);
    let program = program(&scripts)
        .with_definition(with_watchers("getting-started/step-7.yaml")?)
        .with_state_store("durable", on_disk(folder.path(), true)?);
    let core = started(program).await?;
    let brian = location("brian", "Brian Kernighan", "Building A, Floor 3", "online");
    let locations = core.input("location-tracker")?;
    locations.send(Change::insert(brian)).await?;
    at_rest(&core).await?;
    shows(&core, "messages-with-location", &[BRIAN]).await?;
    // `all-messages` and `inactive-senders` read the table.
    assert_eq!(table.loads(), 2);
    let printed = |query: &str| all_printed(&scripts.script(&format!("of-{query}")));
    let queries = ["all-messages", "hello-world-senders", "message-counts"];
    let before = queries.map(printed);

    let after = with_watchers("getting-started/step-8.yaml")?;
    done(&core, core.apply(after)).await?;
    at_rest(&core).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    for (query, before) in queries.iter().zip(before) {
        all_run(&core, &[query]).await?;
        assert!(!before.is_empty(), "{query}");
        let all = printed(query);
        assert_eq!(all[..before.len()], before, "{query}");
        assert_eq!(
            sorted(all[before.len()..].to_vec()),
            sorted(before),
            "{query}"
        );
    }
    all_run(&core, &["inactive-senders", "messages-with-location"]).await?;
    assert_eq!(table.loads(), 4);
    shows(&core, "messages-with-location", &[]).await?;
    is_untouched(&scripts.script("my-postgres"));
    shut_down(core).await
}

/// `inactive-senders` has a timer. The messages of the table are an hour old, so the query
/// lists every sender when it has loaded them, and Alice only 20 seconds after her message.
#[tokio::test]
async fn story_7_a_query_with_a_timer_has_its_rows_on_disk() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let program = program(&scripts)
        .with_definition(with_watchers("getting-started/step-8.yaml")?)
        .with_state_store("durable", on_disk(folder.path(), true)?);
    let core = started(program).await?;
    at_rest(&core).await?;
    let reaction = scripts.script("of-inactive-senders");
    let senders = || {
        let rows = reaction.received();
        let rows = rows.iter().filter_map(|change| change.item());
        let names = rows.filter_map(|row| row.text("MessageFrom").map(str::to_owned));
        sorted(names.collect())
    };
    let all = ["Antoninus", "Brian Kernighan", "Buzz Lightyear", "David"];
    assert_eq!(senders(), all);
    table.insert(message(5, "Alice", "Hello World")).await?;
    at_rest(&core).await?;
    assert_eq!(senders(), all);
    shut_down(core).await
}

/// The table is loaded, and then Alice writes a message. The query with the timer lists her
/// 20 seconds after it, and not a millisecond before.
async fn a_new_sender_is_listed_in_time(step: &str) -> anyhow::Result<()> {
    const SILENCE: u64 = 20_000;
    let now = || anyhow::Ok(u64::try_from(std::time::UNIX_EPOCH.elapsed()?.as_millis())?);
    let time = Arc::new(AtomicU64::new(now()?));
    let read = time.clone();
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let program = program(&scripts)
        .with_definition(with_watchers(step)?)
        .with_state_store("durable", on_disk(folder.path(), true)?)
        .with_graph_clock(Arc::new(move || GraphTime::from_millis(read.load(SeqCst))));
    let core = started(program).await?;
    at_rest(&core).await?;
    let reaction = scripts.script("of-inactive-senders");
    let lists_alice = || {
        let rows = reaction.received();
        let mut rows = rows.iter().filter_map(|change| change.item());
        rows.any(|row| row.text("MessageFrom") == Some("Alice"))
    };

    // The time of the message is between these two.
    let before = now()?;
    table.insert(message(5, "Alice", "Hello World")).await?;
    let after = now()?;
    at_rest(&core).await?;
    assert!(!lists_alice(), "at once");
    time.store(before + SILENCE - 1, SeqCst);
    at_rest(&core).await?;
    assert!(!lists_alice(), "before her time");
    time.store(after + SILENCE, SeqCst);
    at_rest(&core).await?;
    assert!(lists_alice(), "not in time");
    shut_down(core).await
}

#[tokio::test]
async fn story_7_a_row_with_a_delay_is_listed_in_time_on_disk() -> anyhow::Result<()> {
    a_new_sender_is_listed_in_time("getting-started/step-8.yaml").await
}

#[tokio::test]
async fn story_7_a_row_with_a_delay_is_listed_in_time_in_memory() -> anyhow::Result<()> {
    a_new_sender_is_listed_in_time("getting-started/step-7.yaml").await
}

/// One choice for the whole graph (section 8 of the rules): a query in memory in a graph
/// that logs its data cannot be said.
#[tokio::test]
async fn story_7_one_query_in_memory_in_a_graph_on_disk_is_refused() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let program = program(&scripts).with_state_store("durable", on_disk(folder.path(), true)?);
    let core = program.build().await?;
    let mut mixed = definition("getting-started/step-8-logged.yaml")?;
    let join = mixed.continuous_models.get_mut("messages-with-location");
    join.context("the join")?.state_store = Some("memory".to_owned());
    let faults = core.validate(&mixed).await?.faults;
    let places: Vec<_> = faults.iter().map(|it| it.location.as_str()).collect();
    assert_eq!(
        places,
        ["continuousModels.messages-with-location.stateStore"],
        "{faults:?}"
    );
    shut_down(core).await
}

/// An instance keeps the `graph` of its first configuration. So the whole graph moves to disk
/// with a new instance, in which every query loads the table again. From then on it goes on from
/// what `disk` has.
#[tokio::test]
async fn story_7_the_whole_graph_moves_to_disk() -> anyhow::Result<()> {
    const LOGGED: &str = "getting-started/step-8-logged.yaml";
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let server = |step: &str, configuration: &ConfigurationFile| {
        let program = program(&scripts)
            .with_configuration_store(configuration.open())
            .with_state_store("durable", on_disk(folder.path(), true)?);
        anyhow::Ok(program.with_definition_file(file(step)))
    };
    let brian = location("brian", "Brian Kernighan", "Building A, Floor 3", "online");
    let brian = Change::insert(brian);

    let first = ConfigurationFile::default();
    let core = started(server("getting-started/step-7.yaml", &first)?).await?;
    at_rest(&core).await?;
    let locations = core.input("location-tracker")?;
    locations.send(brian.clone()).await?;
    let before = core.configuration()?.revision;
    let refused = core.apply(definition(LOGGED)?).await;
    let Err(DrasiError::Refused(refused)) = refused else {
        panic!("not refused: {refused:?}");
    };
    let [issue] = &refused.issues[..] else {
        panic!("one fault: {refused}");
    };
    assert_eq!(issue.location, "graph");
    assert!(issue.message.ends_with("build a new instance"), "{refused}");
    assert_eq!(core.configuration()?.revision, before);
    table.insert(message(5, "Alice", "Hello World")).await?;
    printed(&log, 2).await?;
    shows(&core, "messages-with-location", &[BRIAN]).await?;
    assert_eq!(table.loads(), 1);
    shut_down(core).await?;

    let second = ConfigurationFile::default();
    let core = started(server(LOGGED, &second)?).await?;
    at_rest(&core).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    assert_eq!(table.loads(), 2);
    // Nobody has told the new instance where Brian is.
    shows(&core, "messages-with-location", &[]).await?;
    core.input("location-tracker")?.send(brian).await?;
    table.insert(message(6, "Frank", "Hello World")).await?;
    printed(&log, 4).await?;
    shut_down(core).await?;

    table.write(Change::insert(message(7, "Grace", "Hello World")));
    let core = started(server(LOGGED, &second)?).await?;
    table.goes_on().await?;
    printed(&log, 6).await?;
    assert_eq!(table.loads(), 2);
    shows(&core, "messages-with-location", &[BRIAN]).await?;
    shut_down(core).await?;
    for port in ["messages", "senders"] {
        let numbers = numbers(&log, port);
        let [alice, frank, grace] = numbers[..] else {
            panic!("three records at `{port}`: {numbers:?}");
        };
        assert!(frank.0 > alice.0, "a new epoch at `{port}`: {numbers:?}");
        assert_eq!(frank.1, alice.1, "its numbers begin again: {numbers:?}");
        assert_eq!(grace, (frank.0, frank.1 + 1), "{port}");
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Story 8: the server stops, a row is added, the server starts (step 8c).
// ---------------------------------------------------------------------

/// The graph logs its data: each component goes on from what `disk` has.
#[tokio::test]
async fn story_8_a_row_that_came_while_the_server_was_down() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let configuration = ConfigurationFile::default();
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let server = || {
        let program = program(&scripts)
            .with_configuration_store(configuration.open())
            .with_state_store("durable", on_disk(folder.path(), true)?);
        anyhow::Ok(program.with_definition_file(file("getting-started/step-8-logged.yaml")))
    };
    let core = started(server()?).await?;
    // The join has its place at the input of the program only when it has loaded.
    at_rest(&core).await?;
    let brian = location("brian", "Brian Kernighan", "Building A, Floor 3", "online");
    core.input("location-tracker")?
        .send(Change::insert(brian))
        .await?;
    table.insert(message(5, "Alice", "Hello World")).await?;
    printed(&log, 2).await?;
    shut_down(core).await?;
    for name in ["my-postgres", "log-reaction"] {
        let script = scripts.script(name);
        assert_eq!(script.count(Hook::Build), 1, "{name}");
        assert_eq!(script.count(Hook::Dispose), 1, "{name}");
    }

    table.write(Change::insert(message(6, "Frank", "Hello World")));
    let core = started(server()?).await?;
    table.goes_on().await?;
    printed(&log, 4).await?;
    // Nobody loaded the table again, and the join still knows where Brian is.
    assert_eq!(table.loads(), 1);
    shows(&core, "messages-with-location", &[BRIAN]).await?;
    shut_down(core).await?;
    let got = all_printed(&log);
    assert_eq!(got.len(), 4);
    let frank = [
        r#"ADD {"From":"Frank","Message":"Hello World","MessageId":6}"#,
        r#"ADD {"Id":6,"Sender":"Frank"}"#,
    ];
    assert_eq!(sorted(got[2..].to_vec()), frank);
    // The queries go on with their numbers.
    for port in ["messages", "senders"] {
        let numbers = numbers(&log, port);
        let [(before, first), (after, second)] = numbers[..] else {
            panic!("{port}: {numbers:?}");
        };
        assert_eq!((after, second), (before, first + 1), "{port}");
    }
    Ok(())
}

/// The graph logs nothing: every component starts again by its way. The queries have
/// Frank from the table, the log does not print him, and the join waits for locations.
#[tokio::test]
async fn story_8_a_graph_in_memory_starts_again_from_the_table() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let configuration = ConfigurationFile::default();
    let scripts = Scripts::new();
    let mut table = messages(&scripts);
    let log = scripts.script("log-reaction");
    let server = || {
        let program = program(&scripts)
            .with_configuration_store(configuration.open())
            .with_state_store("durable", on_disk(folder.path(), true)?);
        anyhow::Ok(program.with_definition_file(file("getting-started/step-8.yaml")))
    };
    let core = started(server()?).await?;
    let id = core.component("all-messages").await?.id;
    let brian = location("brian", "Brian Kernighan", "Building A, Floor 3", "online");
    core.input("location-tracker")?
        .send(Change::insert(brian.clone()))
        .await?;
    table.insert(message(5, "Alice", "Hello World")).await?;
    printed(&log, 2).await?;
    shut_down(core).await?;

    table.write(Change::insert(message(6, "Frank", "Hello World")));
    let core = started(server()?).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    assert_eq!(core.component("all-messages").await?.id, id);
    table.begins_again().await?;
    let [alice, frank] = [r#"{"Id":5,"Sender":"Alice"}"#, r#"{"Id":6,"Sender":"Frank"}"#];
    let brians = r#"{"Id":2,"Sender":"Brian Kernighan"}"#;
    shows(&core, "hello-world-senders", &[brians, alice, frank]).await?;
    shows(&core, "messages-with-location", &[]).await?;
    core.input("location-tracker")?
        .send(Change::insert(brian))
        .await?;
    table.insert(message(7, "Grace", "Hello World")).await?;
    printed(&log, 4).await?;
    shows(&core, "messages-with-location", &[BRIAN]).await?;
    shut_down(core).await?;
    let grace = [
        r#"ADD {"From":"Grace","Message":"Hello World","MessageId":7}"#,
        r#"ADD {"Id":7,"Sender":"Grace"}"#,
    ];
    let got = all_printed(&log);
    assert_eq!(got.len(), 4, "{got:?}");
    assert_eq!(sorted(got[2..].to_vec()), grace);
    Ok(())
}
