// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! LifecycleManager and lifecycle-helper behavior retained on the single graph runtime.

use super::*;
use crate::graph::QueryChangeCodec;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn configuration_checks_use_a_declared_querys_process_local_store_claims() {
    let core = builder().build().await.unwrap();
    let handle = core
        .declare_query(config(ComponentName::try_new("declared").unwrap(), None))
        .await
        .unwrap();
    handle.wait_created().await.unwrap();
    let current = core.configuration().unwrap();
    let receipt = crate::test_fixtures::apply_desired(
        core.management().unwrap(),
        current.revision,
        "check-query-store".into(),
        current.desired,
    )
    .await
    .unwrap();
    assert_eq!(receipt.revision, current.revision);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn instance_start_does_not_activate_a_failed_manual_query() {
    let core = builder().build().await.unwrap();
    let mut definition = config(ComponentName::try_new("manual").unwrap(), None);
    definition.query = "not a valid query".into();
    let handle = core.declare_query(definition).await.unwrap();
    assert!(handle.wait_created().await.is_err());
    core.start().await.unwrap();
    assert!(core.status().await.expect("status").running);
    let handle = core
        .graph_control()
        .unwrap()
        .component_handle_by_id(handle.id())
        .unwrap();
    assert!(!handle.observed().unwrap().started);
    assert!(handle.observed().unwrap().failure.is_some());
    assert_eq!(
        core.component(&crate::test_fixtures::name_of(&core, handle.id()).await)
            .await
            .unwrap()
            .state,
        crate::graph::LifecycleState::CreationFailed
    );
    core.shutdown().await.result.unwrap();
}

async fn assert_instance_snapshot_status(
    core: &DrasiLib,
    view: &crate::component_graph::ComponentGraphView,
    expected: ComponentStatus,
) {
    for snapshot in [core.graph().await.unwrap(), view.snapshot().await.unwrap()] {
        assert_eq!(
            snapshot
                .nodes
                .iter()
                .find(|node| { node.id == GraphEntityId::Instance(snapshot.instance_id.clone()) })
                .unwrap()
                .status,
            expected
        );
    }
}

#[tokio::test]
async fn compatibility_instance_snapshot_tracks_start_stop_and_restart() {
    let core = builder().build().await.unwrap();
    let view = core.component_graph();
    assert_instance_snapshot_status(&core, &view, ComponentStatus::Stopped).await;
    for _ in 0..2 {
        core.start().await.unwrap();
        assert_instance_snapshot_status(&core, &view, ComponentStatus::Running).await;
        core.stop().await.unwrap();
        assert_instance_snapshot_status(&core, &view, ComponentStatus::Stopped).await;
    }
    core.shutdown().await.result.unwrap();
    drop(core);
    assert!(
        view.snapshot().await.is_err(),
        "the view must not retain its owner"
    );
}

#[tokio::test(start_paused = true)]
async fn instance_activation_deadline_is_configurable_and_round_trips() {
    assert!(builder()
        .with_activation_timeout_ms(0)
        .build()
        .await
        .is_err());
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.auto_start.store(true, Ordering::Release);
    control.pending_start.store(true, Ordering::Release);
    let core = builder()
        .with_component_fixture(source)
        .with_activation_timeout_ms(2_000)
        .build()
        .await
        .unwrap();
    assert_eq!(core.settings().activation_timeout_ms, Some(2_000));
    let began = tokio::time::Instant::now();
    let error = core
        .start()
        .await
        .expect_err("the held source must reach its activation deadline");
    assert!(error
        .downcast_ref::<crate::error::PartialStartError>()
        .is_some());
    assert!(format!("{error:#}").contains("activation timeout"));
    assert_eq!(began.elapsed(), Duration::from_secs(2));
    core.shutdown().await.result.unwrap();
    assert!(control.stops.load(Ordering::Acquire) > 0);
}

fn assert_lifecycle_timeout(error: &crate::error::DrasiError, accepted: bool) {
    match error.downcast_ref::<GraphError>() {
        Some(GraphError::LifecycleTimeout(timeout)) => {
            assert_eq!(timeout.accepted, accepted)
        }
        _ => panic!("expected a typed lifecycle timeout, got {error:#}"),
    }
}

#[tokio::test(start_paused = true)]
async fn startup_total_deadline_preserves_accepted_work_and_configuration() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.auto_start.store(true, Ordering::Release);
    control.waiting_start.store(true, Ordering::Release);
    let core = builder()
        .with_component_fixture(source)
        .with_startup_timeout_ms(2_000)
        .with_shutdown_timeout_ms(3_000)
        .with_construction_timeout_ms(4_000)
        .with_resource_construction_timeout_ms(5_000)
        .with_cleanup_timeout_ms(6_000)
        .with_activation_timeout_ms(10_000)
        .build()
        .await
        .unwrap();
    let config = core.settings();
    assert_eq!(config.startup_timeout_ms, Some(2_000));
    assert_eq!(config.shutdown_timeout_ms, Some(3_000));
    assert_eq!(config.construction_timeout_ms, Some(4_000));
    assert_eq!(config.resource_construction_timeout_ms, Some(5_000));
    assert_eq!(config.cleanup_timeout_ms, Some(6_000));
    let began = tokio::time::Instant::now();
    let error = core.start().await.unwrap_err();
    assert_eq!(began.elapsed(), Duration::from_secs(2));
    assert!(error
        .downcast_ref::<crate::error::PartialStartError>()
        .is_some());
    assert_lifecycle_timeout(&error, true);
    assert!(core.status().await.expect("status").running);
    control.release.notify_one();
    core.graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .unwrap()
        .wait_started()
        .await
        .unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test(start_paused = true)]
