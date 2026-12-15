// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The migration cases: one configuration change each, with steps before,
//! during (where the change does not decide what the steps are) and after
//! it, each on the memory store and on a durable store.

use std::future::Future;

use drasi_contracts::configuration_change::{ConfigurationChange, Directive};
use drasi_lib::definition::RoleSection;
use drasi_lib::graph::ComponentId;
use drasi_lib::management::{ApplyMode, ComponentDefinition, ComponentRemoval};
use drasi_lib::test_support::reconciliation::harness;

use crate::findings::judge;
use crate::lab::Configuration;
use crate::run::{plan, Run};
use crate::spec::{Spec, Store};

/// A source read by a recorder, a total and a map-filter; the total and the
/// map-filter each read by a recorder.
pub fn base(store: Store) -> Spec {
    Spec::new(store)
        .source("rows", 11, 8, 3)
        .total("totals", "rows")
        .filter("evens", "rows", 2, 0)
        .recorder("raw", "rows")
        .recorder("sums", "totals")
        .recorder("kept", "evens")
}

/// Runs `case` (named `name`) on both stores and reports every failure
/// that is not a reported finding.
async fn both<F, Fut>(name: &str, case: F) -> anyhow::Result<()>
where
    F: Fn(Store) -> Fut,
    Fut: Future<Output = anyhow::Result<()>>,
{
    let mut failures = Vec::new();
    for store in [Store::Memory, Store::Durable] {
        if let Err(error) = judge(name, Some(store), case(store).await) {
            failures.push(format!("{store:?}: {error:#}"));
        }
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n\n"));
    Ok(())
}

/// Seeds the base graph and checks it after 20 steps.
pub async fn seeded(store: Store) -> anyhow::Result<Run> {
    let mut run = Run::seed(&base(store), Configuration::for_spec(&base(store))).await?;
    run.emit("rows", 20).await?;
    run.check().await?;
    Ok(run)
}

pub fn ensure_plan(change: &ConfigurationChange, name: &str, expected: &str) -> anyhow::Result<()> {
    let found = plan(change, name);
    anyhow::ensure!(
        found.as_deref() == Some(expected),
        "`{name}` was planned {found:?}, not {expected}"
    );
    Ok(())
}

/// 20 more steps, checked, and the instance shut down.
pub async fn finish(mut run: Run) -> anyhow::Result<()> {
    run.emit("rows", 20).await?;
    run.check().await?;
    run.lab.core.shutdown().await?;
    Ok(())
}

async fn source_settings_in_place(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    let source = run.model.spec.sources.get_mut("rows").expect("rows");
    source.seed = 99;
    source.label = "Line".into();
    let change = run.apply(Vec::new()).await?;
    ensure_plan(&change, "rows", "InPlace/Preserve")?;
    finish(run).await
}

async fn source_settings_at_restart(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    let source = run.model.spec.sources.get_mut("rows").expect("rows");
    source.keys = 12;
    source.groups = 4;
    let change = run.apply(Vec::new()).await?;
    ensure_plan(&change, "rows", "Restart/Preserve")?;
    finish(run).await
}

async fn total_label_in_place(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model
        .spec
        .totals
        .get_mut("totals")
        .expect("totals")
        .label = "Sum".into();
    let change = run.apply(Vec::new()).await?;
    ensure_plan(&change, "totals", "InPlace/Preserve")?;
    finish(run).await
}

async fn total_recreated_with_its_state(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model.spec.totals.get_mut("totals").expect("totals").tag = "v2".into();
    let requested = run.during("rows", 10)?;
    let change = run.apply(Vec::new()).await?;
    // On a memory store the state lives in the object: a recreation
    // rebuilds it, with its subscribers (7.2, 7.3).
    let rebuilds = store == Store::Memory;
    ensure_plan(
        &change,
        "totals",
        if rebuilds {
            "Recreate/Rebootstrap"
        } else {
            "Recreate/Preserve"
        },
    )?;
    run.emit_requested("rows", requested).await?;
    if rebuilds {
        run.rebuilt("totals").await?;
    }
    run.check().await?;
    finish(run).await
}

async fn total_rebuilt(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model
        .spec
        .totals
        .get_mut("totals")
        .expect("totals")
        .scale = 3;
    let change = run.apply(Vec::new()).await?;
    ensure_plan(&change, "totals", "Recreate/Rebootstrap")?;
    // Its subscriber, which takes changes only, follows it from the rebuild.
    run.rebuilt("totals").await?;
    finish(run).await
}

async fn map_filter_changes(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model
        .spec
        .filters
        .get_mut("evens")
        .expect("evens")
        .remainder = 1;
    let change = run.apply(Vec::new()).await?;
    ensure_plan(&change, "evens", "InPlace/Preserve")?;
    run.emit("rows", 10).await?;
    run.check().await?;
    run.model
        .spec
        .filters
        .get_mut("evens")
        .expect("evens")
        .scale = 5;
    let change = run.apply(Vec::new()).await?;
    ensure_plan(&change, "evens", "Restart/Preserve")?;
    run.emit("rows", 10).await?;
    run.check().await?;
    run.model
        .spec
        .filters
        .get_mut("evens")
        .expect("evens")
        .label = "Odd".into();
    let change = run.apply(Vec::new()).await?;
    ensure_plan(&change, "evens", "Recreate/Preserve")?;
    finish(run).await
}

async fn recorder_note_in_place(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model.spec.recorders.get_mut("sums").expect("sums").note = "noted".into();
    let requested = run.during("rows", 10)?;
    let change = run.apply(Vec::new()).await?;
    ensure_plan(&change, "sums", "InPlace/Preserve")?;
    run.emit_requested("rows", requested).await?;
    run.check().await?;
    finish(run).await
}

/// `restart` and then `replace` of one component, with steps during each.
async fn directives_on(store: Store, name: &str) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    for directive in [
        Directive::Restart(vec![name.into()]),
        Directive::Replace(vec![name.into()]),
    ] {
        let requested = run.during("rows", 5)?;
        run.apply(vec![directive.clone()])
            .await
            .map_err(|error| error.context(format!("{directive:?}")))?;
        run.emit_requested("rows", requested).await?;
        if matches!(directive, Directive::Replace(_)) && run.replace_rebuilds(name) {
            run.rebuilt(name).await?;
        }
        run.check()
            .await
            .map_err(|error| error.context(format!("after {directive:?}")))?;
    }
    finish(run).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_seeded_graph_matches_the_oracle() -> anyhow::Result<()> {
    both("a_seeded_graph_matches_the_oracle", |store| async move {
        finish(seeded(store).await?).await
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn source_settings_apply_in_place() -> anyhow::Result<()> {
    both("source_settings_apply_in_place", source_settings_in_place).await
}

#[tokio::test(flavor = "multi_thread")]
async fn source_settings_apply_at_a_restart() -> anyhow::Result<()> {
    both(
        "source_settings_apply_at_a_restart",
        source_settings_at_restart,
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_total_label_applies_in_place() -> anyhow::Result<()> {
    both("a_total_label_applies_in_place", total_label_in_place).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_total_is_recreated_with_its_state() -> anyhow::Result<()> {
    both(
        "a_total_is_recreated_with_its_state",
        total_recreated_with_its_state,
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_total_is_rebuilt_from_its_input() -> anyhow::Result<()> {
    both("a_total_is_rebuilt_from_its_input", total_rebuilt).await
}

#[tokio::test(flavor = "multi_thread")]
async fn map_filter_settings_take_each_plan() -> anyhow::Result<()> {
    both("map_filter_settings_take_each_plan", map_filter_changes).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorder_note_applies_in_place() -> anyhow::Result<()> {
    both("a_recorder_note_applies_in_place", recorder_note_in_place).await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_source_is_restarted_and_replaced() -> anyhow::Result<()> {
    both("the_source_is_restarted_and_replaced", |store| {
        directives_on(store, "rows")
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_total_is_restarted_and_replaced() -> anyhow::Result<()> {
    both("the_total_is_restarted_and_replaced", |store| {
        directives_on(store, "totals")
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_map_filter_is_restarted_and_replaced() -> anyhow::Result<()> {
    both("the_map_filter_is_restarted_and_replaced", |store| {
        directives_on(store, "evens")
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorder_is_restarted_and_replaced() -> anyhow::Result<()> {
    both("a_recorder_is_restarted_and_replaced", |store| {
        directives_on(store, "sums")
    })
    .await
}

/// A merge adds a recorder to the existing total: it starts from nothing
/// (a recorder has no starting state) and receives what follows.
async fn merge_adds_a_reader(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model.spec = run.model.spec.clone().recorder("late", "totals");
    run.merge(&["late"]).await?;
    run.model.start_recorder("late");
    run.restart_mark("late")?;
    finish(run).await
}

/// A merge adds a total on the existing source and a recorder on it: the
/// total starts from the source's starting state, and the recorder (which
/// has no starting state) receives what follows. On a durable store the
/// total reads the source's journal from its start, so the recorder also
/// receives each output the total makes on the way. On a memory store the
/// starting state is the rows the source's provider serves when the total
/// asks, which has no cut: no step is asked for until it is served.
async fn merge_adds_a_total(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model.spec = run
        .model
        .spec
        .clone()
        .total("tally", "rows")
        .recorder("tallies", "tally");
    let journaled = run.model.journaled("rows");
    let served = if journaled {
        0
    } else {
        run.lab.served("rows")?
    };
    run.merge(&["tally", "tallies"]).await?;
    run.model.start_recorder("tallies");
    run.model.attach_total("tally");
    if !journaled {
        run.lab.served_after("rows", served).await?;
        run.restart_mark("tallies")?;
    }
    finish(run).await
}

/// A merge of one existing entry updates it as a whole.
async fn merge_updates_an_entry(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model
        .spec
        .totals
        .get_mut("totals")
        .expect("totals")
        .label = "Merged".into();
    let change = run.merge(&["totals"]).await?;
    ensure_plan(&change, "totals", "InPlace/Preserve")?;
    finish(run).await
}

/// A partial edit (one-entry merge) adds a recorder on the map-filter.
async fn partial_edit_adds_a_reader(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model.spec = run.model.spec.clone().recorder("watch", "evens");
    let definition = run.model.spec.definition();
    let entry = definition
        .section(RoleSection::Reactions)
        .get("watch")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("no entry"))?;
    let revision = run.lab.core.desired_configuration()?.revision;
    run.lab
        .core
        .create_managed_component(
            revision,
            "add-watch",
            ComponentDefinition {
                section: RoleSection::Reactions,
                name: drasi_lib::graph::ComponentName::try_new("watch")?,
                entry,
            },
        )
        .await?;
    harness::settle(&run.lab.core).await?;
    run.model.start_recorder("watch");
    run.restart_mark("watch")?;
    finish(run).await
}

/// `remove_component` removes a recorder; the rest continue.
async fn remove_component_case(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    let id = ComponentId::try_new(run.lab.id("kept")?)?;
    run.lab
        .core
        .remove_component(
            &id,
            ComponentRemoval {
                request_id: None,
                expected_revision: None,
            },
        )
        .await?;
    harness::settle(&run.lab.core).await?;
    run.model.spec.remove("kept");
    run.model.remove("kept");
    finish(run).await
}

/// Omitting the total and its recorder removes them from the running
/// instance with no directive, on a durable store too: each is deleted with
/// everything it holds, and the rest continue.
async fn removal_of_durable_data(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model.spec.remove("totals");
    run.model.spec.remove("sums");
    run.apply(Vec::new()).await?;
    run.model.remove("totals");
    run.model.remove("sums");
    finish(run).await
}

/// A rename with `id` keeps the component and its state: nothing restarts,
/// and steps during the rename reach every recorder once.
async fn rename_with_id(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    let id = run.lab.id("totals")?;
    run.model.spec.rename("totals", "tally", Some(id.clone()));
    run.model.rename("totals", "tally");
    let requested = run.during("rows", 10)?;
    run.apply(Vec::new()).await?;
    run.emit_requested("rows", requested).await?;
    anyhow::ensure!(run.lab.id("tally")? == id, "the renamed total has a new ID");
    run.check().await?;
    finish(run).await
}

/// A rename without `id` is a removal and an addition: the new total starts
/// from the source's starting state, under a new ID.
async fn rename_without_id(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    let id = run.lab.id("totals")?;
    run.model.spec.rename("totals", "tally", None);
    run.apply(Vec::new()).await?;
    anyhow::ensure!(run.lab.id("tally")? != id, "the total kept its ID");
    run.model.remove("totals");
    run.model.start_total("tally", false);
    let held = run.model.total_state("tally");
    run.converge("sums", held).await?;
    finish(run).await
}

/// The total's input moves to a new source: it is rebuilt from that
/// source's starting state.
async fn input_moves(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model.spec = run.model.spec.clone().source("more", 5, 6, 2);
    run.model
        .spec
        .totals
        .get_mut("totals")
        .expect("totals")
        .input = "more".into();
    run.model.start_source("more");
    let change = run.apply(Vec::new()).await?;
    ensure_plan(&change, "totals", "Recreate/Rebootstrap")?;
    run.rebuilt("totals").await?;
    run.emit("more", 15).await?;
    run.emit("more", 10).await?;
    finish(run).await
}

/// A new pipe on a recorder's input, with steps during the change.
async fn pipe_changes(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model.spec.recorders.get_mut("sums").expect("sums").pipe = Some(8);
    let requested = run.during("rows", 10)?;
    run.apply(Vec::new()).await?;
    run.emit_requested("rows", requested).await?;
    run.check().await?;
    finish(run).await
}

/// The instance is stopped, changed (recreations) and started again.
async fn stopped_instance_changes(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.lab.stop().await?;
    run.model.spec.totals.get_mut("totals").expect("totals").tag = "stopped".into();
    run.model
        .spec
        .filters
        .get_mut("evens")
        .expect("evens")
        .label = "Stopped".into();
    let change = run.apply(Vec::new()).await?;
    let rebuilds = store == Store::Memory;
    ensure_plan(
        &change,
        "totals",
        if rebuilds {
            "Recreate/Rebootstrap"
        } else {
            "Recreate/Preserve"
        },
    )?;
    run.lab.start().await?;
    if rebuilds {
        run.rebuilt("totals").await?;
    }
    finish(run).await
}

/// An in-place change of a component of a stopped instance.
async fn stopped_instance_in_place(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.lab.stop().await?;
    run.model
        .spec
        .totals
        .get_mut("totals")
        .expect("totals")
        .label = "Stopped".into();
    run.apply(Vec::new()).await?;
    run.lab.start().await?;
    finish(run).await
}

/// Two edits of the total on a stopped instance: the newer replaces the
/// update still waiting for the next start, so only the latest plan runs
/// when the instance starts (7.3).
async fn stopped_instance_edited_twice(store: Store, rebuild: bool) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.lab.stop().await?;
    let total = run.model.spec.totals.get_mut("totals").expect("totals");
    if rebuild {
        total.scale = 3;
    } else {
        total.label = "First".into();
    }
    let change = run.apply(Vec::new()).await?;
    ensure_plan(
        &change,
        "totals",
        if rebuild {
            "Recreate/Rebootstrap"
        } else {
            "InPlace/Preserve"
        },
    )?;
    run.model
        .spec
        .totals
        .get_mut("totals")
        .expect("totals")
        .label = "Second".into();
    let change = run.apply(Vec::new()).await?;
    ensure_plan(
        &change,
        "totals",
        if rebuild {
            "Recreate/Rebootstrap"
        } else {
            "InPlace/Preserve"
        },
    )?;
    run.lab.start().await?;
    if rebuild {
        run.rebuilt("totals").await?;
    }
    finish(run).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_adds_a_subscriber() -> anyhow::Result<()> {
    both("a_merge_adds_a_reader", merge_adds_a_reader).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_adds_a_total() -> anyhow::Result<()> {
    both("a_merge_adds_a_total", merge_adds_a_total).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_updates_an_entry() -> anyhow::Result<()> {
    both("a_merge_updates_an_entry", merge_updates_an_entry).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_partial_edit_adds_a_subscriber() -> anyhow::Result<()> {
    both("a_partial_edit_adds_a_reader", partial_edit_adds_a_reader).await
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_component_removes_a_reader() -> anyhow::Result<()> {
    both("remove_component_removes_a_reader", remove_component_case).await
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_durable_data_erases_it() -> anyhow::Result<()> {
    both("removing_durable_data_erases_it", removal_of_durable_data).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rename_with_id_keeps_the_state() -> anyhow::Result<()> {
    both("a_rename_with_id_keeps_the_state", rename_with_id).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rename_without_id_starts_anew() -> anyhow::Result<()> {
    both("a_rename_without_id_starts_anew", rename_without_id).await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_input_moves_to_another_source() -> anyhow::Result<()> {
    both("an_input_moves_to_another_source", input_moves).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pipe_changes() -> anyhow::Result<()> {
    both("a_pipe_changes", pipe_changes).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_instance_is_changed() -> anyhow::Result<()> {
    both("a_stopped_instance_is_changed", stopped_instance_changes).await
}

/// A durable graph on a redb configuration store is shut down and opened
/// again: it resumes where it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_durable_graph_resumes() -> anyhow::Result<()> {
    judge(
        "a_reopened_durable_graph_resumes",
        Some(Store::Durable),
        reopened().await,
    )
}

async fn reopened() -> anyhow::Result<()> {
    let spec = base(Store::Durable);
    let mut run = Run::seed(&spec, Configuration::Redb).await?;
    run.emit("rows", 20).await?;
    run.check().await?;
    run.lab.reopen(&spec).await?;
    run.emit("rows", 20).await?;
    run.check().await?;
    run.lab.core.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_update_is_superseded() -> anyhow::Result<()> {
    both("a_waiting_update_is_superseded", |store| {
        stopped_instance_edited_twice(store, false)
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_rebuild_is_superseded() -> anyhow::Result<()> {
    both("a_waiting_rebuild_is_superseded", |store| {
        stopped_instance_edited_twice(store, true)
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_in_place_change_on_a_stopped_instance() -> anyhow::Result<()> {
    both(
        "an_in_place_change_on_a_stopped_instance",
        stopped_instance_in_place,
    )
    .await
}

/// A delivery recorder (the host's delivery tracking, `handled`) on the
/// durable total receives every change once, through a restart of the
/// instance's configuration owner and a recreation of the recorder.
#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_recorder_receives_each_change_once() -> anyhow::Result<()> {
    judge(
        "a_delivery_recorder_receives_each_change_once",
        Some(Store::Durable),
        delivered().await,
    )
}

async fn delivered() -> anyhow::Result<()> {
    let spec = base(Store::Durable).delivery_recorder("tracked", "totals");
    let mut run = Run::seed(&spec, Configuration::for_spec(&spec)).await?;
    run.emit("rows", 20).await?;
    run.check().await?;
    run.model
        .spec
        .recorders
        .get_mut("tracked")
        .expect("tracked")
        .note = "noted".into();
    let change = run.apply(Vec::new()).await?;
    ensure_plan(&change, "tracked", "InPlace/Preserve")?;
    run.emit("rows", 10).await?;
    run.check().await?;
    run.apply(vec![Directive::Replace(vec!["tracked".into()])])
        .await?;
    finish(run).await
}

/// On a stopped durable instance (where its recovery domain may change),
/// a merge adds a recorder on the total and one on the source; after the
/// start the first receives what follows and the second the source's
/// journal from its start.
#[tokio::test(flavor = "multi_thread")]
async fn subscribers_are_added_to_a_stopped_durable_graph() -> anyhow::Result<()> {
    judge(
        "readers_are_added_to_a_stopped_durable_graph",
        Some(Store::Durable),
        subscribers_added_while_stopped().await,
    )
}

async fn subscribers_added_while_stopped() -> anyhow::Result<()> {
    let mut run = seeded(Store::Durable).await?;
    run.lab.stop().await?;
    run.model.spec = run
        .model
        .spec
        .clone()
        .recorder("late", "totals")
        .recorder("tail", "rows");
    run.merge(&["late", "tail"]).await?;
    run.lab.start().await?;
    run.model.attach_recorder("late");
    run.model.attach_recorder("tail");
    run.restart_mark("late")?;
    finish(run).await
}

/// On a stopped durable instance, the total moves to a new store: its
/// recovery domain changes, which a cleanly stopped producer with nothing
/// pending allows without `retire` (7.2); a clean stop is not an
/// interruption.
#[tokio::test(flavor = "multi_thread")]
async fn a_store_change_on_a_stopped_durable_graph() -> anyhow::Result<()> {
    let run = seeded(Store::Durable).await?;
    run.lab.stop().await?;
    let mut json = run.model.spec.to_json();
    json["stateStores"]["scratch"] =
        serde_json::json!({"kind": "drasi.state-store/rocksdb", "config": {"path": "scratch"}});
    json["continuousModels"]["totals"]["stateStore"] = serde_json::json!("scratch");
    let definition: drasi_lib::definition::GraphDefinition = serde_json::from_value(json)?;
    run.lab
        .apply(&definition, ApplyMode::Replace, Vec::new())
        .await?;
    run.lab.core.shutdown().await?;
    Ok(())
}

/// A total with `bootstrap: none` whose scale changes: a state change of a
/// component that takes no starting state is a reset (7.3, P12). It is built
/// as a new one is, its data erased: it starts empty, and reads a durable
/// source's journal from its start as a new subscriber does; its subscriber follows
/// it from there.
async fn total_reset(store: Store) -> anyhow::Result<()> {
    let mut spec = base(store);
    spec.totals.get_mut("totals").expect("totals").no_bootstrap = true;
    let mut run = Run::seed(&spec, Configuration::for_spec(&spec)).await?;
    run.emit("rows", 20).await?;
    run.check().await?;
    run.model
        .spec
        .totals
        .get_mut("totals")
        .expect("totals")
        .scale = 3;
    let change = run.apply(Vec::new()).await?;
    ensure_plan(&change, "totals", "Recreate/Reset")?;
    if run.model.journaled("rows") {
        // As a new subscriber of a durable source does, it reads the source's
        // journal from its start, and its subscriber receives what it makes.
        run.model.attach_total("totals");
    } else {
        run.rebuilt("totals").await?;
    }
    finish(run).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_total_without_a_starting_state_is_reset() -> anyhow::Result<()> {
    both("a_total_without_a_starting_state_is_reset", total_reset).await
}

/// On a running durable instance, the total moves to a memory store and
/// back. A component's store is part of its state fingerprint, so each move
/// is a state change (7.3): the total is built again over the new store and
/// rebuilds its state from its input, its subscriber following it, without
/// `retire`. (`retire` is still needed to remove a recovery domain that has
/// pending work, which no store change here does.)
#[tokio::test(flavor = "multi_thread")]
async fn a_running_total_moves_between_stores() -> anyhow::Result<()> {
    judge(
        "a_running_total_moves_between_stores",
        Some(Store::Durable),
        running_store_changes().await,
    )
}

async fn running_store_changes() -> anyhow::Result<()> {
    let mut run = seeded(Store::Durable).await?;
    for store in ["scratch", "main"] {
        let mut json = run.model.spec.to_json();
        json["stateStores"]["scratch"] = serde_json::json!({"kind": "drasi.state-store/memory"});
        json["continuousModels"]["totals"]["stateStore"] = serde_json::json!(store);
        let definition: drasi_lib::definition::GraphDefinition = serde_json::from_value(json)?;
        let change = run
            .lab
            .apply(&definition, ApplyMode::Replace, Vec::new())
            .await
            .map_err(|error| error.context(format!("moving the total to `{store}`")))?;
        let planned = plan(&change, "totals");
        anyhow::ensure!(
            matches!(
                planned.as_deref(),
                Some("Recreate/Rebootstrap" | "Recreate/Reset")
            ),
            "moving the total to `{store}` was planned {planned:?}"
        );
        run.rebuilt("totals").await?;
        run.emit("rows", 10).await?;
        run.check().await?;
    }
    finish(run).await
}
