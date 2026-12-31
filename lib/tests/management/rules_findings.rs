// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Why a component waits, and what the graph says about it (D1 to D3, V2, W1 to W4 of
//! `lib/spec/rules/computation-graph.md`), through the public API of DrasiLib only.
//!
//! A finding is an entry of the list of what needs fixing. The running example is the
//! source `orders`, the continuous models `big-orders` and `rush-orders`, the reactions
//! `audit` and `email`, and the state store `disk`.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use drasi_lib::{
    definition::ResourceRole,
    graph::{ComponentConstruction, LifecycleState},
    management::Request,
    status::{Cannot, Cause, ComponentFilter, Fix, Need, Problem},
    DrasiError, DrasiLib, DrasiLibBuilder,
};
use drasi_scripted_components::{Hook, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts};

use super::{
    component_creation_identity::{Store, StoreOwner},
    real_query::VERSIONS,
    rules_plumbing::{all_run_except, applied, entries, rush_orders_reads, states, SHOP},
    stores::{on_disk, provider_kind},
};
use crate::support::{
    definition::host_resources,
    query::Plugins,
    scripted_instance::{builder, hooks, in_time, settle, started, yaml},
};

const PENDING: LifecycleState = LifecycleState::Pending;
const BLOCKED: LifecycleState = LifecycleState::Blocked;

/// A graph with a fault of each kind that a definition can have:
///
/// - `rush-orders` reads `returns`, which is not in the graph;
/// - `audit` keeps its index in `disk`, which is not in the graph;
/// - `stock` needs an identity, and its entry names none.
///
/// `big-orders` and `email` have what they need. `email` reads `rush-orders`, which waits.
const FAULTS: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
  rush-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [{ from: orders, toPort: orders }, { from: returns, toPort: returns }], config: { inputs: [orders, returns] } }
reactions:
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders], stateStore: disk, config: { needs: [indexStore] } }
  stock: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders], config: { needs: [identity] } }
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [rush-orders] }
";

const WAITING: [(&str, LifecycleState); 3] =
    [("rush-orders", BLOCKED), ("audit", PENDING), ("stock", PENDING)];

const RETURNS: &str = "sources: { returns: { kind: test.source/scripted } }";
pub const DISK: &str = "stateStores: { disk: { kind: drasi.state-store/memory } }";

fn cause(component: &str, problem: Problem, holds_back: &[&str], fix: Fix) -> Cause {
    Cause {
        component: component.to_owned(),
        cannot: problem.cannot(),
        problem,
        holds_back: holds_back.iter().map(ToString::to_string).collect(),
        fix,
    }
}

/// The components that a finding is at.
fn held_back(causes: &[Cause]) -> BTreeSet<&str> {
    let held = causes.iter().flat_map(|cause| &cause.holds_back);
    held.map(String::as_str).collect()
}

/// The finding of `part`, which is there once.
fn finding<'a>(causes: &'a [Cause], part: &str) -> &'a Cause {
    let mut of_part = causes.iter().filter(|cause| cause.component == part);
    match (of_part.next(), of_part.next()) {
        (Some(cause), None) => cause,
        other => panic!("one finding of {part}: {other:?}"),
    }
}

// ---------------------------------------------------------------------
// D1. Every wait has a finding.
// ---------------------------------------------------------------------

