// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component finds only data that its settings and inputs of now have made, and no data of
//! a life that has ended. Everything else is emptied before it opens (G6 and P10 of
//! `lib/spec/rules/computation-graph.md`; the rules 5, 19 and 46 to 49 of
//! `lib/spec/rules/drasilib-as-a-unit.md`). Through the public API of DrasiLib only.
//!
//! The running example is that of [`super::supplied`], and `big-orders` has its index in the
//! store `disk`. A test puts a mark into that data, and the store says at each opening whether
//! the mark is there. The clock stands while `disk` works, so a busy disk reaches no time limit.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::{
    contract::{prelude::*, Data},
    resources::ProviderReference,
};
use drasi_core::graph::StateStore;
use drasi_lib::{
    definition::{
        ExportOptions, GraphDefinition, GraphDefinitionExt as _, ProviderDescriptor,
        ProviderRegistry, ResourceRole,
    },
    graph::{
        ConfigurationSchema, DesiredTopology, ImplementationIdentity, KindCapabilities,
        LifecycleState::{self, Pending, Running, Stopped},
        QueryStateStoreResource, ResourceEntry, ResourceHandle, ResourceId, ResourceSpecification,
    },
    management::{ManagementResourceResolver, Request},
    status::Persistence,
    DrasiLib, DrasiLibBuilder,
};
use drasi_scripted_components::{
    Gate, Hook, ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts,
};
use tempfile::TempDir;

use super::new_data_path::{in_time, settle};
use super::stores::{on_disk, STORE};
use super::supplied::{ended, state, yaml, Email, Report, SHOP};
use crate::support::{
    definition::{host_resources, HostResources},
    kept_store::KeptStore,
    marked_store::{Fault, MarkedStore},
    query::Plugins,
    scripted_instance::{called, disposed_with, entered},
    wait_status,
};

/// The time limit of a change that no test waits for.
const HOUR: Duration = Duration::from_secs(3600);
const INPUTS: &str = "bootstrap: none, inputs: [orders]";
const VAULT: &str = "\nsecretStores: { vault: { kind: drasi.secret-store/application } }";
const ORDERS: &str = "00000000-0000-4000-8000-000000000001";
const BIG_ORDERS: &str = "00000000-0000-4000-8000-000000000002";
const RETURNS: &str = "orders: { kind: test.source/scripted }\n  returns:";

/// [`SHOP`] on `disk`. `big-orders` has these settings: another `setting` loses its data, and
/// another `keptSetting` does not.
fn shop(settings: &str) -> String {
    let config = format!("stateStore: disk, config: {{ needs: [indexStore], {settings} }}");
    SHOP.replace(INPUTS, &format!("{INPUTS}, {config}")) + STORE
}

/// [`shop`] where `big-orders` needs a secret of `vault`, which the definition does not have.
fn without_its_secret(settings: &str) -> String {
    shop(&format!("{settings}, password: '${{secret:vault/key}}'"))
}

fn with_its_secret(settings: &str) -> String {
    without_its_secret(settings) + VAULT
}

/// [`shop`] with the continuous model `audit`, which has data on `disk` too.
fn with_audit(settings: &str) -> String {
    let config = format!("stateStore: disk, config: {{ needs: [indexStore], {settings} }}");
    let audit = format!("  audit: {{ kind: test.continuous-model/scripted, {INPUTS}, {config} }}");
    shop("setting: 1").replace(STORE, &format!("{audit}\n{STORE}"))
}

/// The definition with an ID for `orders` and for `big-orders`.
fn with_ids(text: &str) -> String {
    let text = text.replace("scripted }", &format!("scripted, id: {ORDERS} }}"));
    text.replace(
        "scripted, bootstrap",
        &format!("scripted, id: {BIG_ORDERS}, bootstrap"),
    ) + "\ninstance: { allowExternalComponentIds: true }"
}

/// `big-orders` reads `returns` in this definition.
fn of_returns(text: &str) -> String {
    let source = "orders: { kind: test.source/scripted }";
    let text = text.replace(
        source,
        &format!("{RETURNS} {{ kind: test.source/scripted }}"),
    );
    text.replacen("inputs: [orders]", "inputs: [returns]", 1)
}

/// What outlives a program: the folder of `disk`, and the store of the configuration.
struct Machine {
    folder: TempDir,
    store: KeptStore,
    scripts: Scripts,
}

/// A program that has the instance open.
struct Program {
    core: DrasiLib,
    disk: Arc<MarkedStore>,
}

impl Machine {
    fn new() -> anyhow::Result<Self> {
        Ok(Self {
            folder: tempfile::tempdir()?,
            store: KeptStore::default(),
            scripts: Scripts::new(),
        })
    }

    /// A program with every plugin but that of the continuous models, and its configuration
    /// in memory.
    fn without_models(&self, disk: &Arc<MarkedStore>) -> DrasiLibBuilder {
        let vault = host_resources().with_secret("vault", "key", "4711");
        DrasiLib::builder()
            .with_id(self.scripts.instance().as_str())
            .with_component::<ScriptedSource>()
            .with_component::<ScriptedReaction>()
            .with_component::<ScriptedBootstrapProvider>()
            .with_plugins(&Plugins::new(Arc::new(vault)))
            .with_state_store("disk", disk.clone())
    }

    fn program(&self, disk: &Arc<MarkedStore>) -> DrasiLibBuilder {
        self.without_models(disk)
            .with_component::<ScriptedModel>()
            .with_configuration_store(Arc::new(self.store.clone()))
    }

    fn disk(&self) -> anyhow::Result<Arc<MarkedStore>> {
        Ok(MarkedStore::new(on_disk(self.folder.path(), false)?))
    }

    /// The first program makes the instance from `text`, and starts it.
    async fn begins(&self, text: &str) -> anyhow::Result<Program> {
        let disk = self.disk()?;
        let program = self.program(&disk).with_definition_yaml(text);
        Program::started(program.build().await?, disk).await
    }

    /// The next program opens what the store has, and starts it.
    async fn opens(&self) -> anyhow::Result<Program> {
        let disk = self.disk()?;
        Program::started(self.program(&disk).build().await?, disk).await
    }

    /// A program that has its configuration in memory only, and begins with `text`.
    async fn begins_in_memory(&self, text: &str) -> anyhow::Result<Program> {
        let disk = self.disk()?;
        let program = self.without_models(&disk).with_component::<ScriptedModel>();
        let program = program.with_definition_yaml(text);
        Program::started(program.build().await?, disk).await
    }
}