async fn non_startup_lifecycle_lock_wait_has_its_own_unaccepted_outcome() {
    let core = builder()
        .with_shutdown_timeout_ms(1_000)
        .build()
        .await
        .unwrap();
    let guard = core.instance_graph.lifecycle.lock().await;
    let began = tokio::time::Instant::now();
    let error = core.stop().await.unwrap_err();
    assert_eq!(began.elapsed(), Duration::from_secs(1));
    assert_lifecycle_timeout(&error, false);
    drop(guard);
    core.shutdown().await.result.unwrap();
}

async fn stop_interrupts_startup(drop_caller: bool) {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.auto_start.store(true, Ordering::Release);
    control.waiting_start.store(true, Ordering::Release);
    let core = builder()
        .with_component_fixture(source)
        .with_startup_timeout_ms(60_000)
        .with_activation_timeout_ms(60_000)
        .with_shutdown_timeout_ms(2_000)
        .build()
        .await
        .unwrap();
    let mut starting = Box::pin(core.start());
    tokio::select! {
        _ = control.entered.notified() => {}
        result = &mut starting => panic!("startup escaped its gate: {result:?}"),
    }
    assert!(core
        .graph()
        .await
        .unwrap()
        .get_component_by_id(&component_id_by_name(&core, "source"))
        .is_some());
    let starting = if drop_caller {
        drop(starting);
        None
    } else {
        Some(starting)
    };
    tokio::time::timeout(Duration::from_secs(3), core.stop())
        .await
        .expect("stop must not wait for the 60-second startup deadline")
        .expect("stopping the gated startup must finish cleanup");
    assert!(!core.status().await.is_ok_and(|status| status.running));
    assert!(control.stops.load(Ordering::Acquire) > 0);
    if let Some(starting) = starting {
        let error = starting.await.unwrap_err();
        assert!(error
            .downcast_ref::<crate::error::PartialStartError>()
            .is_some());
        assert!(format!("{error:#}").contains("superseded"));
    }
    control.release.notify_one();
    tokio::task::yield_now().await;
    assert!(
        !core.status().await.is_ok_and(|status| status.running),
        "a late startup waiter must not resurrect the instance"
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn stop_interrupts_unpolled_or_dropped_startup_current_thread() {
    for dropped in [false, true] {
        stop_interrupts_startup(dropped).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_interrupts_unpolled_or_dropped_startup_multi_thread() {
    for dropped in [false, true] {
        stop_interrupts_startup(dropped).await;
    }
}

#[tokio::test]
async fn owned_startup_reports_a_panicking_hook_and_remains_stoppable() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.auto_start.store(true, Ordering::Release);
    control.panic_start.store(true, Ordering::Release);
    let core = builder()
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    let error = core.start().await.unwrap_err();
    assert!(error
        .downcast_ref::<crate::error::PartialStartError>()
        .is_some());
    assert!(error
        .downcast_ref::<crate::graph::ComponentPanic>()
        .is_some());
    assert!(format!("{error:#}").contains("injected startup panic"));
    core.stop().await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stop_total_deadline_retains_cleanup_and_blocks_restart_until_retry() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.auto_start.store(true, Ordering::Release);
    let core = builder()
        .with_component_fixture(source)
        .with_shutdown_timeout_ms(1_000)
        .with_cleanup_timeout_ms(30_000)
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    control.pending_stop.store(true, Ordering::Release);
    let began = tokio::time::Instant::now();
    let error = core.stop().await.unwrap_err();
    assert_eq!(began.elapsed(), Duration::from_secs(1));
    assert_lifecycle_timeout(&error, true);
    assert!(core
        .start()
        .await
        .unwrap_err()
        .to_string()
        .contains("cleanup"));
    control.pending_stop.store(false, Ordering::Release);
    control.stop_release.notify_one();
    core.stop().await.unwrap();
    core.start().await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test(start_paused = true)]
async fn shutdown_outcome_total_deadline_retains_the_driver_for_a_later_join() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.auto_start.store(true, Ordering::Release);
    let core = builder()
        .with_component_fixture(source)
        .with_shutdown_timeout_ms(1_000)
        .with_cleanup_timeout_ms(30_000)
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    control.pending_stop.store(true, Ordering::Release);
    let began = tokio::time::Instant::now();
    let outcome = core.shutdown().await;
    assert!(matches!(
        outcome.completion,
        crate::ShutdownCompletion::Incomplete
    ));
    let error = outcome.result.unwrap_err();
    assert_eq!(began.elapsed(), Duration::from_secs(1));
    assert_lifecycle_timeout(&error, true);
    assert!(core.start().await.is_err());
    control.pending_stop.store(false, Ordering::Release);
    control.stop_release.notify_one();
    let outcome = core.shutdown().await;
    assert!(matches!(
        outcome.completion,
        crate::ShutdownCompletion::Complete
    ));
    outcome.result.unwrap();
    assert!(!core.status().await.is_ok_and(|status| status.running));
}

#[tokio::test]
async fn instance_stop_finishes_quiesced_sources() {
    let name = ComponentName::try_new("source").unwrap();
    let (source, calls) = ControlledSource::fixture(name.clone());
    calls.auto_start.store(true, Ordering::Release);
    let core = builder()
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    let source = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(&name)
        .unwrap();
    let control = core.graph_control().unwrap();
    let quiesced = control
        .quiesce_components(
            control.desired_snapshot().revision,
            GraphSelection::Exact(vec![source.id().clone()]),
        )
        .await
        .unwrap();
    assert_eq!(quiesced, vec![source.id().clone()]);
    assert_eq!(
        source.observed().unwrap().lifecycle,
        ComponentLifecycle::Quiesced
    );
    core.stop().await.unwrap();
    assert_eq!(calls.stops.load(Ordering::Acquire), 1);
    assert!(!core.status().await.is_ok_and(|status| status.running));
    core.shutdown().await.result.unwrap();
    assert_eq!(calls.stops.load(Ordering::Acquire), 1);
}

#[tokio::test(start_paused = true)]
async fn component_handle_stop_deadline_retains_its_active_operation() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.auto_start.store(true, Ordering::Release);
    let core = builder()
        .with_component_fixture(source)
        .with_shutdown_timeout_ms(1_000)
        .with_cleanup_timeout_ms(30_000)
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    control.pending_stop.store(true, Ordering::Release);
    let handle = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .unwrap();
    let began = tokio::time::Instant::now();
    match handle.stop().await.unwrap_err() {
        GraphError::LifecycleTimeout(timeout) => {
            assert!(timeout.accepted);
            assert!(timeout.owner.ends_with(&format!("/{}", handle.id())));
        }
        error => panic!("expected component timeout: {error:#}"),
    }
    assert_eq!(began.elapsed(), Duration::from_secs(1));
    control.pending_stop.store(false, Ordering::Release);
    control.stop_release.notify_one();
    handle.stop().await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn partial_start_reports_source_and_query_failures_and_remains_stoppable() {
    for failing in ["source", "query", "ordering"] {
        let (source, control) = ControlledSource::fixture(
            drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        );
        control.auto_start.store(true, Ordering::Release);
        if failing == "source" {
            control.fail_starts.store(1, Ordering::Release);
        }
        let mut query = config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            Some(
                drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
            ),
        );
        query.auto_start = true;
        if failing == "query" {
            query.query = "THIS IS NOT A QUERY".into();
        } else if failing == "ordering" {
            query.query = "MATCH (a) RETURN a ORDER BY a.name".into();
        }
        let core = builder()
            .with_component_fixture(source)
            .build()
            .await
            .unwrap();
        core.declare_query(query).await.unwrap();
        let query = core
            .graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            )
            .unwrap();
        if failing != "source" {
            tokio::time::timeout(Duration::from_secs(5), query.wait_created())
                .await
                .expect("invalid query construction must settle")
                .expect_err("invalid query construction must fail");
        }
        let view = core.component_graph();
        let error = match tokio::time::timeout(Duration::from_secs(5), core.start()).await {
            Ok(result) => result.expect_err("requested startup failure must be returned"),
            Err(_) => {
                let source = core
                    .graph_control()
                    .unwrap()
                    .component_handle_by_name(
                        &drasi_core_types::ComponentName::try_new("source")
                            .expect("fixture component name"),
                    )
                    .unwrap();
                let config = core
                    .get_continuous_model_config_by_name(
                        &drasi_core_types::ComponentName::try_new("query")
                            .expect("fixture component name"),
                    )
                    .await
                    .unwrap()
                    .into_query()
                    .expect("query form");
                panic!(
                    "startup did not settle for failing={failing}; source_id={}; query_id={}; query_observed={:?}; inputs={:?}",
                    source.id(),
                    query.id(),
                    query.observed(),
                    config.inputs
                );
            }
        };
        assert!(
            error
                .downcast_ref::<crate::error::PartialStartError>()
                .is_some(),
            "{error:#}"
        );
        assert!(
            core.status().await.expect("status").running,
            "partially started owners remain stoppable"
        );
        assert_instance_snapshot_status(&core, &view, ComponentStatus::Running).await;
        core.stop().await.unwrap();
        assert!(!core.status().await.is_ok_and(|status| status.running));
        assert_instance_snapshot_status(&core, &view, ComponentStatus::Stopped).await;
        core.shutdown().await.result.unwrap();
    }
}

