// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib as a unit, used as a host such as Drasi Server uses it: the
//! rules U1 to U8 of `lib/spec/drasilib_unit.qnt`, checked through
//! DrasiLib's public API only (the builder, start, stop, shutdown,
//! `apply_definition`, `preview_definition`, the snapshots, the export and
//! the status reads), with the scripted components of
//! `drasi-scripted-components` in place of plugins.
//!
//! The running example is the source `orders`, the continuous model
//! `big-orders` reading it and the reaction `email` reading the model.

use crate::support::HostAccess as _;
use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use drasi_contracts::configuration_change::{ConfigurationChange, ConfigurationOperation};
use drasi_contracts::contract::{Data, Error, Loss};
use drasi_core::{
    graph::{InMemoryStateStore, IndexBundle, StateStore, StorageDurability, StoreInventory},
    interface::IndexError,
};
use drasi_lib::definition::{ExportOptions, GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::LifecycleState;
use drasi_lib::management::{
    journal, ApplyOptions, ApplyOutcome, ChangeRequest, Preview, PruningPhase, Request,
    StoredConfiguration, UpdatePlan,
};
use drasi_lib::{
    status::{ChangeEnd, Fix, Problem, Started},
    ComponentId, DrasiError, DrasiLib,
};

use drasi_scripted_components::{Call, Gate, Hook, Keep, ScriptedBootstrapProvider, Scripts, With};
use futures::StreamExt as _;
use tokio::sync::Semaphore;

use super::new_data_path::{builder, ids, numbers, push};
use super::stores;
use crate::support::{
    definition::host_resources, kept_store::KeptStore, query::Plugins, status, wait_status, MODEL,
    REACTION, SOURCE,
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

async fn running(scripts: &Scripts, graph: &Graph) -> DrasiLib {
    let core = builder(scripts, &graph.yaml())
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
            if core.reconcile().await.expect("a status").converged() {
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

/// The hooks that were called after `mark`, and the updates.
fn life_since(scripts: &Scripts, mark: usize) -> Vec<Call> {
    let calls = scripts.calls_since(mark).into_iter();
    calls.filter(|call| call.hook.is_life()).collect()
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
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    assert!(core.status().await.expect("status").running);
    for name in ALL {
        let object = scripts.script(name).objects();
        assert_eq!(object.len(), 1, "{name}");
        assert_eq!(
            scripts.script(name).hooks(),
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
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    core.stop().await.expect("stop");
    assert!(!core.status().await.is_ok_and(|status| status.running));
    for name in ALL {
        wait_status(&core, name, LifecycleState::Stopped).await;
        assert_eq!(scripts.script(name).count(Hook::Stop), 1, "{name}");
        assert_eq!(scripts.script(name).count(Hook::Dispose), 0, "{name}");
    }
    core.start().await.expect("the second start");
    for name in ALL {
        wait_status(&core, name, LifecycleState::Running).await;
        let object = scripts.script(name).objects();
        assert_eq!(object.len(), 1, "{name} keeps its object");
        assert_eq!(scripts.script(name).count(Hook::Initialize), 1, "{name}");
        let starts: Vec<u64> = scripts
            .script(name)
            .calls()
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
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    core.shutdown().await.result.expect("shutdown");
    for name in ALL {
        let calls = scripts.script(name).calls();
        let stop = calls.iter().position(|call| call.hook == Hook::Stop);
        let dispose = calls.iter().position(|call| call.hook == Hook::Dispose);
        assert!(
            matches!((stop, dispose), (Some(stop), Some(dispose)) if stop < dispose),
            "{name}: {calls:?}"
        );
        assert_eq!(
            calls[dispose.unwrap_or_default()].with,
            With::Dispose(Data::Keep),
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
    let scripts = Scripts::new();
    scripts
        .script("email")
        .fail_next(Hook::Start, Error::permanent("scripted"));
    let core = builder(&scripts, &Graph::default().yaml())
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

/// U1; P4: a component whose producer is not to run is not held back by it, and
/// nothing needs fixing.
#[tokio::test]
async fn u1_p4_a_component_whose_producer_does_not_run_is_started() {
    let scripts = Scripts::new();
    let graph = Graph {
        orders: "    autoStart: false\n".into(),
        ..Graph::default()
    };
    let core = builder(&scripts, &graph.yaml())
        .build()
        .await
        .expect("build");
    core.start().await.expect("start");
    for name in ["big-orders", "email"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    converged(&core).await;
    assert_eq!(scripts.script("orders").count(Hook::Start), 0);
    assert!(core.needs_fixing().await.expect("a list").is_empty());
    core.shutdown().await.result.expect("shutdown");
}

/// U1, U2: a component whose producer is not in the graph at all is a
/// wait, not an error (`graph_topology.qnt`, T2): the definition is
/// accepted, the start succeeds, and the component is built and Blocked.
#[tokio::test]
async fn u1_a_component_reading_a_producer_not_in_the_graph_is_a_wait() {
    let scripts = Scripts::new();
    let core = builder(
        &scripts,
        &format!(
            "version: 1\ncontinuousModels:\n  big-orders:\n    kind: {MODEL}\n    bootstrap: none\n    inputs: [orders]\n"
        ),
    )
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
    assert_eq!(scripts.script("big-orders").count(Hook::Build), 1);
    assert_eq!(scripts.script("big-orders").count(Hook::Start), 0);
    core.shutdown().await.result.expect("shutdown");
}

/// U1: a component that is not to run (`autoStart: false`) is not started
/// by the instance's start.
#[tokio::test]
async fn u1_a_component_with_auto_start_off_is_not_started() {
    let scripts = Scripts::new();
    let graph = Graph {
        email: Some("    autoStart: false\n".into()),
        ..Graph::default()
    };
    let core = builder(&scripts, &graph.yaml())
        .build()
        .await
        .expect("build");
    core.start().await.expect("start");
    for name in ["orders", "big-orders"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    converged(&core).await;
    assert_eq!(scripts.script("email").count(Hook::Start), 0);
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
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    let before = revision(&core);
    let export = exported(&core).await;
    let mark = scripts.mark();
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
        life_since(&scripts, mark).is_empty(),
        "{:?}",
        life_since(&scripts, mark)
    );
    core.shutdown().await.result.expect("shutdown");
}

/// U2: a request that is sent twice is accepted one time.
#[tokio::test]
async fn u2_the_same_request_id_twice_is_accepted_once() {
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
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
    assert_eq!(scripts.script("audit").objects().len(), 1);
    core.shutdown().await.result.expect("shutdown");
}

/// U2: a definition that changes nothing gets no revision.
#[tokio::test]
async fn u2_an_identical_definition_gets_no_revision() {
    let scripts = Scripts::new();
    let graph = Graph::default();
    let core = running(&scripts, &graph).await;
    let before = revision(&core);
    let mark = scripts.mark();
    let outcome = core.apply(graph.definition()).await.expect("accepted");
    assert!(outcome.change.operations.is_empty(), "{:?}", outcome.change);
    assert_eq!(outcome.receipt.revision, before);
    assert_eq!(revision(&core), before);
    converged(&core).await;
    assert!(life_since(&scripts, mark).is_empty());
    core.shutdown().await.result.expect("shutdown");
}

/// U2: a request for a revision that the configuration has left is
/// refused and stores nothing.
#[tokio::test]
async fn u2_a_wrong_expected_revision_is_refused() {
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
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
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    let before = revision(&core);
    let export = exported(&core).await;
    let mark = scripts.mark();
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
    assert!(life_since(&scripts, mark).is_empty());
    core.shutdown().await.result.expect("shutdown");
}

/// U2: a start and a stop are operations: they get no revision.
#[tokio::test]
async fn u2_start_and_stop_get_no_revision() {
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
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
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    let with_audit = Graph {
        audit: true,
        ..Graph::default()
    };
    core.apply(with_audit.definition()).await.expect("accepted");
    wait_status(&core, "audit", LifecycleState::Running).await;
    let object = scripts.script("audit").objects();
    assert_eq!(
        scripts.script("audit").hooks(),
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
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    let object = scripts.script("email").objects()[0];
    let mark = scripts.mark();
    let without_email = Graph {
        email: None,
        ..Graph::default()
    };
    core.apply(without_email.definition())
        .await
        .expect("accepted");
    scripts
        .script("email")
        .wait_count(Hook::Dispose, 1)
        .await
        .expect("in time");
    let calls: Vec<Call> = life_since(&scripts, mark)
        .into_iter()
        .filter(|call| call.component == "email")
        .collect();
    assert_eq!(
        hooks(&calls, "email"),
        vec![(Hook::Stop, object), (Hook::Dispose, object)]
    );
    assert_eq!(calls[1].with, With::Dispose(Data::Erase));
    converged(&core).await;
    assert!(status(&core, "email").await.is_none());
    core.shutdown().await.result.expect("shutdown");
}

/// U3: an update that the object takes in place is made on the same
/// object, with no stop.
#[tokio::test]
async fn u3_an_update_taken_in_place_calls_no_stop() {
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    scripts.script("big-orders").loses(Ok(Loss::None));
    let object = scripts.script("big-orders").objects()[0];
    let mark = scripts.mark();
    let changed = Graph {
        big_orders: format!("    inputs: [orders]\n{}", setting(2)),
        ..Graph::default()
    };
    core.apply(changed.definition()).await.expect("accepted");
    scripts
        .script("big-orders")
        .wait_count(Hook::SettingsChanged, 1)
        .await
        .expect("in time");
    converged(&core).await;
    let calls = hooks(&life_since(&scripts, mark), "big-orders");
    assert!(calls.iter().all(|(_, each)| *each == object), "{calls:?}");
    assert!(
        !calls
            .iter()
            .any(|(hook, _)| matches!(hook, Hook::Stop | Hook::Dispose | Hook::Build)),
        "{calls:?}"
    );
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    assert_eq!(exported(&core).await, changed_export(&core, &changed).await);
    core.shutdown().await.result.expect("shutdown");
}

/// The normal form of `graph`, as the export writes it.
async fn changed_export(core: &DrasiLib, graph: &Graph) -> GraphDefinition {
    core.preview(graph.definition())
        .await
        .expect("a preview")
        .normal_form
        .expect("a normal form")
}

/// U3, U6: an update that needs a new object builds it beside the old one, stops the old
/// one, starts the new one, and then disposes the old one, keeping its state.
#[tokio::test]
async fn u3_an_update_that_needs_a_new_object_replaces_the_object() {
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    scripts.script("email").loses(Ok(Loss::Object));
    let old = scripts.script("email").objects()[0];
    let mark = scripts.mark();
    let changed = Graph {
        email: Some(setting(2)),
        ..Graph::default()
    };
    let accepted = core.apply(changed.definition()).await.expect("accepted");
    let settled = core.settled(accepted.revision);
    let settled = tokio::time::timeout(Duration::from_secs(20), settled).await;
    settled.expect("in time").expect("the change ends");
    let calls: Vec<Call> = life_since(&scripts, mark)
        .into_iter()
        .filter(|call| call.component == "email")
        .collect();
    let new = scripts.script("email").objects()[1];
    assert_ne!(new, old);
    assert_eq!(
        hooks(&calls, "email"),
        vec![
            (Hook::Build, new),
            (Hook::Initialize, new),
            (Hook::Stop, old),
            (Hook::Start, new),
            (Hook::Dispose, old)
        ]
    );
    assert_eq!(calls[4].with, With::Dispose(Data::Keep));
    wait_status(&core, "email", LifecycleState::Running).await;
    core.shutdown().await.result.expect("shutdown");
}

/// U1, U3: a definition accepted while the instance is stopped starts
/// nothing; the instance's next start starts the new component.
#[tokio::test]
async fn u3_a_definition_accepted_while_stopped_starts_nothing_until_the_instance_starts() {
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    core.stop().await.expect("stop");
    let mark = scripts.mark();
    let with_audit = Graph {
        audit: true,
        ..Graph::default()
    };
    core.apply(with_audit.definition()).await.expect("accepted");
    converged(&core).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let starts: Vec<Call> = life_since(&scripts, mark)
        .into_iter()
        .filter(|call| call.hook == Hook::Start)
        .collect();
    assert!(starts.is_empty(), "{starts:?}");
    core.start().await.expect("start");
    wait_status(&core, "audit", LifecycleState::Running).await;
    assert_eq!(scripts.script("audit").count(Hook::Start), 1);
    core.shutdown().await.result.expect("shutdown");
}

// ---------------------------------------------------------------------
// U4. An update that fails.
// ---------------------------------------------------------------------

/// An instance in which `big-orders` refused its update in place to
/// `setting: 2`: returns the instance and the applied graph.
async fn refused_update(scripts: &Scripts) -> (DrasiLib, Graph) {
    let core = running(scripts, &Graph::default()).await;
    let big_orders = scripts.script("big-orders");
    big_orders.loses(Ok(Loss::None));
    big_orders.fail_next(
        Hook::SettingsChanged,
        Error::permanent("scripted refusal of the update"),
    );
    let changed = Graph {
        big_orders: format!("    inputs: [orders]\n{}", setting(2)),
        ..Graph::default()
    };
    core.apply(changed.definition())
        .await
        .expect("the change is accepted");
    scripts
        .script("big-orders")
        .wait_count(Hook::SettingsChanged, 1)
        .await
        .expect("in time");
    (core, changed)
}

/// U4: an object that refuses its update is an error of the component:
/// it is Failed with the cause, the other components go on, and the
/// accepted configuration stays accepted.
#[tokio::test]
async fn u4_a_refused_update_fails_the_component_and_keeps_the_configuration() {
    let scripts = Scripts::new();
    let (core, changed) = refused_update(&scripts).await;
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
    assert_eq!(exported(&core).await, changed_export(&core, &changed).await);
    // The object is not started again.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(scripts.script("big-orders").count(Hook::Start), 1);
    assert_eq!(scripts.script("big-orders").objects().len(), 1);
    core.shutdown().await.result.expect("shutdown");
}

/// The graph has nothing of its own to do.
async fn at_rest(core: &DrasiLib) {
    let settled = core.settled(revision(core));
    let settled = tokio::time::timeout(Duration::from_secs(20), settled).await;
    settled.expect("in time").expect("it settles");
}

/// The request is refused, and the way out is another definition.
fn is_refused<T: std::fmt::Debug>(answer: Result<T, DrasiError>) {
    let fix = Fix::ChangeDefinition;
    let failed = LifecycleState::Failed;
    assert!(
        matches!(&answer, Err(DrasiError::RequestRefused { component, state, fix: its })
            if component == "big-orders" && *state == failed && *its == fix),
        "{answer:?}"
    );
}

/// U4, `requestStart`: the object that did not take its update is not started again.
#[tokio::test]
async fn u4_a_start_request_after_a_refused_update_is_refused() {
    let scripts = Scripts::new();
    let (core, _) = refused_update(&scripts).await;
    let message = wait_status(&core, "big-orders", LifecycleState::Failed).await;
    at_rest(&core).await;
    let mark = scripts.mark();
    is_refused(core.start_component("big-orders").await);
    at_rest(&core).await;
    assert_eq!(life_since(&scripts, mark), []);
    // The failure of the update is still what the host reads.
    let after = wait_status(&core, "big-orders", LifecycleState::Failed).await;
    assert_eq!(after, message);
    assert!(after.is_some_and(|it| it.contains("scripted refusal")));
    core.shutdown().await.result.expect("shutdown");
}

/// U4, `requestRetry`: a refused update is terminal.
#[tokio::test]
async fn u4_a_retry_of_a_component_that_refused_its_update_is_refused() {
    let scripts = Scripts::new();
    let (core, _) = refused_update(&scripts).await;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    at_rest(&core).await;
    let mark = scripts.mark();
    is_refused(core.retry_component("big-orders").await);
    at_rest(&core).await;
    assert_eq!(life_since(&scripts, mark), []);
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    core.shutdown().await.result.expect("shutdown");
}

/// U4, `requestRetry`, the case `stale`: the object of the next definition could not be built,
/// and that one is built again.
#[tokio::test]
async fn u4_a_retry_builds_the_object_that_the_next_definition_could_not_build() {
    let scripts = Scripts::new();
    let (core, _) = refused_update(&scripts).await;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    let big_orders = scripts.script("big-orders");
    big_orders.fail_next(Hook::Initialize, Error::permanent("no room"));
    followed(&core, &graph_with(3).yaml()).await;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    let causes = core.needs_fixing().await.expect("what needs fixing");
    let is_not_built = |problem: &Problem| matches!(problem, Problem::UpdateNotBuilt { .. });
    assert!(
        causes.iter().any(|it| is_not_built(&it.problem)),
        "{causes:?}"
    );
    // A start is for the object that it has.
    is_refused(core.start_component("big-orders").await);

    let retried = core.retry_component("big-orders").await;
    retried.expect("the retry");
    at_rest(&core).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    assert_eq!(core.needs_fixing().await.expect("the causes"), []);
    assert_eq!(big_orders.objects().len(), 3);
    assert_eq!(big_orders.count(Hook::Start), 2);
    core.shutdown().await.result.expect("shutdown");
}

/// A panic in the hook damaged the object of a component at rest: a start and a retry give
/// the component another one, which has the settings.
#[tokio::test]
async fn u4_a_component_that_a_panic_damaged_in_its_update_is_built_anew() {
    for by_a_retry in [false, true] {
        let scripts = Scripts::new();
        let core = with_stopped_big_orders(&scripts).await;
        let big_orders = scripts.script("big-orders");
        big_orders.panic_next(Hook::SettingsChanged);
        followed(&core, &graph_with(2).yaml()).await;
        wait_status(&core, "big-orders", LifecycleState::Failed).await;
        let state = if by_a_retry {
            let retried = core.retry_component("big-orders").await;
            retried.expect("the retry");
            LifecycleState::Stopped
        } else {
            let started = core.start_component("big-orders").await;
            assert_eq!(started.expect("the start"), Started::Running);
            LifecycleState::Running
        };
        at_rest(&core).await;
        wait_status(&core, "big-orders", state).await;
        assert_eq!(big_orders.objects().len(), 2);
        assert_eq!(core.needs_fixing().await.expect("the causes"), []);
        core.shutdown().await.result.expect("shutdown");
    }
}

/// U4: the rest goes on: the next definition, which changes another
/// component, is accepted and carried out.
#[tokio::test]
async fn u4_the_next_definition_for_another_component_is_not_held_back() {
    let scripts = Scripts::new();
    let (core, changed) = refused_update(&scripts).await;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    let next = Graph {
        email: Some(setting(3)),
        ..changed
    };
    core.apply(next.definition())
        .await
        .expect("the next definition is accepted");
    scripts
        .script("email")
        .wait_count(Hook::Start, 2)
        .await
        .expect("in time");
    assert_eq!(scripts.script("email").objects().len(), 2);
    wait_status(&core, "email", LifecycleState::Running).await;
    core.shutdown().await.result.expect("shutdown");
}

/// U4: a later definition that changes the failed component builds it
/// anew: the failed object is disposed as replaced, keeping the state, and
/// a new object is built. The failed object, asked about the later change,
/// says that its kind needs a new object.
#[tokio::test]
async fn u4_a_later_definition_that_changes_the_failed_component_builds_it_anew() {
    let scripts = Scripts::new();
    let (core, old, new) = later_definition(&scripts, Loss::Object).await;
    let calls: Vec<(Hook, u64)> = scripts
        .script("big-orders")
        .hooks()
        .into_iter()
        .filter(|(hook, _)| matches!(hook, Hook::Dispose | Hook::Build | Hook::Initialize))
        .collect();
    assert_eq!(
        calls,
        vec![
            (Hook::Build, old),
            (Hook::Initialize, old),
            (Hook::Build, new),
            (Hook::Initialize, new),
            (Hook::Dispose, old)
        ]
    );
    let disposal = scripts
        .script("big-orders")
        .calls()
        .into_iter()
        .find(|call| call.hook == Hook::Dispose)
        .map(|call| call.with);
    assert_eq!(disposal, Some(With::Dispose(Data::Keep)));
    core.shutdown().await.result.expect("shutdown");
}

/// U1, U4: the component built anew in a running instance runs, as each
/// component that is to run does.
#[tokio::test]
async fn u4_the_component_built_anew_in_a_running_instance_runs() {
    let scripts = Scripts::new();
    let (core, _, new) = later_definition(&scripts, Loss::Object).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    let starts = scripts
        .script("big-orders")
        .calls()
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
    let scripts = Scripts::new();
    let (core, _, _) = later_definition(&scripts, Loss::None).await;
    core.shutdown().await.result.expect("shutdown");
}

/// After a refused update of `big-orders`, applies a later definition that
/// changes it again, with the failed object answering `answer`, and waits
/// for a second object. Returns the instance, the old and the new object.
async fn later_definition(scripts: &Scripts, answer: Loss) -> (DrasiLib, u64, u64) {
    let (core, _) = refused_update(scripts).await;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    let old = scripts.script("big-orders").objects()[0];
    scripts.script("big-orders").loses(Ok(answer));
    let later = Graph {
        big_orders: format!("    inputs: [orders]\n{}", setting(3)),
        ..Graph::default()
    };
    core.apply(later.definition())
        .await
        .expect("the later definition is accepted");
    scripts
        .script("big-orders")
        .wait_count(Hook::Initialize, 2)
        .await
        .expect("in time");
    let new = scripts.script("big-orders").objects()[1];
    assert_ne!(new, old);
    (core, old, new)
}

/// The running example with this `setting` of `big-orders`. The graph waits a short time
/// for an object that takes its new settings.
fn big_orders_with(value: u32) -> String {
    let graph = Graph {
        big_orders: format!("    inputs: [orders]\n{}", setting(value)),
        ..Graph::default()
    };
    let limit = "version: 1\ninstance: {constructionTimeoutMs: 100, cleanupTimeoutMs: 100}\n";
    graph.yaml().replace("version: 1\n", limit)
}

/// The instance with `setting: 1`, in this store. `big-orders` can take each change on the
/// object that it has.
async fn first_definition(scripts: &Scripts, store: &KeptStore) -> DrasiLib {
    scripts.script("big-orders").loses(Ok(Loss::None));
    let program = builder(scripts, &big_orders_with(1));
    let program = program.with_configuration_store(Arc::new(store.clone()));
    let core = program.build().await.expect("the instance builds");
    core.start().await.expect("the instance starts");
    for name in ALL {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    core
}

/// Applies `setting: 2` and then `setting: later`, while the object holds the hook that takes
/// the first of them, so that its update is not complete. Returns the gate of the hook and
/// the operations of the two updates.
async fn two_definitions(core: &DrasiLib, scripts: &Scripts, later: u32) -> (Gate, [String; 2]) {
    let gate = scripts.script("big-orders").hold(Hook::SettingsChanged);
    let mut operations = Vec::new();
    for value in [2, later] {
        let definition = GraphDefinition::from_yaml(&big_orders_with(value));
        let accepted = core.apply(definition.expect("a definition")).await;
        let receipt = accepted.expect("the definition is accepted").receipt;
        let updates = receipt.updates().expect("the updates");
        let pending = core.configuration().expect("the configuration");
        assert_eq!(pending.pending_updates, updates);
        assert_eq!(updates.len(), 1);
        operations.push(updates[0].operation_id.clone());
        gate.entered().await.expect("in time");
    }
    let operations: [String; 2] = operations.try_into().expect("two operations");
    assert_ne!(operations[0], operations[1]);
    (gate, operations)
}

/// U3: the newest accepted definition is what the graph works toward. A definition that
/// changes a component whose earlier update is not complete is accepted: the earlier change
/// ends as replaced, and the component ends with the settings of the later one. These can be
/// the settings from before the earlier one.
#[tokio::test]
async fn u4_a_later_definition_replaces_a_plan_that_is_not_complete() {
    for later in [3, 1] {
        let scripts = Scripts::new();
        let core = first_definition(&scripts, &KeptStore::default()).await;
        let first = revision(&core) + 1;
        let (gate, _) = two_definitions(&core, &scripts, later).await;
        gate.release();
        converged(&core).await;
        let settled = tokio::time::timeout(Duration::from_secs(20), core.settled(first)).await;
        let settled = settled.expect("in time").expect("the change ends");
        assert_eq!(settled.ended, ChangeEnd::Replaced { by: first + 1 });
        assert_eq!(settled.needs_fixing, []);
        wait_status(&core, "big-orders", LifecycleState::Running).await;
        assert_eq!(settings_had(&scripts, 0).last(), Some(&later.into()));
        let done = core.configuration().expect("the configuration");
        assert_eq!(done.pending_updates, []);
        core.shutdown().await.result.expect("shutdown");
    }
}

/// U3, G6: the plan of the later definition is made from what the component runs with. The
/// earlier update lost the data and was not carried out, because the old object did not stop
/// in time. So the later update loses the data too, although its own change loses nothing.
/// The graph empties the data at the exchange, and no object is told to erase it (P10).
#[tokio::test]
async fn u4_a_later_plan_loses_what_the_plan_that_it_replaces_did_not_carry_out() {
    let scripts = Scripts::new();
    let core = first_definition(&scripts, &KeptStore::default()).await;
    let big_orders = scripts.script("big-orders");
    let gate = big_orders.hold(Hook::Stop);
    for (value, loses) in [(2, Loss::Data), (3, Loss::None)] {
        big_orders.loses(Ok(loses));
        let definition = GraphDefinition::from_yaml(&big_orders_with(value));
        let accepted = core.apply(definition.expect("a definition")).await;
        let receipt = accepted.expect("the definition is accepted").receipt;
        let updates = receipt.updates().expect("the updates");
        assert_eq!(updates[0].plan.loses, Loss::Data, "setting {value}");
        gate.entered().await.expect("in time");
    }
    gate.release();
    converged(&core).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    assert_eq!(settings_had(&scripts, 0).last(), Some(&3.into()));
    let disposals = scripts.script("big-orders").calls().into_iter();
    let disposals: Vec<_> = disposals
        .filter(|call| call.hook == Hook::Dispose)
        .map(|call| call.with)
        .collect();
    // The object of the earlier update, which was never the active one, and the old one.
    assert_eq!(disposals, [Data::Keep, Data::Keep].map(With::Dispose));
    core.shutdown().await.result.expect("shutdown");
}

/// U3: a word of a request for the component, with the same settings, replaces a plan that is
/// not complete as other settings do.
#[tokio::test]
async fn u4_a_word_replaces_a_plan_that_is_not_complete() {
    for word in WORDS {
        let scripts = Scripts::new();
        let core = first_definition(&scripts, &KeptStore::default()).await;
        let gate = scripts.script("big-orders").hold(Hook::SettingsChanged);
        let definition = GraphDefinition::from_yaml(&big_orders_with(2)).expect("a definition");
        core.apply(definition.clone()).await.expect("accepted");
        gate.entered().await.expect("in time");
        let accepted = word.of(core.apply(definition), "big-orders").await;
        let receipt = accepted.expect("the word is accepted").receipt;
        let updates = receipt.updates().expect("the updates");
        assert_eq!(updates[0].plan, UpdatePlan::new(word.loses(), false));
        gate.release();
        converged(&core).await;
        wait_status(&core, "big-orders", LifecycleState::Running).await;
        let big_orders = scripts.script("big-orders");
        assert_eq!(big_orders.count(Hook::Start), 2, "{word:?}");
        assert_eq!(big_orders.objects().len(), 2, "{word:?}");
        assert_eq!(settings_had(&scripts, 0).last(), Some(&2.into()));
        assert_no_update_is_left(&core);
        core.shutdown().await.result.expect("shutdown");
    }
}

/// U3, P5: the bootstrap provider of `big-orders` leaves the graph while an update of
/// `big-orders` is not complete. That changes nothing of the component's own, so the later
/// plan loses only what the earlier one lost, and the component waits with its object until
/// the provider is back.
#[tokio::test]
async fn u4_a_provider_that_leaves_replaces_a_plan_and_costs_nothing() {
    let scripts = Scripts::new();
    let with_provider = |value: u32, has_provider: bool| {
        let yaml =
            big_orders_with(value).replace("bootstrap: none", "bootstrap: { provider: history }");
        yaml + match has_provider {
            true => "bootstrapProviders:\n  history: { kind: test.bootstrap-provider/scripted }\n",
            false => "",
        }
    };
    scripts.script("big-orders").loses(Ok(Loss::None));
    let program = builder(&scripts, &with_provider(1, true));
    let program = program.with_component::<ScriptedBootstrapProvider>();
    let core = program.build().await.expect("the instance builds");
    core.start().await.expect("the instance starts");
    for name in ALL {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    let gate = scripts.script("big-orders").hold(Hook::SettingsChanged);
    let mut revision = 0;
    for has_provider in [true, false] {
        let definition = GraphDefinition::from_yaml(&with_provider(2, has_provider));
        let accepted = core.apply(definition.expect("a definition")).await;
        let receipt = accepted.expect("the definition is accepted").receipt;
        let updates = receipt.updates().expect("the updates");
        // Without its provider the component waits, so it is stopped and started again.
        let plan = UpdatePlan::new(Loss::None, !has_provider);
        assert_eq!(updates[0].plan, plan);
        revision = receipt.revision;
        gate.entered().await.expect("in time");
    }
    gate.release();
    tokio::time::timeout(Duration::from_secs(20), async {
        while core.reconcile().await.expect("a status").error.is_some() {}
    })
    .await
    .expect("in time");
    core.settled(revision).await.expect("it settles");
    wait_status(&core, "big-orders", LifecycleState::Blocked).await;
    let definition = GraphDefinition::from_yaml(&with_provider(2, true)).expect("a definition");
    core.apply(definition).await.expect("accepted");
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    assert_eq!(settings_had(&scripts, 0).last(), Some(&2.into()));
    assert_eq!(scripts.script("big-orders").objects().len(), 1);
    let done = core.configuration().expect("the configuration");
    assert_eq!(done.pending_updates, []);
    core.shutdown().await.result.expect("shutdown");
}

/// U3, G6: a stopped component takes each definition on its object. So the later one is
/// planned from the settings that the object took last, and the start gives it nothing more.
#[tokio::test]
async fn u3_a_later_update_is_planned_from_the_settings_that_the_object_took() {
    let scripts = Scripts::new();
    let core = first_definition(&scripts, &KeptStore::default()).await;
    core.stop_component("big-orders").await.expect("it stops");
    let mark = scripts.mark();
    for value in [2, 3] {
        followed(&core, &big_orders_with(value)).await;
    }
    let calls = scripts.calls_since(mark).into_iter();
    let mut questions = calls.filter_map(|call| match call.with {
        With::Change { old, new, .. } => Some((old.setting, new.setting)),
        _ => None,
    });
    assert_eq!(questions.next(), Some((Some(1.into()), Some(2.into()))));
    assert_eq!(questions.last(), Some((Some(2.into()), Some(3.into()))));
    assert_eq!(settings_had(&scripts, mark), [2, 3]);
    core.start_component("big-orders").await.expect("it starts");
    assert_eq!(settings_had(&scripts, mark), [2, 3]);
    core.shutdown().await.result.expect("shutdown");
}

/// U1, U3: a process ends right after the later definition was accepted. The next process
/// that opens the store carries out the later update only.
#[tokio::test]
async fn u4_a_new_process_carries_out_only_the_later_definition() {
    let scripts = Scripts::new();
    let store = KeptStore::default();
    let core = first_definition(&scripts, &store).await;
    let (gate, [first, second]) = two_definitions(&core, &scripts, 3).await;
    let left = store.stored().clone();
    gate.release();
    core.shutdown().await.result.expect("shutdown");
    let operations = |stored: &StoredConfiguration| -> Vec<String> {
        let pending = stored.load().expect("the configuration").pending_updates;
        pending.into_iter().map(|it| it.operation_id).collect()
    };
    assert_eq!(operations(&left), std::slice::from_ref(&second));
    // The journal keeps the entry of the replaced change.
    let entries = left.configuration_changes(1).expect("the journal");
    let accepted = entries.iter().map(journal::accepted_updates);
    let accepted = accepted.flat_map(|updates| updates.expect("the updates"));
    let accepted: Vec<_> = accepted.map(|update| update.operation_id).collect();
    assert_eq!(accepted, [first, second]);

    let mark = scripts.mark();
    let store = KeptStore::of(left);
    let core = first_definition(&scripts, &store).await;
    converged(&core).await;
    assert_eq!(settings_had(&scripts, mark), [serde_json::Value::from(3)]);
    assert_eq!(operations(&store.stored()), Vec::<String>::new());
    core.shutdown().await.result.expect("shutdown");
}

/// Each `setting` that an object of `big-orders` was built with or was given after `mark`.
fn settings_had(scripts: &Scripts, mark: usize) -> Vec<serde_json::Value> {
    let calls = life_since(scripts, mark).into_iter();
    let calls = calls.filter(|call| call.component == "big-orders");
    let settings = calls.filter_map(|call| match call.with {
        With::Build { settings, .. } | With::Settings(settings) => settings.setting,
        _ => None,
    });
    settings.collect()
}

// ---------------------------------------------------------------------
// U3 and U4. An update of a component that does not run.
// ---------------------------------------------------------------------

/// The running example with this `setting` of `big-orders`.
fn graph_with(value: u32) -> Graph {
    Graph {
        big_orders: format!("    inputs: [orders]\n{}", setting(value)),
        ..Graph::default()
    }
}

/// The definition is accepted, and the graph has followed it.
async fn followed(core: &DrasiLib, yaml: &str) {
    let definition = GraphDefinition::from_yaml(yaml).expect("a definition");
    let accepted = core.apply(definition).await.expect("accepted");
    let settled = core.settled(accepted.receipt.revision);
    let settled = tokio::time::timeout(Duration::from_secs(20), settled).await;
    settled.expect("in time").expect("it settles");
}

fn assert_no_update_is_left(core: &DrasiLib) {
    let configuration = core.configuration().expect("the configuration");
    assert_eq!(configuration.pending_updates, []);
}

/// The running example, with `setting: 1` and a `big-orders` that is stopped and can take
/// each change on its object.
async fn with_stopped_big_orders(scripts: &Scripts) -> DrasiLib {
    let core = running(scripts, &graph_with(1)).await;
    scripts.script("big-orders").loses(Ok(Loss::None));
    core.stop_component("big-orders").await.expect("it stops");
    wait_status(&core, "big-orders", LifecycleState::Stopped).await;
    core
}

/// U3: a component that is stopped takes an update in place at once, on the object that it
/// has. No other hook is called, and the update is complete.
#[tokio::test]
async fn u3_a_stopped_component_takes_an_update_at_once() {
    let scripts = Scripts::new();
    let core = with_stopped_big_orders(&scripts).await;
    let object = scripts.script("big-orders").objects()[0];
    let mark = scripts.mark();
    followed(&core, &graph_with(2).yaml()).await;
    let calls = life_since(&scripts, mark);
    assert_eq!(
        hooks(&calls, "big-orders"),
        [(Hook::SettingsChanged, object)]
    );
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(settings_had(&scripts, mark), [2]);
    wait_status(&core, "big-orders", LifecycleState::Stopped).await;
    assert_no_update_is_left(&core);

    core.start_component("big-orders").await.expect("it starts");
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    assert_eq!(
        hooks(&life_since(&scripts, mark), "big-orders"),
        [(Hook::SettingsChanged, object), (Hook::Start, object)]
    );
    core.shutdown().await.result.expect("shutdown");
}

/// `email` with this `setting`, which reads `big-orders`, also when that is not in the graph.
fn email_with(value: u32, has_big_orders: bool) -> String {
    let model = match has_big_orders {
        true => format!(
            "continuousModels:\n  big-orders:\n    kind: {MODEL}\n    bootstrap: none\n    inputs: [orders]\n"
        ),
        false => String::new(),
    };
    format!(
        "version: 1\nsources:\n  orders:\n    kind: {SOURCE}\n{model}reactions:\n  email:\n    kind: {REACTION}\n    inputs: [big-orders]\n{}",
        setting(value)
    )
}

/// U3, P5: a component that is Blocked takes an update in place at once and stays Blocked. It
/// was built while its producer was absent, or its producer left the graph.
#[tokio::test]
async fn u3_a_blocked_component_takes_an_update_at_once() {
    for its_producer_left in [false, true] {
        let scripts = Scripts::new();
        let email = scripts.script("email");
        email.loses(Ok(Loss::None));
        let program = builder(&scripts, &email_with(1, its_producer_left));
        let core = program.build().await.expect("the instance builds");
        core.start().await.expect("the instance starts");
        if its_producer_left {
            wait_status(&core, "email", LifecycleState::Running).await;
            followed(&core, &email_with(1, false)).await;
        }
        wait_status(&core, "email", LifecycleState::Blocked).await;
        let object = email.objects()[0];
        let mark = scripts.mark();
        followed(&core, &email_with(2, false)).await;
        let calls = life_since(&scripts, mark);
        assert_eq!(hooks(&calls, "email"), [(Hook::SettingsChanged, object)]);
        assert_eq!(calls.len(), 1, "{calls:?}");
        wait_status(&core, "email", LifecycleState::Blocked).await;
        assert_no_update_is_left(&core);

        followed(&core, &email_with(2, true)).await;
        wait_status(&core, "email", LifecycleState::Running).await;
        assert_eq!(
            hooks(&life_since(&scripts, mark), "email"),
            [(Hook::SettingsChanged, object), (Hook::Start, object)],
            "its producer left: {its_producer_left}"
        );
        core.shutdown().await.result.expect("shutdown");
    }
}

/// U3, UF4: an update on the same object changes nothing in the flow. The orders that came
/// while the component was stopped wait for it, and each passes once.
#[tokio::test]
async fn u3_uf4_a_stopped_component_goes_on_where_it_was_after_an_update() {
    let scripts = Scripts::new();
    let core = running(&scripts, &graph_with(1)).await;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    scripts.script("big-orders").loses(Ok(Loss::None));
    push(&orders, 1).await.expect("pushed");
    email.wait_records(1).await.expect("in time");
    core.stop_component("big-orders").await.expect("it stops");
    for number in 2..=3 {
        push(&orders, number).await.expect("pushed");
    }
    followed(&core, &graph_with(2).yaml()).await;
    assert_eq!(ids(&email), numbers(1..=1));
    core.start_component("big-orders").await.expect("it starts");
    push(&orders, 4).await.expect("pushed");
    email.wait_records(4).await.expect("in time");
    assert_eq!(ids(&email), numbers(1..=4));
    assert_eq!(scripts.script("big-orders").objects().len(), 1);
    core.shutdown().await.result.expect("shutdown");
}

/// U3: a component that is starting takes the update when its `start` has returned, never
/// beside it.
#[tokio::test]
async fn u3_an_update_reaches_a_component_that_starts_after_its_hook() {
    let scripts = Scripts::new();
    let core = with_stopped_big_orders(&scripts).await;
    let object = scripts.script("big-orders").objects()[0];
    let mark = scripts.mark();
    let gate = scripts.script("big-orders").hold(Hook::Start);
    let start = tokio::spawn({
        let core = core.clone();
        async move { core.start_component("big-orders").await }
    });
    gate.entered().await.expect("in time");
    let accepted = core.apply(graph_with(2).definition()).await;
    let revision = accepted.expect("accepted").receipt.revision;
    assert!(settings_had(&scripts, mark).is_empty());
    gate.release();
    start.await.expect("the task").expect("it starts");
    let settled = tokio::time::timeout(Duration::from_secs(20), core.settled(revision)).await;
    settled.expect("in time").expect("it settles");
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    assert_eq!(
        hooks(&life_since(&scripts, mark), "big-orders"),
        [(Hook::Start, object), (Hook::SettingsChanged, object)]
    );
    assert_no_update_is_left(&core);
    core.shutdown().await.result.expect("shutdown");
}

/// The count that `big-orders` keeps in its state, as `email` got it.
fn counts(scripts: &Scripts) -> Vec<i64> {
    let changes = scripts.script("email").received();
    let counts = changes.iter().filter_map(|it| it.whole_number("count"));
    counts.collect()
}

/// What `big-orders` was built with, and what each of its objects was told at its end.
fn built_and_disposed(scripts: &Scripts) -> (Vec<Option<serde_json::Value>>, Vec<Data>) {
    let (mut built, mut disposed) = (Vec::new(), Vec::new());
    for call in scripts.script("big-orders").calls() {
        match call.with {
            With::Build { settings, .. } => built.push(settings.setting),
            With::Dispose(data) => disposed.push(data),
            _ => {}
        }
    }
    (built, disposed)
}

/// U3, G6: a component that failed in its start gets a new object also for a setting that its
/// object could take, and goes on with its data.
#[tokio::test]
async fn u3_a_failed_component_gets_a_new_object_for_a_live_setting() {
    let scripts = Scripts::new();
    let core = running(&scripts, &graph_with(1)).await;
    let [orders, big_orders, email] = ALL.map(|name| scripts.script(name));
    big_orders.keep(Keep::Count);
    big_orders.loses(Ok(Loss::None));
    push(&orders, 1).await.expect("pushed");
    email.wait_records(1).await.expect("in time");
    core.stop_component("big-orders").await.expect("it stops");
    big_orders.fail_next(Hook::Start, Error::permanent("no start"));
    let started = core.start_component("big-orders").await;
    started.expect_err("the start fails");
    wait_status(&core, "big-orders", LifecycleState::Failed).await;

    followed(&core, &graph_with(2).yaml()).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    push(&orders, 2).await.expect("pushed");
    email.wait_records(2).await.expect("in time");
    assert_eq!(counts(&scripts), [1, 2]);
    assert_eq!(big_orders.count(Hook::SettingsChanged), 0);
    let built = vec![Some(1.into()), Some(2.into())];
    assert_eq!(built_and_disposed(&scripts), (built, vec![Data::Keep]));
    assert_no_update_is_left(&core);
    core.shutdown().await.result.expect("shutdown");
}

/// U3, G6: the update waits for the step that goes on, and that step fails. The failed object
/// takes no settings: a new one has them, and does the step again.
#[tokio::test]
async fn u3_a_component_that_fails_before_it_takes_its_update_gets_a_new_object() {
    let scripts = Scripts::new();
    let core = running(&scripts, &graph_with(1)).await;
    let [orders, big_orders, email] = ALL.map(|name| scripts.script(name));
    big_orders.keep(Keep::Count);
    big_orders.loses(Ok(Loss::None));
    push(&orders, 1).await.expect("pushed");
    email.wait_records(1).await.expect("in time");
    big_orders.records_per_second(0);
    big_orders.fail_step(1, Error::permanent("a broken order"));
    push(&orders, 2).await.expect("pushed");
    big_orders.wait_count(Hook::Step, 2).await.expect("in time");
    let accepted = core.apply(graph_with(2).definition()).await;
    let revision = accepted.expect("accepted").receipt.revision;
    big_orders.full_speed();
    let settled = tokio::time::timeout(Duration::from_secs(20), core.settled(revision)).await;
    settled.expect("in time").expect("it settles");
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    push(&orders, 3).await.expect("pushed");
    email.wait_records(3).await.expect("in time");
    assert_eq!(counts(&scripts), [1, 2, 3]);
    assert_eq!(big_orders.count(Hook::SettingsChanged), 0);
    let built = vec![Some(1.into()), Some(2.into())];
    assert_eq!(built_and_disposed(&scripts), (built, vec![Data::Keep]));
    assert_no_update_is_left(&core);
    core.shutdown().await.result.expect("shutdown");
}

/// An instance whose `big-orders` was stopped when its object refused `setting: 2`.
async fn refused_at_rest(scripts: &Scripts) -> DrasiLib {
    let core = with_stopped_big_orders(scripts).await;
    let refusal = Error::permanent("scripted refusal of the update");
    scripts
        .script("big-orders")
        .fail_next(Hook::SettingsChanged, refusal);
    // P3: a host that follows the states sees that it goes from Stopped to Failed directly.
    let mut told = std::pin::pin!(core.watch());
    let states = async {
        let mut states = Vec::new();
        while told.next().await.is_some() {
            let component = core.component("big-orders").await.expect("big-orders");
            states.push(component.state);
            if component.state == LifecycleState::Failed {
                break;
            }
        }
        states.dedup();
        states
    };
    let states = tokio::time::timeout(Duration::from_secs(20), states);
    let definition = graph_with(2).yaml();
    let (states, ()) = tokio::join!(states, followed(&core, &definition));
    assert_eq!(
        states.expect("in time"),
        [LifecycleState::Stopped, LifecycleState::Failed]
    );
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    core
}

/// U4: a stopped component whose object refuses its update is Failed with the cause. It is not
/// started for that, and nothing that did not start is stopped. The rest goes on, and the
/// accepted configuration stays.
#[tokio::test]
async fn u4_a_stopped_component_that_refuses_is_failed() {
    let scripts = Scripts::new();
    let core = refused_at_rest(&scripts).await;
    let causes = core.needs_fixing().await.expect("what needs fixing");
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "big-orders");
    assert_eq!(causes[0].fix, Fix::ChangeDefinition);
    assert!(
        matches!(&causes[0].problem, Problem::UpdateRefused { cause } if cause.contains("scripted refusal")),
        "{causes:?}"
    );
    is_refused(core.start_component("big-orders").await);
    let big_orders = scripts.script("big-orders");
    let counted = [Hook::Build, Hook::Start, Hook::Stop, Hook::SettingsChanged, Hook::Dispose];
    let counted = counted.map(|hook| big_orders.count(hook));
    assert_eq!(counted, [1, 1, 1, 1, 0]);
    for name in ["orders", "email"] {
        wait_status(&core, name, LifecycleState::Running).await;
        assert_eq!(scripts.script(name).count(Hook::Stop), 0, "{name}");
    }
    assert_eq!(
        exported(&core).await,
        changed_export(&core, &graph_with(2)).await
    );
    assert_no_update_is_left(&core);
    core.shutdown().await.result.expect("shutdown");
}

/// U4, U5: the refusal does not make a stopped component one that is to run. The next
/// definition gives it a new object, and that starts when a person asks for it.
#[tokio::test]
async fn u4_a_stopped_component_that_refused_stays_stopped_after_the_next_definition() {
    let scripts = Scripts::new();
    let core = refused_at_rest(&scripts).await;
    let old = scripts.script("big-orders").objects()[0];
    followed(&core, &graph_with(3).yaml()).await;
    let objects = scripts.script("big-orders").objects();
    assert_eq!(objects.len(), 2);
    wait_status(&core, "big-orders", LifecycleState::Stopped).await;
    assert_eq!(scripts.script("big-orders").count(Hook::Start), 1);
    assert_eq!(objects[0], old);
    assert_no_update_is_left(&core);

    core.start_component("big-orders").await.expect("it starts");
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    let hooks = scripts.script("big-orders").hooks();
    let started = hooks.iter().filter(|(hook, _)| *hook == Hook::Start);
    let started: Vec<_> = started.map(|(_, object)| *object).collect();
    assert_eq!(started, objects);
    core.shutdown().await.result.expect("shutdown");
}

/// U3: a component at rest takes its settings in a stopped instance too, on the object that
/// it has, and the start of the instance starts that object.
#[tokio::test]
async fn u3_a_component_at_rest_takes_an_update_in_a_stopped_instance() {
    let scripts = Scripts::new();
    let core = running(&scripts, &graph_with(1)).await;
    let big_orders = scripts.script("big-orders");
    big_orders.loses(Ok(Loss::None));
    let object = big_orders.objects()[0];
    core.stop().await.expect("it stops");
    let mark = scripts.mark();
    followed(&core, &graph_with(2).yaml()).await;
    let calls = life_since(&scripts, mark);
    assert_eq!(
        hooks(&calls, "big-orders"),
        [(Hook::SettingsChanged, object)]
    );
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_no_update_is_left(&core);

    core.start().await.expect("it starts");
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    assert_eq!(
        hooks(&life_since(&scripts, mark), "big-orders"),
        [(Hook::SettingsChanged, object), (Hook::Start, object)]
    );
    core.shutdown().await.result.expect("shutdown");
}

/// U3: a component whose `stop` failed is in Stopping. It takes the update there, and a retry
/// stops it.
#[tokio::test]
async fn u3_a_component_whose_stop_failed_takes_an_update() {
    let scripts = Scripts::new();
    let core = running(&scripts, &graph_with(1)).await;
    let big_orders = scripts.script("big-orders");
    big_orders.loses(Ok(Loss::None));
    big_orders.fail_next(Hook::Stop, Error::permanent("no stop"));
    let stopped = core.stop_component("big-orders").await;
    stopped.expect_err("the stop fails");
    wait_status(&core, "big-orders", LifecycleState::Stopping).await;
    let object = big_orders.objects()[0];
    let mark = scripts.mark();
    followed(&core, &graph_with(2).yaml()).await;
    assert_eq!(
        hooks(&life_since(&scripts, mark), "big-orders"),
        [(Hook::SettingsChanged, object)]
    );
    wait_status(&core, "big-orders", LifecycleState::Stopping).await;
    assert_no_update_is_left(&core);

    let retried = core.retry_component("big-orders").await;
    retried.expect("the retry");
    wait_status(&core, "big-orders", LifecycleState::Stopped).await;
    assert_eq!(
        hooks(&life_since(&scripts, mark), "big-orders"),
        [(Hook::SettingsChanged, object), (Hook::Stop, object)]
    );
    core.shutdown().await.result.expect("shutdown");
}

/// U4: the new settings of a component at rest name a secret that the store does not have.
/// The object cannot take them, so the component is Failed, and the rest goes on.
#[tokio::test]
async fn u4_a_setting_without_a_value_fails_a_component_at_rest() {
    let scripts = Scripts::new();
    let with_password = |name: &str| {
        let email = format!("    config: {{password: '${{secret:vault/{name}}}'}}\n");
        let graph = Graph {
            email: Some(email),
            ..Graph::default()
        };
        graph.yaml() + "secretStores:\n  vault: {kind: drasi.secret-store/application}\n"
    };
    let vault = host_resources().with_secret("vault", "key", "made-up-for-this-test");
    let program = builder(&scripts, &with_password("key"));
    let program = program.with_plugins(&Plugins::new(Arc::new(vault)));
    let core = program.build().await.expect("the instance builds");
    core.start().await.expect("the instance starts");
    let email = scripts.script("email");
    email.loses(Ok(Loss::None));
    core.stop_component("email").await.expect("it stops");
    let mark = scripts.mark();
    followed(&core, &with_password("absent")).await;
    wait_status(&core, "email", LifecycleState::Failed).await;
    let causes = core.needs_fixing().await.expect("what needs fixing");
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "email");
    assert!(
        matches!(&causes[0].problem, Problem::UpdateRefused { .. }),
        "{causes:?}"
    );
    assert_eq!(life_since(&scripts, mark), []);
    for name in ["orders", "big-orders"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    core.shutdown().await.result.expect("shutdown");
}

/// P9: a stop request for a Blocked component that takes its settings is answered after that
/// hook. It calls no `stop`, and the component does not start when its producer comes.
#[tokio::test]
async fn p9_a_stop_request_waits_for_the_settings_of_a_component_at_rest() {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.loses(Ok(Loss::None));
    let program = builder(&scripts, &email_with(1, false));
    let core = program.build().await.expect("the instance builds");
    core.start().await.expect("the instance starts");
    wait_status(&core, "email", LifecycleState::Blocked).await;
    let gate = email.hold(Hook::SettingsChanged);
    let definition = GraphDefinition::from_yaml(&email_with(2, false)).expect("a definition");
    let accepted = core.apply(definition).await.expect("accepted");
    gate.entered().await.expect("in time");
    let mut stop = Box::pin(core.stop_component("email"));
    // The request is sent, and other requests are answered meanwhile.
    for _ in 0..20 {
        tokio::select! {
            biased;
            answer = &mut stop => panic!("the stop was answered in the hook: {answer:?}"),
            status = core.status() => status.map(drop).expect("a status"),
        }
    }
    gate.release();
    stop.await.expect("it stops");
    let settled = core.settled(accepted.revision);
    let settled = tokio::time::timeout(Duration::from_secs(20), settled).await;
    settled.expect("in time").expect("it settles");
    // Its producer is absent still.
    wait_status(&core, "email", LifecycleState::Blocked).await;

    followed(&core, &email_with(2, true)).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    wait_status(&core, "email", LifecycleState::Stopped).await;
    let counted = [Hook::SettingsChanged, Hook::Start, Hook::Stop];
    assert_eq!(counted.map(|hook| email.count(hook)), [1, 0, 0]);
    core.shutdown().await.result.expect("shutdown");
}

// ---------------------------------------------------------------------
// U3 and U4. The words of a request: `replace` and `begin_again`.
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Word {
    Replace,
    BeginAgain,
}

const WORDS: [Word; 2] = [Word::Replace, Word::BeginAgain];

impl Word {
    /// The request with this word for the component `name`.
    fn of<'a, T>(self, request: ChangeRequest<'a, T>, name: &str) -> ChangeRequest<'a, T> {
        match self {
            Self::Replace => request.replace(name),
            Self::BeginAgain => request.begin_again(name),
        }
    }

    fn loses(self) -> Loss {
        match self {
            Self::Replace => Loss::Object,
            Self::BeginAgain => Loss::Data,
        }
    }
}

/// A request that changes nothing of the configuration.
fn no_change() -> Request {
    Request::merge(GraphDefinition::new())
}

/// The request is accepted, and the graph has followed it.
async fn carried_out(core: &DrasiLib, change: ChangeRequest<'_, ApplyOutcome>) -> ApplyOutcome {
    let accepted = change.await.expect("accepted");
    let settled = core.settled(accepted.revision);
    let settled = tokio::time::timeout(Duration::from_secs(20), settled).await;
    settled.expect("in time").expect("it settles");
    assert_no_update_is_left(core);
    accepted
}

/// The running example, in which `big-orders` has counted two orders.
async fn counting(scripts: &Scripts, graph: &Graph) -> DrasiLib {
    scripts.script("big-orders").keep(Keep::Count);
    let core = running(scripts, graph).await;
    for number in 1..=2 {
        let pushed = push(&scripts.script("orders"), number).await;
        pushed.expect("pushed");
    }
    let email = scripts.script("email");
    email.wait_records(2).await.expect("in time");
    core
}

/// U3, G6: the word alone gives a new object, which goes on with the data. The settings are
/// the same, so the type, which would answer that the data is lost, gets no question.
#[tokio::test]
async fn g6_replace_gives_a_new_object_that_goes_on() {
    let scripts = Scripts::new();
    let core = counting(&scripts, &graph_with(1)).await;
    let big_orders = scripts.script("big-orders");
    big_orders.loses(Ok(Loss::Data));
    let mark = scripts.mark();
    let before = revision(&core);
    let change = core.apply(no_change()).replace("big-orders");
    let accepted = carried_out(&core, change).await;
    assert_eq!(accepted.revision, before + 1);
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    push(&scripts.script("orders"), 3).await.expect("pushed");
    let email = scripts.script("email");
    email.wait_records(3).await.expect("in time");
    assert_eq!(counts(&scripts), [1, 2, 3]);
    assert_eq!(big_orders.count(Hook::Loses), 0);
    let [old, new] = big_orders.objects()[..] else {
        panic!("{:?}", big_orders.objects());
    };
    let calls = life_since(&scripts, mark);
    assert_eq!(
        hooks(&calls, "big-orders"),
        [
            (Hook::Build, new),
            (Hook::Initialize, new),
            (Hook::Stop, old),
            (Hook::Start, new),
            (Hook::Dispose, old)
        ]
    );
    assert_eq!(calls.len(), 5, "{calls:?}");
    assert_eq!(built_and_disposed(&scripts).1, [Data::Keep]);
    core.shutdown().await.result.expect("shutdown");
}

/// U3, B6, B7: the word alone empties the component, and each reader after it begins again
/// on the object that it has. `tally` counts what `big-orders` sends, and `audit` gets its count.
#[tokio::test]
async fn b7_begin_again_empties_the_component_and_its_readers() {
    let scripts = Scripts::new();
    let tally = format!(
        "    inputs: [orders]\n  tally:\n    kind: {MODEL}\n    bootstrap: none\n    inputs: [big-orders]\n"
    );
    let graph = Graph {
        big_orders: tally,
        ..Graph::default()
    };
    let audit = format!("  audit:\n    kind: {REACTION}\n    inputs: [tally]\n");
    let graph = Graph {
        email: Some(audit),
        ..graph
    };
    scripts.script("tally").keep(Keep::Count);
    let core = counting(&scripts, &graph).await;
    let audit = scripts.script("audit");
    audit.wait_records(2).await.expect("in time");
    let big_orders = scripts.script("big-orders");
    let mark = scripts.mark();
    let change = core.apply(no_change()).begin_again("big-orders");
    carried_out(&core, change).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    push(&scripts.script("orders"), 3).await.expect("pushed");
    let email = scripts.script("email");
    email.wait_records(3).await.expect("in time");
    audit.wait_records(3).await.expect("in time");
    assert_eq!(counts(&scripts), [1, 2, 1]);
    let tallied = audit.received();
    let tallied: Vec<_> = tallied.iter().map(|it| it.whole_number("count")).collect();
    assert_eq!(tallied, [1, 2, 1].map(Some));
    assert_eq!(big_orders.count(Hook::Loses), 0);
    assert_eq!(big_orders.objects().len(), 2);
    assert_eq!(built_and_disposed(&scripts).1, [Data::Keep]);
    let calls = life_since(&scripts, mark);
    let others = calls.iter().filter(|call| call.component != "big-orders");
    assert_eq!(others.count(), 0, "{calls:?}");
    core.shutdown().await.result.expect("shutdown");
}

/// U3, G6: the type says that the change loses nothing, and the word asks for more.
#[tokio::test]
async fn u3_begin_again_with_a_live_setting_loses_the_data() {
    let scripts = Scripts::new();
    let core = counting(&scripts, &graph_with(1)).await;
    let big_orders = scripts.script("big-orders");
    big_orders.loses(Ok(Loss::None));
    let change = core.apply(graph_with(2).definition());
    carried_out(&core, change.begin_again("big-orders")).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    push(&scripts.script("orders"), 3).await.expect("pushed");
    let email = scripts.script("email");
    email.wait_records(3).await.expect("in time");
    assert_eq!(counts(&scripts), [1, 2, 1]);
    assert_eq!(big_orders.count(Hook::SettingsChanged), 0);
    let built = vec![Some(1.into()), Some(2.into())];
    assert_eq!(built_and_disposed(&scripts), (built, vec![Data::Keep]));
    core.shutdown().await.result.expect("shutdown");
}

/// U3, P9: a word gives a new object to a component at rest, and starts nothing: one that a
/// person stopped, one that is Blocked, and one of a stopped instance.
#[tokio::test]
async fn u3_a_word_does_not_start_a_component_at_rest() {
    for word in WORDS {
        let scripts = Scripts::new();
        let core = with_stopped_big_orders(&scripts).await;
        let big_orders = scripts.script("big-orders");
        carried_out(&core, word.of(core.apply(no_change()), "big-orders")).await;
        wait_status(&core, "big-orders", LifecycleState::Stopped).await;
        assert_eq!(big_orders.objects().len(), 2, "{word:?}");
        assert_eq!(big_orders.count(Hook::Start), 1, "{word:?}");

        core.stop().await.expect("the instance stops");
        let mark = scripts.mark();
        carried_out(&core, word.of(core.apply(no_change()), "email")).await;
        let calls = life_since(&scripts, mark);
        assert!(
            calls.iter().all(|call| call.hook != Hook::Start),
            "{calls:?}"
        );
        assert_eq!(scripts.script("email").objects().len(), 2, "{word:?}");
        core.start().await.expect("the instance starts");
        wait_status(&core, "email", LifecycleState::Running).await;
        let started = scripts.script("email").hooks();
        let last = started.iter().rfind(|(hook, _)| *hook == Hook::Start);
        assert_eq!(
            last.map(|(_, object)| *object),
            scripts.script("email").objects().last().copied()
        );
        core.shutdown().await.result.expect("shutdown");

        let scripts = Scripts::new();
        let program = builder(&scripts, &email_with(1, false));
        let core = program.build().await.expect("the instance builds");
        core.start().await.expect("the instance starts");
        wait_status(&core, "email", LifecycleState::Blocked).await;
        carried_out(&core, word.of(core.apply(no_change()), "email")).await;
        wait_status(&core, "email", LifecycleState::Blocked).await;
        assert_eq!(scripts.script("email").objects().len(), 2, "{word:?}");
        assert_eq!(scripts.script("email").count(Hook::Start), 0, "{word:?}");
        core.shutdown().await.result.expect("shutdown");
    }
}

/// U4: the object that refused its settings is replaced by one that has them. The data stays.
#[tokio::test]
async fn u4_replace_is_the_way_out_of_a_refused_update() {
    let scripts = Scripts::new();
    let core = counting(&scripts, &graph_with(1)).await;
    let big_orders = scripts.script("big-orders");
    big_orders.loses(Ok(Loss::None));
    let refusal = Error::permanent("scripted refusal of the update");
    big_orders.fail_next(Hook::SettingsChanged, refusal);
    followed(&core, &graph_with(2).yaml()).await;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;

    let change = core.apply(no_change()).replace("big-orders");
    carried_out(&core, change).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    push(&scripts.script("orders"), 3).await.expect("pushed");
    let email = scripts.script("email");
    email.wait_records(3).await.expect("in time");
    assert_eq!(counts(&scripts), [1, 2, 3]);
    let built = vec![Some(1.into()), Some(2.into())];
    assert_eq!(built_and_disposed(&scripts), (built, vec![Data::Keep]));
    assert_eq!(core.needs_fixing().await.expect("the causes"), []);
    core.shutdown().await.result.expect("shutdown");
}

/// Rule 17, `needsNew`: the word comes while the object takes other settings in place, and the
/// object then refuses them. The word is not lost.
#[tokio::test]
async fn u4_a_word_during_an_update_that_the_object_then_refuses_gets_a_new_object() {
    let scripts = Scripts::new();
    let core = counting(&scripts, &graph_with(1)).await;
    let big_orders = scripts.script("big-orders");
    big_orders.loses(Ok(Loss::None));
    let gate = big_orders.hold(Hook::SettingsChanged);
    let refusal = Error::permanent("scripted refusal of the update");
    big_orders.fail_next(Hook::SettingsChanged, refusal);
    let definition = GraphDefinition::from_yaml(&graph_with(2).yaml()).expect("a definition");
    core.apply(definition).await.expect("accepted");
    gate.entered().await.expect("in time");
    let change = core.apply(no_change()).replace("big-orders").await;
    change.expect("the word is accepted");
    gate.release();
    converged(&core).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    push(&scripts.script("orders"), 3).await.expect("pushed");
    let email = scripts.script("email");
    email.wait_records(3).await.expect("in time");
    assert_eq!(counts(&scripts), [1, 2, 3]);
    let built = vec![Some(1.into()), Some(2.into())];
    assert_eq!(built_and_disposed(&scripts), (built, vec![Data::Keep]));
    assert_eq!(core.needs_fixing().await.expect("the causes"), []);
    core.shutdown().await.result.expect("shutdown");
}

/// UF5, G9: a reader that lost its place is in error. Its error goes with its data: a new
/// object that goes on has it too, and one that begins again has not.
#[tokio::test]
async fn g9_replace_keeps_the_error_of_a_lost_place_and_begin_again_ends_it() {
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    let [orders, big_orders, email] = ALL.map(|name| scripts.script(name));
    push(&orders, 1).await.expect("pushed");
    email.wait_records(1).await.expect("in time");
    let port = big_orders.port("out").await.expect("the port");
    port.resize(2).await.expect("another size");
    email.records_per_second(0);
    for number in 2..=8 {
        push(&orders, number).await.expect("pushed");
    }
    big_orders.wait_records(8).await.expect("in time");
    wait_status(&core, "email", LifecycleState::Failed).await;
    email.full_speed();
    let too_slow = || async {
        let causes = core.needs_fixing().await.expect("the causes");
        matches!(&causes[..], [cause] if matches!(cause.problem, Problem::TooSlow { .. }))
    };
    assert!(too_slow().await);

    let change = core.apply(no_change()).replace("email");
    carried_out(&core, change).await;
    wait_status(&core, "email", LifecycleState::Failed).await;
    assert!(too_slow().await);
    assert_eq!(email.objects().len(), 2);

    let change = core.apply(no_change()).begin_again("email");
    carried_out(&core, change).await;
    wait_status(&core, "email", LifecycleState::Running).await;
    assert_eq!(core.needs_fixing().await.expect("the causes"), []);
    let before = email.records().len();
    push(&orders, 9).await.expect("pushed");
    email.wait_records(before + 1).await.expect("in time");
    assert_eq!(ids(&email).last().map(String::as_str), Some("9"));
    core.shutdown().await.result.expect("shutdown");
}

/// `big-orders` with an identity provider, which is declared when `corp` has a user.
fn with_corp(user: Option<&str>) -> String {
    let big_orders = "    inputs: [orders]\n    identity: corp\n    config: {needs: [identity]}\n";
    let graph = Graph {
        big_orders: big_orders.into(),
        ..Graph::default()
    };
    let corp = user.map(|user| {
        format!("identityProviders:\n  corp: {{kind: drasi.identity-provider/test, config: {{username: {user}}}}}\n")
    });
    graph.yaml() + &corp.unwrap_or_default()
}

/// The instance of [`with_corp`], in which `big-orders` has counted two orders.
async fn counting_with_corp(scripts: &Scripts) -> DrasiLib {
    scripts.script("big-orders").keep(Keep::Count);
    let program = builder(scripts, &with_corp(Some("one")));
    let program = program.with_plugins(&stores::with_identities().expect("the providers"));
    let core = program.build().await.expect("the instance builds");
    core.start().await.expect("the instance starts");
    for number in 1..=2 {
        let pushed = push(&scripts.script("orders"), number).await;
        pushed.expect("pushed");
    }
    let email = scripts.script("email");
    email.wait_records(2).await.expect("in time");
    core
}

/// B6: a component waits without an object, and the graph has its data. `begin_again` throws
/// that away; `replace` has no object to replace, and changes nothing.
#[tokio::test]
async fn b6_begin_again_reaches_the_data_of_a_component_without_an_object() {
    for (word, third) in [(Word::Replace, 3), (Word::BeginAgain, 1)] {
        let scripts = Scripts::new();
        let core = counting_with_corp(&scripts).await;
        followed(&core, &with_corp(None)).await;
        wait_status(&core, "big-orders", LifecycleState::Pending).await;
        carried_out(&core, word.of(core.apply(no_change()), "big-orders")).await;
        wait_status(&core, "big-orders", LifecycleState::Pending).await;
        followed(&core, &with_corp(Some("one"))).await;
        wait_status(&core, "big-orders", LifecycleState::Running).await;
        push(&scripts.script("orders"), 3).await.expect("pushed");
        let email = scripts.script("email");
        email.wait_records(3).await.expect("in time");
        assert_eq!(counts(&scripts), [1, 2, third], "{word:?}");
        core.shutdown().await.result.expect("shutdown");
    }
}

/// B6: the same for a component whose creation failed for good.
#[tokio::test]
async fn b6_begin_again_reaches_the_data_after_a_failed_creation() {
    let scripts = Scripts::new();
    let core = counting_with_corp(&scripts).await;
    let big_orders = scripts.script("big-orders");
    big_orders.fail_next(Hook::Initialize, Error::permanent("no mail server"));
    followed(&core, &with_corp(Some("another"))).await;
    wait_status(&core, "big-orders", LifecycleState::CreationFailed).await;
    let change = core.apply(no_change()).begin_again("big-orders");
    carried_out(&core, change).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    push(&scripts.script("orders"), 3).await.expect("pushed");
    let email = scripts.script("email");
    email.wait_records(3).await.expect("in time");
    assert_eq!(counts(&scripts), [1, 2, 1]);
    core.shutdown().await.result.expect("shutdown");
}

/// U3: a new object with another resource must go on with the data, so a component does not
/// begin again in the request that changes its resource. The refusal says what to do.
#[tokio::test]
async fn u3_begin_again_and_another_resource_take_two_requests() {
    let scripts = Scripts::new();
    let core = counting_with_corp(&scripts).await;
    let before = revision(&core);
    let another = GraphDefinition::from_yaml(&with_corp(Some("another")));
    let another = another.expect("a definition");
    let both = core.apply(another.clone()).begin_again("big-orders").await;
    let refusal = format!("{:?}", both.expect_err("it is refused"));
    assert!(
        refusal.contains("`big-orders`") && refusal.contains("in two requests"),
        "{refusal}"
    );
    assert_eq!(revision(&core), before);

    carried_out(&core, core.apply(another)).await;
    let change = core.apply(no_change()).begin_again("big-orders");
    carried_out(&core, change).await;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    push(&scripts.script("orders"), 3).await.expect("pushed");
    let email = scripts.script("email");
    email.wait_records(3).await.expect("in time");
    assert_eq!(counts(&scripts), [1, 2, 1]);
    core.shutdown().await.result.expect("shutdown");
}

/// K2, rule 14: a bootstrap provider is no sender, so the component that loads from it loses
/// nothing when it begins again.
#[tokio::test]
async fn u3_a_preview_lists_no_reader_of_a_bootstrap_provider() {
    let scripts = Scripts::new();
    let yaml = Graph::default().yaml();
    let yaml = yaml.replace("bootstrap: none", "bootstrap: { provider: history }");
    let yaml =
        yaml + "bootstrapProviders:\n  history: { kind: test.bootstrap-provider/scripted }\n";
    let program = builder(&scripts, &yaml).with_component::<ScriptedBootstrapProvider>();
    let core = program.build().await.expect("the instance builds");
    core.start().await.expect("the instance starts");
    for name in ALL {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    let preview = core.preview(no_change()).begin_again("history").await;
    let preview = preview.expect("a preview");
    assert_eq!(losses(&preview), [("history", Loss::Data)]);
    core.shutdown().await.result.expect("shutdown");
}

/// U2, rule 11: the words are a part of the request.
#[tokio::test]
async fn u2_the_same_request_id_with_another_word_is_a_conflict() {
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    let request = || core.apply(no_change()).request_id("the-request");
    let first = carried_out(&core, request().replace("email")).await;
    let again = request().replace("email").await.expect("the first answer");
    assert_eq!(again.receipt, first.receipt);
    for other in [
        request(),
        request().begin_again("email"),
        request().replace("big-orders"),
        request().replace("email").begin_again("email"),
    ] {
        let refused = other.await.expect_err("another request");
        assert!(
            matches!(refused, DrasiError::RequestConflict { .. }),
            "{refused:?}"
        );
    }
    assert_eq!(revision(&core), first.revision);
    assert_eq!(scripts.script("email").objects().len(), 2);
    core.shutdown().await.result.expect("shutdown");
}

fn losses(preview: &Preview) -> Vec<(&str, Loss)> {
    let losses = preview.loses.iter();
    let losses = losses.map(|it| (it.component.as_str(), it.loss));
    losses.collect()
}

/// What the plans of the change lose, and what it removes.
fn losses_in(change: &ConfigurationChange) -> Vec<Loss> {
    let operations = change.operations.iter();
    let losses = operations.filter_map(|operation| match operation {
        ConfigurationOperation::Updated { plan, .. } => plan.as_ref().map(|plan| plan.loses),
        _ => None,
    });
    losses.filter(|loss| *loss != Loss::None).collect()
}

/// U2, rules 12 and 14: a preview says what each component would lose, the readers of one that
/// begins again included, and stores nothing. The request itself then has the same plans.
#[tokio::test]
async fn u3_a_preview_says_what_is_lost() {
    let with = |config: &str, has_email: bool| Graph {
        big_orders: format!("    inputs: [orders]\n    config: {{{config}}}\n"),
        email: has_email.then(String::new),
        audit: true,
        ..Graph::default()
    };
    let begun_again = [("audit", Loss::Data), ("big-orders", Loss::Data), ("email", Loss::Data)];
    let live = with("liveSetting: 1", true);
    let kept = with("keptSetting: 1", true);
    let other = with("setting: 1", true);
    let without_email = with("", false);
    let (replace, begin_again) = (&["big-orders"][..], &["big-orders"][..]);
    let cases: [(&Graph, &[&str], &[&str], &[(&str, Loss)]); 8] = [
        (&live, &[], &[], &[]),
        (&kept, &[], &[], &[("big-orders", Loss::Object)]),
        (&other, &[], &[], &begun_again),
        (&live, replace, &[], &[("big-orders", Loss::Object)]),
        (&live, &[], begin_again, &begun_again),
        (&live, &["email"], begin_again, &begun_again),
        (&without_email, &[], &[], &[("email", Loss::Data)]),
        // A reader of nobody: only itself.
        (
            &live,
            &["email"],
            &["audit"],
            &[("audit", Loss::Data), ("email", Loss::Object)],
        ),
    ];
    for (graph, replace, begin_again, expected) in cases {
        let scripts = Scripts::new();
        let core = running(&scripts, &with("", true)).await;
        let mark = scripts.mark();
        let before = revision(&core);
        let mut preview = core.preview(graph.definition());
        let mut change = core.apply(graph.definition());
        for name in replace {
            preview = preview.replace(*name);
            change = change.replace(*name);
        }
        for name in begin_again {
            preview = preview.begin_again(*name);
            change = change.begin_again(*name);
        }
        let preview = preview.await.expect("a preview");
        assert_eq!(losses(&preview), expected);
        assert_eq!(revision(&core), before);
        assert_eq!(life_since(&scripts, mark), []);
        let accepted = carried_out(&core, change).await;
        assert_eq!(losses_in(&accepted.change), losses_in(&preview.change));
        core.shutdown().await.result.expect("shutdown");
    }
}

// ---------------------------------------------------------------------
// U7. The end of the orphan clean-up.
// ---------------------------------------------------------------------

/// A store that keeps data, and that lists nobody when it may.
struct Listed {
    may_list: Arc<Semaphore>,
}

#[async_trait]
impl StateStore for Listed {
    async fn create_indexes(
        &self,
        scope: &str,
        owner: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        InMemoryStateStore.create_indexes(scope, owner).await
    }

    fn durability(&self) -> StorageDurability {
        StorageDurability::LOCAL_PROCESS_RESTART
    }

    async fn inventory(&self) -> Result<StoreInventory, IndexError> {
        let _may = self.may_list.acquire().await.expect("it stays open");
        Ok(StoreInventory::Listed {
            owners: Vec::new(),
            unmapped: Vec::new(),
        })
    }
}

/// The clean-up of a start ends when the graph is at rest, and nothing else changes then.
#[tokio::test]
async fn u7_watch_tells_the_end_of_the_orphan_clean_up() {
    let scripts = Scripts::new();
    let may_list = Arc::new(Semaphore::new(0));
    let store = Listed {
        may_list: may_list.clone(),
    };
    let definition = Graph::default().yaml() + stores::STORE;
    let program = builder(&scripts, &definition).with_state_store("disk", Arc::new(store));
    let core = program.build().await.expect("the instance builds");
    core.start().await.expect("the instance starts");
    let settled = core.settled(revision(&core)).await;
    settled.expect("it settles");

    let mut told = std::pin::pin!(core.watch());
    let first = told.next().await.expect("a status");
    assert_eq!(first.orphan_cleanup.phase, PruningPhase::Inventorying);
    may_list.add_permits(1);
    let done = async {
        while let Some(status) = told.next().await {
            if status.orphan_cleanup.is_done() {
                return status;
            }
        }
        panic!("the stream ended");
    };
    let done = tokio::time::timeout(Duration::from_secs(20), done).await;
    let done = done.expect("the end is told");
    assert_eq!(done.orphan_cleanup.phase, PruningPhase::Finished);
    assert_eq!(done.orphan_cleanup.run, first.orphan_cleanup.run);
    core.shutdown().await.result.expect("shutdown");
}

// ---------------------------------------------------------------------
// U8. Snapshots and export, on the default memory store.
// ---------------------------------------------------------------------

/// U8: a snapshot is a named copy of the configuration; restoring it is a
/// change like any other, with a new revision.
#[tokio::test]
async fn u8_a_snapshot_is_taken_listed_restored_and_deleted() {
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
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
    scripts
        .script("audit")
        .wait_count(Hook::Dispose, 1)
        .await
        .expect("in time");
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
    let scripts = Scripts::new();
    let core = running(&scripts, &Graph::default()).await;
    assert_eq!(
        exported(&core).await,
        changed_export(&core, &Graph::default()).await
    );
    let applied = Graph {
        orders: setting(7),
        email: Some("    autoStart: false\n".into()),
        audit: true,
        ..Graph::default()
    };
    core.apply(applied.definition()).await.expect("accepted");
    assert_eq!(exported(&core).await, changed_export(&core, &applied).await);
    core.shutdown().await.result.expect("shutdown");
}
