// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Component types of the component contract (`drasi_contracts::contract`) in
//! DrasiLib, through its public API only: a host gives a type with
//! `with_component`, and the graph builds an object and calls its six hooks as
//! `lib/spec/component_state.qnt` says, and moves its data.
//!
//! The running example is the source `orders`, the continuous model
//! `big-orders` that reads it, and the reaction `email` that reads the model.

use std::{future::Future, time::Duration};

use drasi_contracts::contract::{prelude::*, ComponentType};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::error::PartialStartError;
use drasi_lib::graph::LifecycleState;
use drasi_lib::status::Problem;
use drasi_lib::{DrasiLib, DrasiLibBuilder};
use drasi_scripted_components::{
    Hook, Keep, Script, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts, With,
};

pub(crate) use crate::support::scripted_instance::push;
use crate::support::wait_status;

pub(crate) const DEFINITION: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
";

pub(crate) const ALL: [&str; 3] = ["orders", "big-orders", "email"];

/// A builder with the three scripted types, for the instance of `scripts`.
pub(crate) fn builder(scripts: &Scripts, definition: &str) -> DrasiLibBuilder {
    DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component::<ScriptedSource>()
        .with_component::<ScriptedModel>()
        .with_component::<ScriptedReaction>()
        .with_definition_yaml(definition)
}

/// [`DEFINITION`] with these settings of `orders`.
fn orders_with(config: &str) -> String {
    DEFINITION.replace(
        "{ kind: test.source/scripted }",
        &format!("{{ kind: test.source/scripted, config: {config} }}"),
    )
}

async fn refused(builder: DrasiLibBuilder) -> String {
    match builder.build().await {
        Ok(_) => panic!("the build is refused"),
        Err(error) => format!("{error:#}"),
    }
}

pub(crate) async fn running(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, DEFINITION).build().await?;
    core.start().await?;
    for name in ALL {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    settle(&core).await?;
    Ok(core)
}

pub(crate) async fn settle(core: &DrasiLib) -> anyhow::Result<()> {
    let revision = core.configuration()?.revision;
    tokio::time::timeout(drasi_scripted_components::WAIT, core.settled(revision)).await??;
    Ok(())
}

/// The hooks of a component, without the object that each was called on.
pub(crate) fn hooks(script: &Script) -> Vec<Hook> {
    script.hooks().into_iter().map(|(hook, _)| hook).collect()
}

/// What each `dispose` was told about the data.
pub(crate) fn disposed_with(script: &Script) -> Vec<Data> {
    let calls = script.calls().into_iter();
    calls
        .filter_map(|call| match call.with {
            With::Dispose(data) => Some(data),
            _ => None,
        })
        .collect()
}

/// The last call was `stop`, with this mode.
fn told_to_stop(script: &Script, mode: StopMode) -> bool {
    let calls = script.calls().into_iter();
    let last = calls.filter(|call| call.hook.is_life()).last();
    last.is_some_and(|call| call.with == With::Stop(mode))
}

/// The ids of the items that a component got, in the order in which it got them.
pub(crate) fn ids(script: &Script) -> Vec<String> {
    let changes = script.received();
    changes
        .iter()
        .map(|change| change.id().to_owned())
        .collect()
}

pub(crate) fn numbers(orders: std::ops::RangeInclusive<usize>) -> Vec<String> {
    orders.map(|number| number.to_string()).collect()
}

/// A graph that hangs fails its test, and does not hold the run.
pub(crate) async fn in_time<T>(what: &str, work: impl Future<Output = T>) -> T {
    let waited = tokio::time::timeout(Duration::from_secs(30), work).await;
    waited.unwrap_or_else(|_| panic!("{what} did not end"))
}

// ---------------------------------------------------------------------
// A type and a definition.
// ---------------------------------------------------------------------

#[tokio::test]
async fn u1_a_definition_of_component_types_is_accepted() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = builder(&scripts, DEFINITION).build().await?;
    for name in ALL {
        let info = core.component(name).await?;
        let role = info.parsed_kind().map(|kind| kind.role());
        let expected = match name {
            "orders" => drasi_contracts::Role::Source,
            "big-orders" => drasi_contracts::Role::ContinuousModel,
            _ => drasi_contracts::Role::Reaction,
        };
        assert_eq!(role, Some(expected), "{name}");
    }
    core.shutdown().await.result?;
    Ok(())
}

