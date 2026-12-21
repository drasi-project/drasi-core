// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib as a unit, used as a host such as Drasi Server uses it: the
//! rules U1 to U8 of `lib/spec/drasilib_unit.qnt`, checked through
//! DrasiLib's public API only (the builder, start, stop, shutdown,
//! `apply_definition`, `preview_definition`, the snapshots, the export and
//! the status reads), with scripted components
//! ([`crate::support::scripted`]) in place of plugins.
//!
//! The running example is the source `orders`, the continuous model
//! `big-orders` reading it and the reaction `email` reading the model.

use std::time::Duration;

use drasi_lib::definition::{ExportOptions, GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::LifecycleState;
use drasi_lib::graph::{DisposeReason, StateIntent};
use drasi_lib::management::ApplyOptions;
use drasi_lib::{DrasiError, DrasiLib};

use crate::support::scripted::{
    status, wait_status, Call, Hook, Script, UpdateAnswer, MODEL, REACTION, SOURCE,
};

/// The running example, with each component's `setting` and extra lines
/// for each entry (`autoStart`, inputs).
struct Graph {
    orders: String,
    big_orders: String,
    email: Option<String>,
    audit: bool,
}

impl Default for Graph {
    fn default() -> Self {
        Self {
            orders: String::new(),
            big_orders: "    inputs: [orders]\n".into(),
            email: Some(String::new()),
            audit: false,
        }
    }
}

impl Graph {
    fn yaml(&self) -> String {
        let mut yaml = format!(
            "version: 1\nsources:\n  orders:\n    kind: {SOURCE}\n{}continuousModels:\n  big-orders:\n    kind: {MODEL}\n    bootstrap: none\n{}",
            self.orders, self.big_orders
        );
        if self.email.is_some() || self.audit {
            yaml.push_str("reactions:\n");
        }
        if let Some(email) = &self.email {
            yaml.push_str(&format!(
                "  email:\n    kind: {REACTION}\n    inputs: [big-orders]\n{email}"
            ));
        }
        if self.audit {
            yaml.push_str(&format!(
                "  audit:\n    kind: {REACTION}\n    inputs: [big-orders]\n"
            ));
        }
        yaml
    }

    fn definition(&self) -> GraphDefinition {
        GraphDefinition::from_yaml(&self.yaml()).expect("a definition")
    }
}

const ALL: [&str; 3] = ["orders", "big-orders", "email"];

async fn running(script: &Script, graph: &Graph) -> DrasiLib {
    let core = script
        .builder(&graph.yaml())
        .build()
        .await
        .expect("the instance builds");
    core.start().await.expect("the instance starts");
    for name in ALL {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    core
}

fn revision(core: &DrasiLib) -> u64 {
    core.configuration().expect("the configuration").revision
}

async fn exported(core: &DrasiLib) -> GraphDefinition {
    core.export_definition(ExportOptions::default())
        .await
        .expect("an export")
}

/// Waits until the instance has converged on its current revision.
async fn converged(core: &DrasiLib) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if core
                .reconcile_desired_state()
                .await
                .expect("a status")
                .converged()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the instance converged");
}

fn hooks(calls: &[Call], component: &str) -> Vec<(Hook, u64)> {
    calls
        .iter()
        .filter(|call| call.component == component)
        .map(|call| (call.hook, call.object))
        .collect()
}

fn setting(value: u32) -> String {
    format!("    config: {{setting: {value}}}\n")
}

// ---------------------------------------------------------------------
// U1. The instance.
// ---------------------------------------------------------------------

/// U1: a start starts each component that is to run; each is built,
/// initialized and started once.
#[tokio::test]
async fn u1_start_runs_every_component_that_is_to_run() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    assert!(core.status().await.expect("status").running);
    for name in ALL {
        let object = script.objects_of(name);
        assert_eq!(object.len(), 1, "{name}");
        assert_eq!(
            script.hooks_of(name),
            vec![
                (Hook::Build, object[0]),
                (Hook::Initialize, object[0]),
                (Hook::Start, object[0])
            ],
            "{name}"
        );
    }
    core.shutdown().await.result.expect("shutdown");
}

