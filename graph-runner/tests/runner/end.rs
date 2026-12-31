// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What ended the work of a component, the end of a runner, and the clock of the host.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{channel, sync_channel},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

use drasi_contracts::{contract::prelude::*, sync::MutexExt};
use drasi_graph_runner::{EndedBy, Options, RunnerError};
use drasi_scripted_components::Hook;

use crate::host::{id, quiet, Host, BEGIN};

/// The controller need not remember what it asked for.
#[tokio::test(start_paused = true)]
async fn g4_the_end_of_the_work_says_what_ended_it() {
    let mut host = Host::line().await;
    let email = id("email");
    for mode in [StopMode::Drain, StopMode::Abort] {
        host.runner.stops(&email, mode).expect("a stop");
        host.stops_now("email", mode).await;
        assert_eq!(host.ended_by("email"), EndedBy::Stop(mode));
        host.start("email").await;
    }
    host.runner.pauses(&email).expect("a pause");
    host.gets_back("email").await;
    assert_eq!(host.ended_by("email"), EndedBy::Pause);
    host.start("email").await;

    // A drain that a second call cuts.
    let gate = host.script("email").hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    for mode in [StopMode::Drain, StopMode::Abort] {
        host.runner.stops(&email, mode).expect("a stop");
    }
    host.stops_now("email", StopMode::Abort).await;
    assert_eq!(host.ended_by("email"), EndedBy::Stop(StopMode::Abort));

    // A failure in a drain is what ended it.
    let failing = host.script("email");
    let gate = failing.hold_step();
    failing.fail_step(2, Error::retryable("no answer"));
    host.push("2").await.expect("a push");
    host.start("email").await;
    gate.entered().await.expect("the step has begun");
    host.runner.stops(&email, StopMode::Drain).expect("a stop");
    gate.release();
    host.failure("email").await;
    host.gets_back("email").await;
    assert_eq!(host.ended_by("email"), EndedBy::Failure);
    host.no_event().await;
}

/// Without a store that waits, the end is at once, and the objects are dropped before it.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn the_end_of_the_runner_drops_the_work_on_every_thread() {
    let host = Host::line().await;
    let gate = host.script("big-orders").hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    let out = host.script("orders").outputs().await.expect("`run`");
    let ends = tokio::time::timeout(Duration::from_secs(60), host.runner.close());
    ends.await.expect("it ends");
    let late = out.push("out", crate::host::orders(["2"])).await;
    assert!(matches!(late, Err(PushError::NotRunning)), "{late:?}");
    let flow = host.runner.flow_of(&id("email"));
    assert!(matches!(flow, Err(RunnerError::Closed)), "{flow:?}");
    assert!(host.received("email").is_empty());
    assert_eq!(host.script("big-orders").count(Hook::Step), 1);
}

/// The clock is code of the host. Another thread asks the runner in the middle of a look
/// at it, and gets its answer.
#[tokio::test(start_paused = true)]
async fn c8_no_look_at_the_clock_of_the_host_is_under_the_lock() {
    type Question = Box<dyn FnOnce() + Send>;
    let question: Arc<Mutex<Option<Question>>> = Arc::default();
    let looks = question.clone();
    let mut host = Host::with(Options {
        clock: Some(Arc::new(move || {
            let question = looks.lock_recover().take();
            if let Some(question) = question {
                question();
            }
            BEGIN
        })),
        ..Options::default()
    });
    host.source("orders", 10).await;
    host.reaction("email", "orders").await;
    let host = Arc::new(host);
    let was_answered = Arc::new(AtomicBool::new(false));
    let calls: [fn(&Host); 3] = [
        |host| drop(host.runner.readers(&id("orders"), "out")),
        |host| drop(host.runner.flow_of(&id("orders"))),
        |host| assert!(host.runner.graph_time() >= BEGIN),
    ];
    for call in calls {
        was_answered.store(false, SeqCst);
        let (other, answered) = (Arc::downgrade(&host), was_answered.clone());
        *question.lock_recover() = Some(Box::new(move || {
            let (says, hears) = channel();
            thread::spawn(move || {
                let host = other.upgrade().expect("the host");
                let _ = host.runner.flow_of(&id("email"));
                let _ = says.send(());
            });
            let answer = hears.recv_timeout(Duration::from_secs(20));
            answered.store(answer.is_ok(), SeqCst);
        }));
        call(&host);
        assert!(was_answered.load(SeqCst));
    }
    // A push looks at the clock too.
    let (says, hears) = sync_channel(1);
    let other = Arc::downgrade(&host);
    *question.lock_recover() = Some(Box::new(move || {
        let (asked, answer) = channel();
        thread::spawn(move || {
            let host = other.upgrade().expect("the host");
            let _ = host.runner.flow_of(&id("email"));
            let _ = asked.send(());
        });
        let _ = says.send(answer.recv_timeout(Duration::from_secs(20)).is_ok());
    }));
    host.push("1").await.expect("a push");
    assert!(hears.try_recv().expect("the clock was asked"));
    quiet().await;
    assert_eq!(host.received("email"), ["1"]);
}