impl Program {
    async fn started(core: DrasiLib, disk: Arc<MarkedStore>) -> anyhow::Result<Self> {
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        Ok(Self { core, disk })
    }

    async fn id(&self, name: &str) -> anyhow::Result<ComponentId> {
        Ok(self.core.component(name).await?.id)
    }

    fn revision(&self) -> anyhow::Result<u64> {
        Ok(self.core.configuration()?.revision)
    }

    async fn applies(&self, request: impl Into<Request>) -> anyhow::Result<()> {
        self.core.apply(request).await?;
        settle(&self.core).await
    }

    async fn begins_again(&self, name: &str) -> anyhow::Result<()> {
        let nothing = Request::merge(GraphDefinition::new());
        self.core.apply(nothing).begin_again(name).await?;
        settle(&self.core).await
    }

    /// The program hands over its own object of `email`, so what comes after it is in memory
    /// only.
    async fn ends_the_keeping(&self) -> anyhow::Result<()> {
        let email = Email::entry(&Report::default());
        let request = self.core.add_reaction("email", email);
        request.ending_persistence().await?;
        settle(&self.core).await?;
        let persistence = self.core.status().await?.persistence;
        assert!(matches!(persistence, Persistence::Ended { .. }));
        Ok(())
    }

    /// What the component found at the last opening of its data on `disk`.
    fn last_found(&self, owner: &ComponentId) -> Option<String> {
        let found = self.disk.found(owner);
        found.last().expect("the data was opened").clone()
    }

    /// Withdraws the all-or-nothing change to `text` while it is `held`.
    async fn puts_back(&self, text: &str, held: Gate) -> anyhow::Result<()> {
        let change = self.core.apply(merges(text)?).all_or_nothing(HOUR);
        let revision = change.await?.revision;
        entered(&held).await?;
        let withdrawal = self.core.withdraw(revision);
        let (put_back, ()) = tokio::join!(withdrawal, async { held.release() });
        put_back?;
        settle(&self.core).await
    }

    async fn is_in(&self, name: &str, expected: LifecycleState) -> anyhow::Result<()> {
        assert_eq!(state(&self.core, name).await?, expected, "{name}");
        Ok(())
    }

    async fn ends(self) -> anyhow::Result<()> {
        ended(self.core).await
    }

    /// The beginning that the configuration has for the component.
    fn beginning(&self, owner: &ComponentId) -> anyhow::Result<Option<String>> {
        let configuration = serde_json::to_value(self.core.configuration()?.desired)?;
        let of_it = &configuration["configuration"]["components"][owner.as_str()];
        Ok(of_it["beginning"].as_str().map(str::to_owned))
    }
}

fn merges(text: &str) -> anyhow::Result<Request> {
    Ok(Request::merge(yaml(text)?))
}

fn whole(text: &str) -> anyhow::Result<GraphDefinition> {
    yaml(text)
}

fn mark(text: &str) -> Option<String> {
    Some(text.to_owned())
}

/// The third program finds what the second one has made. `audit` begins again in the same
/// store at the same time.
#[tokio::test(start_paused = true)]
async fn u7_a_component_whose_stored_settings_are_older_begins_again() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let text = with_audit("setting: 1");
    let first = machine.begins(&text).await?;
    let models = [first.id("big-orders").await?, first.id("audit").await?];
    first.ends_the_keeping().await?;
    let change = merges(&text.replace("setting: 1", "setting: 2"))?;
    first.applies(change).await?;
    for model in &models {
        first.disk.marks(model, "of setting 2").await?;
    }
    first.ends().await?;

    let second = machine.opens().await?;
    assert_eq!(second.revision()?, 1);
    second.is_in("big-orders", Running).await?;
    second.is_in("audit", Running).await?;
    for model in &models {
        assert_eq!(second.disk.found(model), [None]);
        second.disk.marks(model, "of the second program").await?;
    }
    second.ends().await?;

    let third = machine.opens().await?;
    for model in &models {
        assert_eq!(third.disk.found(model), [mark("of the second program")]);
    }
    third.ends().await
}

/// What the first program changes before its data is looked at again.
#[derive(Clone, Copy, Debug)]
enum InBetween {
    Nothing,
    /// `audit` has data in the same store, and loses it.
    AnotherLosesItsData,
    ItKeepsItsData,
    /// An all-or-nothing change that loses the data is put back before it is applied.
    PutBackBeforeTheApply,
}

#[tokio::test(start_paused = true)]
async fn u7_a_component_with_unchanged_settings_keeps_its_data() -> anyhow::Result<()> {
    use InBetween::*;
    for change in [Nothing, AnotherLosesItsData, ItKeepsItsData, PutBackBeforeTheApply] {
        for is_kept in [true, false] {
            let machine = Machine::new()?;
            let text = with_audit("setting: 1");
            let first = machine.begins(&text).await?;
            let models = [first.id("big-orders").await?, first.id("audit").await?];
            for model in &models {
                first.disk.marks(model, "of the first program").await?;
            }
            if !is_kept {
                first.ends_the_keeping().await?;
            }
            match change {
                Nothing => {}
                AnotherLosesItsData => {
                    first.applies(merges(&with_audit("setting: 2"))?).await?;
                    first.disk.marks(&models[1], "of setting 2").await?;
                }
                ItKeepsItsData => {
                    let kept = "setting: 1, keptSetting: 2";
                    first
                        .applies(merges(&text.replacen("setting: 1", kept, 1))?)
                        .await?;
                }
                PutBackBeforeTheApply => {
                    let held = machine.scripts.script("big-orders").hold(Hook::Initialize);
                    let other = text.replacen("setting: 1", "setting: 2", 1);
                    first.puts_back(&other, held).await?;
                    first.is_in("big-orders", Running).await?;
                }
            }
            first.ends().await?;

            let second = machine.opens().await?;
            let found = second.disk.found(&models[0]);
            assert_eq!(
                found,
                [mark("of the first program")],
                "{change:?} {is_kept}"
            );
            let of_audit = match (change, is_kept) {
                (AnotherLosesItsData, true) => mark("of setting 2"),
                (AnotherLosesItsData, false) => None,
                _ => mark("of the first program"),
            };
            assert_eq!(
                second.disk.found(&models[1]),
                [of_audit],
                "{change:?} {is_kept}"
            );
            second.ends().await?;
        }
    }
    Ok(())
}

