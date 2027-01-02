// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib's change API, as a host uses it: the examples of the API
//! design and one test for each shortcut, through the public API only.
//! The owner's decisions on this API are line 108 of
//! `lib/spec/rules/decisions.md`, and the API as it reads today is section 3
//! of `lib/spec/overhaul/call-sites.md`. The Continuous Query examples run
//! the real query component over a scripted source; the others run the
//! scripted components of `drasi-scripted-components`.
//!
//! The running example is the source `orders`, the Continuous Query
//! `big-orders` reading it and the reaction `email` reading the query.

use crate::support::query::Plugins;
use crate::support::ExternalIds as _;
use crate::support::HostAccess as _;
use std::{sync::Arc, time::Duration};

use anyhow::Context as _;
use drasi_lib::definition::{
    ExportOptions, GraphDefinition, GraphDefinitionExt, ProviderDescriptor, ProviderRegistry,
    ResourceRole, RoleSection,
};
use drasi_lib::graph::{
    ConfigurationSchema, ImplementationIdentity, KindCapabilities, LifecycleState,
};
use drasi_lib::management::{ApplyOutcome, Request};
use drasi_lib::status::{Cause, ChangeEnd, ChangeStatus, Fix, Problem};
use drasi_lib::{DrasiError, DrasiLib, Entry, Query};
use futures::StreamExt as _;

use drasi_contracts::contract::{Error, Loss};
use drasi_scripted_components::{Hook, Scripts};

use super::new_data_path::builder;
use crate::support::{kept_store::KeptStore, query, MODEL, REACTION, SOURCE};

const BIG_ORDERS: &str = "MATCH (o:Order) WHERE o.total > 1000 RETURN o.id AS id, o.total AS total";
const BIGGER_ORDERS: &str =
    "MATCH (o:Order) WHERE o.total > 5000 RETURN o.id AS id, o.total AS total";
const WAIT: Duration = Duration::from_secs(30);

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

