// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A logged graph, and the next process that goes on with it (L1 to L4 and LG5 of
//! `lib/spec/rules/computation-graph.md`), with the examples of the page of call sites that
//! need one.

use std::sync::{
    atomic::{AtomicUsize, Ordering::SeqCst},
    Arc,
};

use drasi_test_graph::{prelude::*, With};

use crate::{
    components::{AtLeast, Counter},
    ids, merge, order, state,
};

// ---------------------------------------------------------------------
// The examples of the page (2.2).
// ---------------------------------------------------------------------

#[tokio::test]
async fn goes_on_counting_after_a_restart() -> Result<()> {
    let graph = TestGraph::of::<Counter>(json!({ "everyMs": 1 }))
        .logged()
        .await?;

    graph.wait_for("orders", 3).await?; // three records
    graph.restart().await?;
    graph.wait_for("orders", 4).await?;

    assert_eq!(graph.sent("orders")[3].id(), "4");
    Ok(())
}

const A_LOGGED_GRAPH: &str = r#"
    version: 1
    graph:       { kind: logged, stateStore: disk }
    stateStores: { disk: { kind: test.state-store/scripted } }
    sources:     { orders: { kind: test.source/scripted, ports: { out: { buffer: 2 } } } }
    reactions:   { audit: { kind: test.reaction/scripted, inputs: [orders] } }
"#;

/// Sends orders until the store has crashed.
async fn sends_until_the_crash(graph: &TestGraph) {
    for id in 1..=10 {
        let sent = graph.send("orders", order(&id.to_string(), 10)).await;
        if sent.is_err() || graph.settled().await.is_err() {
            break;
        }
    }
    assert!(graph.script("disk").crashed());
}

/// Each line of the page that is a script of the store.
#[tokio::test]
async fn each_script_of_the_disk_is_one_line() -> Result<()> {
    let graph = TestGraph::from_yaml(A_LOGGED_GRAPH).await?;
    let disk = graph.script("disk");
    let orders = graph.script("orders");

    let writes = disk.writes(); // how many writes the store has applied
    graph.send("orders", order("0", 10)).await?;
    graph.settled().await?;
    assert_eq!(
        disk.writes(),
        writes + 2,
        "the order, and the step of `audit`"
    );

    let gate = disk.hold_write(); // the next write waits: gate.entered().await?, gate.release()
    let (sent, held) = tokio::join!(orders.push("out", order("1", 10)), async {
        gate.entered().await?;
        assert_eq!(graph.sent("audit").len(), 1);
        gate.release();
        Ok::<_, Error>(())
    });
    sent?;
    held?;
    let gate = disk.hold_stored(); // the next answer "stored" waits: the store is behind
    let (sent, held) = tokio::join!(orders.push("out", order("2", 10)), async {
        gate.entered().await?;
        gate.release();
        Ok::<_, Error>(())
    });
    sent?;
    held?;
    graph.settled().await?;
    assert_eq!(ids(&graph, "audit"), ["0", "1", "2"]);

    disk.crash_at_write(3); // the graph ends there: the store does not have write 3
    sends_until_the_crash(&graph).await;
    graph.restart().await?;
    disk.crash_after_write(3); // the store has write 3, and the graph never heard it
    sends_until_the_crash(&graph).await;
    graph.restart().await?;
    assert_eq!(state(&graph, "audit").await?, LifecycleState::Running);

    let _gate = graph.script("audit").hold_step();
    disk.fail_write(2); // the second write from now
    graph.send("orders", order("11", 10)).await?;
    assert!(graph.send("orders", order("12", 10)).await.is_err());
    Ok(())
}

// ---------------------------------------------------------------------
// What a restart keeps, and what a crash takes.
// ---------------------------------------------------------------------

/// Counts the orders in its state, and sends how many it has seen.
struct Counts;

#[derive(Settings)]
struct NoSettings {}

#[component("example/counts")]
impl ContinuousModel for Counts {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }

    async fn step(&self, _: Record, step: &mut Step<'_>) -> Result<()> {
        let orders = step.state().get("orders").await?.unwrap_or(0) + 1;
        step.state().put("orders", orders).await?;
        step.push(
            "out",
            Change::insert(Node::new("Count", orders.to_string())),
        )?;
        Ok(())
    }
}

/// A graph that counts, and has counted one order.
async fn that_has_counted_one() -> Result<TestGraph> {
    let graph = TestGraph::of::<Counts>(json!({})).logged().await?;
    graph.send("in", order("1", 10)).await?;
    graph.settled().await?;
    assert_eq!(ids(&graph, "out"), ["1"]);
    Ok(graph)
}

