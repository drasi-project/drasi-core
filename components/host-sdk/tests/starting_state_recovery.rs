// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A persistent query under `autoReset` whose first starting state failed
//! resets on its next start. A reaction that reads its current output at
//! each start, built new in this process, holds nothing of the query's
//! output yet, so it does not hold the reset back; it takes the reset
//! query's full starting state, then its changes. A refused connection
//! while reading the starting state is a retryable failure, which
//! reconciliation retries once the provider can answer. A reset that a
//! reader built in this process holds back rebuilds the reader; one that a
//! subscriber's own state holds back is refused, naming the subscriber.
//! `restart` brings up a failed or stopped query, and a change of only its
//! recovery policy keeps its state.

use std::{collections::BTreeSet, sync::Arc, time::Duration};

use anyhow::Context;
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::{ComponentLifecycle, ComponentName, FailureDisposition};
use drasi_lib::DrasiLib;
use drasi_test_components::{control, script};

const GRAPH: &str = r#"
version: 1
instance: {id: starting-state-recovery}
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: main}}
defaults:
  stateStore: {continuousModels: main}
sources:
  rows:
    kind: drasi.source/test-sequence
    bootstrap: {provider: rows-snapshot}
    config: {seed: 11, keys: 4, groups: 2, label: Row}
bootstrapProviders:
  rows-snapshot: {kind: drasi.bootstrap-provider/test-sequence}
continuousModels:
  current:
    kind: drasi.continuous-model/query
    inputs: [{from: rows, pipe: {kind: qos, capacity: 1000, stateStore: main}}]
    config:
      query: "MATCH (n:Row) RETURN n.key AS key, n.value AS value"
      recovery: autoReset
reactions:
  view:
    kind: drasi.reaction/test-results-view
    inputs: [current]
"#;

const WAIT: Duration = Duration::from_secs(20);

fn builder(directory: &std::path::Path) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
    builder_of(directory, GRAPH)
}

fn builder_of(
    directory: &std::path::Path,
    graph: &str,
) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
    let mut plugins = PluginRegistry::new();
    for definition in [
        drasi_test_components::plugin(),
        drasi_state_store_rocksdb::provider::plugin(),
        drasi_continuous_model_query::plugin(),
        drasi_reaction_sse::plugin(),
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(definition?)?)?;
    }
    let resources = HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(directory.join("storage"));
    Ok(DrasiLib::builder()
        .with_component_factories(plugins.factory_registry()?)
        .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_configuration_store(Arc::new(RedbConfigurationStore::new(
            directory.join("configuration.redb"),
            [9; 32],
        )?))
        .with_definition(GraphDefinition::from_yaml(graph)?))
}

fn id(core: &DrasiLib, name: &str) -> anyhow::Result<String> {
    Ok(core
        .component_by_name(&ComponentName::try_new(name)?)?
        .id()
        .to_string())
}

/// The rows the source's last step left, as the query returns them.
fn expected(source: &str) -> anyhow::Result<BTreeSet<(String, i64)>> {
    Ok(control::source(source)?
        .published()
        .rows
        .iter()
        .map(|(key, row)| (script::element_id(*key), row.value))
        .collect())
}

fn observed(core: &DrasiLib, name: &str) -> anyhow::Result<drasi_lib::graph::ObservedComponent> {
    Ok(core
        .component_by_name(&ComponentName::try_new(name)?)?
        .observed()?)
}

