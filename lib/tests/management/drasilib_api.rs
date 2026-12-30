// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib's change API, as a host uses it: the examples of the API
//! design (`research_notes/DrasiLib API/api-design-after-unit-rules.md`,
//! section 1) and one test for each shortcut (its section 3.2), through the
//! public API only. The Continuous Query examples run the query plugin over
//! an application source; the others run the scripted components
//! ([`crate::support::scripted`]).
//!
//! The running example is the source `orders`, the Continuous Query
//! `big-orders` reading it and the reaction `email` reading the query.

use std::time::Duration;

use anyhow::Context as _;
use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::{self, on_change, ApplicationInput, PropertyMapBuilder, RowChange};
use drasi_lib::definition::{ExportOptions, GraphDefinition, GraphDefinitionExt, RoleSection};
use drasi_lib::graph::LifecycleState;
use drasi_lib::management::{ApplyOutcome, Request};
use drasi_lib::status::{Cause, ChangeEnd, ChangeStatus, Fix, Problem, Started};
use drasi_lib::{DrasiError, DrasiLib, Entry, PluginSet as _, Query};
use futures::StreamExt as _;
use tokio::sync::mpsc;

use crate::support::scripted::{
    Hook, Outcome, Script, UpdateAnswer, KEEPER, MODEL, REACTION, SECRETS_REACTION,
    SECRET_REACTION, SIGNED_REACTION, SOURCE,
};

const BIG_ORDERS: &str = "MATCH (o:Order) WHERE o.total > 1000 RETURN o.id AS id, o.total AS total";
const BIGGER_ORDERS: &str =
    "MATCH (o:Order) WHERE o.total > 5000 RETURN o.id AS id, o.total AS total";
const WAIT: Duration = Duration::from_secs(30);

#[derive(serde::Deserialize, Debug, Clone, PartialEq)]
struct BigOrder {
    id: String,
    total: f64,
}

/// The query plugin, linked statically, as a host registers it.
fn plugins() -> anyhow::Result<PluginRegistry> {
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(PluginLibrary::from_definition(
        drasi_continuous_model_query::plugin()?,
    )?)?;
    Ok(plugins)
}

async fn insert_order(orders: &ApplicationInput, id: &str, total: i64) -> anyhow::Result<()> {
    orders
        .send_node_insert(
            id.to_owned(),
            vec!["Order"],
            PropertyMapBuilder::new()
                .with_string("id", id)
                .with_integer("total", total)
                .build(),
        )
        .await?;
    Ok(())
}

/// The scripted running example as a definition.
fn scripted(email: bool) -> GraphDefinition {
    let mut yaml = format!(
        "version: 1\nsources:\n  orders:\n    kind: {SOURCE}\ncontinuousModels:\n  big-orders:\n    kind: {MODEL}\n    bootstrap: none\n    inputs: [orders]\n"
    );
    if email {
        yaml.push_str(&format!(
            "reactions:\n  email:\n    kind: {REACTION}\n    inputs: [big-orders]\n"
        ));
    }
    GraphDefinition::from_yaml(&yaml).expect("a definition")
}

async fn scripted_running(script: &Script) -> anyhow::Result<DrasiLib> {
    let lib = script.builder(&scripted(true).to_yaml()).build().await?;
    lib.start().await?;
    let revision = lib.configuration()?.revision;
    tokio::time::timeout(WAIT, lib.settled(revision)).await??;
    Ok(lib)
}

async fn exported(lib: &DrasiLib) -> anyhow::Result<GraphDefinition> {
    Ok(lib.export_definition(ExportOptions::default()).await?)
}

// ---------------------------------------------------------------------
// Section 1: the examples.
// ---------------------------------------------------------------------

/// (a) The smallest useful program: a source, a Continuous Query written
/// with `Query::cypher` and a reaction that the program handles with
/// `application::on_change`, each named once.
#[tokio::test]
async fn a_the_smallest_useful_program() -> anyhow::Result<()> {
    let plugins = plugins()?;
    let (orders, input) = application::input(64);
    let (sent, mut emails) = mpsc::unbounded_channel();
    let lib = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_source("orders", orders)
        .with_continuous_model("big-orders", Query::cypher(BIG_ORDERS).input("orders"))
        .with_reaction(
            "email",
            on_change(move |change: RowChange<BigOrder>| {
                let sent = sent.clone();
                async move {
                    if let RowChange::Added(order) = change {
                        let _ = sent.send((order.id, order.total));
                    }
                    Ok(())
                }
            })
            .input("big-orders"),
        )
        .build()
        .await?;
    lib.start().await?;
    let revision = lib.configuration()?.revision;
    tokio::time::timeout(WAIT, lib.settled(revision)).await??;

    insert_order(&input, "o1", 1500).await?;
    insert_order(&input, "o2", 20).await?;
    let email = tokio::time::timeout(WAIT, emails.recv())
        .await?
        .context("the reaction closed")?;
    assert_eq!(email, ("o1".to_owned(), 1500.0));
    lib.shutdown().await.result?;
    Ok(())
}

/// (b) Add a Continuous Query to a running instance and read its results
/// through a results view: the rows now, then each change.
#[tokio::test]
async fn b_add_a_continuous_query_and_read_its_results() -> anyhow::Result<()> {
    let plugins = plugins()?;
    let (orders, input) = application::input(64);
    let lib = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_source("orders", orders)
        .build()
        .await?;
    lib.start().await?;

    lib.add_continuous_model(
        "big-orders",
        Query::cypher(BIG_ORDERS)
            .input("orders")
            .state_store("memory"),
    )
    .await?;

    let view = lib
        .add_results_view("big-orders-view", ["big-orders"])
        .await?;

    // The rows now: the view waits until its reaction has its starting state.
    let orders: Vec<BigOrder> = tokio::time::timeout(WAIT, view.rows()).await??;
    assert!(orders.is_empty(), "{orders:?}");

    // Each change after that.
    let mut changes = view.changes::<BigOrder>();
    insert_order(&input, "o1", 1500).await?;
    let change = tokio::time::timeout(WAIT, changes.next())
        .await?
        .context("the view closed")??;
    assert_eq!(
        change,
        RowChange::Added(BigOrder {
            id: "o1".into(),
            total: 1500.0
        })
    );
    let rows: Vec<BigOrder> = view.rows().await?;
    assert_eq!(rows.len(), 1);

    // To stop reading, the program removes the view.
    let removed = lib.remove_component("big-orders-view").await?;
    tokio::time::timeout(WAIT, lib.settled(removed.revision())).await??;
    assert!(matches!(
        lib.component("big-orders-view").await,
        Err(DrasiError::NotFound { .. })
    ));
    lib.shutdown().await.result?;
    Ok(())
}

/// (c) Change a query's text: read the entry, edit it, send it back at the
/// revision it was read, then wait for the change to settle.
#[tokio::test]
async fn c_change_a_querys_text() -> anyhow::Result<()> {
    let plugins = plugins()?;
    let (orders, _input) = application::input(64);
    let lib = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_source("orders", orders)
        .with_continuous_model("big-orders", Query::cypher(BIG_ORDERS).input("orders"))
        .build()
        .await?;
    lib.start().await?;

    let outcome = lib
        .update_component("big-orders", |entry| entry.setting("query", BIGGER_ORDERS))
        .await?;

    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision())).await??;
    match settled.ended {
        ChangeEnd::Applied => {}
        other => anyhow::bail!("the change ended as {other:?}"),
    }
    assert!(
        settled.needs_fixing.is_empty(),
        "{:?}",
        settled.needs_fixing
    );
    let definition = exported(&lib).await?;
    let entry = definition
        .section(RoleSection::ContinuousModels)
        .get("big-orders")
        .context("big-orders")?;
    assert_eq!(
        entry.config.as_ref().and_then(|config| config.get("query")),
        Some(&serde_json::json!(BIGGER_ORDERS))
    );
    lib.shutdown().await.result?;
    Ok(())
}

/// (d), best effort: apply a definition read from YAML; a refused one names
/// every fault at its place, an accepted one settles.
#[tokio::test]
async fn d_apply_a_definition_from_yaml() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = script
        .builder(&format!(
            "version: 1\nsources:\n  orders:\n    kind: {SOURCE}\n"
        ))
        .build()
        .await?;
    lib.start().await?;

    let wrong = GraphDefinition::from_yaml(&format!(
        "version: 1\nsources:\n  orders:\n    kind: {SOURCE}\nreactions:\n  email:\n    kind: drasi.reaction/missing\n    inputs: [orders]\n"
    ))?;
    match lib.apply(wrong).await {
        Err(DrasiError::Refused(faults)) => {
            assert!(!faults.issues.is_empty());
            for fault in &faults.issues {
                assert!(
                    fault.location.starts_with("reactions.email"),
                    "{}: {}",
                    fault.location,
                    fault.message
                );
            }
        }
        other => anyhow::bail!("expected a refusal, got {other:?}"),
    }

    let definition = GraphDefinition::from_yaml(&scripted(true).to_yaml())?;
    let outcome = lib.apply(definition).await?;
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision())).await??;
    assert_eq!(settled.ended, ChangeEnd::Applied);
    assert!(
        settled.needs_fixing.is_empty(),
        "{:?}",
        settled.needs_fixing
    );
    assert_eq!(lib.status().await?.change, ChangeStatus::Settled);
    lib.shutdown().await.result?;
    Ok(())
}

/// (e) Validate a definition and print what is wrong; preview what a
/// request would do.
#[tokio::test]
async fn e_preview_or_validate_a_definition() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_running(&script).await?;

    let wrong = GraphDefinition::from_yaml(&format!(
        "version: 1\nsources:\n  orders:\n    kind: {SOURCE}\nreactions:\n  email:\n    kind: drasi.reaction/missing\n    inputs: [orders]\n"
    ))?;
    let report = lib.validate(&wrong).await?;
    assert!(!report.is_clean());
    assert!(report
        .faults
        .iter()
        .all(|fault| fault.location.starts_with("reactions.email")));

    let report = lib.validate(&scripted(false)).await?;
    assert!(report.is_clean(), "{:?}", report.faults);

    let before = lib.configuration()?.revision;
    let preview = lib.preview(scripted(false)).await?;
    assert!(
        !preview.change.operations.is_empty(),
        "{:?}",
        preview.change
    );
    assert_eq!(
        lib.configuration()?.revision,
        before,
        "a preview stores nothing"
    );
    lib.shutdown().await.result?;
    Ok(())
}

