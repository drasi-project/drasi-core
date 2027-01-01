// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! P4 of `lib/spec/rules/computation-graph.md` for a sender whose own connection does not fit: it
//! waits, and its reader is built, runs and waits for data. Through the public API of DrasiLib
//! only.
//!
//! `orders` feeds `big-orders`, and `email` reads `big-orders`.

use std::sync::Arc;

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    graph::LifecycleState,
    status::{Fix, Problem},
    DrasiLib, DrasiLibBuilder,
};
use drasi_scripted_components::{
    Hook, ScriptedModel, ScriptedReaction, ScriptedSettings, ScriptedSource, Scripts,
};

use super::new_data_path::ids;
use crate::support::{
    kept_store::KeptStore,
    scripted_instance::{hooks, in_time, push, settle, started, state, yaml, DEFINITION, STARTED},
};

/// A later version of the plugin of `big-orders`: its IN port has another name.
struct LaterModel(ScriptedModel);

#[component("test/scripted")]
impl ContinuousModel for LaterModel {
    type Settings = ScriptedSettings;

    fn ports(_: &ScriptedSettings, ports: &mut Ports) -> Result<()> {
        ports.input("orders");
        ports.output("out");
        Ok(())
    }

    fn build(settings: ScriptedSettings, build: &Build) -> Result<Self> {
        ScriptedModel::build(settings, build).map(Self)
    }

    async fn initialize(&mut self) -> Result<()> {
        self.0.initialize().await
    }

    async fn start(&mut self) -> Result<()> {
        self.0.start().await
    }

    async fn settings_changed(&self, new: ScriptedSettings) -> Result<()> {
        self.0.settings_changed(new).await
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        self.0.step(record, step).await
    }

    async fn present_state(&self, port: &str, state: &StateView) -> Result<Present> {
        self.0.present_state(port, state).await
    }
}

/// A program that opens the instance in `store`, without the plugin of `big-orders`.
fn program(scripts: &Scripts, store: &KeptStore) -> DrasiLibBuilder {
    DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component::<ScriptedSource>()
        .with_component::<ScriptedReaction>()
        .with_configuration_store(Arc::new(store.clone()))
}

/// The connection from `orders` was accepted for the port `in` of `big-orders`, and the plugin of
/// now has no such port.
#[tokio::test(start_paused = true)]
async fn p4_a_reader_is_built_while_a_connection_of_its_sender_does_not_fit() -> anyhow::Result<()>
{
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let first = program(&scripts, &store).with_component::<ScriptedModel>();
    let first = first.with_definition_yaml(DEFINITION).build().await?;
    in_time("the shutdown", first.shutdown()).await.result?;
    let email = scripts.script("email");
    let before = hooks(&email).len();

    let core = program(&scripts, &store).with_component::<LaterModel>();
    let core = core.build().await?;
    let _ = in_time("the start", core.start()).await;
    settle(&core).await?;
    let causes = core.needs_fixing().await?;
    for (name, expected) in [
        ("orders", LifecycleState::Running),
        ("big-orders", LifecycleState::Blocked),
        ("email", LifecycleState::Running),
    ] {
        assert_eq!(state(&core, name).await?, expected, "{name}: {causes:?}");
    }
    let [cause] = &causes[..] else {
        panic!("one connection does not fit: {causes:?}");
    };
    assert_eq!(cause.component, "big-orders");
    assert_eq!(cause.holds_back, ["big-orders"]);
    assert_eq!(cause.fix, Fix::ChangeDefinition);
    assert!(
        matches!(&cause.problem, Problem::DoesNotFit { producer, .. } if producer == "orders"),
        "{cause:?}"
    );
    assert_eq!(hooks(&email)[before..], STARTED);

    // The way out is another definition of `big-orders`, and `email` sees nothing of it.
    let fits = DEFINITION.replace(
        "inputs: [orders]",
        "inputs: [{ from: orders, toPort: orders }]",
    );
    core.apply(yaml(&fits)?).await?;
    settle(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    push(&scripts.script("orders"), 7).await?;
    in_time("the order", core.idle()).await?;
    assert_eq!(ids(&email), ["7"]);
    let life: Vec<_> = hooks(&email).split_off(before);
    assert!(!life.contains(&Hook::Dispose), "{life:?}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `email` is there when `orders` gets another name for the OUT port that `big-orders` reads (P7).
#[tokio::test(start_paused = true)]
async fn p4_p7_a_reader_runs_on_when_a_connection_of_its_sender_fits_no_more() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let fits = DEFINITION.replace("inputs: [orders]", "inputs: [{ from: orders, port: out }]");
    let core = started(&scripts, &fits).await?;
    let email = scripts.script("email");
    let source = "orders: { kind: test.source/scripted";
    let other = fits.replace(source, &format!("{source}, config: {{ outputs: [other] }}"));
    core.apply(yaml(&other)?).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Blocked);
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    core.apply(yaml(&fits)?).await?;
    settle(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    push(&scripts.script("orders"), 7).await?;
    in_time("the order", core.idle()).await?;
    assert_eq!(ids(&email), ["7"]);
    let life = hooks(&email);
    assert_eq!(life[..3], STARTED);
    assert!(life[3..].iter().all(|hook| *hook == Hook::Step), "{life:?}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