/// U1: a stop stops every component and keeps the objects; the next start
/// starts the same objects and does not initialize them again.
#[tokio::test]
async fn u1_stop_keeps_the_objects_and_a_second_start_reuses_them() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    core.stop().await.expect("stop");
    assert!(!core.status().await.is_ok_and(|status| status.running));
    for name in ALL {
        wait_status(&core, name, LifecycleState::Stopped).await;
        assert_eq!(script.count(name, Hook::Stop), 1, "{name}");
        assert_eq!(script.count(name, Hook::Dispose), 0, "{name}");
    }
    core.start().await.expect("the second start");
    for name in ALL {
        wait_status(&core, name, LifecycleState::Running).await;
        let object = script.objects_of(name);
        assert_eq!(object.len(), 1, "{name} keeps its object");
        assert_eq!(script.count(name, Hook::Initialize), 1, "{name}");
        let starts: Vec<u64> = script
            .calls_of(name)
            .iter()
            .filter(|call| call.hook == Hook::Start)
            .map(|call| call.object)
            .collect();
        assert_eq!(starts, vec![object[0], object[0]], "{name}");
    }
    core.shutdown().await.result.expect("shutdown");
}

/// U1: a shutdown stops and disposes every object, keeping its state, and
/// a shut-down instance does not run again.
#[tokio::test]
async fn u1_shutdown_disposes_every_object_and_a_later_start_is_refused() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    core.shutdown().await.result.expect("shutdown");
    for name in ALL {
        let calls = script.calls_of(name);
        let stop = calls.iter().position(|call| call.hook == Hook::Stop);
        let dispose = calls.iter().position(|call| call.hook == Hook::Dispose);
        assert!(
            matches!((stop, dispose), (Some(stop), Some(dispose)) if stop < dispose),
            "{name}: {calls:?}"
        );
        assert_eq!(
            calls[dispose.unwrap_or_default()].dispose,
            Some((DisposeReason::Shutdown, StateIntent::Preserve)),
            "{name}"
        );
    }
    assert!(core.start().await.is_err(), "a start after shutdown");
    assert!(
        matches!(core.status().await, Err(DrasiError::ShutDown)),
        "a shut-down instance does not run"
    );
}

