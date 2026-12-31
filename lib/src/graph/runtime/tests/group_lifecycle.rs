// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::test_fixtures::scripted::{self, handle};
use crate::{graph::*, DrasiLib};
use drasi_scripted_components::{Hook, Scripts};
use std::time::Duration;

async fn instance(scripts: &Scripts) -> DrasiLib {
    scripted::builder(scripts)
        .with_source("service", scripted::source(false))
        .build()
        .await
        .unwrap()
}

/// `run` of the component does not work now.
fn assert_not_running(core: &DrasiLib) {
    let observed = handle(core, "service").observed().unwrap();
    assert_ne!(observed.lifecycle, ComponentLifecycle::Running);
}

#[tokio::test]
async fn root_group_progress_and_restart_do_not_require_an_api_waiter() {
    let scripts = Scripts::new();
    let control = scripts.script("service");
    let core = instance(&scripts).await;
    core.start().await.unwrap();
    for expected in 1..=2 {
        let service = handle(&core, "service");
        service.start().await.unwrap();
        drop(service);
        control.wait_count(Hook::Run, expected).await.unwrap();
        assert_eq!(control.count(Hook::Start), expected);
        handle(&core, "service").stop().await.unwrap();
        assert_eq!(control.count(Hook::Stop), expected);
        assert_not_running(&core);
    }
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn root_shutdown_before_component_activation_does_not_start_it() {
    let scripts = Scripts::new();
    let control = scripts.script("service");
    let core = instance(&scripts).await;
    core.shutdown().await.result.unwrap();
    assert_eq!(control.count(Hook::Start), 0);
    assert_eq!(control.count(Hook::Stop), 0);
}

#[tokio::test]
async fn root_quiescence_preserves_component_instances() {
    let scripts = Scripts::new();
    let calls = scripts.script("service");
    let core = instance(&scripts).await;
    let service = handle(&core, "service");
    core.start().await.unwrap();
    service.start().await.unwrap();
    calls.wait_count(Hook::Run, 1).await.unwrap();
    let control = core.graph_control().unwrap();
    for paused in 1..=2 {
        control
            .quiesce_components(
                control.desired_snapshot().revision,
                GraphSelection::Exact(vec![service.id().clone()]),
            )
            .await
            .unwrap();
        assert_not_running(&core);
        service.start().await.unwrap();
        calls.wait_count(Hook::Run, 1 + paused).await.unwrap();
        assert_eq!(calls.count(Hook::Start), 1);
        assert_eq!(calls.count(Hook::Stop), 0);
    }
    core.shutdown().await.result.unwrap();
    assert_eq!(calls.count(Hook::Stop), 1);
}

#[tokio::test]
async fn cancelled_stop_waiter_retains_the_actual_cleanup_owner() {
    let scripts = Scripts::new();
    let control = scripts.script("service");
    let gate = control.hold(Hook::Stop);
    let core = instance(&scripts).await;
    let service = handle(&core, "service");
    core.start().await.unwrap();
    service.start().await.unwrap();
    control.wait_count(Hook::Run, 1).await.unwrap();
    {
        let stop = service.stop();
        tokio::pin!(stop);
        tokio::select! {
            result = &mut stop => panic!("cleanup passed its gate: {result:?}"),
            entered = gate.entered() => entered.unwrap(),
        }
    }
    assert_eq!(
        service.observed().unwrap().lifecycle,
        ComponentLifecycle::Stopping
    );
    gate.release();
    service.stop().await.unwrap();
    assert_eq!(control.count(Hook::Stop), 1);
    assert_not_running(&core);
    core.shutdown().await.result.unwrap();
}

async fn stop_during_startup() {
    let scripts = Scripts::new();
    let control = scripts.script("service");
    let gate = control.hold(Hook::Start);
    let core = instance(&scripts).await;
    core.start().await.unwrap();
    let service = handle(&core, "service");
    let activation = tokio::spawn({
        let service = service.clone();
        async move { service.start().await }
    });
    gate.entered().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), service.stop())
        .await
        .expect("stop must cancel unfinished startup")
        .unwrap();
    assert!(activation.await.unwrap().is_err());
    assert_eq!(control.count(Hook::Stop), 1);
    assert_eq!(control.count(Hook::Run), 0);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn stop_during_startup_current_thread() {
    stop_during_startup().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_during_startup_multi_thread() {
    stop_during_startup().await;
}
