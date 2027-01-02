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

#[tokio::test]
async fn instance_start_does_not_activate_a_failed_manual_query() {
    let scripts = Scripts::new();
    scripts
        .script("manual")
        .fail_next(Hook::Initialize, scripted::failure("not a valid query"));
    let core = scripted::builder(&scripts).build().await.unwrap();
    let handle = scripted::add_model(&core, "manual", &[], false)
        .await
        .unwrap();
    assert!(handle.wait_created().await.is_err());
    // It is not to run. The start names it all the same: it leaves it failed.
    let started = core.start().await;
    assert!(
        matches!(&started, Err(crate::DrasiError::PartialStart { failed, .. }) if *failed == ["manual"]),
        "{started:?}"
    );
    assert!(core.status().await.expect("status").running);
    let handle = core
        .graph_control()
        .unwrap()
        .component_handle_by_id(handle.id())
        .unwrap();
    assert!(!handle.observed().unwrap().started);
    assert!(handle.observed().unwrap().failure.is_some());
    assert_eq!(
        core.component("manual").await.unwrap().state,
        crate::graph::LifecycleState::CreationFailed
    );
    core.shutdown().await.result.unwrap();
}

async fn is_running(core: &DrasiLib) -> bool {
    core.status().await.expect("status").running
}

#[tokio::test]
async fn the_status_of_the_instance_tracks_start_stop_and_restart() {
    let core = builder().build().await.unwrap();
    assert!(!is_running(&core).await);
    for _ in 0..2 {
        core.start().await.unwrap();
        assert!(is_running(&core).await);
        core.stop().await.unwrap();
        assert!(!is_running(&core).await);
    }
    core.shutdown().await.result.unwrap();
}

#[tokio::test(start_paused = true)]
async fn instance_activation_deadline_is_configurable_and_round_trips() {
    assert!(builder()
        .with_definition_yaml("version: 1\ninstance: {activationTimeoutMs: 0}")
        .build()
        .await
        .is_err());
    let scripts = Scripts::new();
    let control = scripts.script("source");
    let _never = control.hold(Hook::Start);
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
        .with_definition_yaml("version: 1\ninstance: {activationTimeoutMs: 2000}")
        .build()
        .await
        .unwrap();
    assert_eq!(core.settings().activation_timeout_ms, Some(2_000));
    handle(&core, "source").wait_created().await.unwrap();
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
    assert!(control.count(Hook::Stop) > 0);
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
    let scripts = Scripts::new();
    let gate = scripts.script("source").hold(Hook::Start);
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
        .with_definition_yaml(
            "version: 1\ninstance: {startupTimeoutMs: 2000, shutdownTimeoutMs: 3000, constructionTimeoutMs: 4000, resourceConstructionTimeoutMs: 5000, cleanupTimeoutMs: 6000, activationTimeoutMs: 10000}",
        )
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
    gate.release();
    handle(&core, "source").wait_started().await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test(start_paused = true)]