async fn scripted_running(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let lib = builder(scripts, &scripted(true).to_yaml()).build().await?;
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

/// (c) Change a query's text: read the entry, edit it, send it back at the
/// revision it was read, then wait for the change to settle.
#[tokio::test]
async fn c_change_a_querys_text() -> anyhow::Result<()> {
    let lib = query::builder()
        .with_source("orders", Entry::kind(SOURCE))
        .with_continuous_model("big-orders", Query::cypher(BIG_ORDERS).input("orders"))
        .build()
        .await?;
    lib.start().await?;

    let outcome = lib
        .update_component("big-orders", |entry| entry.setting("query", BIGGER_ORDERS))
        .await?;

    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;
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
    let scripts = Scripts::new();
    let orders = format!("version: 1\nsources:\n  orders:\n    kind: {SOURCE}\n");
    let lib = builder(&scripts, &orders).build().await?;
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
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;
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
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;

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
/// built. That changes nothing in `big-orders` and `email` (P4), so the cause
/// at `orders` holds back only itself.
#[tokio::test]
async fn f_ask_a_broken_instance_what_needs_fixing() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    scripts
        .script("orders")
        .fail_next(Hook::Build, Error::permanent("scripted terminal failure"));
    let lib = builder(&scripts, &scripted(true).to_yaml()).build().await?;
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
    assert_eq!(cause.holds_back, ["orders"]);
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
    let scripts = Scripts::new();
    scripts
        .script("orders")
        .fail_next(Hook::Start, Error::permanent("scripted terminal failure"));
    let lib = builder(&scripts, &scripted(true).to_yaml()).build().await?;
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
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;
    let big_orders = scripts.script("big-orders");
    big_orders.loses(Ok(Loss::None));
    big_orders.fail_next(
        Hook::SettingsChanged,
        Error::permanent("scripted refusal of the update"),
    );
    let outcome = lib
        .update_component("big-orders", |entry| entry.setting("setting", 2))
        .await?;
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;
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
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;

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
    tokio::time::timeout(WAIT, lib.settled(removed.revision)).await??;
    assert!(lib.component("email").await.is_err());

    let outcome = lib.apply_snapshot("before-sale").await?;
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;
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
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;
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
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;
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
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;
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
async fn update_component_sends_one_entry_at_the_revision_it_read() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;
    let outcome = lib
        .update_component("email", |entry| entry.setting("setting", 7))
        .await?;
    tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;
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
    let stale = outcome.revision - 1;
    match lib
        .update_component("email", |entry| entry.setting("setting", 8))
        .expected_revision(stale)
        .await
    {
        Err(DrasiError::RevisionConflict { expected, actual }) => {
            assert_eq!(expected, stale);
            assert_eq!(actual, outcome.revision);
        }
        other => anyhow::bail!("expected RevisionConflict, got {other:?}"),
    }
    lib.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn remove_component_removes_one_entry_and_is_refused_for_an_unknown_name(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;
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
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;
    // No snapshot can have an empty name.
    for unknown in ["nothing", ""] {
        match lib.apply_snapshot(unknown).await {
            Err(DrasiError::NotFound { name }) => assert_eq!(name, unknown),
            other => anyhow::bail!("expected NotFound, got {other:?}"),
        }
    }
    lib.shutdown().await.result?;
    Ok(())
}

/// The snapshot is there, so the answer is the error of the store.
#[tokio::test]
async fn apply_snapshot_says_that_the_store_cannot_read_it() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let store = KeptStore::default();
    let lib = builder(&scripts, &scripted(true).to_yaml())
        .with_configuration_store(Arc::new(store.clone()))
        .build()
        .await?;
    lib.save_snapshot("before-sale").await?;
    store.reads_no_snapshot();
    let error = match lib.apply_snapshot("before-sale").await {
        Err(error) => error,
        Ok(outcome) => anyhow::bail!("the store cannot read it: {outcome:?}"),
    };
    assert!(matches!(error, DrasiError::Store(_)), "{error:?}");
    let told = format!("{:#}", anyhow::Error::from(error));
    assert!(told.contains("the disk cannot be read"), "{told}");
    lib.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// Operations on one component and the reads.
// ---------------------------------------------------------------------

#[tokio::test]
async fn start_and_stop_one_component_by_name() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;
    lib.stop_component("email").await?;
    assert_eq!(
        lib.component("email").await?.state,
        drasi_lib::graph::LifecycleState::Stopped
    );
    assert_eq!(
        lib.start_component("email").await?,
        drasi_lib::status::Started::Running
    );
    // It runs already.
    assert_eq!(
        lib.start_component("email").await?,
        drasi_lib::status::Started::Running
    );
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

/// A partial definition that puts one entry and removes another is one
/// request: no expected revision is implied, and a removal is never refused
/// for what a reader requires: a reader of a removed component that the
/// request does not put again waits for it (`graph_topology.qnt`, T3).
#[tokio::test]
async fn a_merge_with_removals_is_one_request() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;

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
    tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;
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
    let scripts = Scripts::new();
    scripts
        .script("orders")
        .fail_next(Hook::Start, Error::permanent("scripted terminal failure"));
    let lib = builder(&scripts, &scripted(true).to_yaml()).build().await?;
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
    // A failed source does not hide the graph.
    let graph = lib.graph().await.context("graph")?;
    let all = lib
        .components(drasi_lib::status::ComponentFilter::all())
        .await?
        .len();
    assert_eq!(graph.components.len(), all);
    lib.shutdown().await.result.context("shutdown")?;
    Ok(())
}

/// `graph()` works on a broken graph: the source that failed and the one that runs are both
/// in it, each with its state and its ports.
#[tokio::test]
async fn graph_names_a_failed_source_and_keeps_the_others() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    scripts
        .script("orders")
        .fail_next(Hook::Start, Error::permanent("scripted terminal failure"));
    let yaml = format!(
        "version: 1\nsources:\n  orders:\n    kind: {SOURCE}\n  returns:\n    kind: {SOURCE}\n"
    );
    let lib = builder(&scripts, &yaml).build().await?;
    let _ = lib.start().await;
    let revision = lib.configuration()?.revision;
    tokio::time::timeout(WAIT, lib.settled(revision)).await??;

    let graph = lib.graph().await.context("graph on a broken instance")?;
    let of_each: Vec<_> = graph
        .components
        .iter()
        .map(|it| (it.name.as_str(), it.state, it.ports.len()))
        .collect();
    let expected = [("orders", LifecycleState::Failed, 1), ("returns", LifecycleState::Running, 1)];
    assert_eq!(of_each, expected);
    // The read of the one source gives what its ports declare, here nothing.
    assert!(lib.component_schema("orders").await?.is_empty());
    lib.shutdown().await.result?;
    Ok(())
}