async fn counts_on(graph: &TestGraph, expected: &[&str]) -> Result<()> {
    graph.send("in", order("next", 10)).await?;
    graph.settled().await?;
    assert_eq!(ids(graph, "out"), expected);
    Ok(())
}

#[tokio::test]
async fn l4_the_next_process_goes_on_with_the_state_of_the_one_before() -> Result<()> {
    let graph = that_has_counted_one().await?;
    for restarted in 1..=3 {
        graph.restart().await?;
        graph.send("in", order("another", 10)).await?;
        graph.settled().await?;
        let counted: Vec<_> = (1..=restarted + 1)
            .map(|it: usize| it.to_string())
            .collect();
        assert_eq!(ids(&graph, "out"), counted);
    }
    Ok(())
}

/// The store has neither the order nor what came of it, so nobody counts it.
#[tokio::test]
async fn l4_a_crash_at_a_write_takes_the_step_back() -> Result<()> {
    let graph = that_has_counted_one().await?;
    let disk = graph.script("disk");
    disk.crash_at_write(1);
    // The source is never told that the graph has it (L3).
    assert!(graph.send("in", order("2", 10)).await.is_err());
    assert!(disk.crashed());
    graph.restart().await?;
    assert!(!disk.crashed());
    assert_eq!(ids(&graph, "out"), ["1"]);
    counts_on(&graph, &["1", "2"]).await
}

/// The store has the order, and the source never heard it. The next process processes it.
#[tokio::test]
async fn l4_a_crash_after_a_write_keeps_the_step() -> Result<()> {
    let graph = that_has_counted_one().await?;
    graph.script("disk").crash_after_write(1);
    assert!(graph.send("in", order("2", 10)).await.is_err());
    graph.restart().await?;
    assert_eq!(ids(&graph, "out"), ["1", "2"]);
    counts_on(&graph, &["1", "2", "3"]).await
}

/// Starts the graph and sends it two orders, with the end of a process between them. After a
/// crash the next process goes on, and nobody sends an order again. Returns how many orders
/// the graph has accepted.
async fn counts_two(graph: &TestGraph) -> Result<usize> {
    let goes_on = async |done: Result<()>| match done {
        Err(_) if graph.script("disk").crashed() => graph.restart().await,
        done => done,
    };
    goes_on(graph.start().await).await?;
    let first = graph.send("in", order("1", 10)).await;
    let mut accepted = usize::from(first.is_ok());
    goes_on(first).await?;
    goes_on(graph.restart().await).await?;
    let second = graph.send("in", order("2", 10)).await;
    accepted += usize::from(second.is_ok());
    goes_on(second).await?;
    goes_on(graph.settled().await).await?;
    Ok(accepted)
}

/// Runs [`counts_two`] once for each write, which `crash` makes the last one of a process.
async fn a_crash_at_each_write(crash: impl Fn(&Script, u64)) -> Result<()> {
    for n in 1.. {
        let graph = TestGraph::of::<Counts>(json!({})).logged();
        let graph = graph.not_started().await?;
        let disk = graph.script("disk");
        let before = disk.writes();
        crash(&disk, n);
        let accepted = counts_two(&graph).await?;
        let mut counted = ids(&graph, "out");
        // A reaction gets a record again when the store does not have its step.
        counted.dedup();
        let in_order: Vec<_> = (1..=counted.len()).map(|it| it.to_string()).collect();
        assert_eq!(counted, in_order, "write {n}");
        assert!((accepted..=2).contains(&counted.len()), "write {n}");
        assert!(accepted >= 1, "write {n}");
        if disk.writes() - before < n {
            assert!(n > 12, "the run has {n} writes");
            break;
        }
    }
    Ok(())
}

/// Also a write of a start or of a shutdown.
#[tokio::test]
async fn l3_l4_a_crash_at_any_write_loses_nothing_that_was_accepted() -> Result<()> {
    a_crash_at_each_write(Script::crash_at_write).await
}

#[tokio::test]
async fn l3_l4_a_crash_after_any_write_loses_nothing_that_was_accepted() -> Result<()> {
    a_crash_at_each_write(Script::crash_after_write).await
}