/// G6: `big-orders` has no object, and its data is on `disk`. What counts is the configuration
/// with which it is built: data of other settings is emptied, and a change and the change back
/// lose nothing.
#[tokio::test(start_paused = true)]
async fn g6_a_component_that_waits_finds_what_its_last_settings_made() -> anyhow::Result<()> {
    let changes: [(&[&str], bool); 4] = [
        (&["setting: 2"], false),
        (&["setting: 1, keptSetting: 2"], true),
        (&["setting: 2", "setting: 1"], true),
        (
            &["setting: 2", "setting: 1, keptSetting: 2", "setting: 3"],
            false,
        ),
    ];
    for (settings, is_there) in changes {
        for has_a_next_process in [false, true] {
            let machine = Machine::new()?;
            let mut program = machine.begins(&with_its_secret("setting: 1")).await?;
            let big_orders = program.id("big-orders").await?;
            program.disk.marks(&big_orders, "of setting 1").await?;
            program
                .applies(whole(&without_its_secret("setting: 1"))?)
                .await?;
            program.is_in("big-orders", Pending).await?;
            let mut before = "setting: 1";
            for its in settings {
                let change = whole(&without_its_secret(its))?;
                let preview = program.core.preview(change.clone()).await?;
                let mut loses = preview.loses.iter();
                let told = loses.find(|it| it.component == "big-orders");
                let is_lost = before.split(',').next() != its.split(',').next();
                let told = told.map(|it| it.loss);
                assert_eq!(told, is_lost.then_some(Loss::Data), "{before} {its}");
                program.applies(change).await?;
                program.is_in("big-orders", Pending).await?;
                before = its;
            }
            if has_a_next_process {
                program.ends().await?;
                program = machine.opens().await?;
            }
            let last = settings.last().expect("one change");
            program.applies(merges(&with_its_secret(last))?).await?;
            wait_status(&program.core, "big-orders", Running).await;
            let expected = is_there.then(|| "of setting 1".to_owned());
            assert_eq!(
                program.last_found(&big_orders),
                expected,
                "{settings:?} {has_a_next_process}"
            );
            program.ends().await?;
        }
    }
    Ok(())
}

/// The settings of `big-orders` are the same, and its input is not: once the change to the other
/// input was in memory only, and once the process ends before the new object is there.
#[tokio::test(start_paused = true)]
async fn u7_data_of_another_input_is_not_read() -> anyhow::Result<()> {
    for is_in_memory in [true, false] {
        let machine = Machine::new()?;
        let first = machine.begins(&shop("setting: 1")).await?;
        let big_orders = first.id("big-orders").await?;
        if is_in_memory {
            first.ends_the_keeping().await?;
        } else {
            let script = machine.scripts.script("big-orders");
            script.fail_next(Hook::Initialize, Error::permanent("no room"));
        }
        first
            .applies(merges(&of_returns(&shop("setting: 1")))?)
            .await?;
        first
            .disk
            .marks(&big_orders, "of the first program")
            .await?;
        first.ends().await?;

        let second = machine.opens().await?;
        second.is_in("big-orders", Running).await?;
        assert_eq!(second.disk.found(&big_orders), [None], "{is_in_memory}");
        second.ends().await?;
    }
    Ok(())
}

/// `disk` is down when `big-orders` has to begin again, and it is there in the next process.
#[tokio::test(start_paused = true)]
async fn u7_a_store_that_was_down_gives_no_older_data() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let first = machine.begins(&shop("setting: 1")).await?;
    let big_orders = first.id("big-orders").await?;
    first.disk.marks(&big_orders, "of setting 1").await?;
    first.disk.has(Fault::IsDown);
    first.core.apply(merges(&shop("setting: 2"))?).await?;
    let causes = async {
        while first.core.needs_fixing().await?.is_empty() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        anyhow::Ok(())
    };
    in_time("the cause", causes).await?;
    first.disk.has(Fault::None);
    assert_eq!(first.disk.mark_of(&big_orders).await?, mark("of setting 1"));
    first.disk.has(Fault::IsDown);
    first.ends().await?;

    let second = machine.opens().await?;
    second.is_in("big-orders", Running).await?;
    assert_eq!(second.disk.found(&big_orders), [None]);
    second.ends().await
}

/// What ends the life of the data of a component that has no object.
#[derive(Clone, Copy, Debug)]
enum Ends {
    /// It leaves the graph, and a snapshot brings it back with its ID.
    Removed,
    /// It goes to another store, and comes back to the first.
    ToAnotherStore,
    BeginAgain,
    /// Its store leaves the definition, and is there again.
    ItsStoreLeaves,
}

/// The settings and the inputs are the same as before, and the data goes all the same.
#[tokio::test(start_paused = true)]
async fn p10_data_of_an_earlier_life_is_not_read() -> anyhow::Result<()> {
    for ends in [Ends::Removed, Ends::ToAnotherStore, Ends::BeginAgain, Ends::ItsStoreLeaves] {
        for is_kept in [true, false] {
            let machine = Machine::new()?;
            let stores = "stateStores: { disk: { kind: drasi.state-store/application }, \
                          cache: { kind: drasi.state-store/memory } }";
            let all = with_its_secret("setting: 1").replace(STORE, stores);
            let without = all.replace(VAULT, "");
            let mut program = match is_kept {
                true => machine.begins(&all).await?,
                false => machine.begins_in_memory(&all).await?,
            };
            let big_orders = program.id("big-orders").await?;
            let first = program.beginning(&big_orders)?;
            assert_eq!(first.is_some(), is_kept, "{ends:?}");
            program.core.save_snapshot("all").await?;
            program
                .disk
                .marks(&big_orders, "of the earlier life")
                .await?;
            program.applies(whole(&without)?).await?;
            program.is_in("big-orders", Pending).await?;
            match ends {
                Ends::Removed => program.applies(Request::removal("big-orders")).await?,
                Ends::ToAnotherStore => {
                    let other = without.replace("stateStore: disk", "stateStore: cache");
                    program.applies(whole(&other)?).await?;
                    program.applies(whole(&without)?).await?;
                }
                Ends::BeginAgain => program.begins_again("big-orders").await?,
                Ends::ItsStoreLeaves => {
                    let store = "disk: { kind: drasi.state-store/application }, ";
                    program.applies(whole(&without.replace(store, ""))?).await?;
                }
            }
            if is_kept && !matches!(ends, Ends::Removed) {
                program.ends().await?;
                program = machine.opens().await?;
            }
            program.core.apply_snapshot("all").await?;
            settle(&program.core).await?;
            wait_status(&program.core, "big-orders", Running).await;
            assert_eq!(program.id("big-orders").await?, big_orders);
            assert_eq!(program.last_found(&big_orders), None, "{ends:?} {is_kept}");
            let now = program.beginning(&big_orders)?;
            assert!(now.is_some() && now != first, "{ends:?} {is_kept}");

            if is_kept {
                program.disk.marks(&big_orders, "of this life").await?;
                program.ends().await?;
                program = machine.opens().await?;
                assert_eq!(
                    program.disk.found(&big_orders),
                    [mark("of this life")],
                    "{ends:?}"
                );
            }
            program.ends().await?;
        }
    }
    Ok(())
}

