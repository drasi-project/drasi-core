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
use drasi_lib::management::Request;
use drasi_lib::status::{ChangeEnd, ChangeStatus, Fix, Problem};
use drasi_lib::{DrasiError, DrasiLib, Entry, Query};
use futures::StreamExt as _;
use tokio::sync::mpsc;

use crate::support::scripted::{Hook, Outcome, Script, UpdateAnswer, MODEL, REACTION, SOURCE};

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
/// request: no expected revision is implied, and a reader of a removed
/// component that the request does not put again refuses it.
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

    match lib.apply(Request::removal("big-orders")).await {
        Err(DrasiError::Refused(faults)) => assert!(
            faults
                .issues
                .iter()
                .any(|fault| fault.message.contains("`email`")),
            "{faults}"
        ),
        other => anyhow::bail!("expected a refusal, got {other:?}"),
    }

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
/// refuse the removal: it loses that input (4.7).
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
    tokio::time::timeout(WAIT, lib.settled(removed.revision())).await??;
    assert!(matches!(
        lib.component("big-orders").await,
        Err(DrasiError::NotFound { .. })
    ));
    assert!(lib.component("host.watch").await.is_ok());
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