/// `component_schema` gives the schemas that the OUT ports of one component declare, and
/// they are the schemas of the same ports in `graph()`.
#[tokio::test]
async fn component_schema_gives_what_graph_has_for_the_out_ports() -> anyhow::Result<()> {
    let yaml = format!(
        "version: 1\nsources:\n  orders:\n    kind: {SOURCE}\n    config: {{ outputs: [refunded, paid] }}\n    ports: {{ refunded: {{ schema: {{ nodes: [{{ label: Order }}] }} }} }}\n"
    );
    let lib = builder(&Scripts::new(), &yaml).build().await?;
    let schemas = lib.component_schema("orders").await?;
    let expected = serde_json::json!({ "refunded": { "nodes": [{ "label": "Order" }] } });
    assert_eq!(serde_json::to_value(&schemas)?, expected);
    let graph = lib.graph().await?;
    let orders = graph.components.iter().find(|it| it.name == "orders");
    let ports = orders.context("orders is in the graph")?.ports.clone();
    let of_graph: std::collections::BTreeMap<_, _> = ports
        .into_iter()
        .filter_map(|port| Some((port.name, port.schema?)))
        .collect();
    assert_eq!(schemas, of_graph);
    assert!(matches!(
        lib.component_schema("nothing").await,
        Err(DrasiError::NotFound { name }) if name == "nothing"
    ));
    lib.shutdown().await.result?;
    Ok(())
}

/// `watch()` holds the instance weakly: it ends when the instance shuts
/// down, and it does not keep a dropped instance alive.
#[tokio::test]
async fn watch_ends_at_shutdown_and_keeps_nothing_alive() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;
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

    let other = scripted_running(&Scripts::new()).await?;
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
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;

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
    let scripts = Scripts::new();
    let lib = builder(&scripts, &scripted(false).to_yaml())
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
    tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;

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
    let scripts = Scripts::new();
    let lib = scripted_running(&scripts).await?;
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
    let lib = query::builder()
        .with_source("orders", Entry::kind(SOURCE))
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
    tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await??;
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
    let scripts = Scripts::new();
    let id = "6d1b6f43-7a43-4c45-9d0e-5a3f9e1b2c01";
    let refused = builder(&scripts, &seeded_with_an_id(id)).build().await;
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
    let scripts = Scripts::new();
    let id = "6d1b6f43-7a43-4c45-9d0e-5a3f9e1b2c02";
    let lib = builder(&scripts, &seeded_with_an_id(id))
        .with_external_component_ids()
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

/// A scripted instance with no configuration and the host's resolver of
/// declared stores, started.
async fn scripted_empty(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let lib = query::builder()
        .with_id(scripts.instance().as_str())
        .with_plugins(&Plugins::new(std::sync::Arc::new(
            crate::support::definition::host_resources(),
        )))
        .build()
        .await?;
    lib.start().await?;
    Ok(lib)
}

/// Applies `request` and waits until the change has settled; what the
/// answer says will wait is then what needs fixing ([`found`]).
async fn applied(lib: &DrasiLib, request: impl Into<Request>) -> anyhow::Result<u64> {
    Ok(found(lib, lib.apply(request).await?).await?.revision)
}