#[tokio::test]
async fn instance_start_reports_an_already_failed_source_without_retrying_under_its_lock() {
    let name = ComponentName::try_new("source").expect("fixture component name");
    let (source, control) = ControlledSource::fixture(name.clone());
    control.auto_start.store(true, Ordering::Release);
    control.fail_initialize.store(true, Ordering::Release);
    let core = builder()
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    let handle = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(&name)
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), handle.wait_created())
        .await
        .expect("source initialization failure must settle")
        .expect_err("source initialization must fail");

    let error = tokio::time::timeout(Duration::from_secs(5), core.start())
        .await
        .expect("startup must report the existing creation failure")
        .unwrap_err();
    assert!(
        error
            .downcast_ref::<crate::error::PartialStartError>()
            .is_some(),
        "{error:#}"
    );
    assert_eq!(control.initializations.load(Ordering::Acquire), 1);
    assert_eq!(control.starts.load(Ordering::Acquire), 0);
    assert!(core.status().await.expect("status").running);
    core.stop().await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn adding_an_auto_start_query_during_instance_start_waits_for_the_lifecycle_boundary() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.auto_start.store(true, Ordering::Release);
    control.waiting_start.store(true, Ordering::Release);
    // The held Source only blocks startup; the query reads a graph source.
    let core = builder()
        .with_component_fixture(source)
        .with_graph_source("input")
        .build()
        .await
        .unwrap();
    let starting = core.start();
    tokio::pin!(starting);
    tokio::select! {
        _ = control.entered.notified() => {}
        result = &mut starting => panic!("startup finished before its held source: {result:?}"),
    }
    let mut query = config(
        drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        Some(drasi_core_types::ComponentName::try_new("input").expect("fixture component name")),
    );
    query.auto_start = true;
    let adding = core.declare_query(query);
    tokio::pin!(adding);
    assert!(futures::poll!(&mut adding).is_pending());
    assert!(core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel
        ))
        .await
        .unwrap()
        .is_empty());
    control.release.notify_one();
    starting.await.unwrap();
    let handle = adding.await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), handle.wait_started())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        core.component("query").await.unwrap().state,
        crate::graph::LifecycleState::Running
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn quiesced_public_status_is_reconfiguring_not_running() {
    let core = builder().build().await.unwrap();
    let (source, _) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    let handle = core.add_component_fixture(source).await.unwrap();
    handle.wait_created().await.unwrap();
    let mut observed = handle.observed().unwrap();
    observed.lifecycle_requested = true;
    observed.realization = RealizationState::Created;
    for lifecycle in [ComponentLifecycle::Quiescing, ComponentLifecycle::Quiesced] {
        observed.lifecycle = lifecycle;
        assert_eq!(
            events::observed_status(&observed, ComponentStatus::Added),
            ComponentStatus::Reconfiguring,
        );
    }
    core.shutdown().await.result.unwrap();
}