/// The type refuses the value, and the answer has the place and the reason.
/// Nothing is built.
#[tokio::test]
async fn u2_a_wrong_setting_is_refused_with_its_place() {
    for (config, reason) in [
        ("{ outputs: 5 }", "does not fit"),
        ("{ outputz: [out] }", "there is no setting with this name"),
        ("{ needs: [money] }", "does not fit"),
    ] {
        let scripts = Scripts::new();
        let error = refused(builder(&scripts, &orders_with(config))).await;
        let setting = config.trim_start_matches("{ ").split(':').next();
        let place = format!("sources.orders.config.{}", setting.unwrap_or_default());
        assert!(error.contains(&place), "{place}: {error}");
        assert!(error.contains(reason), "{reason}: {error}");
        assert!(scripts.calls().is_empty(), "{:?}", scripts.calls());
    }
}

/// A refusal names every fault at once, each at its place in the definition, when
/// the instance is built and when a running one gets a new definition.
#[tokio::test]
async fn u2_two_wrong_settings_are_refused_together_each_at_its_place() -> anyhow::Result<()> {
    let config = "config: { outputs: [out, 5], setting: 1, outputz: [out] }";
    let wrong = DEFINITION.replace("inputs: [orders]", &format!("inputs: [orders], {config}"));
    let places = ["outputs[1]", "outputz"]
        .map(|setting| format!("continuousModels.big-orders.config.{setting}"));

    let scripts = Scripts::new();
    let error = refused(builder(&scripts, &wrong)).await;
    for place in &places {
        assert!(
            error.contains(&format!("\n  {place}: ")),
            "{place}: {error}"
        );
    }
    assert!(error.contains("(2 problems)"), "{error}");
    assert!(scripts.calls().is_empty(), "{:?}", scripts.calls());

    let core = running(&scripts).await?;
    let refused = core.apply(GraphDefinition::from_yaml(&wrong)?).await;
    let error = format!("{:#}", refused.expect_err("a refusal"));
    for place in &places {
        assert!(
            error.contains(&format!("\n  {place}: ")),
            "{place}: {error}"
        );
    }
    assert_eq!(scripts.script("big-orders").objects().len(), 1);
    core.shutdown().await.result?;
    Ok(())
}

/// What the schema of the settings allows, and only the component refuses.
#[tokio::test]
async fn u2_a_refusal_of_the_component_is_refused_at_its_settings() {
    let scripts = Scripts::new();
    let config = "{ withoutPresentState: [nowhere] }";
    let error = refused(builder(&scripts, &orders_with(config))).await;
    assert!(error.contains("sources.orders.config"), "{error}");
    assert!(error.contains("there is no OUT port `nowhere`"), "{error}");
    assert!(scripts.calls().is_empty());
}

#[tokio::test]
async fn a_kind_that_is_not_registered_is_refused() {
    let core = DrasiLib::builder()
        .with_component::<ScriptedSource>()
        .with_definition_yaml(DEFINITION);
    let error = refused(core).await;
    assert!(
        error.contains("continuousModels.big-orders.kind"),
        "{error}"
    );
    assert!(error.contains("test.continuous-model/scripted"), "{error}");
}

#[tokio::test]
async fn a_kind_that_is_registered_twice_is_refused() {
    let scripts = Scripts::new();
    let twice = builder(&scripts, DEFINITION).with_component::<ScriptedModel>();
    let error = refused(twice).await;
    assert!(error.contains("test.continuous-model/scripted"), "{error}");
    assert!(error.contains("registered twice"), "{error}");
}

/// A source that cannot be a type of the contract: its kind is of no role.
struct NoKind;

#[derive(Settings)]
struct NoSettings {}

impl Component for NoKind {
    type Settings = NoSettings;
    const KIND: &'static str = "no-kind";
    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }
    fn into_object(self) -> drasi_contracts::contract::ComponentObject {
        drasi_contracts::contract::ComponentObject::Service(Box::new(self))
    }
}

