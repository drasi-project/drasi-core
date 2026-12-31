// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `DrasiLib::idle`: a host waits until the data that it pushed is processed. And the
//! clock of a host, `DrasiLibBuilder::with_graph_clock`.

use std::{
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        Arc,
    },
    time::Duration,
};

use drasi_contracts::contract::prelude::*;
use drasi_lib::{graph::LifecycleState, DrasiError, DrasiLib, GraphClock};
use drasi_scripted_components::{Hook, Scripts};

use crate::{
    real_query::{builder, definition, lines, order, push, settled},
    support::scripted_instance::{self, in_time, started, starts_without, state, DEFINITION},
};

/// Waits until the data is done.
async fn done(core: &DrasiLib) -> anyhow::Result<()> {
    Ok(in_time("the data", core.idle()).await?)
}

/// The graph has work, and goes on with it when somebody lets it.
async fn works_on(core: &DrasiLib) {
    let idle = tokio::time::timeout(Duration::from_millis(200), core.idle()).await;
    assert!(idle.is_err(), "it has work: {idle:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn everything_that_was_pushed_has_arrived_when_the_graph_is_idle() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    for round in 1..=100 {
        for id in ["7", "8", "9"] {
            push(&orders, Change::insert(order(id, 150))).await?;
        }
        done(&core).await?;
        assert_eq!(email.received().len(), 3 * round);
    }
    let gate = email.hold_step();
    push(&orders, Change::insert(order("10", 150))).await?;
    works_on(&core).await;
    gate.release();
    done(&core).await?;
    assert_eq!(email.received().len(), 301);

    in_time("the shutdown", core.shutdown()).await.result?;
    let after = core.idle().await;
    assert!(after.is_err(), "{after:?}");
    Ok(())
}

/// A failure is in the state of its component when the graph is idle, and the component
/// does not hold it any more (S5).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s5_a_step_that_failed_has_made_its_component_failed() -> anyhow::Result<()> {
    for _ in 0..30 {
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        let (orders, email) = (scripts.script("orders"), scripts.script("email"));
        email.fail_step(1, Error::permanent("no such address"));
        push(&orders, Change::insert(order("7", 150))).await?;
        done(&core).await?;
        assert_eq!(state(&core, "email").await?, LifecycleState::Failed);
        push(&orders, Change::insert(order("8", 150))).await?;
        done(&core).await?;
        assert_eq!(scripts.script("big-orders").received().len(), 2);
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// `big-orders` starts empty and waits for the object of `orders`. That holds the graph no
/// more than a sender that does not run.
#[tokio::test]
async fn g10_idle_returns_while_a_reader_waits_for_its_sender() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let orders = scripts.script("orders");
    orders.fail_next(Hook::Initialize, Error::permanent("no shop"));
    let core = scripted_instance::builder(&scripts, DEFINITION);
    let core = core.build().await?;
    starts_without(&core, &["orders"]).await;
    let waits_for = || async {
        let info = core.component("big-orders").await?;
        assert_eq!(info.state, LifecycleState::Running);
        Ok::<_, DrasiError>(info.waits_for_the_object_of)
    };
    done(&core).await?;
    assert_eq!(waits_for().await?, ["orders"]);

    in_time("the retry", core.retry_component("orders")).await?;
    done(&core).await?;
    assert_eq!(waits_for().await?, [""; 0]);
    push(&orders, Change::insert(order("7", 150))).await?;
    done(&core).await?;
    assert_eq!(scripts.script("email").received().len(), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn a_shutdown_ends_the_wait() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let gate = scripts.script("email").hold_step();
    push(&scripts.script("orders"), Change::insert(order("7", 150))).await?;
    gate.entered().await.map_err(anyhow::Error::msg)?;
    let end = async {
        gate.release();
        core.shutdown().await
    };
    // The step ends before the shutdown, so the wait can end either way.
    let (idle, _) = in_time("both", async { tokio::join!(core.idle(), end) }).await;
    assert!(
        matches!(idle, Ok(()) | Err(DrasiError::ShutDown)),
        "{idle:?}"
    );
    Ok(())
}

const MINUTE: u64 = 60_000;

/// C8, C10: the rows of a real query that are due in half an hour come when the clock of
/// the host says so, and no test waits for them.
#[tokio::test]
async fn c8_c10_the_graph_time_moves_with_the_clock_of_the_host_alone() -> anyhow::Result<()> {
    let time = Arc::new(AtomicU64::new(1_577_836_800_000));
    let read = time.clone();
    let clock: GraphClock = Arc::new(move || GraphTime::from_millis(read.load(SeqCst)));
    let scripts = Scripts::new();
    let held = "MATCH (o:Order) \
                WHERE drasi.trueFor(o.total > 100, duration({ minutes: 30 })) \
                RETURN o.id AS id";
    let core = builder(&scripts, &definition(held)).with_graph_clock(clock);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    push(&orders, Change::insert(order("7", 150))).await?;
    done(&core).await?;
    assert!(lines(&email).is_empty());
    time.fetch_add(30 * MINUTE - 1, SeqCst);
    done(&core).await?;
    assert!(lines(&email).is_empty());
    time.fetch_add(1, SeqCst);
    done(&core).await?;
    assert_eq!(lines(&email), [r#"+ {"id":"7"}"#]);
    // The row has the time at which it was due.
    let stamped = scripts.script("email").records()[0].source_time();
    assert_eq!(stamped.as_millis(), 1_577_836_800_000 + 30 * MINUTE);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