/// A snapshot says nothing about the beginning of the data: a component that is there keeps its
/// own, and one that comes back gets a new one. No export has it.
#[tokio::test(start_paused = true)]
async fn p10_a_snapshot_does_not_bring_a_beginning_back() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let program = machine.begins(&with_audit("setting: 1")).await?;
    let (big_orders, audit) = (program.id("big-orders").await?, program.id("audit").await?);
    program.core.save_snapshot("first").await?;
    let snapshot = serde_json::to_string(&program.core.snapshot("first").await?)?;
    assert!(!snapshot.contains("beginning"), "{snapshot}");
    let of_audit = program.beginning(&audit)?;
    assert!(of_audit.is_some());

    program.begins_again("big-orders").await?;
    program.applies(Request::removal("audit")).await?;
    let of_big_orders = program.beginning(&big_orders)?;
    program.disk.marks(&big_orders, "after the word").await?;
    program.core.apply_snapshot("first").await?;
    settle(&program.core).await?;
    assert_eq!(program.beginning(&big_orders)?, of_big_orders);
    assert_eq!(
        program.disk.mark_of(&big_orders).await?,
        mark("after the word")
    );
    let now = program.beginning(&audit)?;
    assert!(now.is_some() && now != of_audit);

    // The same definition once more is no change.
    let revision = program.revision()?;
    program.applies(merges(&with_audit("setting: 1"))?).await?;
    assert_eq!(program.revision()?, revision);
    let export = program
        .core
        .export_definition(ExportOptions::default())
        .await?;
    assert!(!export.to_yaml().contains("beginning"));
    program.ends().await
}

/// `big-orders` is removed, and comes back while its `stop` is still to be tried again. So it stays with
/// its data (P5), also when the user has stopped it and nothing starts it again. The next program finds
/// the data.
#[tokio::test(start_paused = true)]
async fn p10_a_component_that_comes_back_in_its_removal_keeps_its_data() -> anyhow::Result<()> {
    for (is_to_rest, is_whole, by_its_id) in [
        (false, false, false),
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        let what = format!("{is_to_rest} {is_whole} {by_its_id}");
        let machine = Machine::new()?;
        let text = with_ids(&shop("setting: 1"));
        let program = machine.begins(&text).await?;
        let id = program.id("big-orders").await?;
        program.core.save_snapshot("all").await?;
        program.disk.marks(&id, "of this life").await?;
        let big_orders = machine.scripts.script("big-orders");
        big_orders.fail_next(Hook::Stop, Error::retryable("not yet"));
        if is_to_rest {
            big_orders.fail_next(Hook::Stop, Error::retryable("not yet"));
            assert!(program.core.stop_component("big-orders").await.is_err());
        }
        program.core.apply(Request::removal("big-orders")).await?;
        let tries = if is_to_rest { 2 } else { 1 };
        called(&big_orders, Hook::Stop, tries).await?;
        let back = match by_its_id {
            true => program.core.apply(merges(&text)?),
            false => program.core.apply_snapshot("all"),
        };
        match is_whole {
            true => back.all_or_nothing(HOUR).await?,
            false => back.await?,
        };
        settle(&program.core).await?;
        let now = if is_to_rest { Stopped } else { Running };
        program.is_in("big-orders", now).await?;
        assert_eq!(big_orders.objects().len(), 1, "{what}");
        // Nothing of the removal is left to do.
        let open = machine.store.stored().load()?.pending_directives;
        assert!(open.is_empty(), "{what}: {open:?}");
        program.ends().await?;

        let program = machine.opens().await?;
        let found = program.disk.found(&id);
        assert_eq!(found, [mark("of this life")], "{what}");
        program.ends().await?;
    }
    Ok(())
}

/// A program with its configuration in memory finds the data of the program before it, when its
/// definition gives the same IDs, settings and inputs.
#[tokio::test(start_paused = true)]
async fn u7_a_definition_in_memory_finds_the_data_that_it_made() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let big_orders = ComponentId::try_new(BIG_ORDERS)?;
    let found = [None, mark("1"), mark("2"), None];
    let settings = ["setting: 1", "setting: 1", "setting: 1, keptSetting: 2", "setting: 2"];
    for (number, (settings, found)) in (1..).zip(settings.into_iter().zip(found)) {
        let text = with_ids(&shop(settings));
        let program = machine.begins_in_memory(&text).await?;
        assert_eq!(program.disk.found(&big_orders), [found], "program {number}");
        program.disk.marks(&big_orders, &number.to_string()).await?;
        program.ends().await?;
    }
    Ok(())
}

/// The process ends between two writes of an emptying: the store refuses what the process has no
/// time for. Nobody reads the data of setting 2, whatever comes next.
#[tokio::test(start_paused = true)]
async fn u7_an_emptying_that_was_cut_is_done_again() -> anyhow::Result<()> {
    for fault in [
        Fault::TakesNoRecord,
        Fault::ErasesNothing,
        Fault::TakesNoRecordAfterAnErase,
        Fault::OpensNoData,
    ] {
        let machine = Machine::new()?;
        // The graph tries nothing again by itself.
        let text = shop("setting: 1") + "\ninstance: { retryLimit: 0 }";
        let first = machine.begins(&text).await?;
        let big_orders = first.id("big-orders").await?;
        first.ends_the_keeping().await?;
        first.applies(merges(&shop("setting: 2"))?).await?;
        first.disk.marks(&big_orders, "of setting 2").await?;
        first.ends().await?;

        let disk = machine.disk()?;
        disk.has(fault);
        let core = machine.program(&disk).build().await?;
        let start = in_time("the start", core.start()).await;
        assert!(
            start.is_err(),
            "{fault:?}: nobody gets data that is not known to be right"
        );
        let second = Program { core, disk };
        assert_eq!(second.disk.found(&big_orders), [], "{fault:?}");
        let causes = second.core.needs_fixing().await?;
        let [cause] = &causes[..] else {
            panic!("{fault:?}: {causes:?}");
        };
        assert_eq!(cause.component, "big-orders");
        assert!(format!("{cause:?}").contains("`disk`"), "{cause:?}");
        second.ends().await?;

        let third = machine.opens().await?;
        third.is_in("big-orders", Running).await?;
        assert_eq!(third.disk.found(&big_orders), [None], "{fault:?}");
        third
            .disk
            .marks(&big_orders, "of the third program")
            .await?;
        third.ends().await?;

        let fourth = machine.opens().await?;
        assert_eq!(
            fourth.disk.found(&big_orders),
            [mark("of the third program")]
        );
        fourth.ends().await?;
    }
    Ok(())
}