async fn non_startup_lifecycle_lock_wait_has_its_own_unaccepted_outcome() {
    let core = builder()
        .with_definition_yaml("version: 1\ninstance: {shutdownTimeoutMs: 1000}")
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
    let scripts = Scripts::new();
    let control = scripts.script("source");
    let gate = control.hold(Hook::Start);
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
        .with_definition_yaml(
            "version: 1\ninstance: {startupTimeoutMs: 60000, activationTimeoutMs: 60000, shutdownTimeoutMs: 2000}",
        )
        .build()
        .await
        .unwrap();
    let mut starting = Box::pin(core.start());
    tokio::select! {
        entered = gate.entered() => entered.unwrap(),
        result = &mut starting => panic!("startup escaped its gate: {result:?}"),
    }
    let graph = core.graph().await.unwrap();
    assert!(graph.components.iter().any(|it| it.name == "source"));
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
    assert!(control.count(Hook::Stop) > 0);
    if let Some(starting) = starting {
        let error = starting.await.unwrap_err();
        assert!(error
            .downcast_ref::<crate::error::PartialStartError>()
            .is_some());
        assert!(format!("{error:#}").contains("superseded"));
    }
    gate.release();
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
    let scripts = Scripts::new();
    scripts.script("source").panic_next(Hook::Start);
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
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
    assert!(format!("{error:#}").contains("scripted panic of Start on `source`"));
    core.stop().await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stop_total_deadline_retains_cleanup_and_blocks_restart_until_retry() {
    let scripts = Scripts::new();
    let gate = scripts.script("source").hold(Hook::Stop);
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
        .with_definition_yaml(
            "version: 1\ninstance: {shutdownTimeoutMs: 1000, cleanupTimeoutMs: 30000}",
        )
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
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
    gate.release();
    core.stop().await.unwrap();
    core.start().await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test(start_paused = true)]
async fn shutdown_outcome_total_deadline_retains_the_driver_for_a_later_join() {
    let scripts = Scripts::new();
    let gate = scripts.script("source").hold(Hook::Stop);
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
        .with_definition_yaml(
            "version: 1\ninstance: {shutdownTimeoutMs: 1000, cleanupTimeoutMs: 30000}",
        )
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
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
    gate.release();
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
    let scripts = Scripts::new();
    let calls = scripts.script("source");
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    let source = handle(&core, "source");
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
    assert_eq!(calls.count(Hook::Stop), 1);
    assert!(!core.status().await.is_ok_and(|status| status.running));
    core.shutdown().await.result.unwrap();
    assert_eq!(calls.count(Hook::Stop), 1);
}

#[tokio::test(start_paused = true)]
async fn component_handle_stop_deadline_retains_its_active_operation() {
    let scripts = Scripts::new();
    let gate = scripts.script("source").hold(Hook::Stop);
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
        .with_definition_yaml(
            "version: 1\ninstance: {shutdownTimeoutMs: 1000, cleanupTimeoutMs: 30000}",
        )
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    let handle = handle(&core, "source");
    let began = tokio::time::Instant::now();
    match handle.stop().await.unwrap_err() {
        GraphError::LifecycleTimeout(timeout) => {
            assert!(timeout.accepted);
            assert!(timeout.owner.ends_with(&format!("/{}", handle.id())));
        }
        error => panic!("expected component timeout: {error:#}"),
    }
    assert_eq!(began.elapsed(), Duration::from_secs(1));
    gate.release();
    handle.stop().await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn partial_start_reports_source_and_query_failures_and_remains_stoppable() {
    for (failing, hook) in [("source", Hook::Start), ("query", Hook::Initialize)] {
        let scripts = Scripts::new();
        scripts
            .script(failing)
            .fail_next(hook, scripted::failure("injected failure"));
        let core = scripted::builder(&scripts)
            .with_source("source", scripted::source(true))
            .build()
            .await
            .unwrap();
        let query = scripted::add_model(&core, "query", &["source"], true)
            .await
            .unwrap();
        if failing != "source" {
            // The start of the instance builds a failed component again.
            scripts
                .script(failing)
                .fail_next(hook, scripted::failure("injected failure"));
            tokio::time::timeout(Duration::from_secs(5), query.wait_created())
                .await
                .expect("invalid query construction must settle")
                .expect_err("invalid query construction must fail");
        }
        let error = tokio::time::timeout(Duration::from_secs(5), core.start())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "startup did not settle for failing={failing}: {:?}",
                    query.observed()
                )
            })
            .expect_err("requested startup failure must be returned");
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
        assert!(is_running(&core).await);
        core.stop().await.unwrap();
        assert!(!core.status().await.is_ok_and(|status| status.running));
        assert!(!is_running(&core).await);
        core.shutdown().await.result.unwrap();
    }
}

#[tokio::test]
async fn instance_start_reports_an_already_failed_source_without_retrying_under_its_lock() {
    let scripts = Scripts::new();
    let control = scripts.script("source");
    control.fail_next(
        Hook::Initialize,
        scripted::failure("injected initialization failure"),
    );
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
        .build()
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        handle(&core, "source").wait_created(),
    )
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
    assert_eq!(control.count(Hook::Initialize), 1);
    assert_eq!(control.count(Hook::Start), 0);
    assert!(core.status().await.expect("status").running);
    core.stop().await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn adding_an_auto_start_query_during_instance_start_waits_for_the_lifecycle_boundary() {
    let scripts = Scripts::new();
    let gate = scripts.script("source").hold(Hook::Start);
    // The held Source only blocks startup; the query reads the other source.
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(true))
        .with_source("input", scripted::source(true))
        .build()
        .await
        .unwrap();
    let starting = core.start();
    tokio::pin!(starting);
    tokio::select! {
        entered = gate.entered() => entered.unwrap(),
        result = &mut starting => panic!("startup finished before its held source: {result:?}"),
    }
    let adding = scripted::add_model(&core, "query", &["input"], true);
    tokio::pin!(adding);
    assert!(futures::poll!(&mut adding).is_pending());
    assert!(core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel
        ))
        .await
        .unwrap()
        .is_empty());
    gate.release();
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