/// Waits until the change of `outcome` has settled and checks the rule that
/// ties the answer to the graph (`graph_topology.qnt`, V2): with nothing
/// failed and nothing stopped, what the answer says will wait is the list
/// of what needs fixing, in the same order.
async fn found(lib: &DrasiLib, outcome: ApplyOutcome) -> anyhow::Result<ApplyOutcome> {
    let settled = match tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await {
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
                outcome.revision,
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
    let scripts = Scripts::new();
    let lib = scripted_empty(&scripts).await?;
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
    let scripts = Scripts::new();
    let lib = scripted_empty(&scripts).await?;
    applied(
        &lib,
        yaml(&format!(
            "version: 1\nsources:\n  orders: {{kind: {SOURCE}}}\ncontinuousModels:\n  big-orders: {{kind: {MODEL}, config: {{accepts: [stateStore]}}, stateStore: disk, bootstrap: none, inputs: [orders]}}\nreactions:\n  email: {{kind: {REACTION}, inputs: [big-orders]}}\n"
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

/// A component whose identity provider is absent cannot be built
/// (Pending); what needs fixing names the provider.
#[tokio::test]
async fn a_component_with_an_absent_identity_provider_is_pending() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = scripted_empty(&scripts).await?;
    applied(
        &lib,
        yaml(&format!(
            "version: 1\ncontinuousModels:\n  big-orders: {{kind: {MODEL}, config: {{accepts: [identity]}}, identity: corp}}\n"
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
    let scripts = Scripts::new();
    let lib = scripted_empty(&scripts).await?;
    applied(
        &lib,
        yaml(&format!(
            "version: 1\ndefaults: {{stateStore: {{continuousModels: disk}}}}\nsources:\n  orders: {{kind: {SOURCE}}}\ncontinuousModels:\n  totals: {{kind: {MODEL}, config: {{accepts: [stateStore]}}, bootstrap: none, inputs: [orders]}}\n  late: {{kind: {MODEL}, bootstrap: none, inputs: [orders]}}\n"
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
    let scripts = Scripts::new();
    let lib = scripted_empty(&scripts).await?;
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
    let scripts = Scripts::new();
    let lib = scripted_empty(&scripts).await?;
    let written = format!(
        "version: 1\nsources:\n  stock: {{kind: {SOURCE}}}\ncontinuousModels:\n  late: {{kind: {MODEL}, config: {{inputs: [old, back]}}, bootstrap: none, inputs: [{{from: stock, toPort: old}}, {{from: refunds, toPort: back}}]}}\n  big: {{kind: {MODEL}, bootstrap: none, inputs: [orders]}}\n  returned: {{kind: {MODEL}, bootstrap: none, inputs: [returns.out]}}\n"
    );
    let revision = applied(&lib, yaml(&written)?).await?;
    let export = exported(&lib).await?;
    for name in ["late", "big", "returned"] {
        assert_eq!(
            export.continuous_models[name].inputs,
            yaml(&written)?.continuous_models[name].inputs
        );
    }
    let outcome = lib.apply(export).await?;
    assert_eq!(outcome.revision, revision, "the export changes nothing");
    lib.shutdown().await.result?;
    Ok(())
}

/// One name declared for two components in two role sections is refused;
/// nothing is built and the revision does not move.
#[tokio::test]
async fn one_name_in_two_role_sections_is_refused() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = scripted_empty(&scripts).await?;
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
    let scripts = Scripts::new();
    let lib = scripted_empty(&scripts).await?;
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
    let scripts = Scripts::new();
    let lib = scripted_empty(&scripts).await?;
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
    let scripts = Scripts::new();
    let lib = scripted_empty(&scripts).await?;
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

// ---------------------------------------------------------------------
// A merge gives the answer the whole definition with the same content
// gives.
// ---------------------------------------------------------------------

/// `big-orders` waits for the producer `orders`; a merge adds a reaction
/// named `orders`, which has no output. The merge is answered as the whole
/// definition with that content is: refused with the same faults, and
/// nothing changes.
#[tokio::test]
async fn a_merge_that_adds_a_reaction_under_an_awaited_producer_name_is_answered_as_the_whole_definition(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = scripted_empty(&scripts).await?;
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

/// The provider kinds of the host: the identity provider
/// `drasi.identity-provider/test`.
fn provider_kinds() -> anyhow::Result<ProviderRegistry> {
    ProviderRegistry::with([ProviderDescriptor {
        role: ResourceRole::IdentityProvider,
        implementation: ImplementationIdentity::try_new("drasi.identity-provider/test", "1")?,
        configuration_version: 1,
        configuration: ConfigurationSchema {
            fields: Default::default(),
            allow_additional: true,
        },
        json_schema: None,
        kind_capabilities: KindCapabilities::new(),
        declare: None,
        validate: None,
    }])
}

/// A builder with the scripted kinds and a host that has the secret stores
/// `vault`, `other` and `spare` (each holds `smtp-password`) and the test
/// identity provider. A definition declares a store with
/// `{kind: drasi.secret-store/application}` under its name.
fn provider_builder(scripts: &Scripts) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
    let mut resources = crate::support::definition::host_resources();
    for store in ["vault", "other", "spare"] {
        resources = resources.with_secret(store, "smtp-password", "a-password");
    }
    Ok(query::builder()
        .with_id(scripts.instance().as_str())
        .with_plugins(&Plugins::new(std::sync::Arc::new(resources)).providers(provider_kinds()?)))
}

/// A started instance of [`provider_builder`] with no configuration.
async fn provider_empty(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let lib = provider_builder(scripts)?.build().await?;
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
        "{{kind: {REACTION}, inputs: [big-orders], config: {{password: \"${{secret:smtp-password}}\"}}}}"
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
    let scripts = Scripts::new();
    let lib = provider_empty(&scripts).await?;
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

/// A password from an environment variable that is not set: `email` waits, and the cause
/// names the setting and the reference.
#[tokio::test]
async fn a_password_whose_variable_is_not_set_makes_the_component_wait() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = provider_empty(&scripts).await?;
    let email = format!(
        "{{kind: {REACTION}, inputs: [big-orders], config: {{password: \"${{env:EMAIL_PASSWORD_NOT_SET}}\"}}}}"
    );
    applied(&lib, yaml(&with_email(&email))?).await?;
    assert_eq!(state(&lib, "email").await?, LifecycleState::Pending);
    let causes = lib.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(
        causes[0].to_string().lines().next(),
        Some(
            "email: `${env:EMAIL_PASSWORD_NOT_SET}` has no value, because the environment \
             variable EMAIL_PASSWORD_NOT_SET is not set (`config.password` names it)"
        )
    );
    assert_eq!(causes[0].fix, Fix::ChangeDefinition);
    lib.shutdown().await.result?;
    Ok(())
}

/// Test 2. `email` names the secret store `vault`, which is absent: it
/// waits for `vault` by name. A merge that declares another store does not
/// resolve it; a merge that declares `vault` does.
#[tokio::test]
async fn a_secret_reference_to_an_absent_named_store_waits_for_that_store() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = provider_empty(&scripts).await?;
    applied(
        &lib,
        yaml(&with_email(&format!(
            "{{kind: {REACTION}, inputs: [big-orders], config: {{password: \"${{secret:vault/smtp-password}}\"}}}}"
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

/// Test 3. `email` and `signer` are of a kind that requires `identity` of
/// its scope, and both name the absent provider `corp`: each waits, with that one
/// cause. A merge that declares `corp` builds and starts both.
#[tokio::test]
async fn a_kind_that_requires_identity_of_its_scope_waits_for_an_identity_provider(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = provider_empty(&scripts).await?;
    applied(
        &lib,
        yaml(&format!(
            "{}  signer: {{kind: {REACTION}, config: {{needs: [identity]}}, inputs: [big-orders], identity: corp}}\n",
            with_email(&format!(
                "{{kind: {REACTION}, config: {{needs: [identity]}}, inputs: [big-orders], identity: corp}}"
            ))
        ))?,
    )
    .await?;
    let corp = missing("identity provider `corp`");
    for name in ["email", "signer"] {
        assert_eq!(state(&lib, name).await?, LifecycleState::Pending, "{name}");
    }
    let causes = lib.needs_fixing().await?;
    assert_eq!(causes.len(), 2, "{causes:?}");
    for name in ["email", "signer"] {
        let cause = cause(&causes, name, &corp).context("a cause that names `corp`")?;
        assert_eq!(cause.fix, Fix::ProvideResource);
    }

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

/// Test 4. Two secret stores and an unqualified reference are ambiguous:
/// the whole definition is refused, and so is a merge that declares the two
/// stores while `email` waits for the scope's store, with the same faults.
/// The revision does not move.
#[tokio::test]
async fn a_merge_that_declares_two_secret_stores_for_an_unqualified_reference_is_refused(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = provider_empty(&scripts).await?;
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

/// Test 5. A builder's definition whose `email` waits for a secret store
/// seeds the instance: the start succeeds, `email` is Pending and nothing
/// failed its creation.
#[tokio::test]
async fn a_seeded_definition_that_waits_for_a_secret_store_starts() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = provider_builder(&scripts)?
        .with_definition(yaml(&with_email(&unqualified_email()))?)
        .build()
        .await?;
    lib.start().await?;
    crate::support::wait_status(&lib, "big-orders", LifecycleState::Running).await;
    tokio::time::timeout(WAIT, lib.settled(lib.configuration()?.revision)).await??;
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

/// Test 6. The export of a definition whose references wait writes each as
/// it was written, the scope's unqualified and a named store's with its
/// store, and applying the export changes nothing.
#[tokio::test]
async fn the_export_of_a_waiting_definition_gives_its_secret_references_as_written(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let lib = provider_empty(&scripts).await?;
    let written = format!(
        "{}  audit: {{kind: {REACTION}, inputs: [big-orders], config: {{password: \"${{secret:vault/smtp-password}}\"}}}}\n",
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
    assert_eq!(outcome.revision, revision, "the export changes nothing");
    lib.shutdown().await.result?;
    Ok(())
}

/// Decision 5: `email` runs with its password from `vault`; the whole
/// definition without `vault` is applied.
#[tokio::test]
async fn a_whole_definition_without_the_secret_store_a_running_component_uses() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let lib = provider_empty(&scripts).await?;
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
    let settled = tokio::time::timeout(WAIT, lib.settled(outcome.revision)).await;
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