/// (f) Ask a broken instance what needs fixing. `orders` cannot be
/// built, so `big-orders` and `email` cannot connect and wait for it: the
/// cause at `orders` holds back all three (the model's `heldBack` has the
/// component itself).
#[tokio::test]
async fn f_ask_a_broken_instance_what_needs_fixing() -> anyhow::Result<()> {
    let script = Script::default();
    script.next("orders", Hook::Build, Outcome::FailTerminal);
    let lib = script.builder(&scripted(true).to_yaml()).build().await?;
    let _ = lib.start().await;
    let revision = lib.configuration()?.revision;
    let settled = tokio::time::timeout(WAIT, lib.settled(revision)).await??;

    assert!(!settled.needs_fixing.is_empty());
    let causes = lib.needs_fixing().await?;
    let cause = causes
        .iter()
        .find(|cause| cause.component == "orders")
        .with_context(|| format!("orders needs fixing: {causes:?}"))?;
    assert!(
        matches!(cause.problem, Problem::CreationFailed { .. }),
        "{cause}"
    );
    assert_eq!(cause.fix, Fix::Retry);
    // Each component that is not active waits for the one it reads.
    let mut held = vec!["big-orders".to_owned()];
    if !lib.component("email").await?.state.is_active() {
        held.push("email".to_owned());
    }
    held.push("orders".to_owned());
    assert_eq!(cause.holds_back, held);
    // The design prints each cause; the test writes the same lines.
    let mut report = String::new();
    for cause in &causes {
        report.push_str(&format!("{}: {}\n", cause.component, cause.problem));
        report.push_str(&format!("  holds back: {:?}\n", cause.holds_back));
        report.push_str(&format!("  fix: {}\n", cause.fix));
    }
    assert!(report.starts_with("orders: "), "{report}");
    lib.shutdown().await.result?;
    Ok(())
}

/// (f) A component that fails while its readers run holds back only
/// itself: a reader that is active does not wait (the model's `waitsFor`).
#[tokio::test]
async fn f_a_failure_under_running_readers_holds_back_only_itself() -> anyhow::Result<()> {
    let script = Script::default();
    script.next("orders", Hook::Start, Outcome::FailTerminal);
    let lib = script.builder(&scripted(true).to_yaml()).build().await?;
    let _ = lib.start().await;
    let revision = lib.configuration()?.revision;
    let settled = tokio::time::timeout(WAIT, lib.settled(revision)).await??;
    let cause = settled
        .needs_fixing
        .iter()
        .find(|cause| cause.component == "orders")
        .with_context(|| format!("orders needs fixing: {:?}", settled.needs_fixing))?;
    assert!(matches!(cause.problem, Problem::Failed { .. }), "{cause}");
    assert_eq!(cause.holds_back, ["orders"]);

    lib.retry_component("orders").await?;
    let revision = lib.configuration()?.revision;
    let settled = tokio::time::timeout(WAIT, lib.settled(revision)).await??;
    assert!(
        settled.needs_fixing.is_empty(),
        "{:?}",
        settled.needs_fixing
    );
    lib.shutdown().await.result?;
    Ok(())
}

/// (f), the second cause of the design's example: `big-orders` refused
/// its update. Its cause holds back `email` while `email` is not active.
#[tokio::test]
async fn f_a_refused_update_holds_back_its_readers() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_running(&script).await?;
    script.update("big-orders", UpdateAnswer::Refuse);
    let outcome = lib
        .update_component("big-orders", |entry| entry.setting("setting", 2))
        .await?;
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision())).await??;
    let cause = settled
        .needs_fixing
        .iter()
        .find(|cause| cause.component == "big-orders")
        .with_context(|| format!("big-orders needs fixing: {:?}", settled.needs_fixing))?;
    assert!(
        matches!(cause.problem, Problem::UpdateRefused { .. }),
        "{cause}"
    );
    assert_eq!(cause.fix, Fix::ChangeDefinition);
    let mut held = vec!["big-orders".to_owned()];
    if !lib.component("email").await?.state.is_active() {
        held.push("email".to_owned());
    }
    assert_eq!(cause.holds_back, held);
    lib.shutdown().await.result?;
    Ok(())
}

/// (h) Take a snapshot and apply it again.
#[tokio::test]
async fn h_take_a_snapshot_and_apply_it_again() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_running(&script).await?;

    let saved = lib.save_snapshot("before-sale").await?;
    let summaries = lib.snapshots().await?;
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].name, "before-sale");
    assert_eq!(summaries[0].revision, saved.revision);

    let yaml = lib
        .export_snapshot("before-sale", ExportOptions::default())
        .await?
        .to_yaml();
    assert!(yaml.contains("email"), "{yaml}");

    let removed = lib.remove_component("email").await?;
    tokio::time::timeout(WAIT, lib.settled(removed.revision())).await??;
    assert!(lib.component("email").await.is_err());

    let outcome = lib.apply_snapshot("before-sale").await?;
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision())).await??;
    assert_eq!(settled.ended, ChangeEnd::Applied);
    assert!(lib.component("email").await.is_ok());

    lib.delete_snapshot("before-sale").await?;
    assert!(lib.snapshots().await?.is_empty());
    assert!(matches!(
        lib.delete_snapshot("before-sale").await,
        Err(DrasiError::NotFound { .. })
    ));
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// Section 3.2: each shortcut sends its partial definition, and is refused
// as the table says.
// ---------------------------------------------------------------------

