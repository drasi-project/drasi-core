// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The rules of a component's state that a host can see without any data (P7, P9 of
//! `lib/spec/rules/computation-graph.md`), through the public API of DrasiLib only.
//!
//! The running example is the source `orders`, the continuous models `big-orders` and
//! `rush-orders` that read it, and the reactions `audit` and `email`.

use crate::support::query::Plugins;
use std::{collections::BTreeMap, future::Future, sync::Arc, time::Duration};

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::ExportOptions,
    graph::LifecycleState,
    management::{ApplyOutcome, Request},
    status::{Cause, ComponentFilter, Fix, Problem, Started},
    DrasiError, DrasiLib,
};
use drasi_scripted_components::{Hook, Scripts};

use crate::support::{
    definition::host_resources,
    scripted_instance::{builder, hooks, in_time, settle, started, starts_without, state, yaml},
};

/// `audit` reads `big-orders`, and `email` reads `rush-orders`.
pub const SHOP: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
  rush-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
reactions:
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [rush-orders] }
";

/// The entry of `orders` alone.
pub const ORDERS: &str = "sources: { orders: { kind: test.source/scripted } }";

/// `big-orders`, `audit` and `email` as in [`SHOP`], with `rush-orders` that reads `input`.
pub fn rush_orders_reads(input: &str) -> String {
    let rush = "rush-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: ";
    SHOP.replace(&format!("{rush}[orders]"), &format!("{rush}[{input}]"))
}

/// These entries, which leave every other entry as it is.
pub fn entries(text: &str) -> anyhow::Result<Request> {
    Ok(Request::merge(yaml(&format!("version: 1\n{text}"))?))
}

/// The change is accepted, and the graph has carried it out.
pub async fn applied(core: &DrasiLib, request: impl Into<Request>) -> anyhow::Result<ApplyOutcome> {
    let outcome = core.apply(request).await?;
    settle(core).await?;
    Ok(outcome)
}

/// The state of every component, by name.
pub async fn states(core: &DrasiLib) -> anyhow::Result<BTreeMap<String, LifecycleState>> {
    let components = core.components(ComponentFilter::all()).await?.into_iter();
    Ok(components.map(|it| (it.name, it.state)).collect())
}

/// These components are in these states, and every other component is Running.
pub async fn all_run_except(
    core: &DrasiLib,
    waiting: &[(&str, LifecycleState)],
) -> anyhow::Result<()> {
    let waiting: BTreeMap<_, _> = waiting.iter().copied().collect();
    let causes = core.needs_fixing().await?;
    for (name, state) in states(core).await? {
        let expected = waiting.get(name.as_str());
        let expected = expected.copied().unwrap_or(LifecycleState::Running);
        assert_eq!(state, expected, "{name}: {causes:?}");
    }
    Ok(())
}

/// The answer to a request that calls no hook comes at once. This limit only ends a test
/// in which it does not come.
const AT_ONCE: Duration = Duration::from_secs(5);

async fn at_once<T>(what: &str, request: impl Future<Output = T>) -> anyhow::Result<T> {
    let answer = tokio::time::timeout(AT_ONCE, request).await;
    answer.map_err(|_| anyhow::anyhow!("{what} got no answer in {AT_ONCE:?}"))
}

/// The request is refused in this state, and the answer names the request that is valid.
fn refused<T: std::fmt::Debug>(
    answer: Result<T, DrasiError>,
    name: &str,
    expected: LifecycleState,
) -> Fix {
    match answer {
        Err(DrasiError::RequestRefused {
            component,
            state,
            fix,
        }) => {
            assert_eq!((component.as_str(), state), (name, expected));
            fix
        }
        other => panic!("a request for {name} in {expected:?}: {other:?}"),
    }
}

// ---------------------------------------------------------------------
// P7. A connection that does not fit.
// ---------------------------------------------------------------------

/// The one thing that needs fixing is the connection from the port `refunds` of `orders`
/// to `rush-orders`.
fn names_the_connection(causes: &[Cause]) {
    let [cause] = causes else {
        panic!("one connection does not fit: {causes:?}");
    };
    assert_eq!(cause.component, "rush-orders");
    assert_eq!(cause.holds_back, ["rush-orders"]);
    assert_eq!(cause.fix, Fix::ChangeDefinition);
    assert!(
        matches!(cause.problem, Problem::DoesNotFit { .. }),
        "{cause:?}"
    );
    let told = cause.to_string();
    assert!(
        told.contains("orders") && told.contains("refunds"),
        "{told}"
    );
}