/// U1: a start that leaves a component failed returns an error carrying
/// `PartialStartError` that names the component; the others run.
#[tokio::test]
async fn u1_a_start_that_leaves_a_component_failed_is_a_partial_start() {
    let script = Script::default();
    script.next(
        "email",
        Hook::Start,
        crate::support::scripted::Outcome::FailTerminal,
    );
    let core = script
        .builder(&Graph::default().yaml())
        .build()
        .await
        .expect("build");
    let error = core.start().await.expect_err("a partial start");
    assert!(
        error
            .downcast_ref::<drasi_lib::error::PartialStartError>()
            .is_some(),
        "{error:#}"
    );
    let email = core.component("email").await.expect("email");
    let message = format!("{error:#}");
    assert!(
        message.contains("email") || message.contains(email.id.as_str()),
        "the error names email: {message}"
    );
    assert!(core.status().await.expect("status").running);
    wait_status(&core, "email", LifecycleState::Failed).await;
    for name in ["orders", "big-orders"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    core.shutdown().await.result.expect("shutdown");
}

/// U1, U2: a component that waits for an absent producer is a wait, not an
/// error: the start succeeds and the component is not failed.
#[tokio::test]
async fn u1_a_component_waiting_for_an_absent_producer_is_a_wait() {
    let script = Script::default();
    let graph = Graph {
        orders: "    autoStart: false\n".into(),
        big_orders: "    inputs: [{from: orders, policy: {activation: requiresRunning}}]\n".into(),
        ..Graph::default()
    };
    let core = script.builder(&graph.yaml()).build().await.expect("build");
    core.start().await.expect("a wait is not a start error");
    converged(&core).await;
    assert_eq!(script.count("orders", Hook::Start), 0);
    assert_eq!(script.count("big-orders", Hook::Start), 0);
    let (big_orders, _) = status(&core, "big-orders").await.expect("big-orders");
    assert!(
        !matches!(
            big_orders,
            LifecycleState::Failed | LifecycleState::CreationFailed | LifecycleState::Running
        ),
        "{big_orders:?}"
    );
    core.shutdown().await.result.expect("shutdown");
}

/// U1, U2: a component whose producer is not in the graph at all is a
/// wait, not an error (`graph_topology.qnt`, T2): the definition is
/// accepted, the start succeeds, and the component is built and Blocked.
#[tokio::test]
async fn u1_a_component_reading_a_producer_not_in_the_graph_is_a_wait() {
    let script = Script::default();
    let core = script
        .builder(&format!(
            "version: 1\ncontinuousModels:\n  big-orders:\n    kind: {MODEL}\n    bootstrap: none\n    inputs: [orders]\n"
        ))
        .build()
        .await
        .expect("an absent producer is not a fault");
    core.start().await.expect("a wait is not a start error");
    // The instance does not converge while a component waits; it settles.
    tokio::time::timeout(Duration::from_secs(20), core.settled(revision(&core)))
        .await
        .expect("the change settled")
        .expect("settled");
    wait_status(&core, "big-orders", LifecycleState::Blocked).await;
    assert_eq!(script.count("big-orders", Hook::Build), 1);
    assert_eq!(script.count("big-orders", Hook::Start), 0);
    core.shutdown().await.result.expect("shutdown");
}

/// U1: a component that is not to run (`autoStart: false`) is not started
/// by the instance's start.
#[tokio::test]
async fn u1_a_component_with_auto_start_off_is_not_started() {
    let script = Script::default();
    let graph = Graph {
        email: Some("    autoStart: false\n".into()),
        ..Graph::default()
    };
    let core = script.builder(&graph.yaml()).build().await.expect("build");
    core.start().await.expect("start");
    for name in ["orders", "big-orders"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    converged(&core).await;
    assert_eq!(script.count("email", Hook::Start), 0);
    let (email, _) = status(&core, "email").await.expect("email");
    assert_ne!(email, LifecycleState::Running);
    core.shutdown().await.result.expect("shutdown");
}

// ---------------------------------------------------------------------
// U2. A change.
// ---------------------------------------------------------------------

/// U2: a definition with a fault of its own is refused whole: no revision,
/// no change to the configuration and no new object.
#[tokio::test]
async fn u2_a_definition_with_a_fault_is_refused_whole() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    let before = revision(&core);
    let export = exported(&core).await;
    let mark = script.mark();
    // It adds `audit` and gives `big-orders` an input to a port its kind
    // does not have.
    let faulty = Graph {
        big_orders: "    inputs: [{from: orders, toPort: nowhere}]\n".into(),
        audit: true,
        ..Graph::default()
    };
    assert!(core.apply(faulty.definition()).await.is_err());
    assert_eq!(revision(&core), before);
    assert_eq!(exported(&core).await, export);
    converged(&core).await;
    assert!(
        script.calls_since(mark).is_empty(),
        "{:?}",
        script.calls_since(mark)
    );
    core.shutdown().await.result.expect("shutdown");
}

/// U2: a request that is sent twice is accepted one time.
#[tokio::test]
async fn u2_the_same_request_id_twice_is_accepted_once() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    let before = revision(&core);
    let with_audit = Graph {
        audit: true,
        ..Graph::default()
    };
    let options = || ApplyOptions {
        request_id: Some("add-audit".into()),
        ..ApplyOptions::default()
    };
    let first = core
        .apply(with_audit.definition())
        .options(options())
        .await
        .expect("the first request");
    let second = core
        .apply(with_audit.definition())
        .options(options())
        .await
        .expect("the replayed request");
    assert_eq!(first, second);
    assert_eq!(revision(&core), before + 1);
    wait_status(&core, "audit", LifecycleState::Running).await;
    converged(&core).await;
    assert_eq!(script.objects_of("audit").len(), 1);
    core.shutdown().await.result.expect("shutdown");
}