#[tokio::test]
async fn add_source_sends_one_sources_entry_and_is_refused_for_a_taken_name() -> anyhow::Result<()>
{
    let script = Script::default();
    let lib = scripted_running(&script).await?;
    lib.add_source("returns", Entry::kind(SOURCE)).await?;
    assert!(exported(&lib)
        .await?
        .section(RoleSection::Sources)
        .contains_key("returns"));
    // Taken in another section.
    match lib.add_source("big-orders", Entry::kind(SOURCE)).await {
        Err(DrasiError::NameTaken { name }) => assert_eq!(name, "big-orders"),
        other => anyhow::bail!("expected NameTaken, got {other:?}"),
    }
    lib.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn add_continuous_model_sends_one_entry_and_is_refused_for_a_taken_name() -> anyhow::Result<()>
{
    let script = Script::default();
    let lib = scripted_running(&script).await?;
    lib.add_continuous_model("audit-model", Entry::kind(MODEL).input("orders"))
        .await?;
    assert!(exported(&lib)
        .await?
        .section(RoleSection::ContinuousModels)
        .contains_key("audit-model"));
    match lib.add_continuous_model("orders", Entry::kind(MODEL)).await {
        Err(DrasiError::NameTaken { name }) => assert_eq!(name, "orders"),
        other => anyhow::bail!("expected NameTaken, got {other:?}"),
    }
    lib.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn add_reaction_sends_one_entry_and_is_refused_for_a_taken_name() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_running(&script).await?;
    lib.add_reaction("audit", Entry::kind(REACTION).input("big-orders"))
        .expected_revision(lib.configuration()?.revision)
        .request_id("r-42")
        .await?;
    assert!(exported(&lib)
        .await?
        .section(RoleSection::Reactions)
        .contains_key("audit"));
    assert!(lib.receipt("r-42").await?.is_some());
    match lib.add_reaction("email", Entry::kind(REACTION)).await {
        Err(DrasiError::NameTaken { name }) => assert_eq!(name, "email"),
        other => anyhow::bail!("expected NameTaken, got {other:?}"),
    }
    lib.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn add_results_view_sends_an_application_reaction_and_is_refused_for_a_taken_name(
) -> anyhow::Result<()> {
    let plugins = plugins()?;
    let (orders, _input) = application::input(64);
    let lib = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_source("orders", orders)
        .with_continuous_model("big-orders", Query::cypher(BIG_ORDERS).input("orders"))
        .build()
        .await?;
    lib.start().await?;
    lib.add_results_view("big-orders-view", ["big-orders"])
        .await?;
    let definition = exported(&lib).await?;
    let entry = definition
        .section(RoleSection::Reactions)
        .get("big-orders-view")
        .context("the view's entry")?;
    assert_eq!(entry.kind, "drasi.reaction/application");
    assert_eq!(
        entry.completion,
        Some(drasi_lib::definition::Completion::Handled)
    );
    match lib.add_results_view("orders", ["big-orders"]).await {
        Err(DrasiError::NameTaken { name }) => assert_eq!(name, "orders"),
        other => anyhow::bail!("expected NameTaken, got {other:?}"),
    }
    lib.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn update_component_sends_one_entry_at_the_revision_it_read() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_running(&script).await?;
    let outcome = lib
        .update_component("email", |entry| entry.setting("setting", 7))
        .await?;
    tokio::time::timeout(WAIT, lib.settled(outcome.revision())).await??;
    let definition = exported(&lib).await?;
    let entry = definition
        .section(RoleSection::Reactions)
        .get("email")
        .context("email")?;
    assert_eq!(
        entry
            .config
            .as_ref()
            .and_then(|config| config.get("setting")),
        Some(&serde_json::json!(7))
    );
    match lib.update_component("nothing", |entry| entry).await {
        Err(DrasiError::NotFound { name }) => assert_eq!(name, "nothing"),
        other => anyhow::bail!("expected NotFound, got {other:?}"),
    }
    let stale = outcome.revision() - 1;
    match lib
        .update_component("email", |entry| entry.setting("setting", 8))
        .expected_revision(stale)
        .await
    {
        Err(DrasiError::RevisionConflict { expected, actual }) => {
            assert_eq!(expected, stale);
            assert_eq!(actual, outcome.revision());
        }
        other => anyhow::bail!("expected RevisionConflict, got {other:?}"),
    }
    lib.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn remove_component_removes_one_entry_and_is_refused_for_an_unknown_name(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_running(&script).await?;
    lib.remove_component("email").await?;
    assert!(!exported(&lib)
        .await?
        .section(RoleSection::Reactions)
        .contains_key("email"));
    match lib.remove_component("email").await {
        Err(DrasiError::NotFound { name }) => assert_eq!(name, "email"),
        other => anyhow::bail!("expected NotFound, got {other:?}"),
    }
    // The same removal as a partial definition.
    lib.apply(Request::merge(GraphDefinition::new()).remove("big-orders"))
        .await?;
    assert!(!exported(&lib)
        .await?
        .section(RoleSection::ContinuousModels)
        .contains_key("big-orders"));
    lib.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn apply_snapshot_sends_the_snapshot_and_is_refused_for_an_unknown_name() -> anyhow::Result<()>
{
    let script = Script::default();
    let lib = scripted_running(&script).await?;
    match lib.apply_snapshot("nothing").await {
        Err(DrasiError::NotFound { name }) => assert_eq!(name, "nothing"),
        other => anyhow::bail!("expected NotFound, got {other:?}"),
    }
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// Operations on one component and the reads.
// ---------------------------------------------------------------------

#[tokio::test]
async fn start_and_stop_one_component_by_name() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_running(&script).await?;
    lib.stop_component("email").await?;
    assert_eq!(
        lib.component("email").await?.state,
        drasi_lib::graph::LifecycleState::Stopped
    );
    assert_eq!(
        lib.start_component("email").await?,
        drasi_lib::status::Started::Running
    );
    match lib.start_component("email").await {
        Err(DrasiError::RequestRefused { component, fix, .. }) => {
            assert_eq!(component, "email");
            assert_eq!(fix, Fix::NotNeeded);
        }
        other => anyhow::bail!("expected RequestRefused, got {other:?}"),
    }
    let email = lib.component("email").await?;
    assert_eq!(email.role, drasi_lib::ComponentRole::Reaction);
    assert_eq!(email.kind.as_deref(), Some(REACTION));
    assert_eq!(email.dependencies.len(), 1);
    assert_eq!(
        lib.components(drasi_lib::status::ComponentFilter::all())
            .await?
            .len(),
        3
    );
    lib.shutdown().await.result?;
    assert!(matches!(lib.status().await, Err(DrasiError::ShutDown)));
    Ok(())
}

/// `on_change(..).with_starting_rows()` hands the rows the query holds when
/// the reaction starts as added rows, then the changes.
#[tokio::test]
async fn on_change_with_starting_rows_gets_the_current_rows_first() -> anyhow::Result<()> {
    let plugins = plugins()?;
    let (orders, input) = application::input(64);
    let lib = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_source("orders", orders)
        .with_continuous_model("big-orders", Query::cypher(BIG_ORDERS).input("orders"))
        .build()
        .await?;
    lib.start().await?;
    insert_order(&input, "o1", 1500).await?;
    let view = lib.add_results_view("view", ["big-orders"]).await?;
    view.wait_rows("big-orders", |rows| !rows.is_empty(), WAIT)
        .await?;

    let (sent, mut emails) = mpsc::unbounded_channel();
    lib.add_reaction(
        "email",
        on_change(move |change: RowChange<BigOrder>| {
            let sent = sent.clone();
            async move {
                let _ = sent.send(change);
                Ok(())
            }
        })
        .with_starting_rows()
        .input("big-orders"),
    )
    .await?;
    let first = tokio::time::timeout(WAIT, emails.recv())
        .await?
        .context("the reaction closed")?;
    assert_eq!(
        first,
        RowChange::Added(BigOrder {
            id: "o1".into(),
            total: 1500.0
        })
    );
    insert_order(&input, "o2", 2500).await?;
    let second = tokio::time::timeout(WAIT, emails.recv())
        .await?
        .context("the reaction closed")?;
    assert_eq!(
        second,
        RowChange::Added(BigOrder {
            id: "o2".into(),
            total: 2500.0
        })
    );
    lib.shutdown().await.result?;
    Ok(())
}

/// A partial definition that puts one entry and removes another is one
/// request: no expected revision is implied, and a removal is never refused
/// for what a reader requires: a reader of a removed component that the
/// request does not put again waits for it (`graph_topology.qnt`, T3).
#[tokio::test]
async fn a_merge_with_removals_is_one_request() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_running(&script).await?;

    let preview = lib.preview(Request::removal("email")).await?;
    assert!(!preview.change.operations.is_empty());
    assert!(
        lib.component("email").await.is_ok(),
        "a preview stores nothing"
    );

    let removed = found(&lib, lib.apply(Request::removal("big-orders")).await?).await?;
    assert!(
        cause(&removed.findings.makes, "big-orders", &Problem::NotInGraph)
            .is_some_and(|cause| cause.holds_back == ["email"]),
        "{:?}",
        removed.findings
    );
    assert_eq!(state(&lib, "email").await?, LifecycleState::Blocked);

    let mut put = GraphDefinition::new();
    put.section_mut(RoleSection::Reactions).insert(
        "audit".into(),
        Entry::kind(REACTION)
            .input("orders")
            .into_component_entry()
            .map_err(anyhow::Error::msg)?,
    );
    let outcome = lib.apply(Request::merge(put).remove("email")).await?;
    tokio::time::timeout(WAIT, lib.settled(outcome.revision())).await??;
    assert!(lib.component("audit").await.is_ok());
    assert!(matches!(
        lib.component("email").await,
        Err(DrasiError::NotFound { .. })
    ));
    match lib.apply(Request::removal("nothing")).await {
        Err(DrasiError::NotFound { name }) => assert_eq!(name, "nothing"),
        other => anyhow::bail!("expected NotFound, got {other:?}"),
    }
    lib.shutdown().await.result?;
    Ok(())
}

/// The reads beside the changes: one entry of the accepted configuration,
/// a component's failure as data, the logs of every component and the
/// graph with its schema.
#[tokio::test]
async fn the_reads_give_an_entry_a_failure_and_the_graph() -> anyhow::Result<()> {
    let script = Script::default();
    script.next("orders", Hook::Start, Outcome::FailTerminal);
    let lib = script.builder(&scripted(true).to_yaml()).build().await?;
    match lib.start().await {
        Err(DrasiError::PartialStart { failed, .. }) => assert_eq!(failed, ["orders"]),
        other => anyhow::bail!("expected a partial start, got {other:?}"),
    }
    let (section, entry) = lib.component_entry("big-orders").context("entry")?;
    assert_eq!(section, RoleSection::ContinuousModels);
    assert_eq!(entry.kind, MODEL);
    assert!(entry.id.is_some());

    let orders = lib.component("orders").await.context("component")?;
    let failure = orders.failure.clone().context("orders has failed")?;
    assert!(!failure.retry_can_pass, "a terminal failure: {failure:?}");
    assert_eq!(orders.owner, None);
    assert_eq!(
        orders.parsed_kind().map(|kind| kind.name().to_owned()),
        Some("scripted".to_owned())
    );

    let _logs = lib
        .logs(drasi_lib::status::LogSelector::All)
        .await
        .context("logs")?;
    // A failed source does not hide the graph: it is a source without a
    // schema.
    let graph = lib.graph().await.context("graph")?;
    assert!(graph.nodes.len() >= 3);
    lib.shutdown().await.result.context("shutdown")?;
    Ok(())
}

/// `graph()` works on a broken graph: a source that failed is named in
/// `schema_unavailable` with its cause, and the source that runs is in the
/// schema (here as a source without a schema, as scripted sources have none).
#[tokio::test]
async fn graph_names_a_failed_source_and_keeps_the_others() -> anyhow::Result<()> {
    let script = Script::default();
    script.next("orders", Hook::Start, Outcome::FailTerminal);
    let yaml = format!(
        "version: 1\nsources:\n  orders:\n    kind: {SOURCE}\n  returns:\n    kind: {SOURCE}\n"
    );
    let lib = script.builder(&yaml).build().await?;
    let _ = lib.start().await;
    let revision = lib.configuration()?.revision;
    tokio::time::timeout(WAIT, lib.settled(revision)).await??;

    let graph = lib.graph().await.context("graph on a broken instance")?;
    let [unavailable] = graph.schema_unavailable.as_slice() else {
        anyhow::bail!("one source is unreadable: {:?}", graph.schema_unavailable);
    };
    assert_eq!(unavailable.name, "orders");
    let cause = unavailable.cause.as_ref().context("the typed cause")?;
    assert!(
        format!("{cause:#}").contains("scripted terminal failure"),
        "{cause:#}"
    );
    let returns = lib.component("returns").await?.id;
    assert!(graph.schema.sources_without_schema.contains(&returns));
    // The read of the one source still returns its error.
    assert!(lib.component_schema("orders").await.is_err());
    lib.shutdown().await.result?;
    Ok(())
}

/// `watch()` holds the instance weakly: it ends when the instance shuts
/// down, and it does not keep a dropped instance alive.
#[tokio::test]
async fn watch_ends_at_shutdown_and_keeps_nothing_alive() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_running(&script).await?;
    let mut statuses = Box::pin(lib.watch());
    let first = tokio::time::timeout(WAIT, statuses.next())
        .await?
        .context("a first status")?;
    assert!(first.running);
    let outcome = lib.shutdown().await;
    outcome.result?;
    let ended =
        tokio::time::timeout(WAIT, async { while statuses.next().await.is_some() {} }).await;
    assert!(ended.is_ok(), "the stream ends at shutdown");

    let other = scripted_running(&Script::default()).await?;
    let statuses = other.watch();
    drop(other);
    let mut statuses = Box::pin(statuses);
    let ended =
        tokio::time::timeout(WAIT, async { while statuses.next().await.is_some() {} }).await;
    assert!(
        ended.is_ok(),
        "the stream ends when the instance is dropped"
    );
    Ok(())
}

// ---------------------------------------------------------------------
// The same request twice, and the shortcuts as their partial definitions.
// ---------------------------------------------------------------------

/// Design rule 11: the same request sent again with its request ID gets
/// the stored answer, for each shortcut and each request kind, also when
/// the first request changed what a new request would be checked against
/// (the removed name is gone, the added name is taken). Another request
/// with a used ID is refused.
#[tokio::test]
async fn the_same_request_sent_twice_is_accepted_once() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_running(&script).await?;

    // A removal by the shortcut, then by the request it is.
    let first = lib
        .remove_component("email")
        .request_id("remove-email")
        .await?;
    let again = lib
        .remove_component("email")
        .request_id("remove-email")
        .await?;
    assert_eq!(again.receipt, first.receipt);
    let as_request = lib
        .apply(Request::removal("email"))
        .request_id("remove-email")
        .await?;
    assert_eq!(as_request.receipt, first.receipt);

    // An addition: the second send finds the name taken by the first.
    let audit = || Entry::kind(REACTION).input("big-orders");
    let added = lib
        .add_reaction("audit", audit())
        .request_id("add-audit")
        .await?;
    let again = lib
        .add_reaction("audit", audit())
        .request_id("add-audit")
        .await?;
    assert_eq!(again.receipt, added.receipt);

    // An update: read at a later revision the second time.
    let updated = lib
        .update_component("audit", |entry| entry.setting("setting", 3))
        .request_id("update-audit")
        .await?;
    let again = lib
        .update_component("audit", |entry| entry.setting("setting", 3))
        .request_id("update-audit")
        .await?;
    assert_eq!(again.receipt, updated.receipt);

    // A partial definition that puts and removes.
    let mut put = GraphDefinition::new();
    put.section_mut(RoleSection::Reactions).insert(
        "watch".into(),
        Entry::kind(REACTION)
            .input("orders")
            .into_component_entry()
            .map_err(anyhow::Error::msg)?,
    );
    let merged = lib
        .apply(Request::merge(put.clone()).remove("audit"))
        .request_id("swap")
        .await?;
    let again = lib
        .apply(Request::merge(put).remove("audit"))
        .request_id("swap")
        .await?;
    assert_eq!(again.receipt, merged.receipt);

    // A full definition.
    let full = exported(&lib).await?;
    let replaced = lib.apply(full.clone()).request_id("full").await?;
    let again = lib.apply(full).request_id("full").await?;
    assert_eq!(again.receipt, replaced.receipt);

    // Another request with a used ID.
    match lib
        .remove_component("big-orders")
        .request_id("remove-email")
        .await
    {
        Err(DrasiError::RequestConflict { .. }) => {}
        other => anyhow::bail!("expected RequestConflict, got {other:?}"),
    }
    assert!(lib.component("big-orders").await.is_ok());
    lib.shutdown().await.result?;
    Ok(())
}

/// Design line 625: `remove_component(name)` is the request
/// `Request::removal(name)`, so it, `apply` and `preview` of that request
/// give one answer. A host's component that reads the removed one does not
/// refuse the removal: it keeps that input and waits for it (4.7;
/// `graph_topology.qnt`, T3).
#[tokio::test]
async fn remove_component_is_the_one_name_removal_request() -> anyhow::Result<()> {
    const HOST: &str = "host";
    let script = Script::default();
    let lib = script
        .builder(&scripted(false).to_yaml())
        .with_host_owner(HOST)
        .build()
        .await?;
    lib.start().await?;
    let mut put = GraphDefinition::new();
    put.section_mut(RoleSection::Reactions).insert(
        "host.watch".into(),
        Entry::kind(REACTION)
            .input("big-orders")
            .into_component_entry()
            .map_err(anyhow::Error::msg)?,
    );
    let outcome = lib
        .apply(Request::host(drasi_lib::management::HostChange {
            owner: HOST.into(),
            put,
            remove: Vec::new(),
        }))
        .await?;
    tokio::time::timeout(WAIT, lib.settled(outcome.revision())).await??;

    let preview = lib.preview(Request::removal("big-orders")).await?;
    let removed = lib.remove_component("big-orders").await?;
    assert_eq!(
        removed.change.operations.len(),
        preview.change.operations.len()
    );
    assert_eq!(removed.findings, preview.findings);
    let removed = found(&lib, removed).await?;
    assert!(matches!(
        lib.component("big-orders").await,
        Err(DrasiError::NotFound { .. })
    ));
    assert_eq!(state(&lib, "host.watch").await?, LifecycleState::Blocked);
    assert!(
        cause(
            &removed.findings.will_wait,
            "big-orders",
            &Problem::NotInGraph
        )
        .is_some_and(|cause| cause.holds_back == ["host.watch"]),
        "{:?}",
        removed.findings
    );
    lib.shutdown().await.result?;
    Ok(())
}

/// Design line 788: a request sent without an ID gets one from the store
/// inside DrasiLib, and its outcome carries it, so the host can read the
/// receipt and send the same request again with it.
#[tokio::test]
async fn a_request_without_an_id_gets_one_its_outcome_carries() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_running(&script).await?;
    let removed = lib.remove_component("email").await?;
    assert!(!removed.request_id().is_empty());
    assert_eq!(
        lib.receipt(removed.request_id()).await?,
        Some(removed.receipt.clone())
    );
    let again = lib
        .apply(Request::removal("email"))
        .request_id(removed.request_id())
        .await?;
    assert_eq!(again.receipt, removed.receipt);
    lib.shutdown().await.result?;
    Ok(())
}

