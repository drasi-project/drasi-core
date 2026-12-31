// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a script of a test component can say, in a graph.

use drasi_test_graph::{prelude::*, With};

use crate::{ids, merge, order, state};

const LINE: &str = "
version: 1
sources: { orders: { kind: test.source/scripted } }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, inputs: [orders] }
reactions: { email: { kind: test.reaction/scripted, inputs: [big-orders] } }
";

/// The data goes through a model that passes, filters and keeps.
#[tokio::test]
async fn the_test_components_carry_data() -> Result<()> {
    let graph = TestGraph::from_yaml(LINE).await?;
    graph.send("orders", order("1", 250)).await?;
    graph.settled().await?;
    let model = graph.script("big-orders");
    model.push_when(|record| record.changes()[0].number("total") >= Some(100.0));
    graph.send("orders", order("2", 20)).await?;
    graph
        .send("orders", vec![order("3", 300), order("4", 1)])
        .await?;
    graph.settled().await?;
    assert_eq!(ids(&graph, "email"), ["1", "3", "4"]);
    let sizes = graph.script("email").records();
    let sizes: Vec<_> = sizes.iter().map(|record| record.changes().len()).collect();
    assert_eq!(sizes, [1, 2]);

    // It keeps a count, which is its present state for a reader that starts.
    model.push_when(|_| true);
    model.keep(Keep::Count);
    graph.send("orders", order("5", 5)).await?;
    graph.settled().await?;
    assert_eq!(graph.sent("email")[3].number("count"), Some(1.0));
    Ok(())
}

/// Each hook succeeds, fails for good, or waits until the test lets it go.
#[tokio::test]
async fn a_script_says_how_each_hook_ends() -> Result<()> {
    for hook in [Hook::Build, Hook::Initialize, Hook::Start] {
        let graph = TestGraph::from_yaml(LINE).not_started().await?;
        let email = graph.script("email");
        // The build of an instance is over before its start, so a fault there is one of the
        // creation of a component that a change adds.
        if hook == Hook::Start {
            email.fail_next(hook, Error::permanent("never"));
            let error = graph.start().await.expect_err("it does not start");
            assert!(error.to_string().contains("never"), "{error}");
            assert_eq!(state(&graph, "email").await?, LifecycleState::Failed);
            continue;
        }
        graph.start().await?;
        let audit = graph.script("audit");
        audit.fail_next(hook, Error::permanent("never"));
        let change = "version: 1\nreactions: { audit: { kind: test.reaction/scripted, \
                      inputs: [big-orders] } }";
        merge(&graph, change).await?;
        graph.settled().await?;
        assert_eq!(
            state(&graph, "audit").await?,
            LifecycleState::CreationFailed
        );
    }

    let graph = TestGraph::from_yaml(LINE).await?;
    let email = graph.script("email");
    let gate = email.hold(Hook::Stop);
    let stop = graph.core().stop_component("email");
    let (stopped, seen) = tokio::join!(stop, async {
        gate.entered().await?;
        let seen = state(&graph, "email").await?;
        gate.release();
        Ok::<_, Error>(seen)
    });
    stopped?;
    assert_eq!(seen?, LifecycleState::Stopping);
    assert_eq!(state(&graph, "email").await?, LifecycleState::Stopped);
    let hooks: Vec<_> = email.hooks().into_iter().map(|(hook, _)| hook).collect();
    assert_eq!(
        hooks,
        [Hook::Build, Hook::Initialize, Hook::Start, Hook::Stop]
    );
    let stop = email.calls().pop().expect("the stop");
    assert!(matches!(stop.with, With::Stop(StopMode::Drain)), "{stop}");
    Ok(())
}

#[tokio::test]
async fn a_step_waits_at_its_gate_and_the_fourth_fails() -> Result<()> {
    let graph = TestGraph::from_yaml(LINE).await?;
    let email = graph.script("email");
    let gate = email.hold_step();
    email.fail_step(4, Error::permanent("no such address"));
    for id in ["1", "2", "3", "4", "5"] {
        graph.send("orders", order(id, 250)).await?;
    }
    gate.entered().await?;
    assert!(graph.sent("email").is_empty());
    gate.release();
    graph.settled().await?;
    assert_eq!(ids(&graph, "email"), ["1", "2", "3"]);
    assert_eq!(state(&graph, "email").await?, LifecycleState::Failed);
    let failed = graph.core().component("email").await?.failure;
    let failed = failed.expect("a failure");
    assert!(
        failed.cause.to_string().contains("no such address"),
        "{failed:?}"
    );
    Ok(())
}

const ROLES: &str = "
version: 1
sources: { orders: { kind: test.source/scripted, ports: { out: { buffer: 4 } } } }
bootstrapProviders: { history: { kind: test.bootstrap-provider/scripted } }
reactions:
  from-orders: { kind: test.reaction/scripted, inputs: [orders] }
  from-history: { kind: test.reaction/scripted, bootstrap: { provider: history }, inputs: [orders] }
  from-nothing: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
";

/// B1, B2, B3.
#[tokio::test]
async fn a_component_starts_in_each_of_the_three_ways() -> Result<()> {
    let graph = TestGraph::from_yaml(ROLES).not_started().await?;
    graph
        .script("orders")
        .present_state([order("1", 1), order("2", 2)]);
    graph.script("history").provide([order("old", 0)]);
    // The data of the provider is a part of the start: the graph is settled after it.
    let gate = graph.script("history").hold(Hook::Provide);
    let (started, ()) = tokio::join!(graph.start(), async {
        let entered = gate.entered().await;
        entered.expect("the provider is asked");
        gate.release();
    });
    started?;
    assert_eq!(graph.sent("from-orders"), [order("1", 1), order("2", 2)]);
    assert_eq!(graph.sent("from-history"), [order("old", 0)]);
    assert!(graph.sent("from-nothing").is_empty());
    let first = &graph.script("from-history").records()[0];
    assert!(first.is_starting_data());

    graph.send("orders", order("3", 3)).await?;
    graph.settled().await?;
    for reaction in ["from-orders", "from-history", "from-nothing"] {
        assert_eq!(ids(&graph, reaction).pop().as_deref(), Some("3"));
    }
    Ok(())
}

/// After a stop and a start, a push of the script goes through the new `run`.
#[tokio::test]
async fn a_source_that_was_stopped_sends_again() -> Result<()> {
    let graph = TestGraph::from_yaml(LINE).await?;
    for round in 0..20 {
        graph.send("orders", order("1", 250)).await?;
        graph.settled().await?;
        assert_eq!(graph.sent("email").len(), 2 * round + 1);
        graph.core().stop_component("orders").await?;
        let refused = graph.send("orders", order("2", 250)).await;
        let refused = refused.expect_err("it is stopped");
        assert!(matches!(refused.as_push(), Some(PushError::NotRunning)));
        graph.core().start_component("orders").await?;
        if round % 2 == 0 {
            graph.send("orders", order("3", 250)).await?;
        } else {
            graph.settled().await?;
            graph.script("orders").push("out", order("3", 250)).await?;
        }
        graph.settled().await?;
        assert_eq!(graph.sent("email").len(), 2 * round + 2);
    }
    Ok(())
}
