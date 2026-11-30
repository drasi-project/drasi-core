// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Running a graph while observing it.

use std::time::Duration;

use drasi_lib::computation::v1::*;

/// Wait until `condition` holds, polling the running graph's observations.
pub async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// Run `builder` until `observe` finishes, then cancel it. The run must end
/// cancelled.
pub async fn observe<T>(
    builder: ComputationGraphBuilder,
    observe: impl FnOnce(GraphControl) -> futures::future::BoxFuture<'static, T>,
) -> T {
    observe_run(builder, observe, false).await
}

/// Like [`observe`], but a run whose components were all stopped gracefully
/// (see [`stop`]) may also end by itself.
pub async fn observe_stoppable<T>(
    builder: ComputationGraphBuilder,
    observe: impl FnOnce(GraphControl) -> futures::future::BoxFuture<'static, T>,
) -> T {
    observe_run(builder, observe, true).await
}

async fn observe_run<T>(
    builder: ComputationGraphBuilder,
    observe: impl FnOnce(GraphControl) -> futures::future::BoxFuture<'static, T>,
    stoppable: bool,
) -> T {
    let mut graph = builder.build().expect("graph");
    let run = graph.start().expect("scope");
    let control = run.control();
    let observation = observe(control.clone());
    let (result, observed) = tokio::join!(run, async move {
        let observed = observation.await;
        control.cancel();
        observed
    });
    assert!(
        matches!(result, Err(GraphError::Cancelled)) || (stoppable && result.is_ok()),
        "{result:?}"
    );
    observed
}

/// Stop every component gracefully, so processing that already handed
/// off output also commits its delivery confirmation.
pub async fn stop(control: &GraphControl) {
    let revision = control.desired_snapshot().revision;
    let report = control
        .stop_components(revision, GraphSelection::All)
        .await
        .expect("stop");
    assert_eq!(report.summary, OperationSummary::Completed, "{report:?}");
}

/// The failure of `component`, if it has failed. A failed component is
/// held for inspection while the graph keeps running.
pub fn failure(control: &GraphControl, component: &ComponentId) -> Option<String> {
    control
        .observed()
        .components
        .get(component)
        .and_then(|observed| observed.failure.clone())
        .map(|failure| format!("{:#}", failure.cause))
}

/// Run `builder` until the graph ends, `component` fails or `done`
/// holds, then cancel it. Returns the graph's error or the component's
/// failure.
pub async fn until(
    builder: ComputationGraphBuilder,
    component: &ComponentId,
    mut done: impl FnMut() -> bool,
) -> Option<String> {
    let mut graph = builder.build().expect("graph");
    let run = graph.start().expect("scope");
    let control = run.control();
    tokio::pin!(run);
    let (outcome, ended) = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            tokio::select! {
                result = &mut run => {
                    return (result.err().map(|error| format!("{error:#}")), true);
                }
                _ = tokio::time::sleep(Duration::from_millis(5)) => {
                    if let Some(failure) = failure(&control, component) {
                        return (Some(failure), false);
                    }
                    if done() {
                        return (None, false);
                    }
                }
            }
        }
    })
    .await
    .expect("graph neither ended, failed nor finished");
    if !ended {
        control.cancel();
        let _ = run.await;
    }
    outcome
}