/// Rule 5: the process ends before a best-effort update has its new object.
#[tokio::test(start_paused = true)]
async fn u3_an_update_that_was_not_carried_out_begins_again_in_the_next_process(
) -> anyhow::Result<()> {
    for (settings, is_there) in [("setting: 2", false), ("setting: 1, keptSetting: 2", true)] {
        let machine = Machine::new()?;
        let first = machine.begins(&shop("setting: 1")).await?;
        let big_orders = first.id("big-orders").await?;
        first.disk.marks(&big_orders, "of setting 1").await?;
        let script = machine.scripts.script("big-orders");
        script.fail_next(Hook::Initialize, Error::permanent("no room"));
        first.applies(merges(&shop(settings))?).await?;
        first.is_in("big-orders", Running).await?;
        assert_eq!(first.core.needs_fixing().await?.len(), 1);
        first.ends().await?;

        let second = machine.opens().await?;
        second.is_in("big-orders", Running).await?;
        assert_eq!(second.core.needs_fixing().await?, []);
        let expected = is_there.then(|| "of setting 1".to_owned());
        assert_eq!(second.disk.found(&big_orders), [expected], "{settings}");
        second.ends().await?;
    }
    Ok(())
}

/// Rule 19: the plugin of `big-orders` is not installed in the next program, which finds its
/// update open. What can be done is done, and `big-orders` begins again when the plugin is back.
#[tokio::test(start_paused = true)]
async fn u3_an_open_update_without_its_plugin_holds_nothing_back() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let first = machine.begins(&shop("setting: 1")).await?;
    let big_orders = first.id("big-orders").await?;
    first.disk.marks(&big_orders, "of setting 1").await?;
    let script = machine.scripts.script("big-orders");
    script.fail_next(Hook::Initialize, Error::permanent("no room"));
    first.applies(merges(&shop("setting: 2"))?).await?;
    first.ends().await?;

    let disk = machine.disk()?;
    let core = machine.without_models(&disk);
    let core = core.with_configuration_store(Arc::new(machine.store.clone()));
    let second = Program::started(core.build().await?, disk).await?;
    second.is_in("orders", Running).await?;
    second.is_in("big-orders", Pending).await?;
    let status = second.core.status().await?;
    assert_eq!(status.applied_revision, Some(second.revision()?));
    cleaned_up(&second.core).await?;
    assert_eq!(
        second.disk.mark_of(&big_orders).await?,
        mark("of setting 1")
    );
    second.ends().await?;

    let third = machine.opens().await?;
    third.is_in("big-orders", Running).await?;
    assert_eq!(third.disk.found(&big_orders), [None]);
    third.ends().await
}

/// The bootstrap provider of a component is no sender (K2): it leaves and comes back with
/// another ID, and the component goes on with its data, also in a process that begins without
/// it.
#[tokio::test(start_paused = true)]
async fn p5_a_bootstrap_provider_that_left_takes_no_data_with_it() -> anyhow::Result<()> {
    const HISTORY: &str =
        "\nbootstrapProviders: { history: { kind: test.bootstrap-provider/scripted } }";
    for has_a_process_without_it in [false, true] {
        let machine = Machine::new()?;
        let without = shop("setting: 1").replace("none", "{ provider: history }");
        let text = format!("{without}{HISTORY}");
        let first = machine.begins(&text).await?;
        let big_orders = first.id("big-orders").await?;
        first
            .disk
            .marks(&big_orders, "of the first program")
            .await?;
        first.applies(Request::removal("history")).await?;
        let mut program = first;
        if has_a_process_without_it {
            program.ends().await?;
            program = machine.opens().await?;
            assert_eq!(
                program.last_found(&big_orders),
                mark("of the first program")
            );
            program
                .disk
                .marks(&big_orders, "of the first program")
                .await?;
        }
        program.applies(merges(&text)?).await?;
        wait_status(&program.core, "big-orders", Running).await;
        program.disk.marks(&big_orders, "with its provider").await?;
        program.ends().await?;

        let next = machine.opens().await?;
        next.is_in("big-orders", Running).await?;
        let found = next.disk.found(&big_orders);
        assert_eq!(
            found,
            [mark("with its provider")],
            "{has_a_process_without_it}"
        );
        next.ends().await?;
    }
    Ok(())
}

/// Nothing that does not use `disk` waits for it, and what uses it says so.
#[tokio::test(start_paused = true)]
async fn p4_a_store_that_gives_no_answer_holds_only_its_users() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let more = "reactions:\n  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }\n";
    let first = machine
        .begins(&shop("setting: 1").replace(STORE, &format!("{more}{STORE}")))
        .await?;
    let big_orders = first.id("big-orders").await?;
    first.ends().await?;

    let disk = machine.disk()?;
    disk.has(Fault::GivesNoAnswer);
    let core = in_time("the build", machine.program(&disk).build()).await?;
    let starts = core.start();
    let others = async {
        wait_status(&core, "orders", Running).await;
        wait_status(&core, "email", Running).await;
        while core.needs_fixing().await?.is_empty() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        anyhow::Ok(core.needs_fixing().await?)
    };
    let (_, causes) = tokio::join!(starts, in_time("the others", others));
    let causes = causes?;
    let [cause] = &causes[..] else {
        panic!("one cause: {causes:?}");
    };
    assert_eq!(cause.component, "big-orders");
    assert!(format!("{cause:?}").contains("`disk`"), "{cause:?}");
    assert_eq!(disk.found(&big_orders), []);

    disk.has(Fault::None);
    wait_status(&core, "big-orders", Running).await;
    ended(core).await
}