/// U2: a definition that changes nothing gets no revision.
#[tokio::test]
async fn u2_an_identical_definition_gets_no_revision() {
    let script = Script::default();
    let graph = Graph::default();
    let core = running(&script, &graph).await;
    let before = revision(&core);
    let mark = script.mark();
    let outcome = core.apply(graph.definition()).await.expect("accepted");
    assert!(outcome.change.operations.is_empty(), "{:?}", outcome.change);
    assert_eq!(outcome.receipt.revision, before);
    assert_eq!(revision(&core), before);
    converged(&core).await;
    assert!(script.calls_since(mark).is_empty());
    core.shutdown().await.result.expect("shutdown");
}

/// U2: a request for a revision that the configuration has left is
/// refused and stores nothing.
#[tokio::test]
async fn u2_a_wrong_expected_revision_is_refused() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    let before = revision(&core);
    let with_audit = Graph {
        audit: true,
        ..Graph::default()
    };
    for wrong in [before + 1, before.saturating_sub(1)] {
        if wrong == before {
            continue;
        }
        let refused = core
            .apply(with_audit.definition())
            .options(ApplyOptions {
                expected_revision: Some(wrong),
                ..ApplyOptions::default()
            })
            .await;
        assert!(refused.is_err(), "expected revision {wrong}");
    }
    assert_eq!(revision(&core), before);
    assert!(status(&core, "audit").await.is_none());
    core.shutdown().await.result.expect("shutdown");
}

/// U2: a preview is the plan without the store: it stores nothing and
/// builds nothing.
#[tokio::test]
async fn u2_a_preview_stores_nothing() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    let before = revision(&core);
    let export = exported(&core).await;
    let mark = script.mark();
    let with_audit = Graph {
        audit: true,
        ..Graph::default()
    };
    let change = core
        .preview(with_audit.definition())
        .await
        .map(|preview| preview.change)
        .expect("a preview");
    assert!(!change.operations.is_empty());
    assert_eq!(revision(&core), before);
    assert_eq!(exported(&core).await, export);
    converged(&core).await;
    assert!(status(&core, "audit").await.is_none());
    assert!(script.calls_since(mark).is_empty());
    core.shutdown().await.result.expect("shutdown");
}

/// U2: a start and a stop are operations: they get no revision.
#[tokio::test]
async fn u2_start_and_stop_get_no_revision() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    let before = revision(&core);
    core.stop().await.expect("stop");
    core.start().await.expect("start");
    assert_eq!(revision(&core), before);
    core.shutdown().await.result.expect("shutdown");
}

// ---------------------------------------------------------------------
// U3. Carrying a change out (best effort).
// ---------------------------------------------------------------------

/// U3: a new component is built, and started in a running instance.
#[tokio::test]
async fn u3_an_added_component_is_built_and_started() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    let with_audit = Graph {
        audit: true,
        ..Graph::default()
    };
    core.apply(with_audit.definition()).await.expect("accepted");
    wait_status(&core, "audit", LifecycleState::Running).await;
    let object = script.objects_of("audit");
    assert_eq!(
        script.hooks_of("audit"),
        vec![
            (Hook::Build, object[0]),
            (Hook::Initialize, object[0]),
            (Hook::Start, object[0])
        ]
    );
    core.shutdown().await.result.expect("shutdown");
}

/// U3: a removed component is stopped, then disposed with its state
/// erased.
#[tokio::test]
async fn u3_a_removed_component_is_stopped_then_disposed_with_erase() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    let object = script.objects_of("email")[0];
    let mark = script.mark();
    let without_email = Graph {
        email: None,
        ..Graph::default()
    };
    core.apply(without_email.definition())
        .await
        .expect("accepted");
    script.wait_count("email", Hook::Dispose, 1).await;
    let calls: Vec<Call> = script
        .calls_since(mark)
        .into_iter()
        .filter(|call| call.component == "email")
        .collect();
    assert_eq!(
        hooks(&calls, "email"),
        vec![(Hook::Stop, object), (Hook::Dispose, object)]
    );
    assert_eq!(
        calls[1].dispose,
        Some((DisposeReason::Removal, StateIntent::Erase))
    );
    converged(&core).await;
    assert!(status(&core, "email").await.is_none());
    core.shutdown().await.result.expect("shutdown");
}

