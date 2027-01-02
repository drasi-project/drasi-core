// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The settings of the data flow in a definition, the switch of a component and what
//! its status says, through the public API of DrasiLib only.
//!
//! The scripted source `orders` feeds the scripted reactions `email` and `audit`.

use std::sync::Arc;

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{ExportOptions, GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    management::Request,
    status::{Activity, Fix, Flow, Problem, Reader},
    DrasiError, DrasiLib, DrasiLibBuilder,
};
use drasi_scripted_components::{Hook, Script, ScriptedSource, Scripts};

use crate::real_query::{builder, in_time, settled, waits};
use crate::stores;
use crate::support::{kept_store::KeptStore, scripted_instance::starts_without, wait_status};

const DEFINITION: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted, ports: { out: { buffer: 2 } } }
reactions:
  email: { kind: test.reaction/scripted, inputs: [orders] }
  audit: { kind: test.reaction/scripted, inputs: [orders] }
";

async fn running(scripts: &Scripts, definition: &str) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, definition).build().await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    Ok(core)
}

fn order(id: &str) -> Change {
    Change::insert(Node::new("Order", id))
}

async fn push(orders: &Script, id: &str) -> anyhow::Result<()> {
    let pushed = orders.push("out", order(id)).await;
    pushed.map_err(anyhow::Error::msg)
}

fn ids(script: &Script) -> Vec<String> {
    let received = script.received();
    let ids = received.iter().filter_map(|change| change.item());
    ids.map(|item| match item {
        Item::Node(node) => node.id().to_string(),
        other => format!("{other:?}"),
    })
    .collect()
}

async fn refused(definition: &str) -> String {
    match builder(&Scripts::new(), definition).build().await {
        Ok(_) => panic!("the instance was built"),
        Err(error) => format!("{error:#}"),
    }
}

async fn readers(core: &DrasiLib, name: &str) -> anyhow::Result<Vec<Reader>> {
    Ok(core.component(name).await?.readers)
}

// ---------------------------------------------------------------------
// The settings (C2, C5, S8).
// ---------------------------------------------------------------------

/// `audit` works on one order while three more come: the buffer of two is full, so the
/// oldest order that `audit` has not processed goes.
#[tokio::test]
async fn g9_a_reader_that_loses_its_place_fails_alone_and_a_person_starts_it() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let core = running(&scripts, DEFINITION).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    let audit = scripts.script("audit");
    let held = audit.hold_step();
    for (number, id) in ["1", "2", "3"].into_iter().enumerate() {
        push(&orders, id).await?;
        waits(&email, number + 1).await?;
    }
    held.release();
    wait_status(&core, "audit", LifecycleState::Failed).await;
    settled(&core).await?;

    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "audit");
    assert_eq!(causes[0].fix, Fix::Start);
    let Problem::TooSlow { inputs } = &causes[0].problem else {
        panic!("{causes:?}");
    };
    assert_eq!(
        (inputs[0].port.as_str(), inputs[0].from.as_str()),
        ("in", "orders")
    );
    assert_eq!(inputs[0].buffer, "sources.orders.ports.out.buffer");
    let said = causes[0].to_string();
    assert!(
        said.contains("too slow to keep up with its input `orders`"),
        "{said}"
    );
    assert!(said.contains("a sender of its own"), "{said}");
    // The status of the one component says the same, and that of the others nothing.
    assert_eq!(core.component("audit").await?.needs_fixing, causes);
    assert_eq!(core.component("email").await?.needs_fixing, []);
    let audits = readers(&core, "orders").await?;
    let audits = audits.iter().find(|reader| reader.name == "audit");
    assert_eq!(audits.map(|reader| reader.activity), Some(Activity::Failed));

    // `orders` and `email` go on.
    push(&orders, "4").await?;
    waits(&email, 4).await?;
    assert_eq!(ids(&email), ["1", "2", "3", "4"]);
    assert_eq!(orders.count(Hook::Stop), 0);

    // It starts completely (B6): from the present state, and then the changes.
    let before = audit.records().len();
    orders.present_state([order("1"), order("2"), order("3"), order("4")]);
    in_time("the start of audit", core.start_component("audit")).await?;
    settled(&core).await?;
    push(&orders, "5").await?;
    waits(&email, 5).await?;
    in_time("the stop", core.stop()).await?;
    assert_eq!(core.needs_fixing().await?, []);
    let after: Vec<_> = audit.records()[before..].to_vec();
    let after = after.iter().flat_map(|record| record.changes().to_vec());
    let after: Changes = after.collect();
    assert_eq!(after.len(), 5);
    assert_eq!(ids(&audit).last().map(String::as_str), Some("5"));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A port without a size of its own has the one of `defaults`.