/// Waits until component `name` runs, and returns what was observed then.
async fn wait_running(
    core: &DrasiLib,
    name: &str,
) -> anyhow::Result<drasi_lib::graph::ObservedComponent> {
    let mut last = None;
    let ran = tokio::time::timeout(WAIT, async {
        loop {
            let current = observed(core, name)?;
            if current.lifecycle == ComponentLifecycle::Running {
                return Ok::<_, anyhow::Error>(current);
            }
            last = Some(current);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    ran.with_context(|| format!("{name} does not run: {last:?}"))?
}

fn held(rows: &[serde_json::Value]) -> BTreeSet<(String, i64)> {
    rows.iter()
        .filter_map(|row| Some((row["key"].as_str()?.to_owned(), row["value"].as_i64()?)))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_reader_does_not_hold_back_an_auto_reset_on_reopen() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = builder(directory.path())?.build().await?;
    let source = id(&core, "rows")?;
    let query = id(&core, "current")?;
    let view = id(&core, "view")?;
    // The provider's system refuses connections for the first starting
    // state, after the query has recorded that its initialization began.
    control::source(&source)?.refuse_snapshots(1);
    let _ = core.start().await;
    let failed = core
        .component_by_name(&ComponentName::try_new("current")?)?
        .observed()?;
    anyhow::ensure!(
        failed.failure.is_some(),
        "the first starting state must fail the query, got {failed:?}"
    );
    control::source(&source)?
        .emit(3, WAIT)
        .await
        .context("steps while the query is down")?;
    core.shutdown().await?;

    // The same configuration and state, the provider available again.
    let core = builder(directory.path())?.build().await?;
    core.start().await.context("the reopened instance starts")?;
    let started = core
        .component_by_name(&ComponentName::try_new("current")?)?
        .observed()?;
    assert_eq!(
        started.lifecycle,
        ComponentLifecycle::Running,
        "the query resets and runs: {started:?}"
    );
    let snapshot = expected(&source)?;
    let rows = control::results_view(&view)?
        .wait_rows(&query, |rows| held(rows) == snapshot, WAIT)
        .await
        .context("the reader takes the reset query's full starting state")?;
    assert_eq!(held(&rows), snapshot);
    control::source(&source)?.emit(2, WAIT).await?;
    let changed = expected(&source)?;
    control::results_view(&view)?
        .wait_rows(&query, |rows| held(rows) == changed, WAIT)
        .await
        .context("then the query's changes")?;
    core.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_starting_state_is_retried_until_the_provider_answers() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = builder(directory.path())?.build().await?;
    let source = id(&core, "rows")?;
    let query = id(&core, "current")?;
    let view = id(&core, "view")?;
    control::source(&source)?.refuse_snapshots(1);
    let started = std::time::Instant::now();
    let _ = core.start().await;
    let failed = observed(&core, "current")?;
    let failure = failed
        .failure
        .as_ref()
        .with_context(|| format!("the refused starting state fails the query: {failed:?}"))?;
    assert_eq!(
        failure.disposition,
        FailureDisposition::Retryable,
        "a refused connection is retryable: {failure:?}"
    );
    assert!(
        format!("{:#}", failure.cause).contains("the test refused the starting state"),
        "the original cause is kept: {failure:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the failure is reported promptly"
    );
    control::source(&source)?
        .emit(2, WAIT)
        .await
        .context("steps while the query is down")?;
    // The provider answers again; unchanged reconciliation retries the query.
    tokio::time::timeout(WAIT, async {
        loop {
            core.reconcile_desired_state().await?;
            if observed(&core, "current")?.lifecycle == ComponentLifecycle::Running {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("reconciliation retries the query until it runs")??;
    let snapshot = expected(&source)?;
    control::results_view(&view)?
        .wait_rows(&query, |rows| held(rows) == snapshot, WAIT)
        .await
        .context("the retried query's starting state reaches the reader")?;
    // Unchanged reconciliations of a converged graph change nothing.
    let generation = observed(&core, "current")?.generation;
    let (first, second, third) = tokio::join!(
        core.reconcile_desired_state(),
        core.reconcile_desired_state(),
        core.reconcile_desired_state()
    );
    first?;
    second?;
    third?;
    let after = observed(&core, "current")?;
    assert_eq!(
        (after.generation, after.lifecycle),
        (generation, ComponentLifecycle::Running),
        "no generation churn"
    );
    core.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_starting_state_failure_is_not_retried() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = builder(directory.path())?.build().await?;
    let source = id(&core, "rows")?;
    control::source(&source)?.deny_snapshots(1);
    let _ = core.start().await;
    let failed = observed(&core, "current")?;
    let failure = failed
        .failure
        .clone()
        .with_context(|| format!("the denied starting state fails the query: {failed:?}"))?;
    assert_eq!(failure.disposition, FailureDisposition::Terminal);
    for _ in 0..3 {
        core.reconcile_desired_state().await?;
    }
    let after = observed(&core, "current")?;
    assert_eq!(
        (
            after.generation,
            after.failure.map(|failure| failure.disposition)
        ),
        (failed.generation, Some(FailureDisposition::Terminal)),
        "reconciliation does not retry a terminal failure"
    );
    core.shutdown().await?;
    Ok(())
}

/// Applies the unchanged definition with a `restart` of the query, then
/// reconciles, as a host's explicit operation does.
async fn restart_query(core: &DrasiLib) -> anyhow::Result<()> {
    let revision = core.desired_configuration()?.revision;
    core.apply_definition(
        &GraphDefinition::from_yaml(GRAPH)?,
        drasi_lib::management::ApplyOptions {
            mode: drasi_lib::management::ApplyMode::Replace,
            expected_revision: Some(revision),
            directives: vec![drasi_contracts::configuration_change::Directive::Restart(
                vec!["current".into()],
            )],
            ..Default::default()
        },
    )
    .await?;
    core.reconcile_desired_state().await?;
    anyhow::ensure!(
        core.desired_configuration()?.pending_directives.is_empty(),
        "the restart completed"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_brings_up_a_failed_or_stopped_component() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = builder(directory.path())?.build().await?;
    let source = id(&core, "rows")?;
    let query = id(&core, "current")?;
    let view = id(&core, "view")?;
    control::source(&source)?.deny_snapshots(1);
    let _ = core.start().await;
    let failed = observed(&core, "current")?;
    assert_eq!(
        failed.failure.as_ref().map(|failure| failure.disposition),
        Some(FailureDisposition::Terminal)
    );
    // A terminal failure leaves the object unusable: the restart rebuilds
    // it, with its stored state, and starts it.
    restart_query(&core).await?;
    let restarted = wait_running(&core, "current").await?;
    assert!(restarted.generation > failed.generation);
    let snapshot = expected(&source)?;
    control::results_view(&view)?
        .wait_rows(&query, |rows| held(rows) == snapshot, WAIT)
        .await?;
    // An explicitly stopped component starts again.
    core.stop_continuous_model_by_name(&ComponentName::try_new("current")?)
        .await?;
    assert_eq!(
        observed(&core, "current")?.lifecycle,
        ComponentLifecycle::Stopped
    );
    restart_query(&core).await?;
    wait_running(&core, "current").await?;
    core.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_only_the_recovery_policy_of_a_running_query_keeps_its_state() -> anyhow::Result<()>
{
    let strict = GRAPH.replace("      recovery: autoReset\n", "");
    let directory = tempfile::tempdir()?;
    let core = builder_of(directory.path(), &strict)?.build().await?;
    let source = id(&core, "rows")?;
    let query = id(&core, "current")?;
    let view = id(&core, "view")?;
    core.start().await?;
    control::source(&source)?.emit(3, WAIT).await?;
    let before = expected(&source)?;
    control::results_view(&view)?
        .wait_rows(&query, |rows| held(rows) == before, WAIT)
        .await?;
    let revision = core.desired_configuration()?.revision;
    let applied = core
        .apply_definition(
            &GraphDefinition::from_yaml(GRAPH)?,
            drasi_lib::management::ApplyOptions {
                mode: drasi_lib::management::ApplyMode::Replace,
                expected_revision: Some(revision),
                ..Default::default()
            },
        )
        .await
        .context("a runtime-only change of a running query is accepted")?;
    assert!(applied.receipt.revision > revision);
    core.reconcile_desired_state().await?;
    wait_running(&core, "current").await?;
    control::source(&source)?.emit(2, WAIT).await?;
    let after = expected(&source)?;
    control::results_view(&view)?
        .wait_rows(&query, |rows| held(rows) == after, WAIT)
        .await
        .context("the query keeps its state and goes on")?;
    core.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_the_store_of_a_running_query_names_what_it_needs() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = builder(directory.path())?.build().await?;
    core.start().await?;
    let moved = GRAPH.replace("config: {path: main}", "config: {path: elsewhere}");
    let revision = core.desired_configuration()?.revision;
    let error = core
        .apply_definition(
            &GraphDefinition::from_yaml(&moved)?,
            drasi_lib::management::ApplyOptions {
                mode: drasi_lib::management::ApplyMode::Replace,
                expected_revision: Some(revision),
                ..Default::default()
            },
        )
        .await
        .expect_err("changing a store that holds retained state needs a verified drain");
    let message = format!("{error:#}");
    assert!(
        message.contains("the instance is running")
            && message.contains("state-store/main")
            && message.contains("`retire`"),
        "the refusal names the failed precondition: {message}"
    );
    assert_eq!(core.desired_configuration()?.revision, revision);
    core.shutdown().await?;
    Ok(())
}

/// Quiesces and stops the instance, applies `definition`, and starts it
/// again: the documented procedure for a protected change.
async fn drain_and_apply(core: &DrasiLib, definition: &str) -> anyhow::Result<()> {
    let control = core.graph_control()?;
    control
        .quiesce_components(
            control.desired_snapshot().revision,
            drasi_lib::graph::GraphSelection::All,
        )
        .await?;
    core.stop().await?;
    let revision = core.desired_configuration()?.revision;
    core.apply_definition(
        &GraphDefinition::from_yaml(definition)?,
        drasi_lib::management::ApplyOptions {
            mode: drasi_lib::management::ApplyMode::Replace,
            expected_revision: Some(revision),
            ..Default::default()
        },
    )
    .await?;
    assert!(core.desired_configuration()?.revision > revision);
    core.start().await?;
    Ok(())
}

/// Runs `graph`, emits, drains and moves the store every component keeps its
/// state in, then emits again: the new changes reach the reaction, and the
/// source keeps running.
async fn changes_flow_after_moving_the_store(graph: &str) -> anyhow::Result<()> {
    changes_flow_after_moving(graph, "config: {path: main}", "config: {path: elsewhere}").await
}

/// [`changes_flow_after_moving_the_store`] for the store `from` names, moved
/// to `to`: the query holds every row after the move.
async fn changes_flow_after_moving(graph: &str, from: &str, to: &str) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = builder_of(directory.path(), graph)?.build().await?;
    let source = id(&core, "rows")?;
    let query = id(&core, "current")?;
    let view = id(&core, "view")?;
    core.start().await?;
    control::source(&source)?.emit(2, WAIT).await?;
    let before = expected(&source)?;
    control::results_view(&view)?
        .wait_rows(&query, |rows| held(rows) == before, WAIT)
        .await?;
    drain_and_apply(&core, &graph.replace(from, to)).await?;
    wait_running(&core, "current").await?;
    control::source(&source)?
        .emit(2, WAIT)
        .await
        .with_context(|| format!("the source after the move: {:?}", observed(&core, "rows")))?;
    let after = expected(&source)?;
    assert_ne!(after, before, "the source moved on");
    control::results_view(&view)?
        .wait_rows(&query, |rows| held(rows) == after, WAIT)
        .await
        .with_context(|| {
            format!(
                "changes after the drained move reach the reaction: {:?}",
                observed(&core, "current")
            )
        })?;
    core.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_flow_after_a_drained_store_move() -> anyhow::Result<()> {
    changes_flow_after_moving_the_store(GRAPH).await
}

/// The source admits its changes into a journal on the moved store: its
/// output numbering starts again with that journal, not below the floor of
/// the source the drain retired.
#[tokio::test(flavor = "multi_thread")]
async fn an_admitting_source_numbers_its_output_again_after_a_drained_store_move(
) -> anyhow::Result<()> {
    let graph = GRAPH
        .replace("stateStore: {continuousModels: main}", "stateStore: main")
        .replace(
            "    config: {seed: 11, keys: 4, groups: 2, label: Row}\n",
            "    admission: {stateStore: main}\n    config: {seed: 11, keys: 4, groups: 2, label: Row}\n",
        )
        .replace(
            "    inputs: [{from: rows, pipe: {kind: qos, capacity: 1000, stateStore: main}}]\n",
            "    inputs: [rows]\n",
        );
    changes_flow_after_moving_the_store(&graph).await
}

/// The default store is a second store: it keeps what the components on it
/// own (the source's progress, the reaction's), while the query keeps its
/// state, and the pipe its journal, on `main`. Moving `main` drains its
/// domain, which also reaches the second store.
#[tokio::test(flavor = "multi_thread")]
async fn a_drained_store_move_covers_a_second_default_store() -> anyhow::Result<()> {
    let graph = GRAPH
        .replace(
            "  main: {kind: drasi.state-store/rocksdb, config: {path: main}}\n",
            "  main: {kind: drasi.state-store/rocksdb, config: {path: main}}\n  other: {kind: drasi.state-store/rocksdb, config: {path: other}}\n",
        )
        .replace("stateStore: {continuousModels: main}", "stateStore: other")
        .replace(
            "    kind: drasi.continuous-model/query\n",
            "    kind: drasi.continuous-model/query\n    stateStore: main\n",
        );
    changes_flow_after_moving_the_store(&graph).await
}

/// A reaction that reads the query's output as snapshots has an
/// output-snapshot policy in the drained domain, which holds no state.
#[tokio::test(flavor = "multi_thread")]
async fn a_drained_store_move_covers_an_output_snapshot_policy() -> anyhow::Result<()> {
    let graph = format!(
        "{GRAPH}  notify:\n    kind: drasi.reaction/sse\n    inputs: [current]\n    snapshots: {{}}\n    config: {{port: 0}}\n"
    );
    changes_flow_after_moving_the_store(&graph).await
}

/// Only the query's own store moves: the source's admission journal stays
/// on the default store. The rebuilt query, which takes no starting state,
/// reads the journal from its retained start, as a new subscriber does,
/// rather than on from the replaced query's position.
#[tokio::test(flavor = "multi_thread")]
async fn a_query_whose_own_store_moved_reads_its_source_journal_again() -> anyhow::Result<()> {
    let graph = GRAPH
        .replace(
            "  main: {kind: drasi.state-store/rocksdb, config: {path: main}}\n",
            "  main: {kind: drasi.state-store/rocksdb, config: {path: main}}\n  items: {kind: drasi.state-store/rocksdb, config: {path: items-a}}\n",
        )
        .replace("stateStore: {continuousModels: main}", "stateStore: main")
        .replace(
            "    bootstrap: {provider: rows-snapshot}\n    config: {seed: 11, keys: 4, groups: 2, label: Row}\n",
            "    admission: {stateStore: main}\n    config: {seed: 11, keys: 4, groups: 2, label: Row}\n",
        )
        .replace(
            "bootstrapProviders:\n  rows-snapshot: {kind: drasi.bootstrap-provider/test-sequence}\n",
            "",
        )
        .replace(
            "    inputs: [{from: rows, pipe: {kind: qos, capacity: 1000, stateStore: main}}]\n",
            "    inputs: [rows]\n    bootstrap: none\n    stateStore: items\n",
        )
        .replace("      recovery: autoReset\n", "");
    changes_flow_after_moving(&graph, "config: {path: items-a}", "config: {path: items-b}").await
}

/// The volatile graph: the query keeps its state in memory and reads the
/// source through a bounded pipe, which keeps nothing while it is stopped.
fn volatile_graph() -> String {
    GRAPH
        .replace("defaults:\n  stateStore: {continuousModels: main}\n", "")
        .replace(
            "    inputs: [{from: rows, pipe: {kind: qos, capacity: 1000, stateStore: main}}]\n",
            "    inputs: [rows]\n",
        )
}

/// Stops the query, lets the source move on, and starts it again: its input
/// lost what it missed, so it resets and takes a new starting state.
async fn restart_after_lost_input(core: &DrasiLib, source: &str) -> anyhow::Result<()> {
    let name = ComponentName::try_new("current")?;
    core.stop_continuous_model_by_name(&name).await?;
    control::source(source)?.emit(3, WAIT).await?;
    let _ = core.start_continuous_model_by_name(&name).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_held_back_by_its_reader_rebuilds_the_reader() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = builder_of(directory.path(), &volatile_graph())?
        .build()
        .await?;
    let source = id(&core, "rows")?;
    let query = id(&core, "current")?;
    let view = id(&core, "view")?;
    core.start().await?;
    control::source(&source)?.emit(2, WAIT).await?;
    let before = expected(&source)?;
    control::results_view(&view)?
        .wait_rows(&query, |rows| held(rows) == before, WAIT)
        .await?;
    let reader = observed(&core, "view")?.generation;
    restart_after_lost_input(&core, &source).await?;
    let held_back = observed(&core, "current")?;
    let failure = held_back
        .failure
        .as_ref()
        .with_context(|| format!("the reset waits for its reader: {held_back:?}"))?;
    assert_eq!(failure.disposition, FailureDisposition::Retryable);
    assert!(
        format!("{:#}", failure.cause).contains("is rebuilt to read the new starting state"),
        "{failure:?}"
    );
    // Unchanged reconciliation rebuilds the reader and retries the query.
    tokio::time::timeout(WAIT, async {
        loop {
            core.reconcile_desired_state().await?;
            if observed(&core, "current")?.lifecycle == ComponentLifecycle::Running
                && observed(&core, "view")?.lifecycle == ComponentLifecycle::Running
            {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("the reader is rebuilt and the query resets")??;
    assert!(observed(&core, "view")?.generation > reader);
    let after = expected(&source)?;
    control::results_view(&view)?
        .wait_rows(&query, |rows| held(rows) == after, WAIT)
        .await
        .context("the rebuilt reader holds the reset query's full state")?;
    core.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_held_back_by_a_subscribers_state_is_a_typed_refusal() -> anyhow::Result<()> {
    let graph = volatile_graph().replace(
        "reactions:\n",
        "  totals:\n    kind: drasi.continuous-model/query\n    inputs: [current]\n    config:\n      query: \"MATCH (n) RETURN count(n) AS rows\"\n      recovery: autoReset\nreactions:\n",
    );
    let directory = tempfile::tempdir()?;
    let core = builder_of(directory.path(), &graph)?.build().await?;
    let source = id(&core, "rows")?;
    let totals = id(&core, "totals")?;
    core.start().await?;
    control::source(&source)?.emit(2, WAIT).await?;
    tokio::time::timeout(WAIT, async {
        while observed(&core, "totals")?.lifecycle != ComponentLifecycle::Running {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    restart_after_lost_input(&core, &source).await?;
    let held_back = observed(&core, "current")?;
    let failure = held_back
        .failure
        .clone()
        .with_context(|| format!("the subscriber's state holds the reset back: {held_back:?}"))?;
    assert_eq!(
        failure.disposition,
        FailureDisposition::Terminal,
        "{failure:?}"
    );
    let cause = format!("{:#}", failure.cause);
    assert!(
        cause.contains(&totals) && cause.contains("rebuild or remove"),
        "the refusal names the subscriber and what to do: {cause}"
    );
    for _ in 0..3 {
        core.reconcile_desired_state().await?;
    }
    let after = observed(&core, "current")?;
    assert_eq!(
        (
            after.generation,
            after.failure.map(|failure| failure.disposition)
        ),
        (held_back.generation, Some(FailureDisposition::Terminal)),
        "a refusal reconciliation cannot resolve is not retried"
    );
    core.shutdown().await?;
    Ok(())
}