/// U3: an update that the object takes in place is made on the same
/// object, with no stop.
#[tokio::test]
async fn u3_an_update_taken_in_place_calls_no_stop() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    script.update("big-orders", UpdateAnswer::InPlace);
    let object = script.objects_of("big-orders")[0];
    let mark = script.mark();
    let changed = Graph {
        big_orders: format!("    inputs: [orders]\n{}", setting(2)),
        ..Graph::default()
    };
    core.apply(changed.definition()).await.expect("accepted");
    script.wait_count("big-orders", Hook::Update, 1).await;
    converged(&core).await;
    let calls = hooks(&script.calls_since(mark), "big-orders");
    assert!(calls.iter().all(|(_, each)| *each == object), "{calls:?}");
    assert!(
        !calls
            .iter()
            .any(|(hook, _)| matches!(hook, Hook::Stop | Hook::Dispose | Hook::Build)),
        "{calls:?}"
    );
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    assert_eq!(exported(&core).await, changed_export(&core, &changed));
    core.shutdown().await.result.expect("shutdown");
}

/// The normal form of `graph`, as the export writes it.
fn changed_export(core: &DrasiLib, graph: &Graph) -> GraphDefinition {
    core.normalize_definition(graph.definition())
        .expect("a normal form")
}

/// U3: an update that needs a new object stops and disposes the old
/// object, keeping its state, and builds and starts a new one (DrasiLib
/// today has no staged object: the old object goes first).
#[tokio::test]
async fn u3_an_update_that_needs_a_new_object_replaces_the_object() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    script.update("email", UpdateAnswer::NewObject);
    let old = script.objects_of("email")[0];
    let mark = script.mark();
    let changed = Graph {
        email: Some(setting(2)),
        ..Graph::default()
    };
    core.apply(changed.definition()).await.expect("accepted");
    script.wait_count("email", Hook::Start, 2).await;
    let calls: Vec<Call> = script
        .calls_since(mark)
        .into_iter()
        .filter(|call| call.component == "email")
        .collect();
    let new = script.objects_of("email")[1];
    assert_ne!(new, old);
    assert_eq!(
        hooks(&calls, "email"),
        vec![
            (Hook::Stop, old),
            (Hook::Dispose, old),
            (Hook::Build, new),
            (Hook::Initialize, new),
            (Hook::Start, new)
        ]
    );
    assert_eq!(
        calls[1].dispose,
        Some((DisposeReason::Replacement, StateIntent::Preserve))
    );
    wait_status(&core, "email", LifecycleState::Running).await;
    core.shutdown().await.result.expect("shutdown");
}

/// U1, U3: a definition accepted while the instance is stopped starts
/// nothing; the instance's next start starts the new component.
#[tokio::test]
async fn u3_a_definition_accepted_while_stopped_starts_nothing_until_the_instance_starts() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    core.stop().await.expect("stop");
    let mark = script.mark();
    let with_audit = Graph {
        audit: true,
        ..Graph::default()
    };
    core.apply(with_audit.definition()).await.expect("accepted");
    converged(&core).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let starts: Vec<Call> = script
        .calls_since(mark)
        .into_iter()
        .filter(|call| call.hook == Hook::Start)
        .collect();
    assert!(starts.is_empty(), "{starts:?}");
    core.start().await.expect("start");
    wait_status(&core, "audit", LifecycleState::Running).await;
    assert_eq!(script.count("audit", Hook::Start), 1);
    core.shutdown().await.result.expect("shutdown");
}

// ---------------------------------------------------------------------
// U4. An update that fails.
// ---------------------------------------------------------------------