#[tokio::test]
async fn c2_the_default_size_of_a_buffer_is_in_defaults() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let definition = DEFINITION
        .replace(", ports: { out: { buffer: 2 } }", "")
        .replace("version: 1", "version: 1\ndefaults: { buffer: 2 }");
    let core = running(&scripts, &definition).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    let held = scripts.script("audit").hold_step();
    for (number, id) in ["1", "2", "3"].into_iter().enumerate() {
        push(&orders, id).await?;
        waits(&email, number + 1).await?;
    }
    held.release();
    wait_status(&core, "audit", LifecycleState::Failed).await;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The join of `email` has the first order of `orders` only. It waits for `returns`,
/// which lags, until the window is over, and gives the earlier record first.
#[tokio::test]
async fn c5_the_join_waits_for_the_window_of_the_definition() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    for (window, expected, late) in
        [("", ["1", "2"], 1), ("reorderWindowMs: 2000, ", ["2", "1"], 0)]
    {
        let scripts = if window.is_empty() {
            scripts.clone()
        } else {
            Scripts::new()
        };
        let definition = format!(
            "
version: 1
sources:
  orders: {{ kind: test.source/scripted }}
  returns: {{ kind: test.source/scripted }}
reactions:
  email:
    {{ kind: test.reaction/scripted, {window}config: {{ inputs: [a, b] }}, bootstrap: none,
      inputs: [{{ from: orders, toPort: a }}, {{ from: returns, toPort: b }}] }}
"
        );
        let core = running(&scripts, &definition).await?;
        let (orders, returns) = (scripts.script("orders"), scripts.script("returns"));
        let email = scripts.script("email");
        let at = |id, millis| order(id).at(SourceTime::from_millis(millis));
        orders
            .push("out", at("1", 2000))
            .await
            .map_err(anyhow::Error::msg)?;
        if window.is_empty() {
            waits(&email, 1).await?;
        }
        returns
            .push("out", at("2", 1000))
            .await
            .map_err(anyhow::Error::msg)?;
        waits(&email, 2).await?;
        assert_eq!(ids(&email), expected, "{window}");
        assert_eq!(core.component("email").await?.late, late, "{window}");
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

#[tokio::test]
async fn a_wrong_setting_of_the_flow_is_refused_at_its_place() {
    let port = "ports: { out: { buffer: 2 } }";
    for (from, to, place, why) in [
        (
            port,
            "ports: { out: { buffer: 0 } }",
            "sources.orders.ports.out.buffer",
            "at least 1",
        ),
        (
            port,
            "ports: { other: { buffer: 2 } }",
            "sources.orders.ports.other",
            "no port `other`",
        ),
        (
            port,
            "reorderWindowMs: 5",
            "sources.orders.reorderWindowMs",
            "no input",
        ),
        (
            "audit: { ",
            "audit: { ports: { in: { buffer: 2 } }, ",
            "reactions.audit.ports.in.buffer",
            "output port",
        ),
        (
            "version: 1",
            "version: 1\ndefaults: { buffer: 0 }",
            "defaults.buffer",
            "at least 1",
        ),
    ] {
        let error = refused(&DEFINITION.replace(from, to)).await;
        assert!(
            error.contains(place) && error.contains(why),
            "{to}: {error}"
        );
    }
}

/// P4: a failure of a component changes no other one, so no connection says that it does:
/// the key that held such a setting is gone.
#[tokio::test]
async fn p4_a_connection_that_passes_failures_on_is_refused() {
    for key in ["propagateFailure", "fenceProducerOnFailure"] {
        let input = format!("inputs: [{{ from: orders, policy: {{ {key}: false }} }}]");
        let error = refused(&DEFINITION.replace("inputs: [orders]", &input)).await;
        assert!(
            error.contains("reactions.audit.inputs[0].policy"),
            "{error}"
        );
        assert!(error.contains("a connection has no settings"), "{error}");
    }
}

/// C5: a component orders its inputs itself, by one setting. What did it before is refused
/// with the name of that setting.
#[tokio::test]
async fn c5_what_ordered_inputs_before_is_refused_with_what_to_write() {
    let error = refused(&DEFINITION.replace("audit: { ", "audit: { inputMerge: eventTime, ")).await;
    assert!(error.contains("reactions.audit.inputMerge"), "{error}");
    assert!(error.contains("`reorderWindowMs`"), "{error}");

    let merge = "
continuousModels:
  ordered: { kind: drasi.continuous-model/source-time-merge, inputs: [orders] }
reactions:";
    let error = refused(&DEFINITION.replace("\nreactions:", merge)).await;
    assert!(error.contains("continuousModels.ordered.kind"), "{error}");
    assert!(error.contains("is not registered"), "{error}");
    assert!(error.contains("`reorderWindowMs`"), "{error}");
}

/// What is written stays, and a default is not written into the components.
#[tokio::test]
async fn an_export_has_the_settings_of_the_flow_as_they_were_written() -> anyhow::Result<()> {
    let definition = DEFINITION
        .replace(
            "version: 1",
            "version: 1\ndefaults: { buffer: 50, reorderWindowMs: 5 }",
        )
        .replace(
            "audit: { ",
            "audit: { reorderWindowMs: 7, bootstrap: none, ",
        );
    let scripts = Scripts::new();
    let core = running(&scripts, &definition).await?;
    let exported = core.export_definition(ExportOptions::default()).await?;
    let written = serde_json::to_value(&exported)?;
    assert_eq!(written["defaults"]["buffer"], 50);
    assert_eq!(written["defaults"]["reorderWindowMs"], 5);
    assert_eq!(written["sources"]["orders"]["ports"]["out"]["buffer"], 2);
    assert_eq!(written["reactions"]["audit"]["reorderWindowMs"], 7);
    assert_eq!(written["reactions"]["audit"]["bootstrap"], "none");
    let email = &written["reactions"]["email"];
    assert!(
        email.get("reorderWindowMs").is_none() && email.get("bootstrap").is_none(),
        "{email}"
    );
    // The export is the same graph: nothing changes with it.
    let preview = core.preview(exported).await?;
    assert!(preview.change.operations.is_empty(), "{preview:?}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// The switch (F1 to F3, G3).
// ---------------------------------------------------------------------

#[tokio::test]
async fn g3_the_switch_stays_as_the_user_set_it() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, DEFINITION).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    let audit = scripts.script("audit");
    let revision = core.configuration()?.revision;
    core.set_flow("audit", Flow::Off).await?;
    // It is there already, so nothing changes.
    core.set_flow("audit", Flow::Off).await?;
    assert_eq!(core.component("audit").await?.flow, Flow::Off);
    assert_eq!(
        core.component("audit").await?.state,
        LifecycleState::Running
    );
    assert_eq!(core.configuration()?.revision, revision);
    push(&orders, "1").await?;
    waits(&email, 1).await?;
    let seen = readers(&core, "orders").await?;
    let of = |name: &str| seen.iter().find(|reader| reader.name == name).cloned();
    let audits = of("audit").ok_or_else(|| anyhow::anyhow!("{seen:?}"))?;
    assert_eq!((audits.activity, audits.behind), (Activity::Stopped, 1));
    assert_eq!(of("email").map(|reader| reader.behind), Some(0));

    // Over a stop and a new start.
    in_time("the stop", core.stop_component("audit")).await?;
    core.set_flow("audit", Flow::On).await?;
    core.set_flow("audit", Flow::Off).await?;
    in_time("the start", core.start_component("audit")).await?;
    settled(&core).await?;
    assert_eq!(core.component("audit").await?.flow, Flow::Off);
    assert_eq!(audit.records().len(), 0);

    core.set_flow("audit", Flow::On).await?;
    waits(&audit, 1).await?;
    assert_eq!(ids(&audit), ["1"]);
    assert_eq!(audit.count(Hook::Start), 2);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn f2_a_drain_processes_what_waited_and_nothing_after_it() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let definition = DEFINITION.replace("buffer: 2", "buffer: 9");
    let core = running(&scripts, &definition).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    let audit = scripts.script("audit");
    let held = audit.hold_step();
    push(&orders, "1").await?;
    push(&orders, "2").await?;
    in_time("the step", held.entered())
        .await
        .map_err(anyhow::Error::msg)?;
    core.set_flow("audit", Flow::Drain).await?;
    assert_eq!(core.component("audit").await?.flow, Flow::Drain);
    push(&orders, "3").await?;
    held.release();
    waits(&audit, 2).await?;
    in_time("the drain", async {
        while core.component("audit").await?.flow != Flow::Off {
            tokio::task::yield_now().await;
        }
        Ok::<_, DrasiError>(())
    })
    .await?;
    waits(&email, 3).await?;
    assert_eq!(ids(&audit), ["1", "2"]);
    core.set_flow("audit", Flow::On).await?;
    waits(&audit, 3).await?;
    assert_eq!(ids(&audit), ["1", "2", "3"]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The stop has its effect at once: the step that was open is dropped, and what waited
/// comes when the switch is on again.
#[tokio::test]
async fn f2_a_stop_ends_a_drain_and_what_waited_comes_later() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let definition = DEFINITION.replace("buffer: 2", "buffer: 9");
    let core = running(&scripts, &definition).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    let audit = scripts.script("audit");
    let held = audit.hold_step();
    push(&orders, "1").await?;
    push(&orders, "2").await?;
    in_time("the step", held.entered())
        .await
        .map_err(anyhow::Error::msg)?;
    core.set_flow("audit", Flow::Drain).await?;
    assert_eq!(core.component("audit").await?.flow, Flow::Drain);
    core.set_flow("audit", Flow::Off).await?;
    let info = core.component("audit").await?;
    assert_eq!(
        (info.state, info.flow),
        (LifecycleState::Running, Flow::Off)
    );
    // It is there already, so nothing changes.
    core.set_flow("audit", Flow::Off).await?;
    held.release();
    push(&orders, "3").await?;
    waits(&email, 3).await?;
    let seen = readers(&core, "orders").await?;
    let reader = seen.iter().find(|reader| reader.name == "audit");
    let reader = reader.ok_or_else(|| anyhow::anyhow!("{seen:?}"))?;
    assert_eq!((reader.activity, reader.behind), (Activity::Stopped, 3));
    assert!(ids(&audit).is_empty());
    core.set_flow("audit", Flow::On).await?;
    waits(&audit, 3).await?;
    assert_eq!(ids(&audit), ["1", "2", "3"]);
    assert_eq!(audit.count(Hook::Stop), 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// F3: a source whose switch is off is told so at each push, and nothing is kept.
#[tokio::test]
async fn f3_a_push_of_a_source_that_is_switched_off_is_refused() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, DEFINITION).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    core.set_flow("orders", Flow::Off).await?;
    assert!(push(&orders, "1").await.is_err());
    core.set_flow("orders", Flow::On).await?;
    push(&orders, "2").await?;
    waits(&email, 1).await?;
    assert_eq!(ids(&email), ["2"]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// G3: also over a failure, and before the first start.
#[tokio::test]
async fn g3_the_switch_can_be_set_in_any_state() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, DEFINITION).await?;
    let (orders, audit) = (scripts.script("orders"), scripts.script("audit"));
    audit.fail_step(1, Error::permanent("no paper"));
    push(&orders, "1").await?;
    wait_status(&core, "audit", LifecycleState::Failed).await;
    core.set_flow("audit", Flow::Off).await?;
    in_time("the retry", core.retry_component("audit")).await?;
    settled(&core).await?;
    let info = core.component("audit").await?;
    assert_eq!(
        (info.state, info.flow),
        (LifecycleState::Running, Flow::Off)
    );
    core.set_flow("audit", Flow::On).await?;
    waits(&audit, 1).await?;
    assert_eq!(ids(&audit), ["1"]);
    let nobody = core.set_flow("nobody", Flow::Off).await;
    assert!(matches!(nobody, Err(DrasiError::NotFound { .. })));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn g3_the_switch_can_be_set_before_the_first_start() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = builder(&scripts, DEFINITION).build().await?;
    core.set_flow("audit", Flow::Off).await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    push(&scripts.script("orders"), "1").await?;
    waits(&scripts.script("email"), 1).await?;
    assert_eq!(core.component("audit").await?.flow, Flow::Off);
    assert_eq!(scripts.script("audit").records().len(), 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// The switch is as the user left it (G3, A13, LG5).
// ---------------------------------------------------------------------

/// The next process on this store.
async fn next_process(store: &KeptStore) -> anyhow::Result<(Scripts, DrasiLib)> {
    let scripts = Scripts::new();
    let core = started_on(store, builder(&scripts, DEFINITION)).await?;
    Ok((scripts, core))
}

async fn started_on(store: &KeptStore, program: DrasiLibBuilder) -> anyhow::Result<DrasiLib> {
    let program = program.with_configuration_store(Arc::new(store.clone()));
    let core = program.build().await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    Ok(core)
}

async fn ends(core: DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The switch of `audit`, which runs, is so: it gets the next order only when it is on.
async fn its_switch_is(
    flow: Flow,
    (scripts, core): (&Scripts, &DrasiLib),
    id: &str,
) -> anyhow::Result<()> {
    let info = core.component("audit").await?;
    assert_eq!((info.state, info.flow), (LifecycleState::Running, flow));
    let (audit, email) = (scripts.script("audit"), scripts.script("email"));
    let before = (audit.records().len(), email.records().len());
    push(&scripts.script("orders"), id).await?;
    waits(&email, before.1 + 1).await?;
    in_time("the data", core.idle()).await?;
    let is_on = flow == Flow::On;
    assert_eq!(audit.records().len(), before.0 + usize::from(is_on), "{id}");
    Ok(())
}

#[tokio::test]
async fn a13_a_switch_is_as_the_user_left_it_after_a_restart() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let mut is = Flow::On;
    for (at, set) in [Flow::Off, Flow::On, Flow::Off, Flow::On]
        .into_iter()
        .enumerate()
    {
        let (scripts, core) = next_process(&store).await?;
        its_switch_is(is, (&scripts, &core), &at.to_string()).await?;
        core.set_flow("audit", set).await?;
        is = set;
        ends(core).await?;
    }

    // The process ends while `audit` drains.
    let (scripts, core) = next_process(&store).await?;
    let held = scripts.script("audit").hold_step();
    push(&scripts.script("orders"), "4").await?;
    in_time("the step", held.entered())
        .await
        .map_err(anyhow::Error::msg)?;
    core.set_flow("audit", Flow::Drain).await?;
    assert_eq!(core.component("audit").await?.flow, Flow::Drain);
    drop(core);
    let (scripts, core) = next_process(&store).await?;
    its_switch_is(Flow::Off, (&scripts, &core), "5").await?;
    ends(core).await
}

const ORDERS: &str = "
sources:
  orders: { kind: test.source/scripted, ports: { out: { buffer: 2 } } }";

/// `component` says at once that the switch is off, and so it is when the component runs.
#[tokio::test]
async fn g3_a_switch_is_set_in_every_state() -> anyhow::Result<()> {
    use LifecycleState::{Blocked, CreationFailed, Failed, Pending, Stopped};
    for state in [CreationFailed, Blocked, Stopped, Failed] {
        let scripts = Scripts::new();
        let (orders, audit) = (scripts.script("orders"), scripts.script("audit"));
        let definition = match state {
            Blocked => DEFINITION.replace(ORDERS, ""),
            _ => DEFINITION.to_owned(),
        };
        if state == CreationFailed {
            audit.fail_next(Hook::Initialize, Error::permanent("no paper"));
        }
        let core = builder(&scripts, &definition).build().await?;
        // The start says so when a component cannot run.
        let _ = in_time("the start", core.start()).await;
        settled(&core).await?;
        match state {
            Stopped => in_time("the stop", core.stop_component("audit")).await?,
            Failed => {
                audit.fail_step(1, Error::permanent("no paper"));
                push(&orders, "0").await?;
                wait_status(&core, "audit", Failed).await;
            }
            _ => {}
        }
        assert_eq!(core.component("audit").await?.state, state);
        core.set_flow("audit", Flow::Off).await?;
        assert_eq!(core.component("audit").await?.flow, Flow::Off, "{state}");

        match state {
            Stopped => in_time("the start", core.start_component("audit"))
                .await
                .map(drop)?,
            Blocked => {
                let sources = GraphDefinition::from_yaml(&format!("version: 1{ORDERS}"))?;
                core.apply(Request::merge(sources)).await?;
            }
            _ => in_time("the retry", core.retry_component("audit")).await?,
        }
        settled(&core).await?;
        its_switch_is(Flow::Off, (&scripts, &core), "1").await?;
        ends(core).await?;
    }

    // The plugin of `audit` is missing in the second process.
    let store = KeptStore::default();
    let (_, core) = next_process(&store).await?;
    ends(core).await?;
    let scripts = Scripts::new();
    let program = DrasiLib::builder().with_id(scripts.instance().as_str());
    let core = started_on(&store, program.with_component::<ScriptedSource>()).await?;
    assert_eq!(core.component("audit").await?.state, Pending);
    core.set_flow("audit", Flow::Off).await?;
    assert_eq!(core.component("audit").await?.flow, Flow::Off);
    ends(core).await?;
    let (scripts, core) = next_process(&store).await?;
    its_switch_is(Flow::Off, (&scripts, &core), "1").await?;
    ends(core).await
}

#[tokio::test]
async fn lg5_a_switch_that_the_store_does_not_take_changes_nothing() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let (scripts, core) = next_process(&store).await?;
    store.refuse_switches(1);
    let refused = core.set_flow("audit", Flow::Off).await;
    assert!(
        matches!(&refused, Err(DrasiError::Store(why)) if why.to_string() == "the disk is full"),
        "{refused:?}"
    );
    its_switch_is(Flow::On, (&scripts, &core), "1").await?;
    ends(core).await?;
    let (scripts, core) = next_process(&store).await?;
    its_switch_is(Flow::On, (&scripts, &core), "2").await?;
    ends(core).await
}

/// The store, the graph and what a host reads have the same last word.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lg5_two_commands_at_once_end_in_one_order() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let (scripts, core) = next_process(&store).await?;
    let core = Arc::new(core);
    let commands = [Flow::Off, Flow::On, Flow::Drain, Flow::On].map(|flow| {
        let core = core.clone();
        tokio::spawn(async move { core.set_flow("audit", flow).await })
    });
    for command in commands {
        in_time("the command", command).await??;
    }
    // A drain ends, and then the switch is off.
    in_time("the data", core.idle()).await?;
    let said = core.component("audit").await?.flow;
    its_switch_is(said, (&scripts, &core), "1").await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    let (scripts, core) = next_process(&store).await?;
    its_switch_is(said, (&scripts, &core), "2").await?;
    ends(core).await
}

/// It is an operation and no change (unit rule 6), and only a command sets it.
#[tokio::test]
async fn u6_a_switch_is_in_no_revision_no_snapshot_and_no_export() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let (scripts, core) = next_process(&store).await?;
    let before = core.configuration()?;
    let exported = core.export_definition(ExportOptions::exact()).await?;
    core.set_flow("audit", Flow::Off).await?;
    let now = core.configuration()?;
    assert_eq!(
        (now.revision, &now.desired),
        (before.revision, &before.desired)
    );
    assert_eq!(now.switched_off.len(), 1);
    assert_eq!(core.configuration_changes(before.revision).await?, []);
    let again = core.export_definition(ExportOptions::exact()).await?;
    assert_eq!(again, exported);

    core.save_snapshot("off").await?;
    let snapshot = core.snapshot("off").await?;
    assert!(snapshot.switched_off.is_empty(), "{snapshot:?}");
    core.set_flow("audit", Flow::On).await?;
    core.apply_snapshot("off").await?;
    settled(&core).await?;
    its_switch_is(Flow::On, (&scripts, &core), "1").await?;
    core.set_flow("audit", Flow::Off).await?;
    core.apply(Request::removal("audit")).await?;
    settled(&core).await?;
    core.apply_snapshot("off").await?;
    settled(&core).await?;
    its_switch_is(Flow::Off, (&scripts, &core), "2").await?;
    ends(core).await
}

// ---------------------------------------------------------------------
// What the status says of the readers (S4, S7).
// ---------------------------------------------------------------------

#[tokio::test]
async fn s7_the_status_says_where_each_reader_is_and_what_it_does() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, DEFINITION).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    let held = scripts.script("audit").hold_step();
    push(&orders, "1").await?;
    in_time("the step", held.entered())
        .await
        .map_err(anyhow::Error::msg)?;
    push(&orders, "2").await?;
    waits(&email, 2).await?;
    let seen = readers(&core, "orders").await?;
    let audit = seen.iter().find(|reader| reader.name == "audit");
    let audit = audit.ok_or_else(|| anyhow::anyhow!("{seen:?}"))?;
    assert_eq!((audit.port.as_str(), audit.behind), ("in", 2));
    // The buffer is full, and the next push takes its place (S4).
    assert!(audit.slow, "{audit:?}");
    assert_eq!(audit.activity, Activity::Processing);
    let email = seen.iter().find(|reader| reader.name == "email");
    assert_eq!(email.map(|it| (it.behind, it.slow)), Some((0, false)));
    let written = serde_json::to_value(core.component("orders").await?)?;
    assert_eq!(written["flow"], "on");
    assert_eq!(written["readers"][0]["port"], "in");
    held.release();
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// A reader that waits until each of its senders has an object (G10).
// ---------------------------------------------------------------------