async fn source_core(id: &str, auto_start: bool) -> DrasiLib {
    scripted::builder(&Scripts::new())
        .with_source(id, scripted::source(auto_start))
        .build()
        .await
        .unwrap()
}

#[tokio::test]
async fn empty_instance_accepts_node_first_additions_without_placeholder() {
    let core = scripted::builder(&Scripts::new()).build().await.unwrap();
    let control = core.graph_control().unwrap();
    assert!(control.desired_snapshot().nodes.is_empty());
    assert!(control.observed().components.is_empty());

    let source = scripted::add_source(&core, "first-source", true)
        .await
        .unwrap();
    source.wait_created().await.unwrap();
    assert_eq!(control.desired_snapshot().nodes.len(), 1);
    assert_eq!(handle(&core, "first-source").id(), source.id());
    core.start().await.unwrap();
    source.wait_started().await.unwrap();
    core.stop().await.unwrap();
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn default_builder_supports_empty_add_remove_readd_without_placeholder() {
    let core = scripted::builder(&Scripts::new()).build().await.unwrap();
    let control = core.graph_control().unwrap();
    let desired = control.desired_snapshot();
    assert!(desired.nodes.is_empty());
    for role in [
        crate::ComponentRole::Source,
        crate::ComponentRole::ContinuousModel,
        crate::ComponentRole::Reaction,
    ] {
        assert!(core
            .components(crate::status::ComponentFilter::role(role))
            .await
            .unwrap()
            .is_empty());
    }
    core.start().await.unwrap();
    assert!(control.desired_snapshot().nodes.is_empty());
    assert!(control.observed().components.is_empty());

    let first = scripted::add_source(&core, "user-source", true)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), first.wait_started())
        .await
        .expect("empty controller must accept and activate its first addition")
        .unwrap();
    core.remove_settled("user-source").await.unwrap();
    assert!(control.desired_snapshot().nodes.is_empty());
    assert!(control.observed().components.is_empty());
    assert!(first.observed().is_err());

    core.stop().await.unwrap();
    core.start().await.unwrap();
    let replacement = scripted::add_source(&core, "user-source", true)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), replacement.wait_started())
        .await
        .expect("controller must stay available after its last component is removed")
        .unwrap();
    assert_eq!(
        core.component("user-source").await.unwrap().state,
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
async fn direct_and_defined_additions_preserve_one_root_and_existing_query_components() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let scripts = Scripts::new();
        let core = scripted::builder(&scripts)
            .with_continuous_model("query", scripted::model(&[], false))
            .build()
            .await
            .unwrap();
        let query = handle(&core, "query");
        query.wait_created().await.unwrap();
        let root = core.graph_control().unwrap();
        let root_id = root.desired_snapshot().id.clone();
        let query_graph = core.graph_control().unwrap().inspector();
        let before = query_graph.snapshot();
        let calls = ["before-start", "after-start"].map(|name| scripts.script(name));
        let counted = |hook| calls.iter().map(|calls| calls.count(hook)).sum::<usize>();
        for name in ["before-start", "after-start"] {
            let handle = scripted::add_source(&core, name, true).await.unwrap();
            handle.wait_created().await.unwrap();
            if name == "before-start" {
                assert_eq!(counted(Hook::Start), 0);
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
        assert_eq!(counted(Hook::Start), 2);
        let duplicate = scripted::add_model(&core, "before-start", &[], false).await;
        assert!(
            duplicate.is_err(),
            "component identity must not depend on its type"
        );
        assert_eq!(root.desired_snapshot().id, root_id);
        assert_eq!(query.generation(), handle(&core, "query").generation());
        let after = query_graph.snapshot();
        assert_eq!(after.desired.id, before.desired.id);
        assert!(after.desired.revision > before.desired.revision);
        for (id, node) in &before.observed.components {
            assert_eq!(after.observed.components[id].generation, node.generation);
        }
        assert_eq!(query_graph.topology().graph_id, root_id);
        core.shutdown().await.result.unwrap();
        assert_eq!(counted(Hook::Stop), 2);
    })
    .await
    .expect("root additions and cleanup must complete");
}