/// A source that sends by itself, in a process that crashes at its start, and in the next one.
#[tokio::test]
async fn after_a_crash_each_wait_ends_at_once() -> Result<()> {
    let graph = TestGraph::of::<Counter>(json!({ "everyMs": 1 })).logged();
    let graph = graph.not_started().await?;
    let disk = graph.script("disk");
    disk.crash_at_write(1);
    let (started, settled) = (graph.start().await, graph.settled().await);
    for ended in [started, settled, graph.wait_for("orders", 1).await] {
        let error = ended.expect_err("nothing goes on").to_string();
        assert!(error.contains("`disk` has crashed"), "{error}");
    }
    graph.restart().await?;
    disk.crash_after_write(9);
    disk.wait_crash().await?; // for a source that sends by itself
    graph.restart().await?;
    let sent = graph.sent("orders").len();
    graph.wait_for("orders", sent + 3).await?;
    let mut counted = ids(&graph, "orders");
    counted.dedup();
    let in_order: Vec<_> = (1..=counted.len()).map(|it| it.to_string()).collect();
    assert_eq!(counted, in_order);
    Ok(())
}

/// The engine can open its log again by itself, a quarter of a second after the crash. Here that
/// falls into the shutdown of the old instance, and the log is not for it any more.
#[tokio::test]
async fn the_old_instance_writes_nothing_after_a_crash() -> Result<()> {
    let graph = TestGraph::of::<Counts>(json!({})).logged();
    let graph = graph.not_started().await?;
    let disk = graph.script("disk");
    let stop = graph.script("out").hold(Hook::Stop);
    disk.crash_at_write(1);
    assert!(graph.start().await.is_err());
    let before = disk.writes();
    let (restarted, old) = tokio::join!(graph.restart(), async {
        stop.entered().await?;
        tokio::time::sleep(Duration::from_millis(400)).await;
        let written = disk.writes() - before;
        stop.release();
        Ok::<_, Error>(written)
    });
    assert_eq!(old?, 0);
    restarted
}

/// The graph goes on after a write that failed, so its instance ends well.
#[tokio::test]
async fn the_next_process_goes_on_after_a_write_that_failed() -> Result<()> {
    let graph = that_has_counted_one().await?;
    graph.script("disk").fail_write(1);
    assert!(graph.send("in", order("2", 10)).await.is_err());
    graph.restart().await?;
    counts_on(&graph, &["1", "2"]).await
}

const ONE_MORE: &str = "
version: 1
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [{ from: under-test, port: out }] }
";

/// The configuration ends with the log: no process is there that could store a request.
#[tokio::test]
async fn a_crash_ends_the_configuration_too() -> Result<()> {
    let graph = that_has_counted_one().await?;
    graph.script("disk").crash_at_write(1);
    assert!(graph.send("in", order("2", 10)).await.is_err());
    let before = graph.core().configuration()?.revision;
    assert!(merge(&graph, ONE_MORE).await.is_err());
    graph.restart().await?;
    assert_eq!(graph.core().configuration()?.revision, before);
    counts_on(&graph, &["1", "2"]).await
}

const AHEAD: &str = "
version: 1
graph: { kind: logged, stateStore: disk, stepsBehind: 100 }
stateStores: { disk: { kind: test.state-store/scripted } }
sources: { orders: { kind: test.source/scripted } }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
reactions: { email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] } }
";

/// The store ends in a crash, and the instance is shut down after it. The work of each object was
/// cut, so it is told `Abort` and sends nothing more, and each hook comes once (L4).
#[tokio::test]
async fn l4_a_crash_ends_each_object_once_and_at_once() -> Result<()> {
    let graph = TestGraph::from_yaml(AHEAD).await?;
    let names = ["orders", "big-orders", "email"];
    let old = names.map(|name| graph.script(name).objects());
    graph.script("disk").crash_at_write(1);
    assert!(graph.send("orders", order("1", 10)).await.is_err());
    graph.restart().await?;
    for (name, old) in names.into_iter().zip(old) {
        let calls = graph.script(name).calls().into_iter();
        let ends = calls.filter(|call| matches!(call.hook, Hook::Stop | Hook::Dispose));
        let ends: Vec<_> = ends.map(|call| (call.object, call.with)).collect();
        let once = old.into_iter().flat_map(|object| {
            let stops = With::Stop(StopMode::Abort);
            [(object, stops), (object, With::Dispose(Data::Keep))]
        });
        assert_eq!(ends, Vec::from_iter(once), "{name}");
    }
    Ok(())
}