/// An instance in which `big-orders` refused its update in place to
/// `setting: 2`: returns the instance and the applied graph.
async fn refused_update(script: &Script) -> (DrasiLib, Graph) {
    let core = running(script, &Graph::default()).await;
    script.update("big-orders", UpdateAnswer::Refuse);
    let changed = Graph {
        big_orders: format!("    inputs: [orders]\n{}", setting(2)),
        ..Graph::default()
    };
    core.apply(changed.definition())
        .await
        .expect("the change is accepted");
    script.wait_count("big-orders", Hook::Update, 1).await;
    (core, changed)
}

/// U4: an object that refuses its update is an error of the component:
/// it is Failed with the cause, the other components go on, and the
/// accepted configuration stays accepted.
#[tokio::test]
async fn u4_a_refused_update_fails_the_component_and_keeps_the_configuration() {
    let script = Script::default();
    let (core, changed) = refused_update(&script).await;
    let message = wait_status(&core, "big-orders", LifecycleState::Failed).await;
    assert!(
        message
            .as_deref()
            .is_some_and(|message| message.contains("scripted refusal")),
        "{message:?}"
    );
    for name in ["orders", "email"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    assert_eq!(exported(&core).await, changed_export(&core, &changed));
    // The object is not started again.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(script.count("big-orders", Hook::Start), 1);
    assert_eq!(script.objects_of("big-orders").len(), 1);
    core.shutdown().await.result.expect("shutdown");
}

/// U4: the object that did not take its update is not started again: a
/// start request for it fails with the failure of the update.
#[tokio::test]
async fn u4_a_start_request_for_the_failed_component_fails_with_the_update_failure() {
    let script = Script::default();
    let (core, _) = refused_update(&script).await;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    let error = core
        .start_component("big-orders")
        .await
        .expect_err("the start request fails");
    assert!(
        format!("{error:#}").contains("scripted refusal"),
        "{error:#}"
    );
    assert_eq!(script.count("big-orders", Hook::Start), 1);
    core.shutdown().await.result.expect("shutdown");
}

/// U4: the rest goes on: the next definition, which changes another
/// component, is accepted and carried out.
#[tokio::test]
async fn u4_the_next_definition_for_another_component_is_not_held_back() {
    let script = Script::default();
    let (core, changed) = refused_update(&script).await;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    let next = Graph {
        email: Some(setting(3)),
        ..changed
    };
    core.apply(next.definition())
        .await
        .expect("the next definition is accepted");
    script.wait_count("email", Hook::Start, 2).await;
    assert_eq!(script.objects_of("email").len(), 2);
    wait_status(&core, "email", LifecycleState::Running).await;
    core.shutdown().await.result.expect("shutdown");
}

/// U4: a later definition that changes the failed component builds it
/// anew: the failed object is disposed as replaced, keeping the state, and
/// a new object is built. The failed object, asked about the later change,
/// says that its kind needs a new object.
#[tokio::test]
async fn u4_a_later_definition_that_changes_the_failed_component_builds_it_anew() {
    let script = Script::default();
    let (core, old, new) = later_definition(&script, UpdateAnswer::NewObject).await;
    let calls: Vec<(Hook, u64)> = script
        .hooks_of("big-orders")
        .into_iter()
        .filter(|(hook, _)| matches!(hook, Hook::Dispose | Hook::Build | Hook::Initialize))
        .collect();
    assert_eq!(
        calls,
        vec![
            (Hook::Build, old),
            (Hook::Initialize, old),
            (Hook::Dispose, old),
            (Hook::Build, new),
            (Hook::Initialize, new)
        ]
    );
    let disposal = script
        .calls_of("big-orders")
        .into_iter()
        .find(|call| call.hook == Hook::Dispose)
        .and_then(|call| call.dispose);
    assert_eq!(
        disposal,
        Some((DisposeReason::Replacement, StateIntent::Preserve))
    );
    core.shutdown().await.result.expect("shutdown");
}

/// U1, U4: the component built anew in a running instance runs, as each
/// component that is to run does.
#[tokio::test]
async fn u4_the_component_built_anew_in_a_running_instance_runs() {
    let script = Script::default();
    let (core, _, new) = later_definition(&script, UpdateAnswer::NewObject).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    let starts = script
        .calls_of("big-orders")
        .into_iter()
        .filter(|call| call.hook == Hook::Start && call.object == new)
        .count();
    assert_eq!(starts, 1);
    core.shutdown().await.result.expect("shutdown");
}

/// U4: a later definition that changes the failed component builds it
/// anew, whatever the failed object would answer: here it says that it
/// takes the change in place. The object is not asked: it is not started
/// again and the graph takes no other step for it.
#[tokio::test]
async fn u4_a_later_definition_builds_the_failed_component_anew_even_if_it_would_take_the_update_in_place(
) {
    let script = Script::default();
    let (core, _, _) = later_definition(&script, UpdateAnswer::InPlace).await;
    core.shutdown().await.result.expect("shutdown");
}

/// After a refused update of `big-orders`, applies a later definition that
/// changes it again, with the failed object answering `answer`, and waits
/// for a second object. Returns the instance, the old and the new object.
async fn later_definition(script: &Script, answer: UpdateAnswer) -> (DrasiLib, u64, u64) {
    let (core, _) = refused_update(script).await;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    let old = script.objects_of("big-orders")[0];
    script.update("big-orders", answer);
    let later = Graph {
        big_orders: format!("    inputs: [orders]\n{}", setting(3)),
        ..Graph::default()
    };
    core.apply(later.definition())
        .await
        .expect("the later definition is accepted");
    script.wait_count("big-orders", Hook::Initialize, 2).await;
    let new = script.objects_of("big-orders")[1];
    assert_ne!(new, old);
    (core, old, new)
}

// ---------------------------------------------------------------------
// U8. Snapshots and export, on the default memory store.
// ---------------------------------------------------------------------

/// U8: a snapshot is a named copy of the configuration; restoring it is a
/// change like any other, with a new revision.
#[tokio::test]
async fn u8_a_snapshot_is_taken_listed_restored_and_deleted() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    let export = exported(&core).await;
    let taken = core
        .save_snapshot("before-audit")
        .await
        .expect("a snapshot");
    assert_eq!(taken.revision, revision(&core));
    let with_audit = Graph {
        audit: true,
        ..Graph::default()
    };
    core.apply(with_audit.definition()).await.expect("accepted");
    wait_status(&core, "audit", LifecycleState::Running).await;
    let listed = core.snapshots().await.expect("a list");
    assert_eq!(
        listed
            .iter()
            .map(|summary| (summary.name.as_str(), summary.revision))
            .collect::<Vec<_>>(),
        vec![("before-audit", taken.revision)]
    );
    let before = revision(&core);
    let receipt = core
        .apply_snapshot("before-audit")
        .expected_revision(before)
        .request_id("restore-1")
        .await
        .expect("restored")
        .receipt;
    assert_eq!(receipt.revision, before + 1);
    script.wait_count("audit", Hook::Dispose, 1).await;
    converged(&core).await;
    assert!(status(&core, "audit").await.is_none());
    assert_eq!(exported(&core).await, export);
    core.delete_snapshot("before-audit").await.expect("deleted");
    assert!(core.snapshots().await.expect("a list").is_empty());
    core.shutdown().await.result.expect("shutdown");
}

/// U8: an export is the accepted configuration: it equals what was applied.
#[tokio::test]
async fn u8_the_export_equals_what_was_applied() {
    let script = Script::default();
    let core = running(&script, &Graph::default()).await;
    assert_eq!(
        exported(&core).await,
        changed_export(&core, &Graph::default())
    );
    let applied = Graph {
        orders: setting(7),
        email: Some("    autoStart: false\n".into()),
        audit: true,
        ..Graph::default()
    };
    core.apply(applied.definition()).await.expect("accepted");
    assert_eq!(exported(&core).await, changed_export(&core, &applied));
    core.shutdown().await.result.expect("shutdown");
}
