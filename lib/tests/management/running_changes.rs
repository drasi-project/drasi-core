// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Changes of a graph that runs, through the public API of DrasiLib only.
//!
//! The running example is the source `orders`, the continuous model `big-orders` that
//! reads it, and the reactions `email`, which reads the model, and `audit`. `joined` is
//! a model that reads `left` and `right`. A test waits until the graph is Settled, and
//! then it pushes one record that must arrive.

use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use drasi_contracts::contract::prelude::*;
use drasi_core::{
    graph::{IndexBundle, StateStore, StorageDurability, StorageOwner},
    interface::IndexError,
};
use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    management::Request,
    status::{Cause, ChangeStatus, Fix, Problem},
    DrasiLib,
};
use drasi_scripted_components::{Hook, Keep, Script, ScriptedBootstrapProvider, Scripts, With};

use super::new_data_path::{
    builder, disposed_with, hooks, ids, in_time, numbers, push, running, settle, ALL, DEFINITION,
};
use super::{real_query as query, stores};
use crate::support::wait_status;

const BUILT: [Hook; 3] = [Hook::Build, Hook::Initialize, Hook::Start];

fn yaml(text: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(text)?)
}

/// The change is accepted, and the graph has followed it.
async fn applied(core: &DrasiLib, request: impl Into<Request>) -> anyhow::Result<()> {
    let revision = core.apply(request).await?.revision;
    in_time("the change", core.settled(revision)).await?;
    Ok(())
}

async fn all_running(core: &DrasiLib, names: &[&str]) {
    for name in names {
        wait_status(core, name, LifecycleState::Running).await;
    }
}

async fn records(script: &Script, records: usize) -> anyhow::Result<()> {
    let waited = script.wait_records(records).await;
    waited.map_err(anyhow::Error::msg)
}

/// What needs fixing at this component.
async fn cause(core: &DrasiLib, name: &str) -> anyhow::Result<Option<Cause>> {
    let causes = core.needs_fixing().await?;
    Ok(causes.into_iter().find(|cause| cause.component == name))
}

/// The count that `big-orders` keeps, as `email` got it.
fn counts(email: &Script) -> Vec<i64> {
    let changes = email.received();
    let counts = changes.iter().filter_map(|it| it.whole_number("count"));
    counts.collect()
}

/// [`DEFINITION`] with these settings of `big-orders`.
fn big_orders_with(config: &str) -> String {
    let inputs = "bootstrap: none, inputs: [orders]";
    DEFINITION.replace(inputs, &format!("{inputs}, config: {config}"))
}

/// `big-orders` counts the orders, and two have come.
async fn counting(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    scripts.script("big-orders").keep(Keep::Count);
    let core = running(scripts).await?;
    for number in 1..=2 {
        push(&scripts.script("orders"), number).await?;
    }
    records(&scripts.script("email"), 2).await?;
    Ok(core)
}

/// `orders` and `email` got no hook since they were built.
fn the_others_got_no_hook(scripts: &Scripts) {
    for name in ["orders", "email"] {
        assert_eq!(hooks(&scripts.script(name)), BUILT, "{name}");
    }
}

// ---------------------------------------------------------------------
// A component comes, and one goes.
// ---------------------------------------------------------------------

/// `audit` comes while the orders flow. `orders` gets no hook, `big-orders` loses no
/// order, and `audit` gets every order from Settled on.
#[tokio::test]
async fn k2_a_reader_comes_and_its_sender_gets_no_hook() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let (orders, audit) = (scripts.script("orders"), scripts.script("audit"));
    let added = "version: 1