/// `rush-orders` waits for the port `refunds`, and the others work.
async fn only_rush_orders_waits(core: &DrasiLib, scripts: &Scripts) -> anyhow::Result<()> {
    all_run_except(core, &[("rush-orders", LifecycleState::Blocked)]).await?;
    names_the_connection(&core.needs_fixing().await?);
    let audit = scripts.script("audit");
    let before = audit.records().len();
    let order = Change::insert(Node::new("Order", "7"));
    let pushed = scripts.script("orders").push("out", order).await;
    pushed.map_err(anyhow::Error::msg)?;
    let got = audit.wait_records(before + 1).await;
    got.map_err(anyhow::Error::msg)
}

const REFUNDS: &str = "{ from: orders, port: refunds }";

#[tokio::test]
async fn p7_t4_a_reader_whose_connection_does_not_fit_waits_until_the_reader_is_changed(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, &rush_orders_reads(REFUNDS)).await?;
    only_rush_orders_waits(&core, &scripts).await?;
    assert_eq!(scripts.script("rush-orders").count(Hook::Start), 0);

    applied(&core, yaml(SHOP)?).await?;
    all_run_except(&core, &[]).await?;
    assert_eq!(core.needs_fixing().await?, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p7_t4_a_reader_whose_connection_does_not_fit_starts_when_the_producer_gets_the_port(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let shop = rush_orders_reads(REFUNDS).replace(
        "big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders]",
        "big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [{ from: orders, port: out }]",
    );
    let core = started(&scripts, &shop).await?;
    only_rush_orders_waits(&core, &scripts).await?;

    let with_refunds = ORDERS.replace("scripted", "scripted, config: { outputs: [out, refunds] }");
    applied(&core, entries(&with_refunds)?).await?;
    all_run_except(&core, &[]).await?;
    assert_eq!(core.needs_fixing().await?, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The one problem is a connection from `producer` to `rush-orders`, which names `port`.
fn problem_at_rush_orders(causes: &[Cause]) -> (&str, Option<&str>) {
    let [cause] = causes else {
        panic!("one connection does not fit: {causes:?}");
    };
    assert_eq!(cause.holds_back, ["rush-orders"]);
    match &cause.problem {
        Problem::DoesNotFit { producer, port, .. } => (producer, port.as_deref()),
        other => panic!("a connection does not fit: {other:?}"),
    }
}

/// The finding names the producer and the port as fields, the preview says the same, and the
/// export has the input as it was written.
#[tokio::test]
async fn p7_a_connection_that_does_not_fit_stays_in_the_definition_as_it_is_written(
) -> anyhow::Result<()> {
    for input in [REFUNDS, "{ from: orders, port: refunds, toPort: in }"] {
        let core = started(&Scripts::new(), SHOP).await?;
        let text = rush_orders_reads(input);
        let written = yaml(&text)?.continuous_models["rush-orders"].inputs.clone();
        let told = core.preview(Request::replace(yaml(&text)?)).await?;
        let outcome = applied(&core, yaml(&text)?).await?;
        let causes = core.needs_fixing().await?;
        assert_eq!(told.findings.will_wait, causes);
        assert_eq!(outcome.findings.will_wait, causes);
        assert_eq!(problem_at_rush_orders(&causes), ("orders", Some("refunds")));

        let export = core.export_definition(ExportOptions::default()).await?;
        assert_eq!(export.continuous_models["rush-orders"].inputs, written);
        let revision = core.configuration()?.revision;
        applied(&core, export).await?;
        assert_eq!(core.configuration()?.revision, revision);
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// An input that names no port reads the one OUT port of its producer. Whether there is one
/// is not said by the entry of the reader (T1).
#[tokio::test]
async fn p7_t1_an_input_that_names_no_port_waits_for_a_producer_with_one() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    let other = "returns: { kind: test.source/scripted, config: { outputs: ";
    let with = |ports: &str| {
        let entry = format!("sources:\n  {other}{ports} }} }}\n");
        yaml(&rush_orders_reads("returns").replace("sources:\n", &entry))
    };
    // The graph cannot build a source without an OUT port, so only the preview is asked.
    let told = core.preview(Request::replace(with("[]")?)).await?;
    let waits = problem_at_rush_orders(&told.findings.will_wait);
    assert_eq!(waits, ("returns", None));

    applied(&core, with("[paid, refunds]")?).await?;
    all_run_except(&core, &[("rush-orders", LifecycleState::Blocked)]).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(problem_at_rush_orders(&causes), ("returns", None));

    applied(
        &core,
        entries(&format!("sources: {{ {other}[paid] }} }} }}"))?,
    )
    .await?;
    all_run_except(&core, &[]).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A port of another kind is no OUT port for data: the graph gives `big-orders` a port for
/// its starting data.
#[tokio::test]
async fn p7_an_input_that_names_a_port_of_another_kind_waits() -> anyhow::Result<()> {
    let text = rush_orders_reads("{ from: big-orders, port: bootstrap }");
    let core = started(&Scripts::new(), &text).await?;
    all_run_except(&core, &[("rush-orders", LifecycleState::Blocked)]).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(
        problem_at_rush_orders(&causes),
        ("big-orders", Some("bootstrap"))
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The producer gets another name with the port that the reader waits for.
#[tokio::test]
async fn p7_t4_a_reader_follows_a_producer_that_gets_another_name() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), &rush_orders_reads(REFUNDS)).await?;
    let id = core.component("orders").await?.id;
    let shop = format!(
        "sources: {{ shop: {{ kind: test.source/scripted, id: {id}, config: {{ outputs: [out, refunds] }} }} }}"
    );
    applied(&core, entries(&shop)?).await?;
    all_run_except(&core, &[]).await?;
    let export = core.export_definition(ExportOptions::default()).await?;
    let inputs = &export.continuous_models["rush-orders"].inputs;
    assert_eq!(
        serde_json::to_value(inputs)?,
        serde_json::json!([{ "from": "shop", "port": "refunds" }])
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// P9. Requests.
// ---------------------------------------------------------------------

/// The source that `rush-orders` waits for in [`waits_for_returns`].
const RETURNS: &str = "sources: { returns: { kind: test.source/scripted } }";

/// `rush-orders` reads `returns`, which is not in the graph.
async fn waits_for_returns(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let core = started(scripts, &rush_orders_reads("returns")).await?;
    all_run_except(&core, &[("rush-orders", LifecycleState::Blocked)]).await?;
    Ok(core)
}

const BUILT: [Hook; 2] = [Hook::Build, Hook::Initialize];
const STARTED: [Hook; 3] = [Hook::Build, Hook::Initialize, Hook::Start];

#[tokio::test]
async fn p9_a_stop_of_a_blocked_component_calls_no_hook_and_is_remembered() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = waits_for_returns(&scripts).await?;
    let rush = scripts.script("rush-orders");
    at_once("the stop", core.stop_component("rush-orders")).await??;
    assert_eq!(state(&core, "rush-orders").await?, LifecycleState::Blocked);
    assert_eq!(hooks(&rush), BUILT);

    applied(&core, entries(RETURNS)?).await?;
    assert_eq!(state(&core, "rush-orders").await?, LifecycleState::Stopped);
    assert_eq!(hooks(&rush), BUILT);

    let answer = in_time("the start", core.start_component("rush-orders")).await?;
    assert_eq!(answer, Started::Running);
    assert_eq!(hooks(&rush), STARTED);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p9_a_start_of_a_blocked_component_calls_no_hook_and_is_remembered() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = waits_for_returns(&scripts).await?;
    let rush = scripts.script("rush-orders");
    at_once("the stop", core.stop_component("rush-orders")).await??;
    let answer = at_once("the start", core.start_component("rush-orders")).await??;
    assert_eq!(answer, Started::Waiting(core.needs_fixing().await?));
    assert_eq!(state(&core, "rush-orders").await?, LifecycleState::Blocked);
    assert_eq!(hooks(&rush), BUILT);

    applied(&core, entries(RETURNS)?).await?;
    all_run_except(&core, &[]).await?;
    assert_eq!(hooks(&rush), STARTED);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// As above, for a component that ran before its producer left the graph.
#[tokio::test]
async fn p9_a_start_of_a_component_that_has_lost_its_producer_is_remembered() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let core = waits_for_returns(&scripts).await?;
    applied(&core, entries(RETURNS)?).await?;
    all_run_except(&core, &[]).await?;
    applied(&core, Request::removal("returns")).await?;
    let mark = scripts.mark();
    at_once("the stop", core.stop_component("rush-orders")).await??;
    let answer = at_once("the start", core.start_component("rush-orders")).await??;
    assert_eq!(answer, Started::Waiting(core.needs_fixing().await?));
    assert_eq!(state(&core, "rush-orders").await?, LifecycleState::Blocked);
    assert_eq!(scripts.calls_since(mark), []);

    applied(&core, entries(RETURNS)?).await?;
    all_run_except(&core, &[]).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

const VAULT: &str = "secretStores: { vault: { kind: drasi.secret-store/application } }";

/// `email` cannot be built: its password is in a secret store, and there is none.
async fn waits_for_a_vault(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let vault = host_resources().with_secret("vault", "mail", "made up for this test");
    let email = "email: { kind: test.reaction/scripted,";
    let with_password = format!("{email} config: {{ password: '${{secret:mail}}' }},");
    let core = builder(scripts, &SHOP.replace(email, &with_password))
        .with_plugins(&Plugins::new(Arc::new(vault)))
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    all_run_except(&core, &[("email", LifecycleState::Pending)]).await?;
    Ok(core)
}

#[tokio::test]
async fn p9_a_stop_of_a_component_that_is_not_built_is_remembered() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = waits_for_a_vault(&scripts).await?;
    let email = scripts.script("email");
    at_once("the stop", core.stop_component("email")).await??;
    assert_eq!(state(&core, "email").await?, LifecycleState::Pending);
    assert_eq!(hooks(&email), []);

    applied(&core, entries(VAULT)?).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Stopped);
    assert_eq!(hooks(&email), BUILT);

    let answer = in_time("the start", core.start_component("email")).await?;
    assert_eq!(answer, Started::Running);
    assert_eq!(hooks(&email), STARTED);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p9_a_start_of_a_component_that_is_not_built_is_remembered() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = waits_for_a_vault(&scripts).await?;
    let email = scripts.script("email");
    at_once("the stop", core.stop_component("email")).await??;
    let answer = at_once("the start", core.start_component("email")).await??;
    assert_eq!(answer, Started::Waiting(core.needs_fixing().await?));
    assert_eq!(state(&core, "email").await?, LifecycleState::Pending);
    assert_eq!(hooks(&email), []);

    applied(&core, entries(VAULT)?).await?;
    all_run_except(&core, &[]).await?;
    assert_eq!(hooks(&email), STARTED);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `big-orders` could not be built, and the graph does not try again by itself.
async fn big_orders_is_not_created(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let error = Error::permanent("no index");
    scripts
        .script("big-orders")
        .fail_next(Hook::Initialize, error);
    let core = builder(scripts, SHOP).build().await?;
    in_time("the start", starts_without(&core, &["big-orders"])).await;
    settle(&core).await?;
    all_run_except(&core, &[("big-orders", LifecycleState::CreationFailed)]).await?;
    Ok(core)
}

#[tokio::test]
async fn p9_after_a_failed_creation_a_stop_is_refused_and_a_retry_builds_it() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let core = big_orders_is_not_created(&scripts).await?;
    let mark = scripts.mark();
    let answer = at_once("the stop", core.stop_component("big-orders")).await?;
    let fix = refused(answer, "big-orders", LifecycleState::CreationFailed);
    assert_eq!(fix, Fix::Retry);
    assert_eq!(scripts.calls_since(mark), []);

    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    all_run_except(&core, &[]).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p9_after_a_failed_creation_a_start_is_refused() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = big_orders_is_not_created(&scripts).await?;
    let mark = scripts.mark();
    let answer = in_time("the start", core.start_component("big-orders")).await;
    let fix = refused(answer, "big-orders", LifecycleState::CreationFailed);
    assert_eq!(fix, Fix::Retry);
    assert_eq!(scripts.calls_since(mark), []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A retry is for a failure, and a start is for a component that is not started.
#[tokio::test]
async fn p9_a_request_that_is_not_listed_for_the_state_is_refused() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = waits_for_returns(&scripts).await?;
    in_time("the stop", core.stop_component("audit")).await?;
    settle(&core).await?;
    let (mark, before) = (scripts.mark(), states(&core).await?);

    let retries = [
        ("rush-orders", LifecycleState::Blocked),
        ("audit", LifecycleState::Stopped),
        ("orders", LifecycleState::Running),
    ];
    for (name, state) in retries {
        let answer = at_once("the retry", core.retry_component(name)).await?;
        refused(answer, name, state);
    }
    let answer = at_once("the start", core.start_component("orders")).await?;
    refused(answer, "orders", LifecycleState::Running);

    settle(&core).await?;
    assert_eq!(states(&core).await?, before);
    let life = scripts.calls_since(mark).into_iter();
    let life: Vec<_> = life.filter(|call| call.hook.is_life()).collect();
    assert_eq!(life, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p9_a_stop_of_a_stopped_component_is_refused() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    in_time("the stop", core.stop_component("audit")).await?;
    let answer = at_once("the stop", core.stop_component("audit")).await?;
    refused(answer, "audit", LifecycleState::Stopped);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p9_a_second_stop_of_a_blocked_component_is_refused() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = waits_for_returns(&scripts).await?;
    at_once("the stop", core.stop_component("rush-orders")).await??;
    let answer = at_once("the stop", core.stop_component("rush-orders")).await?;
    refused(answer, "rush-orders", LifecycleState::Blocked);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