impl Service for NoKind {
    async fn run(&self) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_type_that_cannot_be_used_is_refused_by_the_build() {
    assert!(ComponentType::of::<NoKind>().is_err());
    let error = refused(DrasiLib::builder().with_component::<NoKind>()).await;
    assert!(error.contains("`no-kind` is refused"), "{error}");
}

/// An editor checks a definition with this schema, so it has the settings of the
/// type, with no reference to a definition that is not there.
#[tokio::test]
async fn the_schema_of_a_definition_has_the_settings_of_a_type() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = builder(&scripts, DEFINITION).build().await?;
    let schema = core.definition_schema();
    let schema = jsonschema::JSONSchema::compile(&schema)
        .map_err(|error| anyhow::anyhow!("the schema: {error}"))?;
    let accepts = |config: &str| -> anyhow::Result<bool> {
        let yaml = orders_with(config);
        let definition: serde_json::Value = yaml_serde::from_str(&yaml)?;
        Ok(schema.is_valid(&definition))
    };
    let out = "{ schemas: { out: { rows: [{ label: BigOrder }] } } }";
    assert!(accepts(out)?);
    assert!(!accepts(
        "{ schemas: { out: { row: [{ label: BigOrder }] } } }"
    )?);
    core.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// The hooks.
// ---------------------------------------------------------------------

#[tokio::test]
async fn p2_a_start_calls_initialize_and_start_once() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    for name in ALL {
        let script = scripts.script(name);
        let expected = [Hook::Build, Hook::Initialize, Hook::Start];
        assert_eq!(hooks(&script), expected, "{name}");
        assert_eq!(script.objects().len(), 1, "{name}");
    }
    core.shutdown().await.result?;
    Ok(())
}