/// The three readers start empty, and `both` reads the two sources.
const EMPTY_READERS: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
  returns: { kind: test.source/scripted }
reactions:
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
  refunds: { kind: test.reaction/scripted, bootstrap: none, inputs: [returns] }
  both:
    { kind: test.reaction/scripted, config: { inputs: [a, b] }, bootstrap: none,
      inputs: [{ from: orders, toPort: a }, { from: returns, toPort: b }] }
";

async fn waits_for_the_object_of(core: &DrasiLib, name: &str) -> anyhow::Result<Vec<String>> {
    let info = core.component(name).await?;
    assert_eq!(info.state, LifecycleState::Running, "{name}");
    assert!(info.waiting_for.is_empty(), "{info:?}");
    assert_eq!(info.needs_fixing, [], "{name}");
    Ok(info.waits_for_the_object_of)
}

/// The instance whose source `orders` could not be built.
async fn without_orders(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let orders = scripts.script("orders");
    orders.fail_next(Hook::Initialize, Error::permanent("no shop"));
    let core = builder(scripts, EMPTY_READERS).build().await?;
    starts_without(&core, &["orders"]).await;
    settled(&core).await?;
    let info = core.component("orders").await?;
    assert_eq!(info.state, LifecycleState::CreationFailed);
    Ok(core)
}