/// The store has the new settings before the object has them: a process that ends in between
/// leaves no data of settings that the record does not know.
#[tokio::test(start_paused = true)]
async fn g6_an_object_gets_new_settings_after_its_store() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let program = machine.begins(&shop("setting: 1, liveSetting: 1")).await?;
    let big_orders = program.id("big-orders").await?;
    program
        .disk
        .marks(&big_orders, "of the first program")
        .await?;
    let script = machine.scripts.script("big-orders");
    program.disk.has(Fault::TakesNoRecord);
    program
        .applies(merges(&shop("setting: 1, liveSetting: 2"))?)
        .await?;
    assert_eq!(script.count(Hook::SettingsChanged), 0);
    let causes = program.core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert!(format!("{causes:?}").contains("`disk`"), "{causes:?}");

    program.disk.has(Fault::None);
    program.core.retry_component("big-orders").await?;
    settle(&program.core).await?;
    program.is_in("big-orders", Running).await?;
    assert_eq!(program.core.needs_fixing().await?, []);
    assert_eq!(
        program.last_found(&big_orders),
        mark("of the first program")
    );
    program.ends().await
}

/// G6: a new object has the settings and the inputs of the one before, so nobody asks the
/// component about a change. A kind can refuse every change, or lose its data at each.
#[tokio::test(start_paused = true)]
async fn g6_a_new_object_without_a_change_finds_its_data() -> anyhow::Result<()> {
    let refuses = Err(Error::permanent("no change at all"));
    for answer in [refuses, Ok(Loss::Data)] {
        let machine = Machine::new()?;
        machine.scripts.script("big-orders").loses(answer);
        let program = machine.begins(&shop("setting: 1")).await?;
        let big_orders = program.id("big-orders").await?;
        program
            .disk
            .marks(&big_orders, "of the first object")
            .await?;
        let nothing = Request::merge(GraphDefinition::new());
        program.core.apply(nothing).replace("big-orders").await?;
        settle(&program.core).await?;
        program.is_in("big-orders", Running).await?;
        let found = program.disk.found(&big_orders);
        assert_eq!(found, [None, mark("of the first object")]);
        program.ends().await?;

        let next = machine.opens().await?;
        next.is_in("big-orders", Running).await?;
        assert_eq!(next.disk.found(&big_orders), [mark("of the first object")]);
        next.ends().await?;
    }
    Ok(())
}

/// P3: a person has stopped `big-orders`, and the store is away when a live setting comes. The
/// object takes the setting and writes nothing, so nothing needs fixing. Its next start tells
/// the store.
#[tokio::test(start_paused = true)]
async fn p3_an_object_at_rest_takes_a_setting_without_its_store() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let program = machine.begins(&shop("setting: 1, liveSetting: 1")).await?;
    let big_orders = program.id("big-orders").await?;
    program
        .disk
        .marks(&big_orders, "of the first program")
        .await?;
    let script = machine.scripts.script("big-orders");
    in_time("the stop", program.core.stop_component("big-orders")).await?;
    program.disk.has(Fault::TakesNoRecord);
    program
        .applies(merges(&shop("setting: 1, liveSetting: 2"))?)
        .await?;
    assert_eq!(program.core.needs_fixing().await?, []);
    program.is_in("big-orders", Stopped).await?;
    assert_eq!(script.count(Hook::SettingsChanged), 1);

    program.disk.has(Fault::None);
    in_time("the start", program.core.start_component("big-orders")).await?;
    settle(&program.core).await?;
    program.is_in("big-orders", Running).await?;
    assert_eq!(
        script.count(Hook::Build),
        1,
        "the object that has the setting"
    );
    let found = program.disk.mark_of(&big_orders).await?;
    assert_eq!(found, mark("of the first program"));
    program.ends().await?;

    let next = machine.opens().await?;
    assert_eq!(next.disk.found(&big_orders), [mark("of the first program")]);
    next.ends().await
}

/// P5, B6: `orders` leaves, and another component has its name. `big-orders` keeps its object and
/// begins again. What the first `orders` gave it is gone when its object starts, so the process can
/// end at any time. What it makes from then on stays.
#[tokio::test(start_paused = true)]
async fn b6_data_from_a_sender_that_was_replaced_is_not_read() -> anyhow::Result<()> {
    for (is, makes) in [(Running, None), (Running, mark("of the second")), (Stopped, None)] {
        let machine = Machine::new()?;
        let text = shop("setting: 1");
        let program = machine.begins(&text).await?;
        let orders = program.id("orders").await?;
        let big_orders = program.id("big-orders").await?;
        program.disk.marks(&big_orders, "of the first").await?;
        if is == Stopped {
            in_time("the stop", program.core.stop_component("big-orders")).await?;
        }
        program.applies(Request::removal("orders")).await?;
        let script = machine.scripts.script("big-orders");
        let start = script.hold(Hook::Start);
        program.core.apply(merges(&text)?).await?;
        if is == Running {
            entered(&start).await?;
            assert_eq!(program.disk.mark_of(&big_orders).await?, None);
        }
        start.release();
        settle(&program.core).await?;
        assert_ne!(program.id("orders").await?, orders);
        program.is_in("big-orders", is).await?;
        assert_eq!(script.objects().len(), 1, "{is:?}");
        if let Some(makes) = &makes {
            program.disk.marks(&big_orders, makes).await?;
        }
        program.ends().await?;

        let next = machine.opens().await?;
        assert_eq!(next.disk.found(&big_orders), [makes], "{is:?}");
        next.ends().await?;
    }
    Ok(())
}

/// The same, and `disk` opens no data at first. The graph starts the object again, and by then the
/// store opens for it.
#[tokio::test(start_paused = true)]
async fn b6_a_store_that_did_not_open_opens_at_the_next_start() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let text = shop("setting: 1");
    let program = machine.begins(&text).await?;
    let big_orders = program.id("big-orders").await?;
    program.disk.marks(&big_orders, "of the first").await?;
    program.applies(Request::removal("orders")).await?;
    program.disk.has(Fault::OpensNoData);
    program.core.apply(merges(&text)?).await?;
    let causes = async {
        while program.core.needs_fixing().await?.is_empty() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        anyhow::Ok(())
    };
    in_time("the cause", causes).await?;
    program.disk.has(Fault::None);
    wait_status(&program.core, "big-orders", Running).await;
    assert_eq!(program.disk.found(&big_orders), [None, None]);
    program.disk.marks(&big_orders, "of the second").await?;
    program.ends().await?;

    let next = machine.opens().await?;
    assert_eq!(next.disk.found(&big_orders), [mark("of the second")]);
    next.ends().await
}