/// Rule 16: `settled(revision)` ends when the graph has nothing more to do
/// by itself for that revision. An update that rebuilds a stopped query is
/// work the graph does by itself: the change is not settled until the
/// update is recorded complete.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settled_waits_until_the_update_of_a_stopped_query_is_complete() -> anyhow::Result<()> {
    let plugins = plugins()?;
    let (orders, _input) = application::input(64);
    let lib = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_source("orders", orders)
        .with_continuous_model(
            "big-orders",
            Query::cypher(BIG_ORDERS)
                .input("orders")
                .state_store("memory"),
        )
        .build()
        .await?;
    lib.start().await?;
    tokio::time::timeout(WAIT, lib.settled(lib.configuration()?.revision)).await??;
    lib.stop_component("big-orders").await?;
    let outcome = lib
        .update_component("big-orders", |entry| {
            entry.setting("query", BIGGER_ORDERS).auto_start(true)
        })
        .await?;
    tokio::time::timeout(WAIT, lib.settled(outcome.revision())).await??;
    let pending = lib.configuration()?.pending_updates;
    assert!(pending.is_empty(), "{pending:?}");
    lib.shutdown().await.result?;
    Ok(())
}

/// A seeded entry that carries its own `id`, as `scripted` with the source's
/// ID chosen.
fn seeded_with_an_id(id: &str) -> String {
    format!("version: 1\nsources:\n  orders:\n    kind: {SOURCE}\n    id: {id}\n")
}

/// The seed follows the rule of `apply`: an entry that carries its own `id`
/// is refused unless the instance accepts IDs it did not allocate.
#[tokio::test]
async fn a_seeded_entry_with_its_own_id_is_refused_without_external_ids() -> anyhow::Result<()> {
    let script = Script::default();
    let id = "6d1b6f43-7a43-4c45-9d0e-5a3f9e1b2c01";
    let refused = script.builder(&seeded_with_an_id(id)).build().await;
    match refused {
        Err(error) => assert!(
            error.to_string().contains("allowExternalComponentIds"),
            "{error}"
        ),
        Ok(_) => anyhow::bail!("a seeded entry with its own ID was accepted"),
    }
    Ok(())
}

/// The seed follows the rule of `apply`: with external IDs allowed, an
/// entry that carries its own `id` is seeded with that ID.
#[tokio::test]
async fn a_seeded_entry_with_its_own_id_is_accepted_with_external_ids() -> anyhow::Result<()> {
    let script = Script::default();
    let id = "6d1b6f43-7a43-4c45-9d0e-5a3f9e1b2c02";
    let lib = script
        .builder(&seeded_with_an_id(id))
        .with_allow_external_component_ids(true)
        .build()
        .await?;
    let orders = lib
        .graph_control()?
        .component_handle_by_name(&drasi_lib::ComponentName::try_new("orders")?)?;
    assert_eq!(orders.id().to_string(), id);
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// A part that is absent is a wait, not a fault (graph_topology.qnt, T1,
// T2, T4).
// ---------------------------------------------------------------------

/// The running example without `orders`, with `big-orders` a Continuous
/// Query and `email` a scripted reaction.
fn without_orders() -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(&format!(
        "version: 1\ncontinuousModels:\n  big-orders:\n    kind: drasi.continuous-model/query\n    inputs: [orders]\n    config: {{query: \"{BIG_ORDERS}\"}}\nreactions:\n  email:\n    kind: {REACTION}\n    inputs: [big-orders]\n"
    ))?)
}

/// A definition whose Continuous Query reads a source that is not in the
/// graph is accepted: the query and its reader are built and wait
/// (Blocked), and what needs fixing names `orders`. A merge that adds
/// `orders` resolves the wait: every component runs and the query reads
/// the source.
#[tokio::test]
async fn a_query_reading_an_absent_source_waits_until_a_merge_adds_it() -> anyhow::Result<()> {
    let plugins = plugins()?;
    let script = Script::default();
    let lib = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_component_factories(script.added_to(plugins.component_factories()?))
        .build()
        .await?;
    lib.start().await?;

    // Validated against the empty graph, the definition has no fault and
    // says what would wait: the same as its apply then answers.
    let validation = lib.validate(&without_orders()?).await?;
    assert!(validation.faults.is_empty(), "{:?}", validation.faults);
    assert!(!validation.is_clean());
    let outcome = found(&lib, lib.apply(without_orders()?).await?).await?;
    assert_eq!(validation.will_wait, outcome.findings.will_wait);
    assert_eq!(outcome.findings.makes, outcome.findings.will_wait);
    assert!(outcome.findings.clears.is_empty());
    assert_eq!(
        lib.component("big-orders").await?.state,
        LifecycleState::Blocked
    );
    // `email` is held back by `big-orders`; it is not Blocked only where
    // DrasiLib differs from `component_state.qnt` today: a producer that does
    // not run holds back a start only across a `RequiresRunning` connection.
    let causes = lib.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "orders");
    assert_eq!(causes[0].problem, Problem::NotInGraph);
    assert_eq!(
        causes[0].to_string().lines().next(),
        Some("orders: not in the graph")
    );
    // `email` runs (the difference above), so it is not held back.
    assert_eq!(causes[0].holds_back, ["big-orders"]);

    let (orders, input) = application::input(64);
    let added = found(&lib, lib.add_source("orders", orders).await?).await?;
    // The request that adds the missing part clears its cause.
    assert!(added.findings.will_wait.is_empty());
    assert_eq!(added.findings.clears, causes);
    assert!(added.findings.makes.is_empty());
    for name in ["orders", "big-orders", "email"] {
        assert_eq!(
            lib.component(name).await?.state,
            LifecycleState::Running,
            "{name}"
        );
    }
    // The input is bound: a change of `orders` reaches the query.
    let view = lib.add_results_view("view", ["big-orders"]).await?;
    let mut changes = view.changes::<BigOrder>();
    insert_order(&input, "o1", 1500).await?;
    let change = tokio::time::timeout(WAIT, changes.next())
        .await?
        .context("the view closed")??;
    assert_eq!(
        change,
        RowChange::Added(BigOrder {
            id: "o1".into(),
            total: 1500.0
        })
    );
    lib.shutdown().await.result?;
    Ok(())
}

/// A scripted instance with no configuration and the host's resolver of
/// declared stores, started.
async fn scripted_empty(script: &Script) -> anyhow::Result<DrasiLib> {
    let lib = DrasiLib::builder()
        .with_component_factories(script.factories())
        .with_management_resources(std::sync::Arc::new(
            crate::support::definition::host_resources(),
        ))
        .build()
        .await?;
    lib.start().await?;
    Ok(lib)
}

/// Applies `request` and waits until the change has settled; what the
/// answer says will wait is then what needs fixing ([`found`]).
async fn applied(lib: &DrasiLib, request: impl Into<Request>) -> anyhow::Result<u64> {
    Ok(found(lib, lib.apply(request).await?).await?.revision())
}

/// Waits until the change of `outcome` has settled and checks the rule that
/// ties the answer to the graph (`graph_topology.qnt`, V2): with nothing
/// failed and nothing stopped, what the answer says will wait is the list
/// of what needs fixing, in the same order.
async fn found(lib: &DrasiLib, outcome: ApplyOutcome) -> anyhow::Result<ApplyOutcome> {
    let settled = match tokio::time::timeout(WAIT, lib.settled(outcome.revision())).await {
        Ok(settled) => settled?,
        Err(_) => {
            let mut states = Vec::new();
            for info in lib
                .components(drasi_lib::status::ComponentFilter::all())
                .await?
            {
                states.push((info.name, info.state, info.waiting_for, info.failure));
            }
            anyhow::bail!(
                "revision {} did not settle: {:?}; components {states:?}; directives {:?}",
                outcome.revision(),
                lib.status().await?,
                outcome.change.directives
            );
        }
    };
    assert_eq!(
        outcome.findings.will_wait, settled.needs_fixing,
        "what the answer says will wait is what needs fixing"
    );
    Ok(outcome)
}

/// The one cause of `causes` at `component` with `problem`.
fn cause<'a>(causes: &'a [Cause], component: &str, problem: &Problem) -> Option<&'a Cause> {
    causes
        .iter()
        .find(|cause| cause.component == component && &cause.problem == problem)
}

fn yaml(text: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(text)?)
}

async fn state(lib: &DrasiLib, name: &str) -> anyhow::Result<LifecycleState> {
    Ok(lib.component(name).await?.state)
}