/// A reaction retrying a delivery in place keeps running with Degraded
/// health; only a failure it cannot retry in place is an error.
#[tokio::test]
async fn a_retry_in_place_is_not_an_error_status() {
    let core = builder().build().await.unwrap();
    let (source, _) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    let handle = core.add_component_fixture(source).await.unwrap();
    handle.wait_created().await.unwrap();
    let mut observed = handle.observed().unwrap();
    observed.lifecycle_requested = true;
    observed.realization = RealizationState::Created;
    observed.health = crate::graph::ComponentHealth::Degraded;
    let failure = |disposition| crate::graph::ComponentFailure {
        phase: crate::graph::FailurePhase::Processing,
        disposition,
        cause: Arc::new(GraphError::ObservationQueueFull),
        timestamp: chrono::Utc::now(),
    };
    observed.failure = Some(failure(crate::graph::FailureDisposition::Retryable));
    for (lifecycle, status) in [
        (ComponentLifecycle::Running, ComponentStatus::Running),
        (
            ComponentLifecycle::Quiescing,
            ComponentStatus::Reconfiguring,
        ),
        (ComponentLifecycle::Quiesced, ComponentStatus::Reconfiguring),
    ] {
        observed.lifecycle = lifecycle;
        assert_eq!(
            events::observed_status(&observed, ComponentStatus::Added),
            status
        );
    }
    observed.lifecycle = ComponentLifecycle::Running;
    observed.failure = Some(failure(crate::graph::FailureDisposition::Terminal));
    assert_eq!(
        events::observed_status(&observed, ComponentStatus::Added),
        ComponentStatus::Error
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn quiesced_queries_keep_generation_fenced_snapshot_and_history_reads() {
    let core = builder()
        .with_graph_source("source")
        .build_with_queries([config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            Some(
                drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
            ),
        )])
        .await
        .unwrap();
    core.start().await.unwrap();
    core.start_component("query").await.unwrap();
    core.graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .unwrap()
        .wait_started()
        .await
        .unwrap();
    let (output, mut subscription) = core
        .add_application_reaction("output", &["query"], true)
        .await
        .unwrap();
    output.wait_started().await.unwrap();
    insert(&core, &component_id_by_name(&core, "source")).await;
    tokio::time::timeout(Duration::from_secs(5), subscription.recv())
        .await
        .unwrap()
        .unwrap();
    let control = core.graph_control().unwrap();
    let query_id = component_id_by_name(&core, "query");
    let before =
        crate::test_support::results::query_snapshot(&control, &query_id, Duration::from_secs(5))
            .await
            .unwrap();
    control
        .quiesce_components(
            control.desired_snapshot().revision,
            GraphSelection::Exact(vec![component_id_by_name(&core, "query")]),
        )
        .await
        .unwrap();
    assert_eq!(
        core.component("query").await.unwrap().state,
        crate::graph::LifecycleState::Quiesced
    );
    let paused =
        crate::test_support::results::query_snapshot(&control, &query_id, Duration::from_secs(5))
            .await
            .unwrap();
    assert_eq!(
        crate::test_support::results::keyed_rows(&paused).unwrap(),
        crate::test_support::results::keyed_rows(&before).unwrap()
    );
    assert_eq!(paused.cursor(), before.cursor());
    assert_eq!(
        crate::test_support::results::query_history(&control, &query_id, 0, Duration::from_secs(5))
            .await
            .unwrap()
            .len(),
        1
    );
    core.shutdown().await.result.unwrap();
}

async fn source_core(id: &str, auto_start: bool) -> DrasiLib {
    builder()
        .with_component_fixture(graph_source_fixture(id, auto_start))
        .build()
        .await
        .unwrap()
}

#[tokio::test]
async fn empty_instance_accepts_node_first_additions_without_placeholder() {
    let core = crate::test_fixtures::instance::empty_core().await;
    let control = core.graph_control().unwrap();
    assert!(control.desired_snapshot().nodes.is_empty());
    assert!(control.observed().components.is_empty());

    let source = core
        .add_component_fixture(graph_source_fixture("first-source", true))
        .await
        .unwrap();
    source.wait_created().await.unwrap();
    assert_eq!(control.desired_snapshot().nodes.len(), 1);
    assert_eq!(
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("first-source")
                    .expect("fixture component name")
            )
            .unwrap()
            .id(),
        source.id()
    );
    core.start().await.unwrap();
    source.wait_started().await.unwrap();
    core.stop().await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn default_builder_supports_empty_add_remove_readd_without_placeholder() {
    let core = DrasiLib::builder()
        .with_test_query_factory()
        .with_allow_external_component_ids(true)
        .build()
        .await
        .unwrap();
    let control = core.graph_control().unwrap();
    let desired = control.desired_snapshot();
    assert!(desired.nodes.is_empty());
    assert!(core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::Source
        ))
        .await
        .unwrap()
        .is_empty());
    assert!(core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel
        ))
        .await
        .unwrap()
        .is_empty());
    assert!(core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::Reaction
        ))
        .await
        .unwrap()
        .is_empty());
    core.start().await.unwrap();
    assert!(control.desired_snapshot().nodes.is_empty());
    assert!(control.observed().components.is_empty());

    let first = core
        .add_component_fixture(graph_source_fixture("user-source", true))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), first.wait_started())
        .await
        .expect("empty controller must accept and activate its first addition")
        .unwrap();
    core.remove_component(crate::test_fixtures::name_of(&core, first.id()).await)
        .await
        .unwrap();
    assert!(control.desired_snapshot().nodes.is_empty());
    assert!(control.observed().components.is_empty());
    assert!(first.observed().is_err());

    core.stop().await.unwrap();
    core.start().await.unwrap();
    let replacement = core
        .add_component_fixture(graph_source_fixture("user-source", true))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), replacement.wait_started())
        .await
        .expect("controller must stay available after its last component is removed")
        .unwrap();
    assert_eq!(
        core.component(&crate::test_fixtures::name_of(&core, replacement.id()).await)
            .await
            .unwrap()
            .state,
        crate::graph::LifecycleState::Running
    );
    assert_ne!(first.id(), replacement.id());
    assert!(
        first.observed().is_err(),
        "retired generation must not revive"
    );
    core.remove_settled("user-source").await.unwrap();
    assert!(control.desired_snapshot().nodes.is_empty());
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn clean_restart_preserves_query_generation_and_snapshot() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let core = DrasiLib::builder()
            .with_test_query_factory()
            .with_graph_source("source")
            .build_with_queries([crate::builder::QueryConfigBuilder::cypher(
                drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            )
            .query("MATCH (n:Person) RETURN n.name AS name")
            .enable_bootstrap(false)
            .with_input_by_name(
                drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
            )
            .build()])
            .await
            .unwrap();
        let (_, mut output) = core
            .add_application_reaction("reaction", &["query"], true)
            .await
            .unwrap();
        core.start().await.unwrap();
        for (sequence, name) in [(1, "Alice"), (2, "Bob")] {
            insert_person(
                &core,
                &component_id_by_name(&core, "source"),
                &sequence.to_string(),
                name,
            )
            .await;
            assert_eq!(
                QueryChangeCodec::query_sequence(&next_input(&mut output).await.envelope).unwrap(),
                sequence
            );
        }
        let query = component_id_by_name(&core, "query");
        let output_generation = |core: &DrasiLib| {
            let api = core
                .graph_control()
                .unwrap()
                .registry_snapshot()
                .query_api(&query)
                .expect("query read capability");
            async move { api.generation().await.unwrap() }
        };
        let before = crate::test_support::results::query_results_by_name(
            &core,
            "query",
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        let generation = output_generation(&core).await;
        let handle = core
            .graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            )
            .unwrap();
        let node_generation = handle.generation();
        let control = core.graph_control().unwrap();
        control
            .quiesce_components(
                control.desired_snapshot().revision,
                GraphSelection::Exact(vec![handle.id().clone()]),
            )
            .await
            .unwrap();
        handle.start().await.unwrap();
        assert_eq!(output_generation(&core).await, generation);
        assert_eq!(handle.generation(), node_generation);

        core.stop().await.unwrap();
        core.start().await.unwrap();
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("reaction")
                    .expect("fixture component name"),
            )
            .unwrap()
            .wait_started()
            .await
            .unwrap();
        let after = crate::test_support::results::query_results_by_name(
            &core,
            "query",
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(output_generation(&core).await, generation);
        assert_eq!(after.config_hash, before.config_hash);
        assert_eq!(after.as_of_sequence, 2);
        assert_eq!(after.len(), 2);
        assert_eq!(
            core.graph_control()
                .unwrap()
                .component_handle_by_name(
                    &drasi_core_types::ComponentName::try_new("query")
                        .expect("fixture component name")
                )
                .unwrap()
                .generation(),
            node_generation
        );
        insert_person(&core, &component_id_by_name(&core, "source"), "3", "Carol").await;
        let result = next_input(&mut output).await;
        assert_eq!(
            QueryChangeCodec::query_sequence(&result.envelope).unwrap(),
            3
        );
        assert_eq!(added_rows(&result), [serde_json::json!({"name": "Carol"})]);
        core.shutdown().await.result.unwrap();
    })
    .await
    .expect("clean restart must preserve query state and keep delivering results");
}