/// A script is found by the id of the instance, so a recorded build says that
/// `Build` has the id of `with_id`. Another instance does not see it.
#[tokio::test]
async fn u1_a_component_is_built_with_the_id_of_its_instance() -> anyhow::Result<()> {
    let (shop, bank) = (Scripts::new(), Scripts::new());
    let core = running(&shop).await?;
    assert_eq!(core.id(), shop.instance().as_str());
    for name in ALL {
        assert_eq!(shop.script(name).count(Hook::Build), 1, "{name}");
    }
    assert!(bank.calls().is_empty());
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn u1_a_second_start_is_on_the_same_object_and_a_shutdown_keeps_the_data(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    core.stop().await?;
    for name in ALL {
        wait_status(&core, name, LifecycleState::Stopped).await;
        assert_eq!(scripts.script(name).count(Hook::Stop), 1, "{name}");
        assert_eq!(scripts.script(name).count(Hook::Dispose), 0, "{name}");
    }
    core.start().await?;
    for name in ALL {
        wait_status(&core, name, LifecycleState::Running).await;
        let script = scripts.script(name);
        assert_eq!(script.objects().len(), 1, "{name} keeps its object");
        assert_eq!(script.count(Hook::Initialize), 1, "{name}");
        assert_eq!(script.count(Hook::Start), 2, "{name}");
    }
    core.shutdown().await.result?;
    for name in ALL {
        let script = scripts.script(name);
        assert!(
            hooks(&script).ends_with(&[Hook::Stop, Hook::Dispose]),
            "{name}"
        );
        assert_eq!(disposed_with(&script), [Data::Keep], "{name}");
    }
    Ok(())
}

/// `big-orders` counts the orders in its state. When it comes back it counts from 1.
#[tokio::test]
async fn p10_a_removal_stops_the_component_and_erases_its_data() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let orders = scripts.script("orders");
    let (model, email) = (scripts.script("big-orders"), scripts.script("email"));
    model.keep(Keep::Count);
    let core = running(&scripts).await?;
    for number in 1..=2 {
        push(&orders, number).await?;
    }
    email.wait_records(2).await.map_err(anyhow::Error::msg)?;

    let (only_orders, _) = DEFINITION
        .split_once("continuousModels:")
        .unwrap_or_default();
    core.apply(GraphDefinition::from_yaml(only_orders)?).await?;
    settle(&core).await?;
    for script in [&model, &email] {
        assert!(hooks(script).ends_with(&[Hook::Stop, Hook::Dispose]));
        assert_eq!(script.count(Hook::Stop), 1);
        assert_eq!(disposed_with(script), [Data::Erase]);
        assert!(core.component(script.component()).await.is_err());
    }
    wait_status(&core, "orders", LifecycleState::Running).await;
    assert_eq!(orders.count(Hook::Stop), 0);

    core.apply(GraphDefinition::from_yaml(DEFINITION)?).await?;
    settle(&core).await?;
    wait_status(&core, "email", LifecycleState::Running).await;
    push(&orders, 3).await?;
    email.wait_records(3).await.map_err(anyhow::Error::msg)?;
    let counts: Vec<i64> = email
        .received()
        .iter()
        .filter_map(|change| change.whole_number("count"))
        .collect();
    assert_eq!(counts, [1, 2, 1]);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn p2_a_failed_initialize_is_a_failed_creation_and_the_others_run() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.fail_next(Hook::Initialize, Error::permanent("no mail server"));
    let core = builder(&scripts, DEFINITION).build().await?;
    let error = core.start().await.expect_err("a partial start");
    assert!(
        error.downcast_ref::<PartialStartError>().is_some(),
        "{error:#}"
    );
    for name in ["orders", "big-orders"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    wait_status(&core, "email", LifecycleState::CreationFailed).await;
    let causes = core.needs_fixing().await?;
    let cause = causes.iter().find(|cause| cause.component == "email");
    assert!(
        matches!(cause.map(|cause| &cause.problem),
            Some(Problem::CreationFailed { cause }) if cause.contains("no mail server")),
        "{causes:?}"
    );
    assert_eq!(email.count(Hook::Start), 0);
    // The clean-up of the object that was built in part.
    assert_eq!(disposed_with(&email), [Data::Keep]);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn p3_a_failed_start_is_followed_by_stop() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.fail_next(Hook::Start, Error::permanent("no mail server"));
    let core = builder(&scripts, DEFINITION).build().await?;
    core.start().await.expect_err("a partial start");
    let cause = wait_status(&core, "email", LifecycleState::Failed).await;
    assert!(
        cause
            .as_ref()
            .is_some_and(|cause| cause.contains("no mail server")),
        "{cause:?}"
    );
    let expected = [Hook::Build, Hook::Initialize, Hook::Start, Hook::Stop];
    assert_eq!(hooks(&email), expected);
    assert!(told_to_stop(&email, StopMode::Abort));
    for name in ["orders", "big-orders"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    core.shutdown().await.result?;
    Ok(())
}

/// The error of a hook says if the graph tries again (rule P8).
#[tokio::test]
async fn p8_an_error_that_can_pass_is_tried_again_on_the_same_object() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.fail_next(Hook::Start, Error::retryable("not yet"));
    let core = builder(&scripts, DEFINITION).build().await?;
    let _ = core.start().await;
    email
        .wait_count(Hook::Start, 2)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    wait_status(&core, "email", LifecycleState::Running).await;
    assert_eq!(email.objects().len(), 1);
    core.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// The data.
// ---------------------------------------------------------------------

#[tokio::test]
async fn g1_an_order_arrives_at_the_reaction() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    scripts
        .script("email")
        .wait_records(1)
        .await
        .map_err(anyhow::Error::msg)?;
    assert_eq!(ids(&scripts.script("email")), ["1"]);

    in_time("the stop", core.stop()).await?;
    for name in ALL {
        let last = hooks(&scripts.script(name)).pop();
        assert_eq!(last, Some(Hook::Stop), "{name}");
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

async fn a_thousand_orders() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let orders = scripts.script("orders");
    for number in 1..=1000 {
        push(&orders, number).await?;
    }
    scripts
        .script("email")
        .wait_records(1000)
        .await
        .map_err(anyhow::Error::msg)?;
    in_time("the stop", core.stop()).await?;
    assert_eq!(ids(&scripts.script("email")), numbers(1..=1000));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// On one thread.
#[tokio::test]
async fn g1_a_thousand_orders_arrive_once_and_in_their_order() -> anyhow::Result<()> {
    a_thousand_orders().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn g1_a_thousand_orders_arrive_in_their_order_on_many_threads() -> anyhow::Result<()> {
    a_thousand_orders().await
}

#[tokio::test]
async fn g4_a_stop_delivers_what_was_accepted() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let orders = scripts.script("orders");
    let step = scripts.script("email").hold_step();
    for number in 1..=50 {
        push(&orders, number).await?;
    }
    step.entered().await.map_err(anyhow::Error::msg)?;
    let release = async {
        wait_status(&core, "email", LifecycleState::Stopping).await;
        assert!(scripts.script("email").records().is_empty());
        step.release();
    };
    let (stopped, ()) = tokio::join!(in_time("the stop", core.stop()), release);
    stopped?;
    assert_eq!(ids(&scripts.script("email")), numbers(1..=50));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The numbers of `big-orders` go on, so it is the same object with its data.
#[tokio::test]
async fn g6_a_second_start_goes_on_with_the_same_objects_and_their_data() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let model = scripts.script("big-orders");
    model.keep(Keep::Count);
    let core = running(&scripts).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    for number in 1..=2 {
        push(&orders, number).await?;
    }
    in_time("the stop", core.stop()).await?;
    assert_eq!(email.records().len(), 2);

    in_time("the start", core.start()).await?;
    settle(&core).await?;
    // Before that the script has the `Outputs` of the first start.
    orders
        .wait_count(Hook::Run, 2)
        .await
        .map_err(anyhow::Error::msg)?;
    push(&orders, 3).await?;
    email.wait_records(3).await.map_err(anyhow::Error::msg)?;
    let counts: Vec<i64> = email
        .received()
        .iter()
        .filter_map(|change| change.whole_number("count"))
        .collect();
    assert_eq!(counts, [1, 2, 3]);
    for name in ALL {
        let script = scripts.script(name);
        assert_eq!(script.count(Hook::Initialize), 1, "{name}");
        assert_eq!(script.objects().len(), 1, "{name}");
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p13_a_failed_step_fails_only_its_component() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.fail_step(1, Error::permanent("the mailbox is full"));
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;

    wait_status(&core, "email", LifecycleState::Failed).await;
    let causes = core.needs_fixing().await?;
    let cause = causes.iter().find(|cause| cause.component == "email");
    assert!(
        matches!(cause.map(|cause| &cause.problem),
            Some(Problem::Failed { cause }) if cause.contains("the mailbox is full")),
        "{causes:?}"
    );
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert!(told_to_stop(&email, StopMode::Abort));
    // The others go on: a second order reaches `big-orders`.
    push(&scripts.script("orders"), 2).await?;
    scripts
        .script("big-orders")
        .wait_records(2)
        .await
        .map_err(anyhow::Error::msg)?;
    for name in ["orders", "big-orders"] {
        wait_status(&core, name, LifecycleState::Running).await;
        assert_eq!(scripts.script(name).count(Hook::Stop), 0, "{name}");
    }

    in_time("the stop", core.stop()).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    for name in ALL {
        let script = scripts.script(name);
        assert_eq!(script.objects().len(), 1, "{name}");
        assert_eq!(script.count(Hook::Stop), 1, "{name}");
        assert_eq!(script.count(Hook::Dispose), 1, "{name}");
    }
    Ok(())
}

/// A failure that can pass: the graph starts the same object again, and it gets the
/// order that failed once more (S5).
#[tokio::test]
async fn s5_a_component_that_is_tried_again_goes_on_where_it_was() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.fail_step(1, Error::retryable("the mail server is busy"));
    let core = running(&scripts).await?;
    for number in 1..=2 {
        push(&scripts.script("orders"), number).await?;
    }
    email.wait_records(2).await.map_err(anyhow::Error::msg)?;
    assert_eq!(ids(&email), ["1", "2"]);
    assert_eq!(email.objects().len(), 1);
    assert_eq!(email.count(Hook::Start), 2);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The object of a step that panicked is damaged, and a shutdown still ends it.
#[tokio::test]
async fn p3_a_panic_in_a_step_damages_the_object_and_nothing_hangs() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.panic_next(Hook::Step);
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    wait_status(&core, "email", LifecycleState::Failed).await;
    let causes = core.needs_fixing().await?;
    let cause = causes.iter().find(|cause| cause.component == "email");
    assert!(
        matches!(
            cause.map(|cause| &cause.problem),
            Some(Problem::Damaged { .. })
        ),
        "{causes:?}"
    );
    assert!(told_to_stop(&email, StopMode::Abort));
    // `email` had stopped before, and what needs fixing has the panic.
    in_time("the stop", core.stop()).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    for name in ALL {
        let script = scripts.script(name);
        assert_eq!(script.count(Hook::Stop), 1, "{name}");
        assert_eq!(script.count(Hook::Dispose), 1, "{name}");
        assert!(
            hooks(&script).ends_with(&[Hook::Stop, Hook::Dispose]),
            "{name}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn p14_a_shutdown_without_a_stop_leaves_no_object() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    assert_eq!(ids(&scripts.script("email")), ["1"]);
    for name in ALL {
        let script = scripts.script(name);
        assert!(
            hooks(&script).ends_with(&[Hook::Stop, Hook::Dispose]),
            "{name}"
        );
        assert_eq!(disposed_with(&script), [Data::Keep], "{name}");
    }
    Ok(())
}

/// The runner has the object of `email`, whose step does not end. The drain ends at its
/// time limit and the shutdown says so, and the graph takes the object back from the
/// runner: every object is stopped and disposed once.
#[tokio::test]
async fn p14_a_shutdown_that_hangs_on_a_step_loses_no_object() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let step = scripts.script("email").hold_step();
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    step.entered().await.map_err(anyhow::Error::msg)?;
    let id = core.component("email").await?.id.to_string();
    let answer = in_time("the shutdown", core.shutdown()).await.result;
    let error = format!("{:#}", answer.expect_err("the order was not handled"));
    assert!(error.contains(&id), "{id}: {error}");
    for name in ALL {
        let script = scripts.script(name);
        assert!(
            hooks(&script).ends_with(&[Hook::Stop, Hook::Dispose]),
            "{name}"
        );
        assert_eq!(script.count(Hook::Stop), 1, "{name}");
        assert_eq!(script.count(Hook::Dispose), 1, "{name}");
        assert_eq!(script.objects().len(), 1, "{name}");
    }
    in_time("a second shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A reader that comes later, and one that goes, while the orders flow.
#[tokio::test]
async fn p10_a_reaction_can_leave_and_another_one_come() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    let audit = scripts.script("audit");
    for number in 1..=10 {
        push(&orders, number).await?;
    }
    let definition = GraphDefinition::from_yaml(&DEFINITION.replace("email:", "audit:"))?;
    let change = async {
        core.apply(definition).await?;
        settle(&core).await
    };
    let flow = async {
        for number in 11..=50 {
            push(&orders, number).await?;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        Ok::<_, anyhow::Error>(())
    };
    let (changed, pushed) = tokio::join!(change, flow);
    changed?;
    pushed?;
    wait_status(&core, "audit", LifecycleState::Running).await;
    push(&orders, 51).await?;
    in_time("the last order", async {
        while ids(&audit).last().map(String::as_str) != Some("51") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    // Each got one part of the orders without a gap, in their order.
    let (first, later) = (ids(&email), ids(&audit));
    assert!(first.len() >= 10, "{first:?}");
    assert_eq!(first, numbers(1..=first.len()));
    assert_eq!(later, numbers(52 - later.len()..=51));
    assert_eq!(orders.count(Hook::Stop), 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// What the data path refuses.
// ---------------------------------------------------------------------

#[tokio::test]
async fn k2_an_in_port_has_one_sender() {
    let two = DEFINITION.replace("inputs: [big-orders]", "inputs: [big-orders, orders]");
    let error = refused(builder(&Scripts::new(), &two)).await;
    assert!(error.contains("reactions.email.inputs[1]"), "{error}");
    assert!(error.contains("already feeds port"), "{error}");
}

#[tokio::test]
async fn k6_a_cycle_is_refused() {
    let cycle = DEFINITION.replace(
        "  big-orders:",
        "  a: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [b] }
  b: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [a] }
  big-orders:",
    );
    let error = refused(builder(&Scripts::new(), &cycle)).await;
    assert!(error.contains("cycle"), "{error}");
}