#[tokio::test]
async fn d1_each_component_that_waits_has_a_finding_and_each_other_one_runs() -> anyhow::Result<()>
{
    let core = started(&Scripts::new(), FAULTS).await?;
    all_run_except(&core, &WAITING).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 3, "{causes:?}");
    assert_eq!(
        held_back(&causes),
        BTreeSet::from(["audit", "rush-orders", "stock"])
    );

    // Without its finding, each has all that the graph must give it.
    applied(&core, entries(RETURNS)?).await?;
    all_run_except(&core, &WAITING[1..]).await?;
    applied(&core, entries(DISK)?).await?;
    all_run_except(&core, &WAITING[2..]).await?;
    let stock =
        "reactions: { stock: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] } }";
    applied(&core, entries(stock)?).await?;
    all_run_except(&core, &[]).await?;
    assert_eq!(core.needs_fixing().await?, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// D2. What a finding says.
// ---------------------------------------------------------------------

#[tokio::test]
async fn d2_a_finding_names_the_component_the_other_part_and_what_is_wrong() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), FAULTS).await?;
    let causes = core.needs_fixing().await?;

    // The part is absent: `rush-orders` cannot start without `returns`.
    let returns = finding(&causes, "returns");
    let expected = cause(
        "returns",
        Problem::NotInGraph,
        &["rush-orders"],
        Fix::AddComponent,
    );
    assert_eq!(returns, &expected);
    assert_eq!(returns.cannot, Some(Cannot::Start));

    // The part is absent: `audit` cannot be built without `disk`.
    let resource = "store `disk`".to_owned();
    let expected = cause(
        "audit",
        Problem::ResourceMissing { resource },
        &["audit"],
        Fix::ProvideResource,
    );
    assert_eq!(finding(&causes, "audit"), &expected);
    assert_eq!(expected.cannot, Some(Cannot::BeBuilt));

    // `stock` needs an identity, and there is no other part that could give it.
    let stock = finding(&causes, "stock");
    assert_eq!(
        (&stock.holds_back[..], stock.fix),
        (&["stock".to_owned()][..], Fix::ChangeDefinition)
    );
    let Problem::NeedNotMet {
        key,
        part,
        lacks,
        reason,
    } = &stock.problem
    else {
        anyhow::bail!("not a need: {stock:?}");
    };
    assert_eq!(key, "identity");
    assert_eq!((part, lacks), (&None, &Some(Need::Identity)));
    assert_eq!(stock.cannot, Some(Cannot::BeBuilt));
    assert!(reason.contains("an identity provider"), "{reason}");
    all_run_except(&core, &WAITING).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The part is there and does not give what the component needs. The entry has the slot,