/// The input of `big-orders` waits for `orders`, then binds to it once:
/// a rename of `orders` with its `id` keeps the connection, and a new
/// component that takes the old name does not take it.
#[tokio::test]
async fn an_input_waits_then_binds_once_across_a_rename_and_a_reuse_of_its_name(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    applied(
        &lib,
        yaml(&format!(
            "version: 1\ncontinuousModels:\n  big-orders: {{kind: {MODEL}, bootstrap: none, inputs: [orders]}}\n"
        ))?,
    )
    .await?;
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Blocked);

    let source = format!("version: 1\nsources:\n  orders: {{kind: {SOURCE}}}\n");
    applied(&lib, Request::merge(yaml(&source)?)).await?;
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Running);
    assert!(lib.needs_fixing().await?.is_empty());

    let (_, orders) = lib.component_entry("orders").context("entry")?;
    let id = orders.id.context("an id")?;
    applied(
        &lib,
        Request::merge(yaml(&format!(
            "version: 1\nsources:\n  sales: {{kind: {SOURCE}, id: {id}}}\n"
        ))?),
    )
    .await?;
    applied(&lib, Request::merge(yaml(&source)?)).await?;
    let (_, big_orders) = lib.component_entry("big-orders").context("entry")?;
    assert_eq!(
        serde_json::to_value(&big_orders.inputs)?,
        serde_json::json!(["sales"])
    );
    for name in ["sales", "orders", "big-orders"] {
        assert_eq!(state(&lib, name).await?, LifecycleState::Running, "{name}");
    }
    lib.shutdown().await.result?;
    Ok(())
}

/// `big-orders` keeps its state on the store `disk`, which is absent: the
/// definition is accepted, `big-orders` cannot be built (Pending), and what
/// needs fixing names the store. A merge that declares `disk` builds and
/// starts it.
#[tokio::test]
async fn a_component_on_an_absent_store_is_pending_until_a_merge_declares_it() -> anyhow::Result<()>
{
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    applied(
        &lib,
        yaml(&format!(
            "version: 1\nsources:\n  orders: {{kind: {SOURCE}}}\ncontinuousModels:\n  big-orders: {{kind: {KEEPER}, stateStore: disk, bootstrap: none, inputs: [orders]}}\nreactions:\n  email: {{kind: {REACTION}, inputs: [big-orders]}}\n"
        ))?,
    )
    .await?;
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Pending);
    let causes = lib.needs_fixing().await?;
    let cause = causes
        .iter()
        .find(|cause| cause.component == "big-orders")
        .with_context(|| format!("{causes:?}"))?;
    assert_eq!(
        cause.problem,
        Problem::ResourceMissing {
            resource: "store `disk`".into()
        }
    );
    assert_eq!(cause.fix, Fix::ProvideResource);
    assert!(
        cause.holds_back.contains(&"big-orders".to_owned()),
        "{causes:?}"
    );
    assert_eq!(
        cause.to_string().lines().next(),
        Some("big-orders: store `disk` absent")
    );

    applied(
        &lib,
        Request::merge(yaml(
            "version: 1\nstateStores:\n  disk: {kind: drasi.state-store/memory}\n",
        )?),
    )
    .await?;
    for name in ["orders", "big-orders", "email"] {
        assert_eq!(state(&lib, name).await?, LifecycleState::Running, "{name}");
    }
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// An input whose `qos` pipe keeps its journal on an absent store has no
/// connection yet: the subscriber is built and Blocked, and what needs
/// fixing names the store. A merge that declares the store connects it.
#[tokio::test]
async fn an_input_on_an_absent_pipe_store_is_blocked_until_a_merge_declares_it(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    applied(
        &lib,
        yaml(&format!(
            "version: 1\nsources:\n  orders: {{kind: {SOURCE}}}\ncontinuousModels:\n  big-orders: {{kind: {MODEL}, bootstrap: none, inputs: [{{from: orders, pipe: {{kind: qos, stateStore: disk, capacity: 4}}}}]}}\n"
        ))?,
    )
    .await?;
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Blocked);
    let causes = lib.needs_fixing().await?;
    assert!(
        causes.iter().any(|cause| cause.component == "big-orders"
            && cause.problem
                == Problem::ResourceMissing {
                    resource: "store `disk`".into()
                }),
        "{causes:?}"
    );

    applied(
        &lib,
        Request::merge(yaml(
            "version: 1\nstateStores:\n  disk: {kind: drasi.state-store/memory}\n",
        )?),
    )
    .await?;
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Running);
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// A Continuous Query whose bootstrap provider is absent is built and
/// Blocked; what needs fixing names the provider as not in the graph.
#[tokio::test]
async fn a_query_with_an_absent_bootstrap_provider_is_blocked() -> anyhow::Result<()> {
    let plugins = plugins()?;
    let lib = DrasiLib::builder().with_plugins(&plugins).build().await?;
    lib.start().await?;
    let (orders, _input) = application::input(64);
    let added = lib.add_source("orders", orders).await?;
    tokio::time::timeout(WAIT, lib.settled(added.revision())).await??;
    applied(
        &lib,
        Request::merge(yaml(&format!(
            "version: 1\ncontinuousModels:\n  big-orders:\n    kind: drasi.continuous-model/query\n    inputs: [orders]\n    bootstrap: {{provider: snap}}\n    config: {{query: \"{BIG_ORDERS}\"}}\n"
        ))?),
    )
    .await?;
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Blocked);
    let causes = lib.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "snap");
    assert_eq!(causes[0].problem, Problem::NotInGraph);
    assert_eq!(causes[0].holds_back, ["big-orders"]);
    lib.shutdown().await.result?;
    Ok(())
}

/// A component whose identity provider is absent cannot be built
/// (Pending); what needs fixing names the provider.
#[tokio::test]
async fn a_component_with_an_absent_identity_provider_is_pending() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    applied(
        &lib,
        yaml(&format!(
            "version: 1\ncontinuousModels:\n  big-orders: {{kind: {KEEPER}, identity: corp}}\n"
        ))?,
    )
    .await?;
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Pending);
    let causes = lib.needs_fixing().await?;
    assert!(
        causes.iter().any(|cause| cause.component == "big-orders"
            && cause.problem
                == Problem::ResourceMissing {
                    resource: "identity provider `corp`".into()
                }),
        "{causes:?}"
    );
    lib.shutdown().await.result?;
    Ok(())
}

/// A default store that is absent makes each component that takes it wait
/// (Pending); a component that takes no store runs.
#[tokio::test]
async fn an_absent_default_store_makes_each_component_that_takes_it_pending() -> anyhow::Result<()>
{
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    applied(
        &lib,
        yaml(&format!(
            "version: 1\ndefaults: {{stateStore: {{continuousModels: disk}}}}\nsources:\n  orders: {{kind: {SOURCE}}}\ncontinuousModels:\n  totals: {{kind: {KEEPER}, bootstrap: none, inputs: [orders]}}\n  late: {{kind: {MODEL}, bootstrap: none, inputs: [orders]}}\n"
        ))?,
    )
    .await?;
    assert_eq!(state(&lib, "totals").await?, LifecycleState::Pending);
    assert_eq!(state(&lib, "late").await?, LifecycleState::Running);
    lib.shutdown().await.result?;
    Ok(())
}

/// A merge whose entry reads a component that waits for it closes a data
/// cycle: it is refused at that entry, and nothing changes.
#[tokio::test]
async fn a_cycle_closed_through_a_waiting_name_is_refused_at_the_entry_that_closes_it(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    let revision = applied(
        &lib,
        yaml(&format!(
            "version: 1\ncontinuousModels:\n  a: {{kind: {MODEL}, bootstrap: none, inputs: [b]}}\n"
        ))?,
    )
    .await?;
    match lib
        .apply(Request::merge(yaml(&format!(
            "version: 1\ncontinuousModels:\n  b: {{kind: {MODEL}, bootstrap: none, inputs: [a]}}\n"
        ))?))
        .await
    {
        Err(DrasiError::Refused(faults)) => assert!(
            faults
                .issues
                .iter()
                .all(|fault| fault.location.starts_with("continuousModels.b")
                    && fault.message.contains("cycle")),
            "{faults}"
        ),
        other => anyhow::bail!("expected a refusal, got {other:?}"),
    }
    assert_eq!(lib.configuration()?.revision, revision);
    assert!(matches!(
        lib.component("b").await,
        Err(DrasiError::NotFound { .. })
    ));
    lib.shutdown().await.result?;
    Ok(())
}

/// The export of a definition with waiting inputs writes them as written,
/// at their places, and applying the export changes nothing.
#[tokio::test]
async fn the_export_of_a_waiting_definition_gives_its_inputs_as_written() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    let written = format!(
        "version: 1\nsources:\n  stock: {{kind: {SOURCE}}}\ncontinuousModels:\n  late: {{kind: {MODEL}, bootstrap: none, inputs: [stock, orders, returns.out, {{from: refunds, pipe: {{capacity: 4}}}}]}}\n"
    );
    let revision = applied(&lib, yaml(&written)?).await?;
    let export = exported(&lib).await?;
    assert_eq!(
        export.continuous_models["late"].inputs,
        yaml(&written)?.continuous_models["late"].inputs
    );
    let outcome = lib.apply(export).await?;
    assert_eq!(outcome.revision(), revision, "the export changes nothing");
    lib.shutdown().await.result?;
    Ok(())
}

/// One name declared for two components in two role sections is refused;
/// nothing is built and the revision does not move.
#[tokio::test]
async fn one_name_in_two_role_sections_is_refused() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    let revision = lib.configuration()?.revision;
    match lib
        .apply(yaml(&format!(
            "version: 1\nsources:\n  orders: {{kind: {SOURCE}}}\ncontinuousModels:\n  orders: {{kind: {MODEL}, bootstrap: none}}\n"
        ))?)
        .await
    {
        Err(DrasiError::Refused(faults)) => assert!(
            faults
                .issues
                .iter()
                .any(|fault| fault.message.contains("also declared under")),
            "{faults}"
        ),
        other => anyhow::bail!("expected a refusal, got {other:?}"),
    }
    assert_eq!(lib.configuration()?.revision, revision);
    assert!(matches!(
        lib.component("orders").await,
        Err(DrasiError::NotFound { .. })
    ));
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// A removal is never refused; its readers wait (graph_topology.qnt, T3),
// and the answers say what will wait (D1-D3, V1-V2).
// ---------------------------------------------------------------------

/// A clean definition has no fault and nothing in it waits: its
/// validation is clean, and its apply makes, clears and leaves no wait.
#[tokio::test]
async fn a_clean_definition_has_empty_findings() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    let validation = lib.validate(&scripted(true)).await?;
    assert!(validation.is_clean(), "{validation:?}");
    let outcome = found(&lib, lib.apply(scripted(true)).await?).await?;
    assert_eq!(outcome.findings, Default::default());
    lib.shutdown().await.result?;
    Ok(())
}