/// T3, P10: `big-orders` is to begin again under the name of `audit`, whose removal waits for a
/// retry. Until the name is free it goes on as it was, also over a stop and a start, and so does
/// its data. When it has the name, in this process or in the next one, it finds nothing of its
/// earlier life.
#[tokio::test(start_paused = true)]
async fn p10_a_component_that_waits_for_its_name_finds_no_older_data() -> anyhow::Result<()> {
    for has_a_next_process in [false, true] {
        let machine = Machine::new()?;
        let mut program = machine.begins(&with_audit("setting: 1")).await?;
        let big_orders = program.id("big-orders").await?;
        let first = program.beginning(&big_orders)?;
        program
            .disk
            .marks(&big_orders, "of the earlier life")
            .await?;
        let no = Error::permanent("no");
        machine.scripts.script("audit").fail_next(Hook::Stop, no);
        program.applies(Request::removal("audit")).await?;

        let renamed = format!("audit: {{ id: {big_orders},");
        let renamed = shop("setting: 1").replace("big-orders: {", &renamed);
        program
            .core
            .apply(merges(&renamed)?)
            .begin_again("audit")
            .await?;
        settle(&program.core).await?;
        let now = program.beginning(&big_orders)?;
        assert!(now.is_some() && now != first);
        in_time("the stop", program.core.stop_component("big-orders")).await?;
        in_time("the start", program.core.start_component("big-orders")).await?;
        settle(&program.core).await?;
        program.is_in("big-orders", Running).await?;
        assert_eq!(
            program.disk.found(&big_orders),
            [None],
            "its object goes on"
        );

        if has_a_next_process {
            program.ends().await?;
            program = machine.opens().await?;
        } else {
            in_time("the retry", program.core.retry_component("audit")).await?;
            settle(&program.core).await?;
        }
        program.is_in("audit", Running).await?;
        assert_eq!(program.id("audit").await?, big_orders);
        assert_eq!(
            program.last_found(&big_orders),
            None,
            "{has_a_next_process}"
        );
        program.ends().await?;
    }
    Ok(())
}

/// The store refuses a removal at first. When a person asks for it again, nothing of the
/// component is left.
#[tokio::test(start_paused = true)]
async fn p10_a_removal_ends_when_the_store_takes_it() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let program = machine.begins(&shop("setting: 1")).await?;
    let big_orders = program.id("big-orders").await?;
    program
        .disk
        .marks(&big_orders, "of the first program")
        .await?;
    program.disk.has(Fault::TakesNoRecord);
    program.core.apply(Request::removal("big-orders")).await?;
    in_time("the refusal", async {
        while program.core.needs_fixing().await?.is_empty() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        anyhow::Ok(())
    })
    .await?;
    let found = program.disk.mark_of(&big_orders).await?;
    assert_eq!(
        found,
        mark("of the first program"),
        "its record is still there"
    );

    program.disk.has(Fault::None);
    in_time("the retry", program.core.retry_component("big-orders")).await?;
    settle(&program.core).await?;
    assert_eq!(program.core.needs_fixing().await?, []);
    assert_eq!(program.disk.partitions(&big_orders).await?, []);
    program.ends().await
}

/// A program without the plugin of `big-orders` has accepted its removal, so nobody was told. In
/// the next one its object is there only to erase. It reads nothing, and finds the data that its
/// inputs of then have made.
#[tokio::test(start_paused = true)]
async fn p10_an_object_that_is_there_only_to_erase_finds_its_data() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let program = machine.begins(&shop("setting: 1")).await?;
    let big_orders = program.id("big-orders").await?;
    let text = "of the first program";
    program.disk.marks(&big_orders, text).await?;
    program.ends().await?;

    let disk = machine.disk()?;
    let program = machine.without_models(&disk);
    let program = program.with_configuration_store(Arc::new(machine.store.clone()));
    let core = program.build().await?;
    // It can say that `big-orders` is not there.
    drop(in_time("the start", core.start()).await);
    let program = Program { core, disk };
    program.applies(Request::removal("big-orders")).await?;
    program.ends().await?;

    let program = machine.opens().await?;
    assert_eq!(program.last_found(&big_orders), mark(text));
    let model = machine.scripts.script("big-orders");
    assert_eq!(disposed_with(&model), [Data::Keep, Data::Erase]);
    assert_eq!(program.disk.partitions(&big_orders).await?, []);
    program.ends().await
}

/// Stores that name their folder in their settings: two places behind one name.
struct Folders {
    root: std::path::PathBuf,
    vault: HostResources,
    opened: Mutex<BTreeMap<String, Arc<MarkedStore>>>,
}

const IN_A_FOLDER: &str = "test.state-store/folder";

impl Folders {
    fn store(&self, folder: &str) -> anyhow::Result<Arc<MarkedStore>> {
        let mut opened = self.opened.lock().expect("the stores");
        if let Some(store) = opened.get(folder) {
            return Ok(store.clone());
        }
        let store = MarkedStore::new(on_disk(&self.root.join(folder), false)?);
        opened.insert(folder.to_owned(), store.clone());
        Ok(store)
    }
}

#[async_trait]
impl ManagementResourceResolver for Folders {
    fn plan_update(
        &self,
        resource: &ResourceId,
        previous: &DesiredTopology,
        desired: &DesiredTopology,
    ) -> anyhow::Result<Loss> {
        self.vault.plan_update(resource, previous, desired)
    }

    async fn resolve(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        let ResourceEntry::StateStore {
            provider: ProviderReference::Factory(selector),
            ..
        } = entry
        else {
            return self
                .vault
                .resolve(instance, graph, specification, entry)
                .await;
        };
        let folder = selector.configuration["folder"].literal();
        let folder = folder.and_then(|it| it.as_str().map(str::to_owned));
        let store = self.store(&folder.expect("the name of the folder"))?;
        Ok(QueryStateStoreResource::handle(
            specification.purpose,
            store,
        ))
    }