/// the store and what the store lacks each in a field, so a host can say it in its words.
#[tokio::test]
async fn d2_a_finding_names_what_a_part_that_is_there_does_not_provide() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let text = format!(
        "version: 1
sources: {{ orders: {{ kind: test.source/scripted }} }}
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config: {{ query: '{VERSIONS}' }}
    stateStore: disk
    bootstrap: none
    inputs: [orders]
{}",
        DISK.replace("memory", "application")
    );
    let core = builder(&Scripts::new(), &text)
        .with_state_store("disk", on_disk(folder.path(), false)?)
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    all_run_except(&core, &[("big-orders", PENDING)]).await?;
    let causes = core.needs_fixing().await?;
    let big_orders = finding(&causes, "big-orders");
    assert_eq!(big_orders.holds_back, ["big-orders"]);
    let Problem::NeedNotMet {
        key,
        part: Some(part),
        lacks: Some(lacks),
        reason,
    } = &big_orders.problem
    else {
        anyhow::bail!("not a need of a part: {big_orders:?}");
    };
    assert_eq!(key, "stateStore");
    let cannot = big_orders.cannot.expect("a wait");
    let line = format!(
        "{} {cannot}: the {part} does not {lacks}",
        big_orders.component
    );
    let expected = "big-orders cannot be built: the store `disk` does not keep an archive";
    assert_eq!(line, expected);
    assert!(
        reason.contains("`disk`") && reason.contains("archive"),
        "{reason}"
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `disk` is in memory, and `audit` needs its state on disk.
#[tokio::test]
async fn d2_a_finding_names_the_store_in_memory_that_does_not_fit() -> anyhow::Result<()> {
    let text = FAULTS.replace("needs: [indexStore]", "needs: [stateStore]") + DISK;
    let core = started(&Scripts::new(), &text).await?;
    let causes = core.needs_fixing().await?;
    let audit = finding(&causes, "audit").to_string();
    assert!(audit.contains("`disk`"), "{audit}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `audit` names no store, so its state is in the store in memory. That is the other part.
#[tokio::test]
async fn d2_a_finding_names_the_store_in_memory_of_an_entry_that_names_none() -> anyhow::Result<()>
{
    let stored = "stateStore: disk, config: { needs: [indexStore] }";
    let text = FAULTS.replace(stored, "config: { needs: [stateStore] }");
    let core = started(&Scripts::new(), &text).await?;
    let causes = core.needs_fixing().await?;
    let audit = finding(&causes, "audit").to_string();
    assert!(
        audit.contains("stateStore") && audit.contains("a store on disk"),
        "{audit}"
    );
    assert!(audit.contains("in memory"), "{audit}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// D3. When a finding changes.
// ---------------------------------------------------------------------

#[tokio::test]
async fn d3_a_finding_changes_only_with_a_part_that_it_names() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), FAULTS).await?;
    let before = core.needs_fixing().await?;
    assert_eq!(before.len(), 3, "{before:?}");

    // Parts that no finding names: one that is changed, one that comes, one that goes.
    let changed = "sources: { orders: { kind: test.source/scripted, config: { setting: 2 } } }";
    let log =
        "reactions: { log: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] } }";
    for request in [
        entries(changed)?,
        entries(log)?,
        entries(&DISK.replace("disk", "other"))?,
        Request::removal("log"),
        Request::removal("email"),
    ] {
        applied(&core, request).await?;
        assert_eq!(core.needs_fixing().await?, before);
    }

    // A part that one finding names takes that one away, and brings it back.
    let of_others = |part: &str| {
        let others = before.iter().filter(|cause| cause.component != part);
        others.cloned().collect::<Vec<_>>()
    };
    applied(&core, entries(RETURNS)?).await?;
    assert_eq!(core.needs_fixing().await?, of_others("returns"));
    applied(&core, Request::removal("returns")).await?;
    assert_eq!(core.needs_fixing().await?, before);
    applied(&core, entries(DISK)?).await?;
    assert_eq!(core.needs_fixing().await?, of_others("audit"));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// V2. What needs fixing is the same function.
// ---------------------------------------------------------------------

/// The preview, the answer of the change and the list afterwards say the same, in the same
/// order: by the names of the components.
async fn told_before_and_after(core: &DrasiLib, request: Request) -> anyhow::Result<Vec<Cause>> {
    let told = core.preview(request.clone()).await?.findings.will_wait;
    let outcome = applied(core, request).await?;
    assert_eq!(outcome.findings.will_wait, told);
    let list = core.needs_fixing().await?;
    assert_eq!(list, told);
    assert!(list.is_sorted_by_key(|cause| &cause.component), "{list:?}");
    Ok(list)
}

#[tokio::test]
async fn v2_the_findings_of_a_preview_are_what_then_needs_fixing() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    let list = told_before_and_after(&core, Request::replace(yaml(FAULTS)?)).await?;
    assert_eq!(list.len(), 3, "{list:?}");
    let list = told_before_and_after(&core, entries(RETURNS)?).await?;
    assert_eq!(list.len(), 2, "{list:?}");
    let list = told_before_and_after(&core, yaml(SHOP)?.into()).await?;
    assert_eq!(list, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The stored configuration of an instance that another program made with `text`.
async fn made_by_another_program(scripts: &Scripts, text: &str) -> anyhow::Result<Arc<Store>> {
    let store = Arc::new(Store::default());
    let first = builder(scripts, text)
        .with_configuration_store(Arc::new(StoreOwner(store.clone())))
        .build()
        .await?;
    in_time("the shutdown", first.shutdown()).await.result?;
    Ok(store)
}

/// The instance in `store`, opened by a program that has no plugin for the reactions.
fn without_reactions(scripts: &Scripts, store: &Arc<Store>) -> DrasiLibBuilder {
    DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component::<ScriptedSource>()
        .with_component::<ScriptedModel>()
        .with_configuration_store(Arc::new(StoreOwner(store.clone())))
}

/// The instance is started, with every change settled.
async fn opened(builder: DrasiLibBuilder) -> anyhow::Result<DrasiLib> {
    let core = builder.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    Ok(core)
}

/// The graph `text` for a program that has no plugin for the reactions: it opens the
/// instance that another program made.
async fn without_the_plugin_of_the_reactions(
    scripts: &Scripts,
    text: &str,
) -> anyhow::Result<DrasiLib> {
    let store = made_by_another_program(scripts, text).await?;
    opened(without_reactions(scripts, &store)).await
}

/// D2 for a plugin that is not installed: the finding names the kind.
#[tokio::test]
async fn d1_d2_w2_a_component_without_its_plugin_is_pending_with_a_finding() -> anyhow::Result<()> {
    let core = without_the_plugin_of_the_reactions(&Scripts::new(), SHOP).await?;
    all_run_except(&core, &[("audit", PENDING), ("email", PENDING)]).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 2, "{causes:?}");
    for name in ["audit", "email"] {
        let kind = "test.reaction/scripted".to_owned();
        let problem = Problem::PluginMissing { kind };
        let expected = cause(name, problem, &[name], Fix::RegisterPlugin);
        assert_eq!(finding(&causes, name), &expected);
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn v2_a_preview_names_the_components_without_their_plugin() -> anyhow::Result<()> {
    let core = without_the_plugin_of_the_reactions(&Scripts::new(), SHOP).await?;
    let list = told_before_and_after(&core, entries(RETURNS)?).await?;
    assert_eq!(held_back(&list), BTreeSet::from(["audit", "email"]));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The store that `audit` names changes while its plugin is not installed. The entry of the
/// store has no fault, so the change is accepted (T1).
#[tokio::test]
async fn t1_t4_a_store_can_change_while_the_plugin_of_its_user_is_not_installed(
) -> anyhow::Result<()> {
    let audit = "audit: { kind: test.reaction/scripted,";
    let stored = format!("{audit} stateStore: disk, config: {{ needs: [indexStore] }},");
    let text = SHOP.replace(audit, &stored) + DISK;
    let core = without_the_plugin_of_the_reactions(&Scripts::new(), &text).await?;
    let change = DISK.replace("memory }", "memory, config: { enableArchive: false } }");
    let list = told_before_and_after(&core, entries(&change)?).await?;
    assert_eq!(held_back(&list), BTreeSet::from(["audit", "email"]));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `email` waits for a part, and its plugin is not installed. A change that adds the part has
/// no fault (T1): `email` goes on waiting for its plugin, and it runs with the part when a
/// program that has the plugin opens the instance.
async fn a_part_is_added_without_the_plugin(email: &str, part: &str) -> anyhow::Result<Scripts> {
    let kind = "email: { kind: test.reaction/scripted, bootstrap: none, inputs: [rush-orders] }";
    let scripts = Scripts::new();
    let store = made_by_another_program(&scripts, &SHOP.replace(kind, email)).await?;
    let core = opened(without_reactions(&scripts, &store)).await?;
    let waiting = [("audit", PENDING), ("email", PENDING)];
    all_run_except(&core, &waiting).await?;

    let list = told_before_and_after(&core, entries(part)?).await?;
    all_run_except(&core, &waiting).await?;
    let kind = "test.reaction/scripted".to_owned();
    let problem = Problem::PluginMissing { kind };
    let expected = cause("email", problem, &["email"], Fix::RegisterPlugin);
    assert_eq!(finding(&list, "email"), &expected);
    in_time("the shutdown", core.shutdown()).await.result?;

    let with_plugin = without_reactions(&scripts, &store).with_component::<ScriptedReaction>();
    let core = opened(with_plugin).await?;
    all_run_except(&core, &[]).await?;
    assert_eq!(core.needs_fixing().await?, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(scripts)
}

#[tokio::test]
async fn t1_t2_a_producer_can_be_added_while_the_plugin_of_its_reader_is_not_installed(
) -> anyhow::Result<()> {
    for inputs in ["[returns]", "[{ from: returns, port: out }]", "[{ from: returns, toPort: in }]"]
    {
        let email =
            format!("email: {{ kind: test.reaction/scripted, bootstrap: none, inputs: {inputs} }}");
        a_part_is_added_without_the_plugin(&email, RETURNS).await?;
    }
    Ok(())
}

#[tokio::test]
async fn t1_t2_a_store_can_be_added_while_the_plugin_of_its_user_is_not_installed(
) -> anyhow::Result<()> {
    let email = "email: { kind: test.reaction/scripted, bootstrap: none, inputs: [rush-orders], stateStore: disk, config: { needs: [indexStore] } }";
    a_part_is_added_without_the_plugin(email, DISK).await?;
    Ok(())
}

/// `rush-orders` leaves the graph, or gives its records at another port, while the plugin of
/// its reader `email` is not installed. The change has no fault for `email` (T1, T3), which
/// waits for that part when its plugin is back.
#[tokio::test]
async fn t1_t3_a_producer_can_go_while_the_plugin_of_its_reader_is_not_installed(
) -> anyhow::Result<()> {
    let rush =
        "rush-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders]";
    let paid = format!("continuousModels: {{ {rush}, config: {{ outputs: [paid] }} }} }}");
    let back = format!("continuousModels: {{ {rush} }} }}");
    for gone in [Request::removal("rush-orders"), entries(&paid)?] {
        let scripts = Scripts::new();
        let store = made_by_another_program(&scripts, SHOP).await?;
        let core = opened(without_reactions(&scripts, &store)).await?;
        applied(&core, gone).await?;
        all_run_except(&core, &[("audit", PENDING), ("email", PENDING)]).await?;
        in_time("the shutdown", core.shutdown()).await.result?;

        let with_plugin = without_reactions(&scripts, &store).with_component::<ScriptedReaction>();
        let core = opened(with_plugin).await?;
        all_run_except(&core, &[("email", BLOCKED)]).await?;
        let causes = core.needs_fixing().await?;
        assert_eq!(causes.len(), 1, "{causes:?}");
        assert_eq!(held_back(&causes), BTreeSet::from(["email"]));
        applied(&core, entries(&back)?).await?;
        all_run_except(&core, &[]).await?;
        assert_eq!(core.needs_fixing().await?, []);
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// The graph of a program whose reaction `audit` keeps its index in `disk`, in memory or in
/// the store that the program gives.
pub fn audit_in(disk: &str) -> String {
    let audit = "audit: { kind: test.reaction/scripted,";
    let stored = format!("{audit} stateStore: disk, config: {{ needs: [indexStore] }},");
    SHOP.replace(audit, &stored) + disk
}

pub const DISK_OF_THE_PROGRAM: &str =
    "stateStores: { disk: { kind: drasi.state-store/application } }";

/// The host has a second kind of store, `drasi.state-store/test`.
fn two_kinds_of_store() -> anyhow::Result<Plugins> {
    let kinds = provider_kind(ResourceRole::StateStore, "drasi.state-store/test")?;
    Ok(Plugins::new(Arc::new(host_resources())).providers(kinds))
}

/// The slots of `audit` in the accepted configuration, with what each is bound to.
pub fn slots_of_audit(core: &DrasiLib) -> anyhow::Result<String> {
    let desired = core.configuration()?.desired;
    let mut components = desired.topology.components.iter();
    let audit = components.find(|it| it.name.as_str() == "audit");
    match audit.map(|it| &it.construction) {
        Some(ComponentConstruction::Factory(it)) => Ok(format!("{:?}", it.dependencies)),
        other => anyhow::bail!("audit has no kind: {other:?}"),
    }
}

/// `disk` changes from `first` to `second` while the plugin of its user `audit` is not
/// installed. `audit` is matched again when the plugin is back (T4): it is bound as if the
/// plugin had been there at the change.
async fn is_matched_when_the_plugin_is_back(first: &str, second: &str) -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let disk = on_disk(&folder.path().join("with"), true)?;
    let scripts = Scripts::new();
    let core = builder(&scripts, &audit_in(first)).with_state_store("disk", disk);
    let core = opened(core).await?;
    let before = slots_of_audit(&core)?;
    applied(&core, entries(second)?).await?;
    all_run_except(&core, &[]).await?;
    let after = slots_of_audit(&core)?;
    assert_ne!(before, after);
    in_time("the shutdown", core.shutdown()).await.result?;

    let disk = on_disk(&folder.path().join("without"), true)?;
    let scripts = Scripts::new();
    let store = Arc::new(Store::default());
    let core = builder(&scripts, &audit_in(first))
        .with_configuration_store(Arc::new(StoreOwner(store.clone())))
        .with_state_store("disk", disk.clone());
    let core = opened(core).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    let core = without_reactions(&scripts, &store).with_state_store("disk", disk.clone());
    let core = opened(core).await?;
    let list = told_before_and_after(&core, entries(second)?).await?;
    assert_eq!(held_back(&list), BTreeSet::from(["audit", "email"]));
    in_time("the shutdown", core.shutdown()).await.result?;

    let core = without_reactions(&scripts, &store).with_component::<ScriptedReaction>();
    let core = opened(core.with_state_store("disk", disk)).await?;
    all_run_except(&core, &[]).await?;
    assert_eq!(slots_of_audit(&core)?, after);
    assert_eq!(core.needs_fixing().await?, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn t4_a_component_is_bound_to_a_store_on_disk_when_its_plugin_is_back() -> anyhow::Result<()>
{
    is_matched_when_the_plugin_is_back(DISK, DISK_OF_THE_PROGRAM).await
}

#[tokio::test]
async fn t4_a_component_leaves_a_store_on_disk_when_its_plugin_is_back() -> anyhow::Result<()> {
    is_matched_when_the_plugin_is_back(DISK_OF_THE_PROGRAM, DISK).await
}

/// `audit` keeps its index in the store of the program. The index would be lost if another
/// kind of store took the name `disk`, so the change is refused, with the plugin of `audit`
/// and without it, and nothing changes.
#[tokio::test]
async fn t1_t4_a_change_of_a_store_that_loses_data_is_refused_without_the_plugin(
) -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let disk = on_disk(folder.path(), true)?;
    let scripts = Scripts::new();
    let store = Arc::new(Store::default());
    let with_plugin = builder(&scripts, &audit_in(DISK_OF_THE_PROGRAM))
        .with_plugins(&two_kinds_of_store()?)
        .with_configuration_store(Arc::new(StoreOwner(store.clone())))
        .with_state_store("disk", disk.clone());
    let without = without_reactions(&scripts, &store)
        .with_plugins(&two_kinds_of_store()?)
        .with_state_store("disk", disk);
    let mut answers = Vec::new();
    for (core, waiting) in
        [(with_plugin, &[][..]), (without, &[("audit", PENDING), ("email", PENDING)][..])]
    {
        let core = opened(core).await?;
        all_run_except(&core, waiting).await?;
        let before = core.configuration()?;
        let change = entries(&DISK_OF_THE_PROGRAM.replace("application", "test"))?;
        for answer in [
            core.preview(change.clone()).await.map(|_| ()),
            core.apply(change).await.map(|_| ()),
        ] {
            match answer {
                Err(DrasiError::Refused(error)) => answers.push(error.issues),
                other => anyhow::bail!("not refused with {waiting:?}: {other:?}"),
            }
        }
        assert_eq!(core.configuration()?.revision, before.revision);
        assert_eq!(core.configuration()?.desired, before.desired);
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    assert_eq!(answers[0][0].location, "stateStores.disk.kind");
    assert!(answers.iter().all(|it| *it == answers[0]), "{answers:?}");
    Ok(())
}

/// The plugin of `disk` opens the store only when a component uses it. Whether the store
/// keeps an archive is not known before that, and the preview says so (T2, V1).
#[tokio::test]
async fn v1_a_preview_says_what_is_not_known_of_a_store_that_is_not_open() -> anyhow::Result<()> {
    let core = builder(&Scripts::new(), SHOP).with_plugins(&two_kinds_of_store()?);
    let core = opened(core).await?;
    let change = format!(
        "continuousModels:
  past-orders:
    kind: drasi.continuous-model/query
    config: {{ query: '{VERSIONS}' }}
    stateStore: disk
    bootstrap: none
    inputs: [orders]
reactions:
  stock: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [orders], stateStore: disk, config: {{ needs: [stateStore] }} }}
stateStores: {{ disk: {{ kind: drasi.state-store/test }} }}"
    );
    let told = core.preview(entries(&change)?).await?.findings;
    assert_eq!(told.will_wait, []);
    let warnings: Vec<_> = told.warnings.iter().map(ToString::to_string).collect();
    let expected = [
        "`past-orders` needs a store that keeps an archive, and whether store `disk` keeps one is not known before its plugin has opened it",
        "`stock` needs a store on disk, and whether store `disk` is on disk is not known before its plugin has opened it",
    ];
    assert_eq!(warnings, expected);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `email` has been stopped by a person. It reads `rush-orders`, which then waits.
#[tokio::test]
async fn v2_w4_a_component_that_a_person_stopped_is_held_back_by_nothing() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    in_time("the stop", core.stop_component("email")).await?;
    let request = Request::replace(yaml(&rush_orders_reads("returns"))?);
    let list = told_before_and_after(&core, request).await?;
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].holds_back, ["rush-orders"]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// W1 to W4. The state of a component and the findings.
// ---------------------------------------------------------------------

/// The state that the findings give each component: Pending with a finding that holds its
/// build, Blocked with one that holds its start, and Running without a finding.
fn states_by_the_findings(names: &[String], causes: &[Cause]) -> BTreeMap<String, LifecycleState> {
    let state = |name: &String| {
        let its = causes.iter().filter(|it| it.holds_back.contains(name));
        let holds = its.map(|it| match it.cannot {
            Some(Cannot::BeBuilt) => PENDING,
            Some(Cannot::Start) => BLOCKED,
            other => panic!("not a finding of a definition: {other:?} of {it:?}"),
        });
        let holds: Vec<_> = holds.collect();
        let first = |state| holds.contains(&state).then_some(state);
        let state = first(PENDING).or(first(BLOCKED));
        (name.clone(), state.unwrap_or(LifecycleState::Running))
    };
    names.iter().map(state).collect()
}

#[tokio::test]
async fn w1_w4_the_states_and_the_findings_say_the_same_of_the_same_parts() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), FAULTS).await?;
    let both_agree = || async {
        let causes = core.needs_fixing().await?;
        let states = states(&core).await?;
        let names: Vec<_> = states.keys().cloned().collect();
        assert_eq!(states, states_by_the_findings(&names, &causes));
        // What a component says of itself is the part of the list that is about it.
        for component in core.components(ComponentFilter::all()).await? {
            let name = &component.name;
            let its = causes.iter().filter(|it| it.holds_back.contains(name));
            let its: Vec<_> = its.cloned().collect();
            assert_eq!(component.needs_fixing, its, "{name}");
            assert_eq!(component.waiting_for.is_empty(), its.is_empty(), "{name}");
        }
        anyhow::Ok(causes.len())
    };
    assert_eq!(both_agree().await?, 3);
    for (request, findings) in [
        (Request::removal("orders"), 4),
        (entries(RETURNS)?, 3),
        (entries(DISK)?, 2),
        (Request::replace(yaml(SHOP)?), 0),
    ] {
        applied(&core, request).await?;
        assert_eq!(both_agree().await?, findings);
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `audit` cannot be built without `disk`. It reads `rush-orders`, which waits for
/// `returns`, and a producer that is in the graph blocks nothing.
#[tokio::test]
async fn w4_a_finding_holds_back_only_the_component_that_waits_for_the_part() -> anyhow::Result<()>
{
    let text = FAULTS.replace(
        "inputs: [big-orders], stateStore",
        "inputs: [rush-orders], stateStore",
    );
    let core = started(&Scripts::new(), &text).await?;
    all_run_except(&core, &WAITING).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(finding(&causes, "returns").holds_back, ["rush-orders"]);
    let audit = core.component("audit").await?.needs_fixing;
    assert_eq!(audit, [finding(&causes, "audit").clone()]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The answer to the start is the subject of
/// `p9_a_start_of_a_component_that_is_not_built_is_remembered`, so this test ends the wait
/// for it.
#[tokio::test]
async fn w2_a_component_that_cannot_be_built_is_not_started_by_a_request() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, FAULTS).await?;
    let start = core.start_component("audit");
    let _ = tokio::time::timeout(Duration::from_secs(1), start).await;
    settle(&core).await?;
    all_run_except(&core, &WAITING).await?;
    assert_eq!(hooks(&scripts.script("audit")), []);
    in_time("the shutdown", core.shutdown()).await.result?;
    assert_eq!(hooks(&scripts.script("audit")), []);
    Ok(())
}

/// `orders` is in the graph and is not started. No reader of it waits, also not one that
/// starts for the first time.
#[tokio::test]
async fn w3_a_producer_that_is_stopped_blocks_nothing() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let kind = "orders: { kind: test.source/scripted";
    let text = SHOP.replace(kind, &format!("{kind}, autoStart: false"));
    let core = started(&scripts, &text).await?;
    all_run_except(&core, &[("orders", LifecycleState::Stopped)]).await?;
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(scripts.script("orders").count(Hook::Start), 0);
    assert_eq!(scripts.script("big-orders").count(Hook::Start), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `big-orders` cannot be built without `disk`, and `audit` reads it.
#[tokio::test]
async fn w3_a_producer_that_cannot_be_built_blocks_nothing() -> anyhow::Result<()> {
    let model = "big-orders: { kind: test.continuous-model/scripted,";
    let stored = format!("{model} stateStore: disk, config: {{ needs: [indexStore] }},");
    let core = started(&Scripts::new(), &SHOP.replace(model, &stored)).await?;
    all_run_except(&core, &[("big-orders", PENDING)]).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(held_back(&causes), BTreeSet::from(["big-orders"]));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A Blocked component has a finding for each part that holds its start, and it stays
/// Blocked until the last one is gone.
#[tokio::test]
async fn w3_a_component_is_blocked_while_a_finding_holds_its_start() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, FAULTS).await?;
    let rush = scripts.script("rush-orders");
    applied(&core, Request::removal("orders")).await?;
    for (request, missing) in [(None, &["orders", "returns"][..]), (Some(RETURNS), &["orders"][..])]
    {
        if let Some(request) = request {
            applied(&core, entries(request)?).await?;
        }
        let info = core.component("rush-orders").await?;
        assert_eq!(info.state, BLOCKED);
        let its: Vec<_> = info.needs_fixing.iter().map(|it| &it.component).collect();
        assert_eq!(its, missing);
        assert_eq!(rush.count(Hook::Start), 0);
    }
    let orders = "sources: { orders: { kind: test.source/scripted } }";
    applied(&core, entries(orders)?).await?;
    all_run_except(&core, &WAITING[1..]).await?;
    assert_eq!(rush.count(Hook::Start), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