/// `orders` is removed while `big-orders` reads it: the removal is
/// accepted, `orders` goes, and `big-orders` keeps its input as written and
/// waits for it (Blocked); what needs fixing names `orders`, and the answer
/// of the removal (the same in its preview) makes that cause. A merge that
/// adds `orders` again connects the input, and everything runs.
#[tokio::test]
async fn removing_a_producer_leaves_its_reader_waiting_until_the_name_is_added_again(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    applied(&lib, scripted(true)).await?;

    let preview = lib.preview(Request::removal("orders")).await?;
    let removed = found(&lib, lib.remove_component("orders").await?).await?;
    assert_eq!(preview.findings, removed.findings);
    assert!(matches!(
        lib.component("orders").await,
        Err(DrasiError::NotFound { .. })
    ));
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Blocked);
    let causes = lib.needs_fixing().await?;
    let waiting =
        cause(&causes, "orders", &Problem::NotInGraph).with_context(|| format!("{causes:?}"))?;
    assert_eq!(
        waiting.to_string().lines().next(),
        Some("orders: not in the graph")
    );
    assert_eq!(waiting.fix, Fix::AddComponent);
    assert!(
        waiting.holds_back.contains(&"big-orders".to_owned()),
        "{causes:?}"
    );
    assert_eq!(removed.findings.makes, causes, "the removal makes the wait");
    assert!(removed.findings.clears.is_empty());
    // The export gives the reader's inputs as written.
    assert_eq!(
        serde_json::to_value(&exported(&lib).await?.continuous_models["big-orders"].inputs)?,
        serde_json::json!(["orders"])
    );

    let source = format!("version: 1\nsources:\n  orders: {{kind: {SOURCE}}}\n");
    let preview = lib.preview(Request::merge(yaml(&source)?)).await?;
    let readded = found(&lib, lib.apply(Request::merge(yaml(&source)?)).await?).await?;
    assert_eq!(preview.findings, readded.findings);
    assert!(readded.findings.will_wait.is_empty());
    assert_eq!(readded.findings.clears, causes);
    for name in ["orders", "big-orders", "email"] {
        assert_eq!(state(&lib, name).await?, LifecycleState::Running, "{name}");
    }
    lib.shutdown().await.result?;
    Ok(())
}

/// The same with a removal in a merge, beside an entry it puts.
#[tokio::test]
async fn a_merge_that_removes_a_producer_leaves_its_reader_waiting() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    applied(&lib, scripted(false)).await?;
    let audit =
        format!("version: 1\nreactions:\n  audit: {{kind: {REACTION}, inputs: [big-orders]}}\n");
    let removed = found(
        &lib,
        lib.apply(Request::merge(yaml(&audit)?).remove("orders"))
            .await?,
    )
    .await?;
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Blocked);
    assert!(
        cause(&removed.findings.makes, "orders", &Problem::NotInGraph).is_some(),
        "{:?}",
        removed.findings
    );
    lib.shutdown().await.result?;
    Ok(())
}

/// `orders`, an application source that holds the order `o1`, and the
/// Continuous Query `big-orders` reading it, settled.
async fn orders_and_big_orders(
    plugins: &PluginRegistry,
) -> anyhow::Result<(DrasiLib, ApplicationInput)> {
    let lib = DrasiLib::builder().with_plugins(plugins).build().await?;
    lib.start().await?;
    let (orders, old) = application::input(64);
    found(&lib, lib.add_source("orders", orders).await?).await?;
    found(
        &lib,
        lib.add_continuous_model("big-orders", Query::cypher(BIG_ORDERS).input("orders"))
            .await?,
    )
    .await?;
    insert_order(&old, "o1", 1500).await?;
    Ok((lib, old))
}

/// Removes `orders`: the removal is accepted and `big-orders` waits for it
/// (Blocked); what needs fixing names `orders`.
async fn remove_orders(lib: &DrasiLib) -> anyhow::Result<()> {
    let removed = found(lib, lib.remove_component("orders").await?).await?;
    assert_eq!(state(lib, "big-orders").await?, LifecycleState::Blocked);
    assert!(
        cause(&removed.findings.will_wait, "orders", &Problem::NotInGraph)
            .is_some_and(|cause| cause.holds_back.contains(&"big-orders".to_owned())),
        "{:?}",
        removed.findings
    );
    Ok(())
}

/// Waits until `view` shows exactly the row of the order `o2`.
async fn shows_only_o2(view: &drasi_lib::application::ResultsView) -> anyhow::Result<()> {
    let rows = view
        .wait_rows(
            "big-orders",
            |rows| rows.iter().any(|row| row["id"] == "o2"),
            WAIT,
        )
        .await?;
    assert_eq!(
        rows,
        [serde_json::json!({"id": "o2", "total": 2000})],
        "only the rows of the new source"
    );
    Ok(())
}

/// The plans of the components a change updates, by name, as
/// `mode/data`: what the change journals for each rebuild it makes.
fn plans(
    change: &drasi_contracts::configuration_change::ConfigurationChange,
) -> std::collections::BTreeMap<String, String> {
    use drasi_contracts::configuration_change::{ChangeRecord, ConfigurationOperation};
    change
        .operations
        .iter()
        .filter_map(|operation| match operation {
            ConfigurationOperation::Updated {
                after: ChangeRecord::Component(record),
                plan: Some(plan),
                ..
            } => Some((
                record.name.clone(),
                format!("{:?}/{:?}", plan.mode, plan.data),
            )),
            _ => None,
        })
        .collect()
}

fn named(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, plan)| ((*name).to_owned(), (*plan).to_owned()))
        .collect()
}

/// A partial definition that puts `orders` again by its kind: the program
/// gave its code when it first added `orders`.
fn orders_by_kind() -> GraphDefinition {
    let mut part = GraphDefinition::new();
    part.sources.insert(
        "orders".to_owned(),
        drasi_lib::definition::ComponentEntry {
            kind: "drasi.source/application".to_owned(),
            ..Default::default()
        },
    );
    part
}

/// The running example with `big-orders` a Continuous Query: once `orders`
/// is removed the query waits (Blocked). A new `orders` with other rows is
/// then added: `big-orders` begins again from the new source, and its
/// reader `view`, made before the removal, is made whole from the new
/// output with no step by a person (`changing_graph.qnt`, C1;
/// `starting_state.qnt`, S6). It and a results view added afterwards show
/// the rows of the new source only.
#[tokio::test]
async fn a_query_whose_source_is_removed_waits_and_then_reads_only_the_new_source(
) -> anyhow::Result<()> {
    let plugins = plugins()?;
    let (lib, _old) = orders_and_big_orders(&plugins).await?;
    let view = lib.add_results_view("view", ["big-orders"]).await?;
    view.wait_rows("big-orders", |rows| rows.len() == 1, WAIT)
        .await?;

    remove_orders(&lib).await?;
    // `view` does not run, and what needs fixing says that the absent
    // `orders` holds it back, through `big-orders`.
    assert_ne!(state(&lib, "view").await?, LifecycleState::Running);
    let causes = lib.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert!(
        cause(&causes, "orders", &Problem::NotInGraph).is_some_and(|cause| {
            cause.holds_back == ["big-orders".to_owned(), "view".to_owned()]
        }),
        "{causes:?}"
    );

    // The change that brings `orders` back plans `big-orders` to begin
    // again and its reader `view` to be rebuilt with it; the preview says
    // the same.
    let expected = named(&[("big-orders", "Recreate/Reset"), ("view", "Recreate/Preserve")]);
    let preview = lib.preview(Request::merge(orders_by_kind())).await?;
    assert_eq!(plans(&preview.change), expected);
    let (orders, new) = application::input(64);
    let readded = found(&lib, lib.add_source("orders", orders).await?).await?;
    assert_eq!(plans(&readded.change), expected);
    assert!(readded.findings.will_wait.is_empty());
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Running);
    insert_order(&new, "o2", 2000).await?;
    shows_only_o2(&view).await?;
    assert_eq!(state(&lib, "view").await?, LifecycleState::Running);
    assert!(lib.needs_fixing().await?.is_empty());
    let fresh = lib.add_results_view("fresh", ["big-orders"]).await?;
    shows_only_o2(&fresh).await?;
    lib.shutdown().await.result?;
    Ok(())
}