reactions:
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }";
    let change = applied(&core, Request::merge(yaml(added)?));
    let flow = async {
        for number in 1..=40 {
            push(&orders, number).await?;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        anyhow::Ok(())
    };
    let (changed, pushed) = tokio::join!(change, flow);
    changed?;
    pushed?;
    push(&orders, 41).await?;
    let email = scripts.script("email");
    records(&email, 41).await?;
    assert_eq!(ids(&email), numbers(1..=41));
    records(&audit, 1).await?;
    in_time("the last order", async {
        while ids(&audit).last().map(String::as_str) != Some("41") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let got = ids(&audit);
    assert_eq!(got, numbers(42 - got.len()..=41));
    the_others_got_no_hook(&scripts);
    for name in ["big-orders", "audit"] {
        assert_eq!(hooks(&scripts.script(name)), BUILT, "{name}");
    }
    assert_eq!(orders.count(Hook::Run), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

const ORDERS: &str = "sources:\n  orders: { kind: test.source/scripted }\n";

fn without_orders() -> String {
    DEFINITION.replace(ORDERS, "")
}

/// `orders` goes while `big-orders` has five of its orders in the buffer. `big-orders`
/// handles them, is stopped and is Blocked. `orders` comes back with another id, and
/// `big-orders` reads it.
#[tokio::test]
async fn p5_g5_t3_a_producer_goes_and_comes_back() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let step = model.hold_step();
    for number in 1..=5 {
        push(&orders, number).await?;
    }
    step.entered().await.map_err(anyhow::Error::msg)?;
    let first = core.component("orders").await?.id;
    let release = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(model.count(Hook::Stop), 0, "it has not finished");
        step.release();
    };
    let gone = yaml(&without_orders())?;
    let (changed, ()) = tokio::join!(applied(&core, gone), release);
    changed?;
    assert_eq!(ids(&email), numbers(1..=5));
    wait_status(&core, "big-orders", LifecycleState::Blocked).await;
    wait_status(&core, "email", LifecycleState::Running).await;
    let stopped = [Hook::Build, Hook::Initialize, Hook::Start, Hook::Stop];
    assert_eq!(hooks(&model), stopped);
    assert_eq!(disposed_with(&orders), [Data::Erase]);
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "orders");
    assert_eq!(causes[0].problem, Problem::NotInGraph);

    applied(&core, yaml(DEFINITION)?).await?;
    all_running(&core, &ALL).await;
    assert_ne!(core.component("orders").await?.id, first);
    let runs = orders.wait_count(Hook::Run, 2).await;
    runs.map_err(anyhow::Error::msg)?;
    push(&orders, 6).await?;
    records(&email, 6).await?;
    assert_eq!(ids(&email), numbers(1..=6));
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(email.objects().len(), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `replace` of `big-orders`, which waits for a part that is not in the graph and has
/// never run. It is built (P1), so it gets a new object at once, which waits too.
async fn replaced_while_it_waits(waits: &str, whole: &str, provides: bool) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let core = builder(&scripts, waits)
        .with_component::<ScriptedBootstrapProvider>()
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let state = core.component("big-orders").await?.state;
    assert_eq!(state, LifecycleState::Blocked);
    assert_eq!(model.objects().len(), 1);

    let change = core.apply(yaml(waits)?).replace("big-orders");
    let revision = change.await?.revision;
    in_time("the change", core.settled(revision)).await?;
    let state = core.component("big-orders").await?.state;
    assert_eq!(state, LifecycleState::Blocked);
    assert_eq!(model.objects().len(), 2);
    // Nobody removed the component, so nothing of it is erased (P10).
    assert_eq!(disposed_with(&model), [Data::Keep]);
    assert_eq!(model.count(Hook::Start), 0);

    applied(&core, yaml(whole)?).await?;
    all_running(&core, &ALL).await;
    push(&orders, 1).await?;
    records(&email, 1).await?;
    assert_eq!(ids(&email), ["1"]);
    let asked = scripts.script("history").count(Hook::Provide);
    assert_eq!(asked, usize::from(provides));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p1_a_component_that_waits_for_its_sender_is_replaced() -> anyhow::Result<()> {
    replaced_while_it_waits(&without_orders(), DEFINITION, false).await
}

#[tokio::test]
async fn p1_a_component_that_waits_for_its_provider_is_replaced() -> anyhow::Result<()> {
    let waits = DEFINITION.replace(
        "bootstrap: none, inputs: [orders]",
        "bootstrap: { provider: history }, inputs: [orders]",
    );
    let history = "bootstrapProviders:
  history: { kind: test.bootstrap-provider/scripted }
continuousModels:";
    let whole = waits.replace("continuousModels:", history);
    replaced_while_it_waits(&waits, &whole, true).await
}

/// The messages of the graph have the name that a component has now: `big-orders` is
/// `large-orders` from now on, and `email` is `mail`.
#[tokio::test]
async fn a_failure_after_a_rename_has_the_new_names() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let sized = DEFINITION.replace(
        "big-orders: { kind",
        "big-orders: { ports: { out: { buffer: 2 } }, kind",
    );
    let core = builder(&scripts, &sized).build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let mut named = sized.replace("inputs: [big-orders]", "inputs: [large-orders]");
    for (old, new) in [("big-orders", "large-orders"), ("email", "mail")] {
        let id = core.component(old).await?.id;
        named = named.replace(&format!("{old}: {{"), &format!("{new}: {{ id: {id},"));
    }
    applied(&core, yaml(&named)?).await?;
    all_running(&core, &["orders", "large-orders", "mail"]).await;
    the_others_got_no_hook(&scripts);

    let step = email.hold_step();
    for number in 1..=4 {
        push(&orders, number).await?;
        records(&model, number).await?;
    }
    step.release();
    wait_status(&core, "mail", LifecycleState::Failed).await;
    let failure = core.component("mail").await?.failure;
    let failure = failure.map(|failure| failure.cause).unwrap_or_default();
    let found = cause(&core, "mail").await?.map(|cause| cause.to_string());
    let found = found.unwrap_or_default();
    for said in [failure, found] {
        assert!(said.contains("`large-orders`"), "{said}");
        assert!(!said.contains("big-orders"), "{said}");
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `orders` is gone, and `big-orders` waits for it. A new object of `big-orders` waits
/// too: the change has nothing to wait for, and it ends at once.
#[tokio::test]
async fn t2_a_change_of_a_component_that_waits_ends_at_once() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    applied(&core, yaml(&without_orders())?).await?;
    wait_status(&core, "big-orders", LifecycleState::Blocked).await;
    let begun = std::time::Instant::now();
    let other = big_orders_with("{ keptSetting: 2 }").replace(ORDERS, "");
    applied(&core, yaml(&other)?).await?;
    // The limit of a hook is 5 s, and a change that waits for nothing never meets it.
    assert!(
        begun.elapsed() < Duration::from_secs(3),
        "{:?}",
        begun.elapsed()
    );
    assert_eq!(scripts.script("big-orders").objects().len(), 2);
    wait_status(&core, "big-orders", LifecycleState::Blocked).await;
    applied(&core, yaml(&big_orders_with("{ keptSetting: 2 }"))?).await?;
    all_running(&core, &ALL).await;
    push(&scripts.script("orders"), 1).await?;
    records(&scripts.script("email"), 1).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// An input comes, and one goes.
// ---------------------------------------------------------------------

/// `joined` names its two IN ports itself, and `audit` reads it.
fn joined(inputs: &str) -> String {
    format!(
        "
version: 1
sources:
  left: {{ kind: test.source/scripted }}
  right: {{ kind: test.source/scripted }}
continuousModels:
  joined:
    kind: test.continuous-model/scripted
    config: {{ inputs: [left, right] }}
    bootstrap: none
    inputs: {inputs}
reactions:
  audit: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [joined] }}
"
    )
}

const JOINED: [&str; 4] = ["left", "right", "joined", "audit"];
const LEFT: &str = "[{ from: left, toPort: left }]";
const BOTH: &str = "[{ from: left, toPort: left }, { from: right, toPort: right }]";

/// The instance with this definition of `joined`, when it is Settled and all run.
async fn joins(scripts: &Scripts, inputs: &str) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, &joined(inputs)).build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    all_running(&core, &JOINED).await;
    Ok(core)
}

