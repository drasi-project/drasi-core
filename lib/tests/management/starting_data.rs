// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The three ways to start (B1 to B4), through the public API of DrasiLib only.
//!
//! The scripted source `orders` feeds the real query `big-orders`, and the scripted
//! reactions `email` and `audit` record the rows that they get.

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{ExportOptions, GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    management::{Request, Warning},
    status::{Activity, Problem},
    DrasiLib,
};
use drasi_scripted_components::{Hook, Script, ScriptedBootstrapProvider, ScriptedModel, Scripts};

use crate::real_query::{builder, in_time, lines, order, push, settled, waits, BIG_ORDERS};
use crate::support::wait_status;

/// `orders`, `big-orders` and `email`. Nothing says how a component starts.
fn definition() -> String {
    format!(
        "
version: 1
sources:
  orders: {{ kind: test.source/scripted }}
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config: {{ query: '{BIG_ORDERS}' }}
    inputs: [orders]
reactions:
  email: {{ kind: test.reaction/scripted, inputs: [big-orders] }}
"
    )
}

fn three_orders() -> [Change; 3] {
    [("7", 150), ("8", 50), ("9", 200)].map(|(id, total)| Change::insert(order(id, total)))
}

/// Adds the components of `part` to the running graph, and waits until it has settled.
async fn merge(core: &DrasiLib, part: &str) -> anyhow::Result<()> {
    let part = GraphDefinition::from_yaml(part)?;
    core.apply(Request::merge(part)).await?;
    settled(core).await
}

fn sorted(mut lines: Vec<String>) -> Vec<String> {
    lines.sort();
    lines
}

// ---------------------------------------------------------------------
// The milestone: a component starts from the present state of its inputs (B2).
// ---------------------------------------------------------------------

#[tokio::test]
async fn b2_a_reader_gets_what_was_there_before_it_and_then_the_changes() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    orders.present_state(three_orders());
    let core = builder(&scripts, &definition()).build().await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    waits(&email, 1).await?;
    push(&orders, Change::insert(order("10", 300))).await?;
    waits(&email, 2).await?;
    let mut expected = vec![
        r#"+ {"id":"7","total":150}"#,
        r#"+ {"id":"9","total":200}"#,
        r#"+ {"id":"10","total":300}"#,
    ];
    let got = lines(&email);
    assert_eq!(sorted(got[..2].to_vec()), expected[..2]);
    assert_eq!(got[2..], expected[2..]);

    // A reader that comes while the graph runs gets the rows of now.
    let audit = "
version: 1
reactions:
  audit: { kind: test.reaction/scripted, inputs: [big-orders] }
";
    merge(&core, audit).await?;
    wait_status(&core, "audit", LifecycleState::Running).await;
    let audit = scripts.script("audit");
    push(&orders, Change::insert(order("11", 400))).await?;
    waits(&email, 3).await?;
    in_time("the stop", core.stop()).await?;
    let got = lines(&audit);
    assert_eq!(got.len(), 4, "{got:?}");
    let mut present = expected.clone();
    present.sort_unstable();
    assert_eq!(sorted(got[..3].to_vec()), present);
    expected.push(r#"+ {"id":"11","total":400}"#);
    assert_eq!(got[3..], expected[3..]);
    assert_eq!(lines(&email)[2..], expected[2..]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// Each way to start (B1 to B4).
// ---------------------------------------------------------------------

async fn runs(scripts: &Scripts, definition: &str) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, definition)
        .with_component::<ScriptedModel>()
        .with_component::<ScriptedBootstrapProvider>()
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    Ok(core)
}