/// A reader that a person stopped before the source returns does not hold
/// its producer back, and the graph does not start it: `big-orders` runs
/// with nothing to fix, and `view` stays Stopped. Started again, `view`
/// shows the rows of the new source only.
#[tokio::test]
async fn a_stopped_reader_of_a_query_whose_source_returns_stays_stopped_and_then_reads_the_new_source(
) -> anyhow::Result<()> {
    let plugins = plugins()?;
    let (lib, _old) = orders_and_big_orders(&plugins).await?;
    let view = lib.add_results_view("view", ["big-orders"]).await?;
    view.wait_rows("big-orders", |rows| rows.len() == 1, WAIT)
        .await?;
    lib.stop_component("view").await?;
    assert_eq!(state(&lib, "view").await?, LifecycleState::Stopped);
    remove_orders(&lib).await?;

    let (orders, new) = application::input(64);
    let readded = lib.add_source("orders", orders).await?;
    assert_eq!(
        plans(&readded.change),
        named(&[("big-orders", "Recreate/Reset"), ("view", "Recreate/Preserve"),])
    );
    let settled = tokio::time::timeout(WAIT, lib.settled(readded.revision())).await??;
    assert_eq!(settled.ended, ChangeEnd::Applied);
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Running);
    assert!(
        !settled
            .needs_fixing
            .iter()
            .any(|cause| cause.holds_back.contains(&"big-orders".to_owned())),
        "{:?}",
        settled.needs_fixing
    );
    assert_eq!(state(&lib, "view").await?, LifecycleState::Stopped);

    insert_order(&new, "o2", 2000).await?;
    assert_eq!(lib.start_component("view").await?, Started::Running);
    shows_only_o2(&view).await?;
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// With no reader, `big-orders` runs again once `orders` returns, and a
/// results view added afterwards shows the rows of the new source only.
#[tokio::test]
async fn a_query_with_no_reader_runs_again_when_its_source_returns() -> anyhow::Result<()> {
    let plugins = plugins()?;
    let (lib, _old) = orders_and_big_orders(&plugins).await?;
    remove_orders(&lib).await?;

    let (orders, new) = application::input(64);
    let readded = found(&lib, lib.add_source("orders", orders).await?).await?;
    assert_eq!(
        plans(&readded.change),
        named(&[("big-orders", "Recreate/Reset")])
    );
    assert!(readded.findings.will_wait.is_empty());
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Running);
    insert_order(&new, "o2", 2000).await?;
    let view = lib.add_results_view("view", ["big-orders"]).await?;
    shows_only_o2(&view).await?;
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// Two readers of `big-orders`, a results view and an `on_change` reaction
/// that takes the starting rows, both follow the new output when `orders`
/// returns.
#[tokio::test]
async fn every_reader_of_a_query_whose_source_returns_follows_the_new_output() -> anyhow::Result<()>
{
    let plugins = plugins()?;
    let (lib, _old) = orders_and_big_orders(&plugins).await?;
    let view = lib.add_results_view("view", ["big-orders"]).await?;
    view.wait_rows("big-orders", |rows| rows.len() == 1, WAIT)
        .await?;
    let (sent, mut emails) = mpsc::unbounded_channel();
    found(
        &lib,
        lib.add_reaction(
            "email",
            on_change(move |change: RowChange<BigOrder>| {
                let sent = sent.clone();
                async move {
                    let _ = sent.send(change);
                    Ok(())
                }
            })
            .with_starting_rows()
            .input("big-orders"),
        )
        .await?,
    )
    .await?;
    let first = tokio::time::timeout(WAIT, emails.recv())
        .await?
        .context("the reaction closed")?;
    assert_eq!(
        first,
        RowChange::Added(BigOrder {
            id: "o1".into(),
            total: 1500.0
        })
    );
    remove_orders(&lib).await?;

    let (orders, new) = application::input(64);
    let readded = found(&lib, lib.add_source("orders", orders).await?).await?;
    assert_eq!(
        plans(&readded.change),
        named(&[
            ("big-orders", "Recreate/Reset"),
            ("email", "Recreate/Preserve"),
            ("view", "Recreate/Preserve"),
        ])
    );
    for name in ["big-orders", "view", "email"] {
        assert_eq!(state(&lib, name).await?, LifecycleState::Running, "{name}");
    }
    insert_order(&new, "o2", 2000).await?;
    shows_only_o2(&view).await?;
    // The reaction is made whole from the new output: its next row is that
    // of `o2`, and no row of the old source comes again.
    let next = tokio::time::timeout(WAIT, emails.recv())
        .await?
        .context("the reaction closed")?;
    assert_eq!(
        next,
        RowChange::Added(BigOrder {
            id: "o2".into(),
            total: 2000.0
        })
    );
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// One merge puts `orders` again and a new text for `big-orders`: one
/// request that settles, and `view` is made whole from the new output. The
/// merge names `orders` by its kind only: the program gave its code when it
/// first added `orders`, and the graph builds a new source from it, which
/// holds nothing of the old one.
#[tokio::test]
async fn a_merge_that_returns_a_source_and_changes_its_query_makes_the_readers_whole(
) -> anyhow::Result<()> {
    let plugins = plugins()?;
    let (lib, old) = orders_and_big_orders(&plugins).await?;
    let view = lib.add_results_view("view", ["big-orders"]).await?;
    view.wait_rows("big-orders", |rows| rows.len() == 1, WAIT)
        .await?;
    remove_orders(&lib).await?;

    let (_, mut query) = lib.component_entry("big-orders")?;
    query
        .config
        .get_or_insert_with(Default::default)
        .insert("query".to_owned(), serde_json::json!(BIGGER_ORDERS));
    let mut part = orders_by_kind();
    part.continuous_models
        .insert("big-orders".to_owned(), query);
    let merged = found(&lib, lib.apply(Request::merge(part)).await?).await?;
    assert_eq!(
        plans(&merged.change),
        named(&[("big-orders", "Recreate/Reset"), ("view", "Recreate/Preserve"),])
    );
    assert!(merged.findings.will_wait.is_empty());
    for name in ["orders", "big-orders", "view"] {
        assert_eq!(state(&lib, name).await?, LifecycleState::Running, "{name}");
    }
    insert_order(&old, "o2", 2000).await?;
    insert_order(&old, "o3", 9000).await?;
    let rows = view
        .wait_rows(
            "big-orders",
            |rows| rows.iter().any(|row| row["id"] == "o3"),
            WAIT,
        )
        .await?;
    assert_eq!(
        rows,
        [serde_json::json!({"id": "o3", "total": 9000})],
        "only the rows of the new source under the new text"
    );
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// `orders` is renamed to `orders-v2` without its `id`: a removal and an
/// addition (the program adds `orders-v2` with its code, and removes
/// `orders`). `big-orders` waits for `orders`; a merge that makes it read
/// `orders-v2` lets it begin again from the new source, and `view` is made
/// whole from the new output.
#[tokio::test]
async fn a_query_moved_to_a_renamed_source_makes_its_readers_whole() -> anyhow::Result<()> {
    let plugins = plugins()?;
    let (lib, _old) = orders_and_big_orders(&plugins).await?;
    let view = lib.add_results_view("view", ["big-orders"]).await?;
    view.wait_rows("big-orders", |rows| rows.len() == 1, WAIT)
        .await?;
    let (orders, new) = application::input(64);
    found(&lib, lib.add_source("orders-v2", orders).await?).await?;
    remove_orders(&lib).await?;

    let moved = found(
        &lib,
        lib.update_component("big-orders", |entry| {
            entry.edit(|entry| {
                entry.inputs =
                    vec![drasi_lib::definition::InputEntry::Name("orders-v2".to_owned())];
            })
        })
        .await?,
    )
    .await?;
    assert_eq!(
        plans(&moved.change),
        named(&[("big-orders", "Recreate/Reset"), ("view", "Recreate/Preserve"),])
    );
    assert!(moved.findings.will_wait.is_empty());
    for name in ["orders-v2", "big-orders", "view"] {
        assert_eq!(state(&lib, name).await?, LifecycleState::Running, "{name}");
    }
    insert_order(&new, "o2", 2000).await?;
    shows_only_o2(&view).await?;
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// An input whose `qos` pipe keeps its journal on an absent store waits
/// only for the store, and names its producer by its ID. When the producer
/// is removed, the input waits for the producer's name as written, and for
/// the store.
#[tokio::test]
async fn removing_the_producer_of_an_input_that_waits_for_its_pipe_store_waits_for_the_name(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    let written = format!(
        "version: 1\nsources:\n  orders: {{kind: {SOURCE}}}\ncontinuousModels:\n  big-orders: {{kind: {MODEL}, bootstrap: none, inputs: [{{from: orders, pipe: {{kind: qos, stateStore: disk, capacity: 4}}}}]}}\n"
    );
    applied(&lib, yaml(&written)?).await?;
    let removed = found(&lib, lib.remove_component("orders").await?).await?;
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Blocked);
    let causes = lib.needs_fixing().await?;
    assert!(
        cause(&causes, "orders", &Problem::NotInGraph).is_some(),
        "{causes:?}"
    );
    assert!(
        cause(
            &causes,
            "big-orders",
            &Problem::ResourceMissing {
                resource: "store `disk`".into()
            }
        )
        .is_some(),
        "{causes:?}"
    );
    assert!(cause(&removed.findings.makes, "orders", &Problem::NotInGraph).is_some());
    assert_eq!(
        exported(&lib).await?.continuous_models["big-orders"].inputs,
        yaml(&written)?.continuous_models["big-orders"].inputs
    );

    applied(
        &lib,
        Request::merge(yaml(&format!(
            "version: 1\nstateStores:\n  disk: {{kind: drasi.state-store/memory}}\nsources:\n  orders: {{kind: {SOURCE}}}\n"
        ))?),
    )
    .await?;
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Running);
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// A merge gives the answer the whole definition with the same content
// gives.
// ---------------------------------------------------------------------

/// `big-orders` reads `orders` through a `qos` pipe with replay `recovery`
/// on the absent store `disk`, and waits for it. A merge that declares
/// `disk` as a store without `persistence` is refused as the whole
/// definition with that store is: with the same faults, at `big-orders`,
/// naming what it requires. Nothing changes.
#[tokio::test]
async fn a_merge_that_declares_a_store_a_waiting_component_cannot_use_is_refused_as_the_whole_definition(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    let entries = format!(
        "sources:\n  orders: {{kind: {SOURCE}}}\ncontinuousModels:\n  big-orders: {{kind: {MODEL}, bootstrap: none, inputs: [{{from: orders, pipe: {{kind: qos, stateStore: disk, capacity: 4, recovery: {{kind: replay, receiptCapacity: 4}}}}}}]}}\n"
    );
    let revision = applied(&lib, yaml(&format!("version: 1\n{entries}"))?).await?;
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Blocked);
    let store = "stateStores:\n  disk: {kind: drasi.state-store/memory}\n";
    let whole = lib
        .validate(&yaml(&format!("version: 1\n{store}{entries}"))?)
        .await?;
    assert!(!whole.faults.is_empty(), "the whole definition is refused");
    match lib
        .apply(Request::merge(yaml(&format!("version: 1\n{store}"))?))
        .await
    {
        Err(DrasiError::Refused(faults)) => {
            assert_eq!(faults.issues, whole.faults);
            assert!(
                faults.issues.iter().any(|fault| fault
                    .location
                    .starts_with("continuousModels.big-orders")
                    && fault.message.contains("persistence")),
                "{faults}"
            );
        }
        other => anyhow::bail!("expected a refusal, got {other:?}"),
    }
    assert_eq!(lib.configuration()?.revision, revision);
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Blocked);
    lib.shutdown().await.result?;
    Ok(())
}

/// `big-orders` waits for the producer `orders`; a merge adds a reaction
/// named `orders`, which has no output. The merge is answered as the whole
/// definition with that content is: refused with the same faults, and
/// nothing changes.
#[tokio::test]
async fn a_merge_that_adds_a_reaction_under_an_awaited_producer_name_is_answered_as_the_whole_definition(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = scripted_empty(&script).await?;
    let model = format!(
        "continuousModels:\n  big-orders: {{kind: {MODEL}, bootstrap: none, inputs: [orders]}}\n"
    );
    let revision = applied(&lib, yaml(&format!("version: 1\n{model}"))?).await?;
    let reaction = format!("reactions:\n  orders: {{kind: {REACTION}}}\n");
    let whole = lib
        .validate(&yaml(&format!("version: 1\n{model}{reaction}"))?)
        .await?;
    assert!(!whole.faults.is_empty(), "the whole definition: {whole:?}");
    match lib
        .apply(Request::merge(yaml(&format!("version: 1\n{reaction}"))?))
        .await
    {
        Err(DrasiError::Refused(faults)) => assert_eq!(faults.issues, whole.faults),
        other => anyhow::bail!("expected a refusal, got {other:?}"),
    }
    assert_eq!(lib.configuration()?.revision, revision);
    assert_eq!(state(&lib, "big-orders").await?, LifecycleState::Blocked);
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// An absent secret store or identity provider is a wait (graph_topology.qnt,
// T2, T4, V1, V2; `ScopeNotProvided`).
// ---------------------------------------------------------------------

/// The plugins of a host with the test identity provider, linked
/// statically.
fn provider_plugins() -> anyhow::Result<PluginRegistry> {
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(PluginLibrary::from_definition(
        drasi_identity_provider_test_fixture::plugin()?,
    )?)?;
    Ok(plugins)
}

/// A builder with the scripted kinds and a host that has the secret stores
/// `vault`, `other` and `spare` (each holds `smtp-password`) and the test
/// identity provider. A definition declares a store with
/// `{kind: drasi.secret-store/application}` under its name.
fn provider_builder(script: &Script) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
    let plugins = provider_plugins()?;
    let mut resources = drasi_host_sdk::management::HostManagementResources::new(
        &plugins,
        std::sync::Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    for store in ["vault", "other", "spare"] {
        resources = resources.with_application_provider(
            store,
            drasi_host_sdk::management::ApplicationProvider::SecretStore(std::sync::Arc::new(
                drasi_host_sdk::management::HostConfigurationResolver::new()
                    .with_secret("smtp-password", "a-password"),
            )),
        )?;
    }
    Ok(DrasiLib::builder()
        .with_component_factories(script.factories())
        .with_plugins(&plugins)
        .with_management_resources(std::sync::Arc::new(resources)))
}

/// A started instance of [`provider_builder`] with no configuration.
async fn provider_empty(script: &Script) -> anyhow::Result<DrasiLib> {
    let lib = provider_builder(script)?.build().await?;
    lib.start().await?;
    Ok(lib)
}

/// The running example with `email` written as `email`.
fn with_email(email: &str) -> String {
    format!(
        "version: 1\nsources:\n  orders: {{kind: {SOURCE}}}\ncontinuousModels:\n  big-orders: {{kind: {MODEL}, bootstrap: none, inputs: [orders]}}\nreactions:\n  email: {email}\n"
    )
}

/// `email` with its password from the scope's secret store.
fn unqualified_email() -> String {
    format!(
        "{{kind: {SECRET_REACTION}, inputs: [big-orders], config: {{password: \"${{secret:smtp-password}}\"}}}}"
    )
}

const VAULT: &str = "version: 1\nsecretStores:\n  vault: {kind: drasi.secret-store/application}\n";

fn missing(resource: &str) -> Problem {
    Problem::ResourceMissing {
        resource: resource.into(),
    }
}

/// The one cause of what needs fixing, at `email`, with `problem`.
async fn only_cause_at_email(lib: &DrasiLib, problem: &Problem) -> anyhow::Result<()> {
    let causes = lib.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "email");
    assert_eq!(&causes[0].problem, problem);
    assert_eq!(causes[0].fix, Fix::ProvideResource);
    assert_eq!(causes[0].holds_back, ["email"]);
    Ok(())
}