/// G7, P13: `audit` is Running and has no entry of its own. The entry of `orders` names the
/// problem, and the wait ends with it, without a request for `audit`.
#[tokio::test]
async fn g10_g7_a_host_reads_which_sender_a_reader_waits_for() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = without_orders(&scripts).await?;
    assert_eq!(waits_for_the_object_of(&core, "audit").await?, ["orders"]);
    assert_eq!(waits_for_the_object_of(&core, "refunds").await?, [""; 0]);
    let written = serde_json::to_value(core.component("audit").await?)?;
    assert_eq!(written["waitsForTheObjectOf"][0], "orders");
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "orders");
    assert_eq!(causes[0].fix, Fix::Retry);
    assert_eq!(causes[0].holds_back, ["orders"]);
    assert!(
        matches!(&causes[0].problem, Problem::CreationFailed { cause } if cause.contains("no shop")),
        "{causes:?}"
    );
    // Its switch is off, so that is what holds it.
    core.set_flow("audit", Flow::Off).await?;
    assert_eq!(waits_for_the_object_of(&core, "audit").await?, [""; 0]);
    core.set_flow("audit", Flow::On).await?;
    assert_eq!(waits_for_the_object_of(&core, "audit").await?, ["orders"]);

    in_time("the retry", core.retry_component("orders")).await?;
    settled(&core).await?;
    assert_eq!(waits_for_the_object_of(&core, "audit").await?, [""; 0]);
    assert_eq!(core.needs_fixing().await?, []);
    let audit = scripts.script("audit");
    push(&scripts.script("orders"), "1").await?;
    waits(&audit, 1).await?;
    assert_eq!(ids(&audit), ["1"]);
    assert_eq!((audit.count(Hook::Start), audit.count(Hook::Run)), (1, 1));
    assert_eq!(audit.count(Hook::Stop), 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The price of G10: `both` gets nothing of `returns`, which runs, while `orders` has no
/// object, and it does not get it later (B1).
#[tokio::test]
async fn g10_a_reader_of_two_sources_reads_nothing_until_both_are_built() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = without_orders(&scripts).await?;
    let (returns, both) = (scripts.script("returns"), scripts.script("both"));
    assert_eq!(waits_for_the_object_of(&core, "both").await?, ["orders"]);
    push(&returns, "r1").await?;
    waits(&scripts.script("refunds"), 1).await?;
    in_time("the data", core.idle()).await?;
    assert_eq!(both.records().len(), 0);

    in_time("the retry", core.retry_component("orders")).await?;
    settled(&core).await?;
    assert_eq!(waits_for_the_object_of(&core, "both").await?, [""; 0]);
    push(&scripts.script("orders"), "o1").await?;
    in_time("the data", core.idle()).await?;
    push(&returns, "r2").await?;
    in_time("the data", core.idle()).await?;
    assert_eq!(ids(&both), ["o1", "r2"]);
    assert_eq!(both.count(Hook::Start), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// G6, G10: another identity provider of `returns` takes its object away before the new one
/// is built, and its data stays for that one. `returns` has no object meanwhile, so `both`
/// does not take its place again when `orders` begins again.
#[tokio::test]
async fn g10_g6_a_reader_waits_for_a_sender_whose_data_stays() -> anyhow::Result<()> {
    let with = |user: &str, setting: u32| {
        let orders = "orders: { kind: test.source/scripted";
        let returns = "returns: { kind: test.source/scripted";
        let needs = "identity: corp, config: { needs: [identity] }";
        let corp = "identityProviders: { corp: { kind: drasi.identity-provider/test,";
        EMPTY_READERS
            .replace(
                orders,
                &format!("{orders}, config: {{ setting: {setting} }}"),
            )
            .replace(returns, &format!("{returns}, {needs}"))
            + &format!("{corp} config: {{ username: {user} }} }} }}\n")
    };
    let scripts = Scripts::new();
    let core = builder(&scripts, &with("one", 1)).with_plugins(&stores::with_identities()?);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    let returns = scripts.script("returns");
    returns.fail_next(Hook::Initialize, Error::permanent("no shop"));
    core.apply(GraphDefinition::from_yaml(&with("another", 1))?)
        .await?;
    settled(&core).await?;
    wait_status(&core, "returns", LifecycleState::CreationFailed).await;

    core.apply(GraphDefinition::from_yaml(&with("another", 2))?)
        .await?;
    settled(&core).await?;
    assert_eq!(scripts.script("orders").objects().len(), 2);
    assert_eq!(waits_for_the_object_of(&core, "both").await?, ["returns"]);
    in_time("the retry", core.retry_component("returns")).await?;
    settled(&core).await?;
    assert_eq!(waits_for_the_object_of(&core, "both").await?, [""; 0]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