#[tokio::test]
async fn k2_another_input_gives_the_reader_a_new_object() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = joins(&scripts, LEFT).await?;
    let [left, right, model, audit] = JOINED.map(|name| scripts.script(name));
    push(&left, 1).await?;
    records(&audit, 1).await?;

    applied(&core, yaml(&joined(BOTH))?).await?;
    all_running(&core, &JOINED).await;
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(model.objects().len(), 2);
    push(&left, 2).await?;
    records(&audit, 2).await?;
    push(&right, 3).await?;
    records(&audit, 3).await?;
    assert_eq!(ids(&audit), numbers(1..=3));
    for sender in [left, right] {
        assert_eq!(hooks(&sender), BUILT, "{}", sender.component());
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn k2_an_input_that_is_taken_away_gives_nothing_more() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = joins(&scripts, BOTH).await?;
    let [left, right, model, audit] = JOINED.map(|name| scripts.script(name));
    push(&right, 1).await?;
    records(&audit, 1).await?;

    applied(&core, yaml(&joined(LEFT))?).await?;
    all_running(&core, &JOINED).await;
    assert_eq!(model.objects().len(), 2);
    push(&right, 2).await?;
    push(&left, 3).await?;
    records(&audit, 2).await?;
    // The stop drains, so nothing more can come after it.
    in_time("the stop", core.stop()).await?;
    assert_eq!(ids(&audit), ["1", "3"]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The review of the wiring found this one: the IN port gets another sender.
#[tokio::test]
async fn k2_a_reader_reads_another_sender() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    push(&orders, 1).await?;
    records(&email, 1).await?;
    let moved = DEFINITION.replace("inputs: [big-orders]", "inputs: [orders]");
    applied(&core, yaml(&moved)?).await?;
    all_running(&core, &ALL).await;
    assert_eq!(core.needs_fixing().await?, []);
    push(&orders, 2).await?;
    records(&email, 2).await?;
    in_time("the stop", core.stop()).await?;
    assert_eq!(ids(&email), ["1", "2"]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The IN ports of a query are the inputs of its definition, so another input is
/// another port too.
#[tokio::test]
async fn k2_a_query_gets_another_input() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let text = "MATCH (o:Order) RETURN o.id AS id";
    let one = query::definition(text).replace(
        "sources:\n",
        "sources:\n  returns: { kind: test.source/scripted }\n",
    );
    let core = query::running(&scripts, &one).await?;
    let (orders, returns) = (scripts.script("orders"), scripts.script("returns"));
    let email = scripts.script("email");
    let two = one.replace("inputs: [orders]", "inputs: [orders, returns]");
    applied(&core, yaml(&two)?).await?;
    query::settled(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    query::push(&orders, Change::insert(query::order("7", 1))).await?;
    query::push(&returns, Change::insert(query::order("8", 1))).await?;
    records(&email, 2).await?;
    let mut lines = query::lines(&email);
    lines.sort();
    assert_eq!(lines, [r#"+ {"id":"7"}"#, r#"+ {"id":"8"}"#]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The new object starts by its way (B2), so it loads what each of its inputs has now,
/// also the one that the old object had loaded (G6, B6).
#[tokio::test]
async fn b6_k2_a_reader_with_another_input_loads_all_its_inputs_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let [left, right, model, audit] = JOINED.map(|name| scripts.script(name));
    let order = |id: &str| Change::insert(Node::new("Order", id));
    left.present_state([order("1")]);
    right.present_state([order("2")]);
    let loads = |inputs: &str| joined(inputs).replace("    bootstrap: none\n", "");
    let core = builder(&scripts, &loads(LEFT)).build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    push(&left, 3).await?;
    records(&audit, 1).await?;
    assert_eq!(ids(&model), ["1", "3"]);

    left.present_state([order("1"), order("3")]);
    applied(&core, yaml(&loads(BOTH))?).await?;
    all_running(&core, &JOINED).await;
    assert_eq!(model.objects().len(), 2);
    let before = audit.records().len();
    push(&right, 4).await?;
    records(&audit, before + 1).await?;
    in_time("the stop", core.stop()).await?;
    let mut again = ids(&model).split_off(2);
    assert_eq!(again.pop().as_deref(), Some("4"));
    again.sort();
    assert_eq!(again, numbers(1..=3));
    for sender in [left, right] {
        assert_eq!(sender.objects().len(), 1, "{}", sender.component());
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `email` waits for a bootstrap provider that is not in the graph. A new object of it
/// waits too: the change has nothing to wait for, and it ends at once.
#[tokio::test]
async fn t2_a_change_of_a_reader_that_waits_for_its_provider_ends_at_once() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let whole = |config: &str| {
        let waits = format!("bootstrap: {{ provider: history }}, config: {config}, inputs: [big");
        DEFINITION.replace("bootstrap: none, inputs: [big", &waits)
    };
    let core = builder(&scripts, &whole("{ keptSetting: 1 }")).build();
    let core = core.await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let email = scripts.script("email");
    wait_status(&core, "email", LifecycleState::Blocked).await;
    let begun = std::time::Instant::now();
    applied(&core, yaml(&whole("{ keptSetting: 2 }"))?).await?;
    // The limit of a hook is 5 s.
    let took = begun.elapsed();
    assert!(took < Duration::from_secs(3), "{took:?}");
    assert_eq!(email.objects().len(), 2);
    wait_status(&core, "email", LifecycleState::Blocked).await;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// Another size of the buffer of `orders`, and then another way to start of
/// `big-orders`: the component begins again, and so do its readers, which have run.
#[tokio::test]
async fn c2_g6_other_settings_of_the_flow_reach_a_graph_that_runs() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    push(&orders, 1).await?;
    records(&email, 1).await?;
    let kind = "orders: { kind: test.source/scripted";
    let sized = DEFINITION.replace(kind, &format!("{kind}, ports: {{ out: {{ buffer: 2 }} }}"));
    applied(&core, yaml(&sized)?).await?;
    all_running(&core, &ALL).await;
    assert_eq!(core.needs_fixing().await?, []);
    // Two orders fill the buffer now, so the reader is at its end (S4).
    let step = model.hold_step();
    push(&orders, 2).await?;
    step.entered().await.map_err(anyhow::Error::msg)?;
    push(&orders, 3).await?;
    let readers = core.component("orders").await?.readers;
    assert!(readers[0].slow, "{readers:?}");
    step.release();
    records(&email, 3).await?;

    orders.present_state([Change::insert(Node::new("Order", "7"))]);
    let asks = sized.replace("bootstrap: none, inputs: [orders]", "inputs: [orders]");
    applied(&core, yaml(&asks)?).await?;
    all_running(&core, &ALL).await;
    assert_eq!(core.needs_fixing().await?, []);
    push(&orders, 4).await?;
    records(&email, 4).await?;
    assert_eq!(ids(&model), ["1", "2", "3", "7", "4"]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// New settings, by what they lose (G6).
// ---------------------------------------------------------------------

/// Nothing is lost: the object that runs gets the settings, while the orders flow.
#[tokio::test]
async fn g6_uf4_a_live_setting_reaches_the_object_that_runs() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = counting(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let change = yaml(&big_orders_with("{ liveSetting: 2 }"))?;
    let flow = async {
        for number in 3..=30 {
            push(&orders, number).await?;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        anyhow::Ok(())
    };
    let (changed, pushed) = tokio::join!(applied(&core, change), flow);
    changed?;
    pushed?;
    records(&email, 30).await?;
    assert_eq!(counts(&email), (1..=30).collect::<Vec<_>>());
    let expected = [&BUILT[..], &[Hook::SettingsChanged]].concat();
    assert_eq!(hooks(&model), expected);
    let given = model.calls().into_iter().find_map(|call| match call.with {
        With::Settings(settings) => settings.live_setting,
        _ => None,
    });
    assert_eq!(given, Some(2.into()));
    the_others_got_no_hook(&scripts);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The object is lost and the data is kept: the count goes on, no order is lost, and
/// `email` does not see that there is another object.
#[tokio::test]
async fn g6_a_new_object_goes_on_with_the_data() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = counting(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let change = yaml(&big_orders_with("{ keptSetting: 2 }"))?;
    let flow = async {
        for number in 3..=30 {
            push(&orders, number).await?;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        anyhow::Ok(())
    };
    let (changed, pushed) = tokio::join!(applied(&core, change), flow);
    changed?;
    pushed?;
    all_running(&core, &ALL).await;
    push(&orders, 31).await?;
    records(&email, 31).await?;
    assert_eq!(counts(&email), (1..=31).collect::<Vec<_>>());
    assert_eq!(model.objects().len(), 2);
    assert_eq!(disposed_with(&model), [Data::Keep]);
    assert_eq!(model.count(Hook::SettingsChanged), 0);
    the_others_got_no_hook(&scripts);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The data is lost: the count begins again. The continuous model `joined` after it was
/// the reason to refuse the change before, and it goes on as `email` does (S1, B7).
#[tokio::test]
async fn g6_s1_a_component_that_loses_its_data_begins_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let more =
        "  joined: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [big-orders] }
reactions:
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [joined] }";
    let whole = |text: &str| text.replace("reactions:", more);
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    model.keep(Keep::Count);
    let core = builder(&scripts, &whole(DEFINITION)).build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let audit = scripts.script("audit");
    for number in 1..=2 {
        push(&orders, number).await?;
    }
    records(&audit, 2).await?;
    records(&email, 2).await?;

    applied(&core, yaml(&whole(&big_orders_with("{ setting: 2 }")))?).await?;
    all_running(&core, &["orders", "big-orders", "email", "joined", "audit"]).await;
    push(&orders, 3).await?;
    for reader in [&audit, &email] {
        records(reader, 3).await?;
        assert_eq!(counts(reader), [1, 2, 1], "{}", reader.component());
    }
    assert_eq!(model.objects().len(), 2);
    assert_eq!(disposed_with(&model), [Data::Keep]);
    for name in ["orders", "email", "joined", "audit"] {
        assert_eq!(hooks(&scripts.script(name)), BUILT, "{name}");
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// Another port loses the data, whatever the marks of the settings say.
#[tokio::test]
async fn g6_k2_a_setting_that_changes_the_ports_begins_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = counting(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    model.loses(Ok(Loss::Object));
    let two = big_orders_with("{ outputs: [out, more] }");
    let two = two.replace(
        "inputs: [big-orders]",
        "inputs: [{ from: big-orders, port: out }]",
    );
    applied(&core, yaml(&two)?).await?;
    all_running(&core, &ALL).await;
    assert_eq!(core.needs_fixing().await?, []);
    push(&orders, 3).await?;
    records(&email, 3).await?;
    assert_eq!(counts(&email)[..3], [1, 2, 1]);
    assert_eq!(model.objects().len(), 2);
    assert_eq!(disposed_with(&model), [Data::Keep]);
    assert_eq!(hooks(&orders), BUILT);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// Rule 17 of DrasiLib as a unit: the object that did not take its settings is not
/// started again, the rest goes on, and the next definition is the way out.
#[tokio::test]
async fn g6_an_object_that_refuses_its_settings_is_failed() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    model.fail_next(Hook::SettingsChanged, Error::permanent("not this one"));
    let change = core.apply(yaml(&big_orders_with("{ liveSetting: 2 }"))?);
    let revision = change.await?.revision;
    in_time("the change", core.settled(revision)).await?;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    let refused = cause(&core, "big-orders").await?;
    assert!(
        matches!(refused.as_ref().map(|it| (&it.problem, it.fix)),
            Some((Problem::UpdateRefused { cause }, Fix::ChangeDefinition))
                if cause.contains("not this one")),
        "{refused:?}"
    );
    all_running(&core, &["orders", "email"]).await;
    assert_eq!(model.objects().len(), 1);

    applied(&core, yaml(&big_orders_with("{ liveSetting: 3 }"))?).await?;
    all_running(&core, &ALL).await;
    assert_eq!(model.objects().len(), 2);
    push(&orders, 1).await?;
    records(&email, 1).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The identity provider of `email` is replaced, so the old object goes first, and the new
/// one cannot be built at once. What the old one left waits for the object of the retry, with
/// the orders that came meanwhile.
#[tokio::test]
async fn g6_the_data_waits_for_an_object_that_is_built_later() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let with = |user: &str| {
        let kind = "email: { kind: test.reaction/scripted,";
        let entry = format!("{kind} identity: corp, config: {{ needs: [identity] }},");
        let corp = "identityProviders: { corp: { kind: drasi.identity-provider/test,";
        DEFINITION.replace(kind, &entry) + &format!("{corp} config: {{ username: {user} }} }} }}\n")
    };
    let core = builder(&scripts, &with("one")).with_plugins(&stores::with_identities()?);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    push(&orders, 1).await?;
    records(&email, 1).await?;
    email.fail_next(Hook::Initialize, Error::permanent("no mail server"));
    applied(&core, yaml(&with("another"))?).await?;
    wait_status(&core, "email", LifecycleState::CreationFailed).await;
    push(&orders, 2).await?;
    records(&model, 2).await?;
    core.retry_component("email").await?;
    all_running(&core, &ALL).await;
    push(&orders, 3).await?;
    records(&email, 3).await?;
    assert_eq!(ids(&email), numbers(1..=3));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// A new object and the store of the real query (C7, P6).
// ---------------------------------------------------------------------

const COUNT: &str = "MATCH (o:Order) RETURN count(o) AS orders";

/// A replacement keeps the data. No setting of a query does.
#[tokio::test]
async fn g6_p6_a_new_object_of_a_query_opens_the_same_store() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let text = stores::stored(COUNT) + stores::STORE;
    let core = query::builder(&scripts, &text)
        .with_state_store("disk", stores::on_disk(folder.path(), true)?);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    for id in ["7", "8"] {
        query::push(&orders, Change::insert(query::order(id, 1))).await?;
    }
    records(&email, 2).await?;
    let change = core.apply(yaml(&text)?).replace("big-orders");
    let revision = change.await?.revision;
    in_time("the change", core.settled(revision)).await?;
    all_running(&core, &ALL).await;
    query::push(&orders, Change::insert(query::order("9", 1))).await?;
    records(&email, 3).await?;
    let last = query::lines(&email).pop();
    assert_eq!(last.as_deref(), Some(r#"{"orders":2} > {"orders":3}"#));
    the_others_got_no_hook(&scripts);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A store that counts how often a component opened it.
struct Counted {
    store: Arc<dyn StateStore>,
    opened: AtomicUsize,
}

#[async_trait::async_trait]
impl StateStore for Counted {
    async fn create_indexes(
        &self,
        graph_id: &str,
        component_id: &drasi_lib::ComponentId,
    ) -> std::result::Result<IndexBundle, IndexError> {
        // DrasiLib keeps a record of the owners in the store too.
        if !graph_id.starts_with("owner-record.") {
            self.opened.fetch_add(1, Ordering::SeqCst);
        }
        self.store.create_indexes(graph_id, component_id).await
    }

    fn durability(&self) -> StorageDurability {
        self.store.durability()
    }

    async fn erase_owner(&self, owner: &StorageOwner) -> std::result::Result<(), IndexError> {
        self.store.erase_owner(owner).await
    }
}

/// `big-orders` fails at an order, and a start of a person tries that order again with the
/// same object (S5). A new object opens the same store and goes on at that order too. The
/// way out is another query, which begins again.
#[tokio::test]
async fn p6_s5_a_query_that_failed_at_a_record_goes_on_at_that_record() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let store = Arc::new(Counted {
        store: stores::on_disk(folder.path(), true)?,
        opened: AtomicUsize::new(0),
    });
    let scripts = Scripts::new();
    let too_much = "MATCH (o:Order) RETURN count(o) AS orders, \
        max(9223372036854775800 + o.total) AS most";
    let text = stores::stored(too_much) + stores::STORE;
    let core = query::builder(&scripts, &text).with_state_store("disk", store.clone());
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    query::push(&orders, Change::insert(query::order("7", 1))).await?;
    records(&email, 1).await?;
    query::push(&orders, Change::insert(query::order("8", 100))).await?;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    settle(&core).await?;
    let _ = core.start_component("big-orders").await;
    fails_again(&core).await?;
    assert_eq!(store.opened.load(Ordering::SeqCst), 1);

    core.apply(yaml(&text)?).replace("big-orders").await?;
    fails_again(&core).await?;
    assert_eq!(store.opened.load(Ordering::SeqCst), 2);

    // The rows have the same columns, so `email` keeps its connection.
    let smaller = text.replace("9223372036854775800 + o.total", "o.total");
    applied(&core, yaml(&smaller)?).await?;
    all_running(&core, &ALL).await;
    assert_eq!(core.needs_fixing().await?, []);
    query::push(&orders, Change::insert(query::order("9", 1))).await?;
    records(&email, 2).await?;
    let last = query::lines(&email).pop();
    assert_eq!(last.as_deref(), Some(r#"+ {"most":1.0,"orders":1}"#));
    the_others_got_no_hook(&scripts);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `big-orders` rests in Failed, with the order as the cause.
async fn fails_again(core: &DrasiLib) -> anyhow::Result<()> {
    settle(core).await?;
    wait_status(core, "big-orders", LifecycleState::Failed).await;
    let problem = cause(core, "big-orders").await?.map(|cause| cause.problem);
    assert!(
        matches!(&problem, Some(Problem::Failed { cause }) if cause.contains("verflow")),
        "{problem:?}"
    );
    Ok(())
}

// ---------------------------------------------------------------------
// A place that is lost while a change goes on (UF5, G9).
// ---------------------------------------------------------------------

/// `email` is stopped for its new object, and `big-orders` pushes it off meanwhile. The
/// new object keeps the data, so it keeps the error too, until a person starts it.
#[tokio::test]
async fn uf5_g9_a_reader_that_loses_its_place_during_a_change_is_failed() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    push(&orders, 1).await?;
    records(&email, 1).await?;
    let port = model.port("out").await.map_err(anyhow::Error::msg)?;
    port.resize(2).await.map_err(anyhow::Error::msg)?;
    let stop = email.hold(Hook::Stop);
    let changed = core
        .update_component("email", |entry| entry.setting("keptSetting", 2))
        .await?;
    stop.entered().await.map_err(anyhow::Error::msg)?;
    for number in 2..=6 {
        push(&orders, number).await?;
    }
    records(&model, 6).await?;
    stop.release();
    wait_status(&core, "email", LifecycleState::Failed).await;
    in_time("the change", core.settled(changed.revision)).await?;
    let found = cause(&core, "email").await?.map(|it| it.problem);
    assert!(
        matches!(&found, Some(Problem::TooSlow { inputs }) if inputs[0].from == "big-orders"),
        "{found:?}"
    );
    all_running(&core, &["orders", "big-orders"]).await;

    core.start_component("email").await?;
    all_running(&core, &ALL).await;
    assert_eq!(core.needs_fixing().await?, []);
    let before = email.records().len();
    push(&orders, 7).await?;
    records(&email, before + 1).await?;
    assert_eq!(ids(&email).last().map(String::as_str), Some("7"));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// A producer that must wait.
// ---------------------------------------------------------------------

/// `big-orders` runs, and a change names a store without an archive, which its query
/// needs. It waits, and its reader stays as it is.
#[tokio::test]
async fn p4_t2_a_producer_that_must_wait_changes_nothing_in_its_reader() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let scripts = Scripts::new();
    let both = "stateStores:
  disk: { kind: drasi.state-store/application }
  past: { kind: drasi.state-store/application }
";
    let text = stores::stored(query::VERSIONS) + both;
    let past = text.replace("stateStore: disk", "stateStore: past");
    let core = query::builder(&scripts, &past)
        .with_state_store("disk", stores::on_disk(&folder.path().join("disk"), false)?)
        .with_state_store("past", stores::on_disk(&folder.path().join("past"), true)?);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    all_running(&core, &ALL).await;

    applied(&core, yaml(&text)?).await?;
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    wait_status(&core, "big-orders", LifecycleState::Pending).await;
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "big-orders");
    assert!(matches!(causes[0].problem, Problem::NeedNotMet { .. }));
    all_running(&core, &["orders", "email"]).await;

    applied(&core, yaml(&past)?).await?;
    all_running(&core, &ALL).await;
    query::push(
        &scripts.script("orders"),
        Change::insert(query::order("7", 1)),
    )
    .await?;
    records(&scripts.script("email"), 1).await?;
    the_others_got_no_hook(&scripts);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