#[tokio::test]
async fn incomplete_instance_stop_is_retried_until_every_component_stops() {
    let scripts = Scripts::new();
    let control = scripts.script("source");
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(false))
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    core.start_component("source").await.unwrap();
    handle(&core, "source").wait_started().await.unwrap();

    control.fail_next(Hook::Stop, scripted::failure("injected stop failure"));
    core.stop()
        .await
        .expect_err("the source's stop failure is reported");
    assert!(!core.status().await.is_ok_and(|status| status.running));
    assert!(!is_running(&core).await);
    assert!(matches!(
        core.start().await,
        Err(crate::DrasiError::InvalidState { .. })
    ));

    core.stop()
        .await
        .expect("an incomplete stop is retried rather than reported as already stopped");
    assert_eq!(control.count(Hook::Stop), 2);
    assert!(!is_running(&core).await);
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
async fn stop_all_components_handles_already_stopped() {
    let scripts = Scripts::new();
    let core = scripted::builder(&scripts)
        .with_source("idle-src", scripted::source(false))
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    core.stop().await.unwrap();
    assert_eq!(scripts.script("idle-src").count(Hook::Start), 0);
    assert_eq!(
        core.component("idle-src").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn load_configuration_creates_queries_from_config() {
    let core = scripted::builder(&Scripts::new())
        .with_source("cfg-src", scripted::source(true))
        .with_continuous_model("cfg-query", scripted::model(&["cfg-src"], false))
        .build()
        .await
        .unwrap();
    handle(&core, "cfg-query").wait_created().await.unwrap();
    let queries = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel,
        ))
        .await
        .unwrap();
    assert_eq!(queries.len(), 1);
    assert_eq!(&queries[0].id, handle(&core, "cfg-query").id());
    assert_eq!(queries[0].name, "cfg-query");
    assert_eq!(queries[0].state, crate::graph::LifecycleState::Stopped);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_start_component_success() {
    let core = source_core("source", false).await;
    let id = component_id_by_name(&core, "source");
    let before = crate::test_fixtures::publication(&core);
    core.start().await.unwrap();
    core.start_component("source").await.unwrap();
    handle(&core, "source").wait_started().await.unwrap();
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Running
    );
    let states = crate::test_fixtures::states_since(&core, &id, before);
    assert!(states.contains(&Some(crate::graph::LifecycleState::Starting)));
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_stop_component_success() {
    let core = source_core("source", false).await;
    core.start().await.unwrap();
    core.start_component("source").await.unwrap();
    handle(&core, "source").wait_started().await.unwrap();
    let id = component_id_by_name(&core, "source");
    let before = crate::test_fixtures::publication(&core);
    core.stop_component("source").await.unwrap();
    assert_eq!(
        core.component("source").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    let states = crate::test_fixtures::states_since(&core, &id, before);
    assert!(states.contains(&Some(crate::graph::LifecycleState::Stopping)));
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_stop_component_failure_reverts_to_error() {
    let scripts = Scripts::new();
    scripts
        .script("source")
        .fail_next(Hook::Stop, scripted::failure("injected stop failure"));
    let core = scripted::builder(&scripts)
        .with_source("source", scripted::source(false))
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    core.start_component("source").await.unwrap();
    handle(&core, "source").wait_started().await.unwrap();
    assert!(core.stop_component("source").await.is_err());
    // A stop that fails stays in Stopping with the failure on record.
    let source = core.component("source").await.unwrap();
    assert_eq!(source.state, crate::graph::LifecycleState::Stopping);
    assert!(source.failure.is_some());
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
    let core = scripted::builder(&Scripts::new())
        .with_source("s1", scripted::source(true))
        .with_source("s2", scripted::source(true))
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