/// B1: a component with `bootstrap: none` gets only what comes from then on.
#[tokio::test]
async fn b1_a_component_that_starts_empty_gets_only_what_comes() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    orders.present_state(three_orders());
    let empty = definition().replace(
        "    inputs: [orders]",
        "    bootstrap: none\n    inputs: [orders]",
    );
    let core = runs(&scripts, &empty).await?;
    push(&orders, Change::insert(order("10", 300))).await?;
    waits(&email, 1).await?;
    in_time("the stop", core.stop()).await?;
    assert_eq!(lines(&email), [r#"+ {"id":"10","total":300}"#]);
    assert_eq!(orders.count(Hook::PresentState), 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// B2: a sender whose port gives no present state adds nothing, and its reader runs.
#[tokio::test]
async fn b2_a_sender_that_gives_no_present_state_adds_nothing() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    orders.present_state(three_orders());
    let without = definition().replace(
        "orders: { kind: test.source/scripted }",
        "orders: { kind: test.source/scripted, config: { withoutPresentState: [out] } }",
    );
    let core = runs(&scripts, &without).await?;
    push(&orders, Change::insert(order("10", 300))).await?;
    waits(&email, 1).await?;
    in_time("the stop", core.stop()).await?;
    assert_eq!(lines(&email), [r#"+ {"id":"10","total":300}"#]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// B4, B5: an order that comes while the reader loads is processed once, after the
/// starting data.
#[tokio::test]
async fn b4_an_order_that_comes_during_the_load_is_seen_once() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    orders.present_state(three_orders());
    let ends = orders.hold(Hook::DataEnd);
    let only_email = "
version: 1
sources:
  orders: { kind: test.source/scripted }
reactions:
  email: { kind: test.reaction/scripted, inputs: [orders] }
";
    let core = builder(&scripts, only_email).build().await?;
    in_time("the start", core.start()).await?;
    let loads = in_time("the load", ends.entered()).await;
    loads.map_err(anyhow::Error::msg)?;
    let status = core.component("orders").await?;
    assert_eq!(status.readers[0].activity, Activity::Loading);
    push(&orders, Change::insert(order("10", 300))).await?;
    push(&orders, Change::update(order("7", 1))).await?;
    ends.release();
    settled(&core).await?;
    push(&orders, Change::insert(order("11", 400))).await?;
    waits(&email, email.records().len().max(4)).await?;
    in_time("the stop", core.stop()).await?;
    let got = ids(&email);
    assert_eq!(got, ["7", "8", "9", "10", "7", "11"]);
    let records = email.records();
    let loaded = records.iter().filter(|record| record.is_starting_data());
    let loaded: usize = loaded.map(|record| record.changes().iter().count()).sum();
    assert_eq!(loaded, 3);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

fn ids(script: &Script) -> Vec<String> {
    let received = script.received();
    let items = received.iter().filter_map(Change::item);
    items
        .map(|item| item.text("id").unwrap_or_default().to_string())
        .collect()
}

/// `orders`, the provider `history`, `big-orders` that starts from it, and `email`.
fn from_history() -> String {
    definition()
        .replace(
            "continuousModels:",
            "bootstrapProviders:\n  history: { kind: test.bootstrap-provider/scripted }\ncontinuousModels:",
        )
        .replace(
            "    inputs: [orders]",
            "    bootstrap: { provider: history }\n    inputs: [orders]",
        )
}

#[tokio::test]
async fn b3_a_query_starts_from_the_provider_that_the_definition_names() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    let history = scripts.script("history");
    orders.present_state([Change::insert(order("1", 999))]);
    history.provide(three_orders());
    let core = runs(&scripts, &from_history()).await?;
    push(&orders, Change::insert(order("10", 300))).await?;
    waits(&email, 2).await?;
    in_time("the stop", core.stop()).await?;
    let got = lines(&email);
    assert_eq!(
        sorted(got[..2].to_vec()),
        [r#"+ {"id":"7","total":150}"#, r#"+ {"id":"9","total":200}"#]
    );
    assert_eq!(got[2..], [r#"+ {"id":"10","total":300}"#]);
    // `orders` is not asked, and `history` once for each input.
    assert_eq!(orders.count(Hook::PresentState), 0);
    assert_eq!(history.count(Hook::Provide), 1);
    // The definition comes back as it was written.
    let written = serde_json::to_value(core.export_definition(ExportOptions::default()).await?)?;
    let big_orders = &written["continuousModels"]["big-orders"];
    assert_eq!(big_orders["bootstrap"]["provider"], "history");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// B3: the component gets the data of the provider as it is, also on an input that has
/// the name of the port at which the graph connects a provider.
#[tokio::test]
async fn b3_the_data_of_a_provider_is_not_changed() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let given = [Change::insert(order("7", 150).set("note", "as it is")), Change::delete("8")];
    scripts
        .script("history")
        .provide_to("bootstrap", given.clone());
    let named = "
version: 1
sources:
  orders: { kind: test.source/scripted }
bootstrapProviders:
  history: { kind: test.bootstrap-provider/scripted }
reactions:
  email:
    kind: test.reaction/scripted
    config: { inputs: [bootstrap] }
    bootstrap: { provider: history }
    inputs: [orders]
";
    let core = runs(&scripts, named).await?;
    let email = scripts.script("email");
    waits(&email, 1).await?;
    in_time("the stop", core.stop()).await?;
    let received = email.received();
    let received: Vec<_> = received
        .iter()
        .map(|change| change.item().cloned())
        .collect();
    let given: Vec<_> = given.iter().map(|change| change.item().cloned()).collect();
    assert_eq!(received, given);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// T2: the provider is not in the graph, so the component waits, with a finding. When
/// the provider comes, the component starts from it.
#[tokio::test]
async fn t2_a_component_waits_for_the_provider_that_it_names() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    orders.present_state([Change::insert(order("1", 999))]);
    scripts.script("history").provide(three_orders());
    let waiting = "
version: 1
sources:
  orders: { kind: test.source/scripted }
reactions:
  email:
    kind: test.reaction/scripted
    bootstrap: { provider: history }
    inputs: [orders]
";
    let core = runs(&scripts, waiting).await?;
    assert_eq!(
        core.component("email").await?.state,
        LifecycleState::Blocked
    );
    let causes = core.needs_fixing().await?;
    let waits_for: Vec<_> = causes
        .iter()
        .map(|cause| cause.component.as_str())
        .collect();
    assert_eq!(waits_for, ["history"], "{causes:?}");
    assert_eq!(causes[0].problem, Problem::NotInGraph);
    assert_eq!(causes[0].holds_back, ["email"]);
    assert_eq!(core.component("email").await?.needs_fixing, causes);
    let written = serde_json::to_value(core.export_definition(ExportOptions::default()).await?)?;
    assert_eq!(
        written["reactions"]["email"]["bootstrap"]["provider"],
        "history"
    );

    let provider = "
version: 1
bootstrapProviders:
  history: { kind: test.bootstrap-provider/scripted }
";
    merge(&core, provider).await?;
    assert_eq!(
        core.component("email").await?.state,
        LifecycleState::Running
    );
    assert_eq!(core.needs_fixing().await?, []);
    push(&orders, Change::insert(order("10", 300))).await?;
    in_time("the last order", async {
        while ids(&email).last().map(String::as_str) != Some("10") {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(ids(&email), ["7", "8", "9", "10"]);
    assert_eq!(orders.count(Hook::PresentState), 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

const HISTORY: &str = "
version: 1
bootstrapProviders:
  history: { kind: test.bootstrap-provider/scripted }
";

/// [`from_history`] without `history`.
fn without_history() -> String {
    from_history().replace(
        "bootstrapProviders:\n  history: { kind: test.bootstrap-provider/scripted }\n",
        "",
    )
}

/// The definition replaces the one of the graph, and the graph has followed it.
async fn becomes(core: &DrasiLib, definition: &str) -> anyhow::Result<()> {
    core.apply(GraphDefinition::from_yaml(definition)?).await?;
    settled(core).await
}

/// `big-orders` is Blocked, and the one thing that needs fixing is `history`.
async fn waits_for_history(core: &DrasiLib) -> anyhow::Result<()> {
    let state = core.component("big-orders").await?.state;
    let causes = core.needs_fixing().await?;
    assert_eq!(state, LifecycleState::Blocked, "{causes:?}");
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "history");
    assert_eq!(causes[0].problem, Problem::NotInGraph);
    assert_eq!(causes[0].holds_back, ["big-orders"]);
    Ok(())
}

/// T2, T4: `email` reads `big-orders`, which waits for `history`. `email` runs from the
/// beginning (P4), and gets the rows once when `history` has come.
#[tokio::test]
async fn t2_t4_b3_a_provider_comes_late_and_there_is_a_reader_behind() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    orders.present_state([Change::insert(order("1", 999))]);
    scripts.script("history").provide(three_orders());
    let core = runs(&scripts, &without_history()).await?;
    waits_for_history(&core).await?;
    let state = core.component("email").await?.state;
    assert_eq!(state, LifecycleState::Running);

    merge(&core, HISTORY).await?;
    for name in ["orders", "big-orders", "email"] {
        let state = core.component(name).await?.state;
        assert_eq!(state, LifecycleState::Running, "{name}");
    }
    assert_eq!(core.needs_fixing().await?, []);
    // `big-orders` takes its place at `orders` when it has all of its data (B3).
    waits(&email, 1).await?;
    push(&orders, Change::insert(order("10", 300))).await?;
    waits(&email, 2).await?;
    in_time("the stop", core.stop()).await?;
    let got = lines(&email);
    let present = [r#"+ {"id":"7","total":150}"#, r#"+ {"id":"9","total":200}"#];
    assert_eq!(sorted(got[..2].to_vec()), present);
    assert_eq!(got[2..], [r#"+ {"id":"10","total":300}"#]);
    // Nothing of `email` or `orders` changed, so nobody touched them (P4).
    for script in [&orders, &email] {
        assert_eq!(script.objects().len(), 1, "{}", script.component());
        assert_eq!(script.count(Hook::Start), 1, "{}", script.component());
    }
    assert_eq!(orders.count(Hook::PresentState), 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `history` leaves before `big-orders` has run, and comes back. `big-orders` waits
/// meanwhile, and starts from it as if it had been there.
#[tokio::test]
async fn t2_t3_a_provider_leaves_and_comes_back_before_its_reader_has_run() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    scripts.script("history").provide(three_orders());
    // Without `orders` it does not run, whatever else is there.
    let source = "sources:\n  orders: { kind: test.source/scripted }\n";
    let whole = from_history();
    let core = runs(&scripts, &whole.replace(source, "")).await?;
    let state = core.component("big-orders").await?.state;
    assert_eq!(state, LifecycleState::Blocked);
    for _ in 0..2 {
        becomes(&core, &without_history()).await?;
        waits_for_history(&core).await?;
        becomes(&core, &whole.replace(source, "")).await?;
        let causes = core.needs_fixing().await?;
        assert_eq!(causes.len(), 1, "{causes:?}");
        assert_eq!(causes[0].component, "orders");
    }
    becomes(&core, &whole).await?;
    assert_eq!(core.needs_fixing().await?, []);
    // `big-orders` takes its place at `orders` when it has all of its data (B3).
    waits(&email, 1).await?;
    push(&orders, Change::insert(order("10", 300))).await?;
    waits(&email, 2).await?;
    in_time("the stop", core.stop()).await?;
    let got = lines(&email);
    let present = [r#"+ {"id":"7","total":150}"#, r#"+ {"id":"9","total":200}"#];
    assert_eq!(sorted(got[..2].to_vec()), present);
    assert_eq!(got[2..], [r#"+ {"id":"10","total":300}"#]);
    assert_eq!(email.objects().len(), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `history` never comes, and the user writes `bootstrap: none` in its place: the
/// component starts empty (B1).
#[tokio::test]
async fn t4_b1_a_provider_never_comes_and_the_component_starts_empty() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    orders.present_state(three_orders());
    let core = runs(&scripts, &without_history()).await?;
    push(&orders, Change::insert(order("1", 999))).await?;
    waits_for_history(&core).await?;
    let empty = without_history().replace("{ provider: history }", "none");
    becomes(&core, &empty).await?;
    assert_eq!(core.needs_fixing().await?, []);
    push(&orders, Change::insert(order("10", 300))).await?;
    waits(&email, 1).await?;
    in_time("the stop", core.stop()).await?;
    assert_eq!(lines(&email), [r#"+ {"id":"10","total":300}"#]);
    assert_eq!(orders.count(Hook::PresentState), 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn a_key_that_a_component_of_the_contract_does_not_have_is_refused_at_its_place() {
    let kind = "kind: test.source/scripted";
    let reads = "inputs: [big-orders]";
    for (from, to, place, why) in [
        (
            kind,
            "kind: test.source/scripted, bootstrap: none",
            "sources.orders.bootstrap",
            "gives its present state itself",
        ),
        (
            kind,
            "kind: test.source/scripted, bootstrap: { provider: history }",
            "sources.orders.bootstrap",
            "gives its present state itself",
        ),
        (
            reads,
            "bootstrap: { provider: orders }, inputs: [big-orders]",
            "reactions.email.bootstrap.provider",
            "not `bootstrapProviders`",
        ),
        (
            reads,
            "inputs: [{ from: big-orders, initialState: true }]",
            "reactions.email.inputs[0].initialState",
            "for all its inputs",
        ),
        (
            reads,
            "inputs: [{ from: big-orders, pipe: { capacity: 5 } }]",
            "reactions.email.inputs[0].pipe",
            "`ports.<port>.buffer`",
        ),
        (
            reads,
            "inputs: [{ from: big-orders, policy: { activation: independent } }]",
            "reactions.email.inputs[0].policy",
            "a connection has no settings",
        ),
    ] {
        let scripts = Scripts::new();
        let error = match builder(&scripts, &definition().replace(from, to))
            .build()
            .await
        {
            Ok(_) => panic!("{to}: the instance was built"),
            Err(error) => format!("{error:#}"),
        };
        assert!(
            error.contains(place) && error.contains(why),
            "{to}: {error}"
        );
        assert!(scripts.calls().is_empty());
    }
}

/// A query asks for the labels of its text, and `orders` says what it carries.
#[tokio::test]
async fn a_preview_warns_of_a_label_that_no_sender_has() -> anyhow::Result<()> {
    let core = builder(&Scripts::new(), "version: 1").build().await?;
    let carries = |label: &str| {
        let kind = "orders: { kind: test.source/scripted";
        let schemas = format!(
            "{kind}, config: {{ schemas: {{ out: {{ nodes: [{{ label: {label} }}] }} }} }}"
        );
        GraphDefinition::from_yaml(&definition().replace(kind, &schemas))
    };
    let preview = core.preview(carries("Customer")?).await?;
    let warnings = preview.findings.warnings;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(
        warnings[0].to_string(),
        "`big-orders` asks for `Order` at `orders`, and the schema of `orders/out` has no `Order`"
    );
    assert_eq!(core.preview(carries("Order")?).await?.findings.warnings, []);
    // A sender that says nothing of what it carries is no reason to warn.
    let silent = GraphDefinition::from_yaml(&definition())?;
    assert_eq!(core.preview(silent).await?.findings.warnings, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// B2: `big-orders` gives no present state in the second graph, so `email` gets nothing
/// of what is there already.
#[tokio::test]
async fn b2_a_host_sees_that_a_reader_starts_empty() -> anyhow::Result<()> {
    let core = builder(&Scripts::new(), "version: 1")
        .with_component::<ScriptedModel>()
        .build()
        .await?;
    let model = |config: &str, bootstrap: &str| {
        GraphDefinition::from_yaml(&format!(
            "
version: 1
sources:
  orders: {{ kind: test.source/scripted }}
continuousModels:
  rush-orders:
    {{ kind: test.continuous-model/scripted, config: {config}, inputs: [orders] }}
reactions:
  email: {{ kind: test.reaction/scripted, bootstrap: {bootstrap}, inputs: [rush-orders] }}
"
        ))
    };
    let warned = |warnings: Vec<Warning>| -> Vec<String> {
        warnings.iter().map(ToString::to_string).collect()
    };
    let without = "{ withoutPresentState: [out] }";
    let gives = core.apply(model("{}", "inputs")?).await?;
    assert_eq!(gives.findings.warnings, []);
    assert!(core.component("rush-orders").await?.gives_state);
    assert!(!core.component("email").await?.gives_state);
    let asks_for_none = core.preview(model(without, "none")?).await?;
    assert_eq!(asks_for_none.findings.warnings, []);
    let starts_empty = core.apply(model(without, "inputs")?).await?;
    let expected = ["`email` starts empty from `rush-orders`"];
    assert_eq!(warned(starts_empty.findings.warnings), expected);
    assert!(!core.component("rush-orders").await?.gives_state);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn a_preview_warns_of_a_model_that_keeps_nothing_of_its_starting_data() -> anyhow::Result<()>
{
    let core = builder(&Scripts::new(), "version: 1")
        .with_component::<ScriptedModel>()
        .with_component::<ScriptedBootstrapProvider>()
        .build()
        .await?;
    let model = |config: &str| {
        GraphDefinition::from_yaml(&format!(
            "
version: 1
sources:
  orders: {{ kind: test.source/scripted }}
bootstrapProviders:
  history: {{ kind: test.bootstrap-provider/scripted }}
continuousModels:
  rush-orders:
    kind: test.continuous-model/scripted
    config: {config}
    bootstrap: {{ provider: history }}
    inputs: [orders]
"
        ))
    };
    let without = model("{ withoutPresentState: [out] }")?;
    let warnings = core.preview(without.clone()).await?.findings.warnings;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let said = warnings[0].to_string();
    assert!(
        said.contains("`rush-orders` starts from `history` and keeps no state"),
        "{said}"
    );
    assert_eq!(core.preview(model("{}")?).await?.findings.warnings, []);
    // It is allowed, and the answer to the change says the same.
    assert_eq!(core.apply(without).await?.findings.warnings, warnings);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