/// Test 1. `email` reads its password from the scope's secret store, and
/// no secret store is declared: the definition is accepted, `validate`
/// says that `email` will wait, `email` cannot be built (Pending) with one
/// cause, "a secret store", and `orders` and `big-orders` run. A merge that
/// declares one secret store builds and starts `email` in the same request,
/// under the same ID, and clears the cause.
#[tokio::test]
async fn a_secret_reference_with_no_secret_store_waits_until_a_merge_declares_one(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = provider_empty(&script).await?;
    let definition = yaml(&with_email(&unqualified_email()))?;
    let a_secret_store = missing("a secret store");
    let validation = lib.validate(&definition).await?;
    assert!(validation.faults.is_empty(), "{:?}", validation.faults);
    assert!(
        cause(&validation.will_wait, "email", &a_secret_store).is_some(),
        "{:?}",
        validation.will_wait
    );
    applied(&lib, definition).await?;
    assert_eq!(state(&lib, "email").await?, LifecycleState::Pending);
    for name in ["orders", "big-orders"] {
        assert_eq!(state(&lib, name).await?, LifecycleState::Running, "{name}");
    }
    only_cause_at_email(&lib, &a_secret_store).await?;
    assert_eq!(
        lib.needs_fixing().await?[0].to_string().lines().next(),
        Some("email: a secret store absent")
    );
    let id = lib.component("email").await?.id;

    let outcome = found(&lib, lib.apply(Request::merge(yaml(VAULT)?)).await?).await?;
    assert!(
        cause(&outcome.findings.clears, "email", &a_secret_store).is_some(),
        "{:?}",
        outcome.findings
    );
    assert_eq!(state(&lib, "email").await?, LifecycleState::Running);
    assert_eq!(lib.component("email").await?.id, id);
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// Test 2. `email` names the secret store `vault`, which is absent: it
/// waits for `vault` by name. A merge that declares another store does not
/// resolve it; a merge that declares `vault` does.
#[tokio::test]
async fn a_secret_reference_to_an_absent_named_store_waits_for_that_store() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = provider_empty(&script).await?;
    applied(
        &lib,
        yaml(&with_email(&format!(
            "{{kind: {SECRET_REACTION}, inputs: [big-orders], config: {{password: \"${{secret:vault/smtp-password}}\"}}}}"
        )))?,
    )
    .await?;
    let vault = missing("secret store `vault`");
    assert_eq!(state(&lib, "email").await?, LifecycleState::Pending);
    only_cause_at_email(&lib, &vault).await?;

    applied(
        &lib,
        Request::merge(yaml(
            "version: 1\nsecretStores:\n  other: {kind: drasi.secret-store/application}\n",
        )?),
    )
    .await?;
    assert_eq!(state(&lib, "email").await?, LifecycleState::Pending);
    only_cause_at_email(&lib, &vault).await?;

    applied(&lib, Request::merge(yaml(VAULT)?)).await?;
    assert_eq!(state(&lib, "email").await?, LifecycleState::Running);
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// Test 3. `email` is of a kind that requires `secrets` of its scope and
/// has no secret setting: with no secret store it cannot be built, with the
/// cause "a secret store"; a merge that declares one builds and starts it.
#[tokio::test]
async fn a_kind_that_requires_secrets_of_its_scope_waits_for_a_secret_store() -> anyhow::Result<()>
{
    let script = Script::default();
    let lib = provider_empty(&script).await?;
    applied(
        &lib,
        yaml(&with_email(&format!(
            "{{kind: {SECRETS_REACTION}, inputs: [big-orders]}}"
        )))?,
    )
    .await?;
    assert_eq!(state(&lib, "email").await?, LifecycleState::Pending);
    only_cause_at_email(&lib, &missing("a secret store")).await?;

    applied(&lib, Request::merge(yaml(VAULT)?)).await?;
    assert_eq!(state(&lib, "email").await?, LifecycleState::Running);
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// Test 4. `email` and `signer` are of a kind that requires `identity` of
/// its scope. With no identity provider, `email` waits for "an identity
/// provider"; `signer` names the absent provider `corp` and has that one
/// cause, not the unnamed one beside it. A merge that declares `corp`
/// builds and starts both.
#[tokio::test]
async fn a_kind_that_requires_identity_of_its_scope_waits_for_an_identity_provider(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = provider_empty(&script).await?;
    applied(
        &lib,
        yaml(&format!(
            "{}  signer: {{kind: {SIGNED_REACTION}, inputs: [big-orders], identity: corp}}\n",
            with_email(&format!(
                "{{kind: {SIGNED_REACTION}, inputs: [big-orders]}}"
            ))
        ))?,
    )
    .await?;
    let unnamed = missing("an identity provider");
    let corp = missing("identity provider `corp`");
    for name in ["email", "signer"] {
        assert_eq!(state(&lib, name).await?, LifecycleState::Pending, "{name}");
    }
    let causes = lib.needs_fixing().await?;
    assert_eq!(causes.len(), 2, "{causes:?}");
    assert!(cause(&causes, "email", &unnamed).is_some(), "{causes:?}");
    assert!(cause(&causes, "signer", &corp).is_some(), "{causes:?}");

    applied(
        &lib,
        Request::merge(yaml(
            "version: 1\nidentityProviders:\n  corp: {kind: drasi.identity-provider/test, config: {username: drasi}}\n",
        )?),
    )
    .await?;
    for name in ["email", "signer"] {
        assert_eq!(state(&lib, name).await?, LifecycleState::Running, "{name}");
    }
    assert!(lib.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// Test 5. Two secret stores and an unqualified reference are ambiguous:
/// the whole definition is refused, and so is a merge that declares the two
/// stores while `email` waits for the scope's store, with the same faults.
/// The revision does not move.
#[tokio::test]
async fn a_merge_that_declares_two_secret_stores_for_an_unqualified_reference_is_refused(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = provider_empty(&script).await?;
    let stores = "secretStores:\n  vault: {kind: drasi.secret-store/application}\n  other: {kind: drasi.secret-store/application}\n";
    let revision = applied(&lib, yaml(&with_email(&unqualified_email()))?).await?;
    let whole = lib
        .validate(&yaml(&format!(
            "{}{stores}",
            with_email(&unqualified_email())
        ))?)
        .await?;
    assert!(
        whole
            .faults
            .iter()
            .any(|fault| fault.location == "reactions.email.config.password"
                && fault.message.contains("ambiguous")),
        "{:?}",
        whole.faults
    );
    match lib
        .apply(Request::merge(yaml(&format!("version: 1\n{stores}"))?))
        .await
    {
        Err(DrasiError::Refused(faults)) => assert_eq!(faults.issues, whole.faults),
        other => anyhow::bail!("expected a refusal, got {other:?}"),
    }
    assert_eq!(lib.configuration()?.revision, revision);
    assert_eq!(state(&lib, "email").await?, LifecycleState::Pending);
    lib.shutdown().await.result?;
    Ok(())
}

/// Test 6. A builder's definition whose `email` waits for a secret store
/// seeds the instance: the start succeeds, `email` is Pending and nothing
/// failed its creation.
#[tokio::test]
async fn a_seeded_definition_that_waits_for_a_secret_store_starts() -> anyhow::Result<()> {
    let script = Script::default();
    let lib = provider_builder(&script)?
        .with_definition(yaml(&with_email(&unqualified_email()))?)
        .build()
        .await?;
    lib.start().await?;
    crate::support::scripted::wait_status(&lib, "big-orders", LifecycleState::Running).await;
    assert_eq!(state(&lib, "email").await?, LifecycleState::Pending);
    for info in lib
        .components(drasi_lib::status::ComponentFilter::all())
        .await?
    {
        assert_ne!(info.state, LifecycleState::CreationFailed, "{}", info.name);
    }
    only_cause_at_email(&lib, &missing("a secret store")).await?;
    lib.shutdown().await.result?;
    Ok(())
}

/// Test 7. The export of a definition whose references wait writes each as
/// it was written, the scope's unqualified and a named store's with its
/// store, and applying the export changes nothing.
#[tokio::test]
async fn the_export_of_a_waiting_definition_gives_its_secret_references_as_written(
) -> anyhow::Result<()> {
    let script = Script::default();
    let lib = provider_empty(&script).await?;
    let written = format!(
        "{}  audit: {{kind: {SECRET_REACTION}, inputs: [big-orders], config: {{password: \"${{secret:vault/smtp-password}}\"}}}}\n",
        with_email(&unqualified_email())
    );
    let revision = applied(&lib, yaml(&written)?).await?;
    let export = exported(&lib).await?;
    let password = |name: &str| -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&export.reactions[name].config)?["password"].clone())
    };
    assert_eq!(password("email")?, "${secret:smtp-password}");
    assert_eq!(password("audit")?, "${secret:vault/smtp-password}");
    let outcome = lib.apply(export).await?;
    assert_eq!(outcome.revision(), revision, "the export changes nothing");
    lib.shutdown().await.result?;
    Ok(())
}

/// Decision 5: `email` runs with its password from `vault`; the whole
/// definition without `vault` is applied.
#[tokio::test]
async fn a_whole_definition_without_the_secret_store_a_running_component_uses() -> anyhow::Result<()>
{
    let script = Script::default();
    let lib = provider_empty(&script).await?;
    let without = with_email(&unqualified_email());
    applied(
        &lib,
        yaml(&format!(
            "{without}secretStores:\n  vault: {{kind: drasi.secret-store/application}}\n"
        ))?,
    )
    .await?;
    assert_eq!(state(&lib, "email").await?, LifecycleState::Running);
    let answer = lib.apply(yaml(&without)?).await;
    let outcome = match answer {
        Ok(outcome) => outcome,
        Err(error) => anyhow::bail!("the definition without `vault` is refused: {error}"),
    };
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision())).await;
    let info = lib.component("email").await?;
    assert_eq!(
        info.state,
        LifecycleState::Pending,
        "settled {settled:?}; findings {:?}; email {info:?}; needs fixing {:?}",
        outcome.findings,
        lib.needs_fixing().await?
    );
    found(&lib, outcome).await?;
    only_cause_at_email(&lib, &missing("a secret store")).await?;
    lib.shutdown().await.result?;
    Ok(())
}