async fn query_component_ownership() {
    let query = |id| {
        crate::builder::QueryConfigBuilder::cypher(id)
            .query("MATCH (n:Person) RETURN n.name AS name")
            .with_input_by_name(
                drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
            )
            .enable_bootstrap(false)
            .build()
    };
    let core = builder()
        .with_id("query-ownership")
        .with_graph_source("source")
        .build_with_queries([
            query(
                drasi_core_types::ComponentName::try_new("left").expect("fixture component name"),
            ),
            query(
                drasi_core_types::ComponentName::try_new("right").expect("fixture component name"),
            ),
        ])
        .await
        .unwrap();
    let (left_reaction, mut left_output) = core
        .add_application_reaction("left-output", &["left"], true)
        .await
        .unwrap();
    let (right_reaction, mut right_output) = core
        .add_application_reaction("right-output", &["right"], true)
        .await
        .unwrap();
    core.start().await.unwrap();
    for id in ["source", "left", "right", "left-output", "right-output"] {
        let name = crate::ComponentName::try_new(id).expect("fixture component name");
        core.graph_control()
            .unwrap()
            .component_handle_by_name(&name)
            .unwrap()
            .wait_started()
            .await
            .unwrap();
    }
    let root = core.graph_control().unwrap();
    let root_id = root.desired_snapshot().id.clone();
    let left = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("left").expect("fixture component name"),
        )
        .unwrap();
    let right = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("right").expect("fixture component name"),
        )
        .unwrap();
    let right_graph = core.inspect_graph().unwrap();
    let before = right_graph.snapshot();
    let right_members =
        crate::graph::runtime::graph_query::query_members(&root.registry_snapshot(), right.id());
    let right_resources = before
        .desired
        .select(GraphSelection::Exact(
            right_members.keys().cloned().collect(),
        ))
        .unwrap()
        .resources;
    let inventory = core.inspect_inventory().await.unwrap();
    assert_eq!(
        inventory
            .scopes
            .values()
            .filter(|scope| scope.owner.is_none())
            .count(),
        1
    );
    assert_eq!(inventory.scopes.len(), 1);
    for id in ["left", "right"] {
        let name = crate::ComponentName::try_new(id).expect("fixture component name");
        let node = core
            .graph_control()
            .unwrap()
            .component_handle_by_name(&name)
            .unwrap()
            .id()
            .clone();
        let scope = &inventory.scopes[&GraphScope::root(root_id.clone())];
        assert!(scope.owner.is_none());
        assert!(scope
            .topology
            .nodes
            .contains_key(&GraphEntityId::Component(node.clone())));
        assert_eq!(scope.topology.graph_id, root_id);
        assert_eq!(
            root.desired_snapshot().specifications[&node].role,
            ComponentRole::ContinuousModel
        );
    }

    insert_person(
        &core,
        &component_id_by_name(&core, "source"),
        "one",
        "Alice",
    )
    .await;
    for output in [&mut left_output, &mut right_output] {
        let result = next_input(output).await;
        assert_eq!(
            QueryChangeCodec::query_sequence(&result.envelope).unwrap(),
            1
        );
        assert_eq!(added_rows(&result), [serde_json::json!({"name": "Alice"})]);
    }
    let right_reaction_generation = right_reaction.generation();
    core.remove_settled("left-output").await.unwrap();
    core.remove_settled("left").await.unwrap();
    assert!(left.observed().is_err());
    assert!(left_reaction.observed().is_err());
    let inventory = core.inspect_inventory().await.unwrap();
    assert_eq!(inventory.scopes.len(), 1);
    assert!(!inventory.scopes[&GraphScope::root(root_id.clone())]
        .topology
        .nodes
        .contains_key(&GraphEntityId::Component(left.id().clone())));
    assert_eq!(
        right.generation(),
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("right").expect("fixture component name")
            )
            .unwrap()
            .generation()
    );
    assert_eq!(right_reaction.generation(), right_reaction_generation);
    assert!(right_reaction.observed().unwrap().started);

    insert_person(&core, &component_id_by_name(&core, "source"), "two", "Bob").await;
    let result = next_input(&mut right_output).await;
    assert_eq!(
        &QueryChangeCodec::metadata(&result.envelope)
            .unwrap()
            .query_id,
        right.id()
    );
    assert_eq!(
        QueryChangeCodec::query_sequence(&result.envelope).unwrap(),
        2
    );
    assert_eq!(added_rows(&result), [serde_json::json!({"name": "Bob"})]);
    let after = right_graph.snapshot();
    assert_eq!(after.desired.id, before.desired.id);
    assert!(after.desired.revision > before.desired.revision);
    assert_eq!(after.observed.run_epoch, before.observed.run_epoch);
    for (id, generation) in &right_members {
        assert_eq!(after.observed.components[id].generation, *generation);
    }
    for resource in &right_resources {
        assert_eq!(
            after.observed.resources[&resource.id].generation,
            before.observed.resources[&resource.id].generation
        );
    }

    core.declare_query(query(
        drasi_core_types::ComponentName::try_new("left").expect("fixture component name"),
    ))
    .await
    .unwrap();
    let replacement = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("left").expect("fixture component name"),
        )
        .unwrap();
    replacement.wait_started().await.unwrap();
    assert_ne!(replacement.id(), left.id());
    assert!(left.observed().is_err());
    let (_, mut replaced_output) = core
        .add_application_reaction("left-replacement-output", &["left"], true)
        .await
        .unwrap();
    core.graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("left-replacement-output")
                .expect("fixture component name"),
        )
        .unwrap()
        .wait_started()
        .await
        .unwrap();
    insert_person(
        &core,
        &component_id_by_name(&core, "source"),
        "three",
        "Carol",
    )
    .await;
    for (output, sequence) in [(&mut replaced_output, 1), (&mut right_output, 3)] {
        let result = next_input(output).await;
        assert_eq!(
            QueryChangeCodec::query_sequence(&result.envelope).unwrap(),
            sequence
        );
        assert_eq!(added_rows(&result), [serde_json::json!({"name": "Carol"})]);
    }
    let inventory = core.inspect_inventory().await.unwrap();
    assert_eq!(inventory.scopes.len(), 1);
    assert_eq!(
        inventory
            .scopes
            .values()
            .filter(|scope| scope.owner.is_none())
            .count(),
        1
    );
    let left_scope = &inventory.scopes[&GraphScope::root(root_id.clone())];
    assert!(left_scope.owner.is_none());
    assert_eq!(
        root.observed().components[replacement.id()].generation,
        replacement.generation()
    );
    assert_eq!(core.graph_control().unwrap().desired_snapshot().id, root_id);
    assert_eq!(right_reaction.generation(), right_reaction_generation);
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn query_component_ownership_and_sibling_progress_on_current_thread() {
    tokio::time::timeout(Duration::from_secs(15), query_component_ownership())
        .await
        .expect("query lifecycle must not stall unrelated query execution");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn query_component_ownership_and_sibling_progress_on_multiple_threads() {
    tokio::time::timeout(Duration::from_secs(15), query_component_ownership())
        .await
        .expect("query lifecycle must not stall unrelated query execution");
}

async fn many_queries_share_one_graph() {
    for count in [1, 8, 32] {
        tokio::time::timeout(Duration::from_secs(15), async {
            let core = builder()
                .with_graph_source("shared-input")
                .build()
                .await
                .unwrap();
            for index in 0..count {
                let mut query = config(
                    drasi_core_types::ComponentName::try_new(format!("query-{index}"))
                        .expect("fixture component name"),
                    Some(
                        drasi_core_types::ComponentName::try_new("shared-input")
                            .expect("fixture component name"),
                    ),
                );
                query.auto_start = true;
                core.declare_query(query).await.unwrap();
            }
            let source_id = core
                .graph_control()
                .unwrap()
                .component_handle_by_name(
                    &drasi_core_types::ComponentName::try_new("shared-input")
                        .expect("fixture component name"),
                )
                .unwrap()
                .id()
                .clone();
            let started = std::time::Instant::now();
            core.start().await.unwrap();
            let mut receivers = Vec::new();
            for index in 0..count {
                let name = crate::ComponentName::try_new(format!("query-{index}"))
                    .expect("fixture component name");
                let handle = core
                    .graph_control()
                    .unwrap()
                    .component_handle_by_name(&name)
                    .unwrap();
                handle.wait_started().await.unwrap();
                let (output, receiver) = core
                    .add_application_reaction(&format!("output-{index}"), &[name.as_str()], true)
                    .await
                    .unwrap();
                output.wait_started().await.unwrap();
                receivers.push((handle.id().clone(), receiver));
            }
            let startup = started.elapsed();
            let processing = std::time::Instant::now();
            for sequence in 1..=32 {
                insert_person(
                    &core,
                    &source_id,
                    &format!("person-{sequence}"),
                    &format!("name-{sequence}"),
                )
                .await;
            }
            for (id, mut receiver) in receivers {
                for sequence in 1..=32 {
                    let input = receiver.recv().await.unwrap();
                    let result = QueryChangeCodec::to_query_result(&input.envelope).unwrap();
                    assert_eq!(result.query_id, id);
                    assert_eq!(result.sequence, sequence);
                    assert!(matches!(&result.results[..],
                        [crate::channels::ResultDiff::Add { data, .. }]
                        if data == &serde_json::json!({ "name": format!("name-{sequence}") })));
                }
            }
            let processing = processing.elapsed();
            let inventory = core.inspect_inventory().await.unwrap();
            assert_eq!(inventory.scopes.len(), 1);
            assert_eq!(
                core.components(crate::status::ComponentFilter::role(
                    crate::ComponentRole::ContinuousModel
                ))
                .await
                .unwrap()
                .len(),
                count
            );
            tracing::info!(
                queries = count,
                events_per_query = 32,
                ?startup,
                ?processing,
                "main-graph query fanout qualification"
            );
            core.shutdown().await.result.unwrap();
        })
        .await
        .expect("main-graph query fanout exceeded its responsiveness budget");
    }
}

#[tokio::test]
async fn many_queries_share_one_graph_current_thread() {
    many_queries_share_one_graph().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_queries_share_one_graph_multi_thread() {
    many_queries_share_one_graph().await;
}

#[tokio::test]
async fn direct_and_factory_additions_preserve_one_root_and_existing_query_components() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let core = builder()
            .with_allow_external_component_ids(true)
            .build_with_queries([config(
                drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
                None,
            )])
            .await
            .unwrap();
        let query = core
            .graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            )
            .unwrap();
        query.wait_created().await.unwrap();
        let root = core.graph_control().unwrap();
        let root_id = root.desired_snapshot().id.clone();
        let query_graph = core.inspect_graph().unwrap();
        let before = query_graph.snapshot();
        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let factory = Arc::new(PluginServiceFactory {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(
                    "test.service/root-membership",
                    "1",
                )
                .unwrap(),
                role: ComponentRole::Service,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::new(),
                    allow_additional: false,
                },
                dependencies: BTreeMap::new(),
            },
            starts: starts.clone(),
            stops: stops.clone(),
            state_stores: Vec::new(),
        });
        for (name, id) in [("before-start", 1), ("after-start", 2)] {
            let descriptor =
                ComponentDescriptor::try_new(crate::test_fixtures::component_id(id), vec![])
                    .unwrap();
            let addition = if name == "before-start" {
                ComponentAddition::new(
                    ComponentName::try_new(name).unwrap(),
                    ConstructedComponent::service(Box::new(PluginService {
                        descriptor,
                        starts: starts.clone(),
                        stops: stops.clone(),
                    })),
                )
            } else {
                ComponentAddition::from_specification(
                    ComponentName::try_new(name).unwrap(),
                    ComponentSpecification {
                        descriptor,
                        role: ComponentRole::Service,
                        completion: None,
                        implementation: factory.descriptor().implementation.clone(),
                        configuration_version: 1,
                        configuration: BTreeMap::new(),
                        dependencies: BTreeMap::new(),
                    },
                    factory.clone(),
                )
            };
            let handle = core.add_addition(addition).await.unwrap();
            handle.wait_created().await.unwrap();
            if name == "before-start" {
                assert_eq!(starts.load(Ordering::Acquire), 0);
                core.start().await.unwrap();
            }
            handle.wait_started().await.unwrap();
            assert_eq!(
                root.desired_snapshot()
                    .nodes
                    .iter()
                    .filter(|node| node.descriptor.id() == handle.id())
                    .count(),
                1
            );
        }
        assert_eq!(starts.load(Ordering::Acquire), 2);
        let duplicate = core
            .declare_query(config(
                drasi_core_types::ComponentName::try_new("before-start")
                    .expect("fixture component name"),
                None,
            ))
            .await;
        assert!(
            duplicate.is_err(),
            "component identity must not depend on its type"
        );
        assert_eq!(root.desired_snapshot().id, root_id);
        assert_eq!(
            query.generation(),
            core.graph_control()
                .unwrap()
                .component_handle_by_name(
                    &drasi_core_types::ComponentName::try_new("query")
                        .expect("fixture component name")
                )
                .unwrap()
                .generation()
        );
        let after = query_graph.snapshot();
        assert_eq!(after.desired.id, before.desired.id);
        assert!(after.desired.revision > before.desired.revision);
        for (id, node) in &before.observed.components {
            assert_eq!(after.observed.components[id].generation, node.generation);
        }
        let inventory = core.inspect_inventory().await.unwrap();
        assert_eq!(inventory.scopes.len(), 1);
        assert_eq!(
            inventory
                .scopes
                .values()
                .filter(|scope| scope.owner.is_none())
                .count(),
            1
        );
        core.shutdown().await.result.unwrap();
        assert_eq!(stops.load(Ordering::Acquire), 2);
    })
    .await
    .expect("root additions and cleanup must complete");
}