/// `big-orders` has processed an order that the store does not have yet. The crash takes that
/// back, and nobody has heard of it (L3).
#[tokio::test]
async fn l2_a_crash_takes_back_what_the_graph_was_ahead_of_its_store() -> Result<()> {
    let graph = TestGraph::from_yaml(AHEAD).not_started().await?;
    let big_orders = graph.script("big-orders");
    big_orders.keep(Keep::Count);
    graph.start().await?;
    graph.send("orders", order("1", 10)).await?;
    graph.settled().await?;

    let (disk, orders) = (graph.script("disk"), graph.script("orders"));
    disk.crash_at_write(1);
    let gate = disk.hold_write();
    let (sent, is_ahead) = tokio::join!(orders.push("out", order("2", 10)), async {
        let is_ahead = big_orders.wait_records(2).await;
        gate.release();
        is_ahead
    });
    is_ahead?;
    assert!(sent.is_err());
    graph.restart().await?;
    graph.send("orders", order("3", 10)).await?;
    graph.settled().await?;
    let counts = graph.sent("email");
    let counts: Vec<_> = counts.iter().map(|it| it.whole_number("count")).collect();
    assert_eq!(counts, [Some(1), Some(2)]);
    Ok(())
}

/// What a request changed is in the configuration, and not in the log.
#[tokio::test]
async fn lg5_the_next_process_has_the_configuration_of_the_one_before() -> Result<()> {
    let graph = that_has_counted_one().await?;
    merge(&graph, ONE_MORE).await?;
    graph.settled().await?;
    graph.restart().await?;
    counts_on(&graph, &["1", "2"]).await?;
    assert_eq!(ids(&graph, "email"), ["2"]);
    Ok(())
}

/// The scripts, the Graph Time and the functions of the host serve the next process too.
#[tokio::test]
async fn what_a_test_holds_works_on_after_a_restart() -> Result<()> {
    let builds = Arc::new(AtomicUsize::new(0));
    let counted = builds.clone();
    let settings = json!({ "property": "total", "min": 100.0 });
    let graph = TestGraph::of::<AtLeast>(settings).logged();
    let graph = graph.with_host(move |builder| {
        counted.fetch_add(1, SeqCst);
        builder
    });
    let graph = graph.await?;
    let (source, out) = (graph.script("in"), graph.script("out"));
    graph.advance(Duration::from_secs(60)).await?;
    let first = graph.core();
    graph.restart().await?;
    assert_eq!(builds.load(SeqCst), 2);
    assert!(
        first.start().await.is_err(),
        "the instance before is shut down"
    );

    let gate = out.hold_step();
    graph.send("in", order("1", 250)).await?;
    gate.entered().await?;
    gate.release();
    graph.settled().await?;
    assert_eq!(graph.sent("out"), [order("1", 250)]);
    let at = graph.sent("out")[0].time();
    assert_eq!(at, Some("2020-01-01T00:01:00Z".parse()?));
    assert!(source.has_begun_to_run());
    Ok(())
}

#[tokio::test]
async fn a_graph_that_was_not_started_is_not_started_by_a_restart() -> Result<()> {
    let graph = TestGraph::of::<Counts>(json!({}))
        .logged()
        .not_started()
        .await?;
    graph.restart().await?;
    assert_eq!(state(&graph, "under-test").await?, LifecycleState::Stopped);
    graph.start().await?;
    counts_on(&graph, &["1"]).await
}

/// The same with the store that the definition names, which has another name.
#[tokio::test]
async fn a_definition_can_say_that_the_graph_is_logged() -> Result<()> {
    let definition = "
version: 1
graph: { kind: logged, stateStore: log }
stateStores: { log: { kind: test.state-store/scripted } }
sources: { orders: { kind: test.source/scripted } }
continuousModels:
  counts: { kind: example.continuous-model/counts, bootstrap: none, inputs: [orders] }
reactions: { email: { kind: test.reaction/scripted, bootstrap: none, inputs: [counts] } }
";
    let graph = TestGraph::from_yaml(definition).with_component::<Counts>();
    let graph = graph.await?;
    graph.send("orders", order("1", 10)).await?;
    graph.settled().await?;
    let log = graph.script("log");
    assert!(log.writes() > 0);
    log.crash_at_write(1);
    assert!(graph.send("orders", order("2", 10)).await.is_err());
    graph.restart().await?;
    graph.send("orders", order("3", 10)).await?;
    graph.settled().await?;
    assert_eq!(ids(&graph, "email"), ["1", "2"]);

    // The text of the test is the definition of the graph still.
    merge(&graph, definition).await?;
    graph.settled().await
}

#[tokio::test]
async fn a_restart_and_a_setup_that_cannot_be_say_why() -> Result<()> {
    let graph = TestGraph::of::<Counter>(json!({ "everyMs": 1 })).await?;
    let error = graph.restart().await.expect_err("a memory graph");
    assert!(error.to_string().contains("`.logged()`"), "{error}");

    let twice = "version: 1\ngraph: { kind: memory }\n";
    let error = TestGraph::from_yaml(twice).logged().await;
    let error = error.expect_err("it says both").to_string();
    assert!(error.contains("`graph`"), "{error}");
    Ok(())
}