    async fn resolve_with_dependencies(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
        _: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<ResourceHandle> {
        self.resolve(instance, graph, specification, entry).await
    }
}

/// `disk` is another folder for a time, and then the first one again. What `big-orders` left
/// there is older than what it has made since.
#[tokio::test(start_paused = true)]
async fn p10_a_store_that_comes_back_to_its_place_gives_no_older_data() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let stores = Arc::new(Folders {
        root: root.path().to_owned(),
        vault: host_resources().with_secret("vault", "key", "4711"),
        opened: Mutex::default(),
    });
    let kind = ProviderDescriptor {
        role: ResourceRole::StateStore,
        implementation: ImplementationIdentity::try_new(IN_A_FOLDER, "1")?,
        configuration_version: 1,
        configuration: ConfigurationSchema {
            fields: BTreeMap::new(),
            allow_additional: true,
        },
        json_schema: None,
        kind_capabilities: KindCapabilities::new(),
        declare: None,
        validate: None,
    };
    let plugins = Plugins::new(stores.clone()).providers(ProviderRegistry::with([kind])?);
    let scripts = Scripts::new();
    let text = |folder: &str, vault: &str| {
        let store = format!("{IN_A_FOLDER}, config: {{ folder: {folder} }}");
        without_its_secret("setting: 1").replace("drasi.state-store/application", &store) + vault
    };
    let core = DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component::<ScriptedSource>()
        .with_component::<ScriptedModel>()
        .with_plugins(&plugins)
        .with_definition_yaml(text("first", VAULT));
    let program = Program::started(core.build().await?, stores.store("first")?).await?;
    let big_orders = program.id("big-orders").await?;
    program.disk.marks(&big_orders, "of its first life").await?;
    for folder in ["second", "first"] {
        // Nobody uses the store when it moves.
        let before = if folder == "second" {
            "first"
        } else {
            "second"
        };
        program.applies(whole(&text(before, ""))?).await?;
        program.is_in("big-orders", Pending).await?;
        program.applies(whole(&text(folder, ""))?).await?;
        program.applies(whole(&text(folder, VAULT))?).await?;
        wait_status(&program.core, "big-orders", Running).await;
    }
    assert_eq!(stores.store("second")?.found(&big_orders), [None]);
    assert_eq!(program.disk.found(&big_orders), [None, None]);
    program.ends().await
}

/// What a start must not clean up although the configuration does not show it at once.
#[tokio::test(start_paused = true)]
async fn p10_the_clean_up_leaves_what_an_open_change_removes() -> anyhow::Result<()> {
    let mut machine = Machine::new()?;
    let first = machine.begins(&with_audit("setting: 1")).await?;
    let audit = first.id("audit").await?;
    first.disk.marks(&audit, "of the first program").await?;
    // The change removes `audit`, and the process ends while it is open.
    let held = machine.scripts.script("big-orders").hold(Hook::Initialize);
    let change = Request::replace(whole(&shop("setting: 2"))?);
    let revision = first
        .core
        .apply(change)
        .all_or_nothing(HOUR)
        .await?
        .revision;
    entered(&held).await?;
    let stored = machine.store.stored().clone();
    let withdrawal = first.core.withdraw(revision);
    let (put_back, ()) = tokio::join!(withdrawal, async { held.release() });
    put_back?;
    first.ends().await?;

    machine.store = KeptStore::of(stored);
    let second = machine.opens().await?;
    cleaned_up(&second.core).await?;
    second.is_in("audit", Running).await?;
    assert_eq!(second.disk.found(&audit), [mark("of the first program")]);
    second.ends().await
}

/// The configuration in memory of a program can grow before its start. What it has at the start
/// is what counts.
#[tokio::test(start_paused = true)]
async fn p10_the_clean_up_leaves_what_a_program_adds_before_its_start() -> anyhow::Result<()> {
    let machine = Machine::new()?;
    let all = with_ids(&shop("setting: 1"));
    let first = machine.begins_in_memory(&all).await?;
    let big_orders = first.id("big-orders").await?;
    first
        .disk
        .marks(&big_orders, "of the first program")
        .await?;
    first.ends().await?;

    let (sources, rest) = all.split_once("continuousModels:").expect("the sections");
    let (_, rest) = rest.split_once("stateStores:").expect("the sections");
    let disk = machine.disk()?;
    let core = machine
        .without_models(&disk)
        .with_component::<ScriptedModel>();
    let core = core.with_definition_yaml(format!("{sources}stateStores:{rest}"));
    let core = core.build().await?;
    core.apply(merges(&all)?).await?;
    let second = Program::started(core, disk).await?;
    cleaned_up(&second.core).await?;
    assert_eq!(second.id("big-orders").await?, big_orders);
    assert_eq!(
        second.disk.found(&big_orders),
        [mark("of the first program")]
    );
    second.ends().await
}

/// Two instances have data in one folder, and a program of one of them cleans up only its own.
#[tokio::test(start_paused = true)]
async fn p10_the_clean_up_of_one_instance_leaves_the_data_of_another() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let mut ids = BTreeMap::new();
    for is_last in [false, true] {
        for name in ["north", "south"] {
            let disk = MarkedStore::new(on_disk(folder.path(), false)?);
            let text = match is_last && name == "north" {
                true => "version: 1\n".to_owned() + STORE,
                false => shop("setting: 1"),
            };
            let scripts = Scripts::of(&format!("{name}-shop"));
            let core = DrasiLib::builder()
                .with_id(scripts.instance().as_str())
                .with_component::<ScriptedSource>()
                .with_component::<ScriptedModel>()
                .with_state_store("disk", disk.clone() as Arc<dyn StateStore>)
                .with_definition_yaml(text)
                .build()
                .await?;
            let program = Program::started(core, disk).await?;
            cleaned_up(&program.core).await?;
            if !is_last {
                let id = program.id("big-orders").await?;
                program.disk.marks(&id, name).await?;
                ids.insert(name, id);
            } else if name == "north" {
                assert_eq!(program.disk.mark_of(&ids["north"]).await?, None);
                assert_eq!(program.disk.mark_of(&ids["south"]).await?, mark("south"));
            }
            program.ends().await?;
        }
    }
    Ok(())
}

/// Waits for the end of the orphan clean-up of the last start. Nothing tells it, so it asks.
async fn cleaned_up(core: &DrasiLib) -> anyhow::Result<()> {
    let ends = async {
        while !core.status().await?.orphan_cleanup.is_done() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        anyhow::Ok(())
    };
    in_time("the clean-up", ends).await
}