#[tokio::test]
async fn start_components_starts_auto_start_sources() {
    let core = source_core("auto-src", true).await;
    let mut events = core.component_graph().subscribe().unwrap();
    core.start().await.unwrap();
    crate::test_fixtures::wait_for_component_status_by_name(
        &mut events,
        &core.component_graph(),
        &crate::ComponentName::try_new("auto-src").expect("fixture component name"),
        ComponentStatus::Running,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        core.component("auto-src").await.unwrap().state,
        crate::graph::LifecycleState::Running
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn start_components_skips_non_auto_start() {
    let core = source_core("manual-src", false).await;
    core.start().await.unwrap();
    assert_eq!(
        core.component("manual-src").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn stop_all_components_stops_running() {
    let core = source_core("stop-src", true).await;
    let mut events = core.component_graph().subscribe().unwrap();
    core.start().await.unwrap();
    crate::test_fixtures::wait_for_component_status_by_name(
        &mut events,
        &core.component_graph(),
        &crate::ComponentName::try_new("stop-src").expect("fixture component name"),
        ComponentStatus::Running,
        Duration::from_secs(5),
    )
    .await;
    core.stop().await.unwrap();
    crate::test_fixtures::wait_for_component_status_by_name(
        &mut events,
        &core.component_graph(),
        &crate::ComponentName::try_new("stop-src").expect("fixture component name"),
        ComponentStatus::Stopped,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        core.component("stop-src").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn incomplete_instance_stop_is_retried_until_every_component_stops() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    let core = builder()
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    let view = core.component_graph();
    core.start().await.unwrap();
    core.start_component("source").await.unwrap();
    core.graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .unwrap()
        .wait_started()
        .await
        .unwrap();

    control.fail_stop.store(true, Ordering::Release);
    core.stop()
        .await
        .expect_err("the source's stop failure is reported");
    assert!(!core.status().await.is_ok_and(|status| status.running));
    assert_instance_snapshot_status(&core, &view, ComponentStatus::Stopped).await;
    assert!(matches!(
        core.start().await,
        Err(crate::DrasiError::InvalidState { .. })
    ));

    control.fail_stop.store(false, Ordering::Release);
    core.stop()
        .await
        .expect("an incomplete stop is retried rather than reported as already stopped");
    assert_eq!(control.stops.load(Ordering::Acquire), 2);
    assert_instance_snapshot_status(&core, &view, ComponentStatus::Stopped).await;
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    assert!(
        matches!(
            core.stop().await,
            Err(crate::DrasiError::InvalidState { .. })
        ),
        "a completed stop is not repeated"
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn stop_all_components_handles_already_stopped() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("idle-src").expect("fixture component name"),
    );
    let core = builder()
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    core.stop().await.unwrap();
    assert_eq!(control.starts.load(Ordering::Acquire), 0);
    assert_eq!(
        core.component("idle-src").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn load_configuration_creates_queries_from_config() {
    let core = builder()
        .with_graph_source("cfg-src")
        .build_with_queries([config(
            drasi_core_types::ComponentName::try_new("cfg-query").expect("fixture component name"),
            Some(
                drasi_core_types::ComponentName::try_new("cfg-src")
                    .expect("fixture component name"),
            ),
        )])
        .await
        .unwrap();
    let queries = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel,
        ))
        .await
        .unwrap();
    assert_eq!(queries.len(), 1);
    assert_eq!(
        queries[0].id,
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &crate::ComponentName::try_new("cfg-query").expect("fixture component name")
            )
            .unwrap()
            .id()
            .clone()
    );
    assert_eq!(queries[0].name, "cfg-query");
    assert_eq!(queries[0].state, crate::graph::LifecycleState::Stopped);
    core.graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("cfg-query").expect("fixture component name"),
        )
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_start_component_success() {
    let core = source_core("source", false).await;
    let mut events = core.component_graph().subscribe().unwrap();
    core.start_component("source").await.unwrap();
    crate::test_fixtures::wait_for_component_status_by_name(
        &mut events,
        &core.component_graph(),
        &crate::ComponentName::try_new("source").expect("fixture component name"),
        ComponentStatus::Starting,
        Duration::from_secs(5),
    )
    .await;
    core.graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .unwrap()
        .wait_started()
        .await
        .unwrap();
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Running
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_start_component_failure_reverts_to_error() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.fail_starts.store(1, Ordering::Release);
    let core = builder()
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    assert!(core.start_component("source").await.is_err());
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Failed
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_stop_component_success() {
    let core = source_core("source", false).await;
    core.start_component("source").await.unwrap();
    core.graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .unwrap()
        .wait_started()
        .await
        .unwrap();
    let mut events = core.component_graph().subscribe().unwrap();
    core.stop_component("source").await.unwrap();
    crate::test_fixtures::wait_for_component_status_by_name(
        &mut events,
        &core.component_graph(),
        &crate::ComponentName::try_new("source").expect("fixture component name"),
        ComponentStatus::Stopping,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_stop_component_failure_reverts_to_error() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    let core = builder()
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    core.start_component("source").await.unwrap();
    core.graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .unwrap()
        .wait_started()
        .await
        .unwrap();
    control.fail_stop.store(true, Ordering::Release);
    assert!(core.stop_component("source").await.is_err());
    // A stop that fails stays in Stopping with the failure on record.
    let source = core.component("source").await.unwrap();
    assert_eq!(source.state, crate::graph::LifecycleState::Stopping);
    assert!(source.failure.is_some());
    control.fail_stop.store(false, Ordering::Release);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_get_component_status_found() {
    let core = source_core("source", false).await;
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_get_component_status_not_found() {
    let core = builder().build().await.unwrap();
    assert!(matches!(
        core.component("missing").await.map(|c| c.state),
        Err(crate::DrasiError::NotFound { .. })
    ));
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_list_components() {
    let core = builder()
        .with_component_fixture(graph_source_fixture("s1", true))
        .with_component_fixture(graph_source_fixture("s2", true))
        .build()
        .await
        .unwrap();
    let sources = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::Source,
        ))
        .await
        .unwrap();
    assert_eq!(sources.len(), 2);
    core.shutdown().await.result.unwrap();
}
