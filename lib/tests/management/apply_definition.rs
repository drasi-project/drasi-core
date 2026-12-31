// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Applying, previewing and merging definitions on a memory instance, the
//! words a request carries and making values permanent (7, 8.2).

use crate::support::HostAccess as _;
use drasi_lib::management::Request;
use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::Context;
use drasi_contracts::configuration_change::{
    ChangeDirective, ChangeRecord, ConfigurationChange, ConfigurationOperation,
};
use drasi_contracts::contract::{Data, Loss};
use drasi_lib::definition::{DefinitionError, ExportOptions, GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::*;
use drasi_lib::management::{ApplyMode, ApplyOptions, DesiredInstance, PermanentValues};
use drasi_lib::DrasiLib;
use drasi_scripted_components::{Hook, Scripts, With};

use crate::support::definition::{self, id};

/// A source, a query reading it and a reaction reading the query.
const FIRST: &str = r#"
version: 1
sources:
  orders: {kind: test.source/scripted}
continuousModels:
  late:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.late RETURN o.id AS id"}
  totals:
    kind: drasi.continuous-model/query
    description: How many orders there are.
    bootstrap: none
    inputs: [orders]
    config: {query: "MATCH (o:Order) RETURN count(o) AS total"}
reactions:
  alerts: {kind: test.reaction/scripted, inputs: [late]}
"#;

async fn instance(yaml: &str) -> anyhow::Result<DrasiLib> {
    Ok(definition::builder(yaml).build().await?)
}

/// Waits until the instance has converged on its current revision.
async fn converged(core: &DrasiLib) -> anyhow::Result<()> {
    let mut last = None;
    let waited = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let status = core.reconcile().await?;
            if status.converged() {
                return Ok::<_, anyhow::Error>(());
            }
            last = Some(status);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    match waited {
        Ok(result) => result,
        Err(_) => anyhow::bail!(
            "the instance did not converge: {last:?}; pending {:?}",
            core.configuration()?.pending_updates
        ),
    }
}

/// The exact export of `core`'s configuration.
async fn exported(core: &DrasiLib) -> anyhow::Result<GraphDefinition> {
    Ok(core.export_definition(ExportOptions::default()).await?)
}

/// Sources that keep their state on the store `main`, which the program supplies,
/// and one that keeps nothing. `ledger` has a secret and a value of a parameter.
const KEEPERS: &str = r#"
version: 1
parameters:
  LIMIT: {default: 5}
  UNUSED: {default: 1}
stateStores:
  main: {kind: drasi.state-store/application}
sources:
  ledger:
    kind: test.source/scripted
    version: "1"
    stateStore: main
    config: {accepts: [stateStore], password: "${env:KEEPER_TOKEN}", setting: "${param:LIMIT}"}
  journal:
    kind: test.source/scripted
    version: "1"
    stateStore: main
    config: {accepts: [stateStore]}
  scratch:
    kind: test.source/scripted
    version: "1"
"#;

async fn keepers(scripts: &Scripts) -> anyhow::Result<(DrasiLib, tempfile::TempDir)> {
    std::env::set_var("KEEPER_TOKEN", "s3cret");
    let store = tempfile::tempdir()?;
    let core = definition::builder(KEEPERS)
        .with_id(scripts.instance().as_str())
        .with_state_store(
            "main",
            Arc::new(drasi_state_store_rocksdb::testing::provider(store.path())),
        );
    Ok((core.build().await?, store))
}

fn definition(yaml: &str) -> GraphDefinition {
    GraphDefinition::from_yaml(yaml).expect("a definition")
}

fn components(change: &ConfigurationChange) -> Vec<(&'static str, String)> {
    change
        .operations
        .iter()
        .filter_map(|operation| {
            let (kind, record) = match operation {
                ConfigurationOperation::Added { record } => ("added", record),
                ConfigurationOperation::Updated { after, .. } => ("updated", after),
                ConfigurationOperation::Deleted { before } => ("deleted", before),
            };
            match record {
                ChangeRecord::Component(component) => Some((kind, component.name.clone())),
                _ => None,
            }
        })
        .collect()
}

/// The locations of a refused request's problems.
fn locations(error: &drasi_lib::DrasiError) -> Vec<String> {
    let cause = match error {
        drasi_lib::DrasiError::Refused(cause) => cause,
        _ => std::error::Error::source(error)
            .and_then(|source| source.downcast_ref::<DefinitionError>())
            .unwrap_or_else(|| panic!("a refusal located in the definition: {error:#}")),
    };
    cause
        .issues
        .iter()
        .map(|issue| issue.location.clone())
        .collect()
}

/// `desired` with its component IDs replaced by names, so that two states
/// that differ only in assigned IDs compare equal.
fn without_ids(desired: &DesiredInstance) -> serde_json::Value {
    let mut text = serde_json::to_string(desired).expect("serializable");
    for component in &desired.topology.components {
        text = text.replace(
            component.descriptor.id().as_str(),
            &format!("id-of-{}", component.name),
        );
    }
    // Stored lists are ordered by ID. Recorded fingerprints hash the IDs a
    // component's state depends on (its producers'), so they are left out.
    fn sorted(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Array(items) => {
                items.iter_mut().for_each(sorted);
                items.sort_by_key(|item| item.to_string());
            }
            serde_json::Value::Object(members) => {
                members.remove("fingerprints");
                members.values_mut().for_each(sorted);
                members.retain(|_, member| member != &serde_json::json!({}));
            }
            _ => {}
        }
    }
    let mut value = serde_json::from_str(&text).expect("json");
    sorted(&mut value);
    value
}

#[tokio::test]
async fn a_second_definition_adds_updates_removes_and_renames() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    assert!(!core.settings().allow_external_component_ids);
    core.start().await?;
    converged(&core).await?;
    let late = id(&core, "late");
    let totals = id(&core, "totals");
    let revision = core.configuration()?.revision;
    // `late` is renamed `overdue` with its ID and its query changes;
    // `totals` is removed; `count` is new.
    let second = format!(
        r#"
version: 1
sources:
  orders: {{kind: test.source/scripted}}
continuousModels:
  overdue:
    id: {late}
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [orders]
    config: {{query: "MATCH (o:Order) WHERE o.late = true RETURN o.id AS id"}}
  count:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [orders]
    config: {{query: "MATCH (o:Order) RETURN count(o) AS n"}}
reactions:
  alerts: {{kind: test.reaction/scripted, inputs: [overdue]}}
"#
    );
    let preview = core
        .preview(definition(&second))
        .await
        .map(|preview| preview.change)?;
    assert_eq!(preview.from_revision, revision);
    let mut changed = components(&preview);
    changed.sort();
    assert!(
        changed.contains(&("updated", "overdue".to_owned())),
        "{changed:?}"
    );
    assert!(
        changed.contains(&("deleted", "totals".to_owned())),
        "{changed:?}"
    );
    assert!(
        changed.contains(&("added", "count".to_owned())),
        "{changed:?}"
    );
    assert_eq!(
        core.configuration()?.revision,
        revision,
        "a preview commits nothing"
    );

    let outcome = core.apply(definition(&second)).await?;
    assert_eq!(outcome.receipt.revision, revision + 1);
    // The new component gets a fresh ID when it is applied.
    let mut applied = components(&outcome.change);
    applied.sort();
    assert_eq!(applied, changed);
    // The configuration is stored when the call returns; the running graph
    // then converges on it. Read the graph once it has.
    converged(&core).await?;
    assert_eq!(
        id(&core, "overdue"),
        late,
        "a rename with `id` keeps the ID"
    );
    assert!(core
        .graph_control()
        .unwrap()
        .component_handle_by_name(&drasi_lib::ComponentName::try_new("totals")?)
        .is_err());
    assert_ne!(id(&core, "count"), totals);
    assert_eq!(
        core.configuration_changes(revision).await?,
        vec![outcome.change.clone()]
    );
    converged(&core).await?;

    // The result equals a fresh seed of the second definition, apart from IDs
    // and the record of the one the author wrote.
    let fresh = instance(&second.replace(&format!("    id: {late}\n"), "")).await?;
    let mut applied = core.configuration()?.desired;
    let authored = applied
        .configuration
        .components
        .remove(&late)
        .context("the renamed component's record")?;
    assert_eq!(
        drasi_lib::management::ComponentRecord { ..authored },
        drasi_lib::management::ComponentRecord {
            authored_ids: [late.clone()].into(),
            ..Default::default()
        }
    );
    assert_eq!(
        without_ids(&applied),
        without_ids(&fresh.configuration()?.desired)
    );
    fresh.shutdown().await.result?;
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_rename_without_id_previews_as_a_removal_and_an_addition() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    let renamed = FIRST.replace("  totals:", "  sums:");
    let preview = core
        .preview(definition(&renamed))
        .await
        .map(|preview| preview.change)?;
    let mut changed = components(&preview);
    changed.sort();
    assert_eq!(
        changed,
        [("added", "sums".to_owned()), ("deleted", "totals".to_owned())]
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn applying_the_export_of_an_instance_changes_nothing() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    let revision = core.configuration()?.revision;
    let export = exported(&core).await?;
    for mode in [ApplyMode::Replace, ApplyMode::Merge] {
        let options = ApplyOptions {
            mode,
            ..ApplyOptions::default()
        };
        assert!(core
            .preview(export.clone())
            .options(options.clone())
            .await
            .map(|preview| preview.change)?
            .operations
            .is_empty());
        let outcome = core.apply(export.clone()).options(options).await?;
        assert_eq!(outcome.receipt.revision, revision, "{mode:?}");
        assert!(outcome.change.operations.is_empty(), "{mode:?}");
        assert_eq!(outcome.change.revision, revision);
    }
    assert!(core.configuration_changes(revision).await?.is_empty());
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_merge_adds_and_updates_and_removes_nothing() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    let before = core.configuration()?;
    // `totals` is replaced as a whole: written without its description, it
    // has none. `count` reads `orders`, which only the instance has.
    let merge = definition(
        r#"
version: 1
continuousModels:
  totals:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [orders]
    config: {query: "MATCH (o:Order) RETURN count(o) AS total"}
  count:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [orders]
    config: {query: "MATCH (o:Order) RETURN count(o) AS n"}
"#,
    );
    let outcome = core
        .apply(merge.clone())
        .options(ApplyOptions {
            mode: ApplyMode::Merge,
            ..ApplyOptions::default()
        })
        .await?;
    let mut changed = components(&outcome.change);
    changed.sort();
    assert_eq!(
        changed,
        [("added", "count".to_owned()), ("updated", "totals".to_owned())]
    );
    assert!(outcome
        .change
        .operations
        .iter()
        .all(|operation| !matches!(operation, ConfigurationOperation::Deleted { .. })));
    let after = core.configuration()?.desired;
    for name in ["orders", "late", "alerts", "totals", "count"] {
        id(&core, name);
    }
    let export = exported(&core).await?;
    assert_eq!(export.continuous_models["totals"].description, None);
    assert_eq!(id(&core, "totals"), {
        let totals = before
            .desired
            .topology
            .components
            .iter()
            .find(|component| component.name.as_str() == "totals")
            .context("totals")?;
        totals.descriptor.id().clone()
    });
    assert_ne!(after, before.desired);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_merge_refuses_instance_and_defaults() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    let error = core
        .apply(definition(
            "version: 1\ninstance: {shutdownTimeoutMs: 4321}\ndefaults: {autoStart: false}\n",
        ))
        .options(ApplyOptions {
            mode: ApplyMode::Merge,
            ..ApplyOptions::default()
        })
        .await
        .err()
        .context("refused")?;
    assert_eq!(locations(&error), ["instance", "defaults"]);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn replace_builds_a_component_again_once() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = definition::builder(FIRST)
        .with_id(scripts.instance().as_str())
        .build()
        .await?;
    core.start().await?;
    converged(&core).await?;
    let built = scripts.script("alerts").objects().len();
    assert!(built >= 1);
    let alerts = id(&core, "alerts");
    let revision = core.configuration()?.revision;
    let export = exported(&core).await?;
    let replace = ApplyOptions {
        request_id: Some("replace".into()),
        replace: vec!["alerts".into()],
        ..ApplyOptions::default()
    };
    let outcome = core.apply(export.clone()).options(replace.clone()).await?;
    // A word with no difference is still a change: the update has equal images, and a plan.
    assert_eq!(outcome.receipt.revision, revision + 1);
    let [ConfigurationOperation::Updated {
        before: ChangeRecord::Component(before),
        after: ChangeRecord::Component(after),
        plan: Some(plan),
    }] = outcome.change.operations.as_slice()
    else {
        anyhow::bail!("{:?}", outcome.change.operations);
    };
    assert_eq!((before, &after.id), (after, &alerts));
    assert_eq!(plan.loses, Loss::Object);
    assert_eq!(
        outcome.change.directives,
        [ChangeDirective::Replace(vec![alerts.clone()])]
    );
    converged(&core).await?;
    assert_eq!(
        scripts.script("alerts").objects().len(),
        built + 1,
        "built again once"
    );
    // Its completion is recorded, and it does not run again, even when the
    // request is replayed.
    assert!(core.configuration()?.pending_directives.is_empty());
    assert_eq!(core.apply(export.clone()).options(replace).await?, outcome);
    assert_eq!(
        core.configuration_changes(revision).await?,
        std::slice::from_ref(&outcome.change)
    );
    let again = core.apply(export.clone()).await?;
    assert_eq!(again.receipt.revision, revision + 1);
    converged(&core).await?;
    assert_eq!(scripts.script("alerts").objects().len(), built + 1);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn idempotent_requests_and_revision_conflicts() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    let revision = core.configuration()?.revision;
    let second = definition(&FIRST.replace("count(o) AS total", "count(o) AS all"));
    let options = ApplyOptions {
        request_id: Some("one".into()),
        expected_revision: Some(revision),
        ..ApplyOptions::default()
    };
    let first = core.apply(second.clone()).options(options.clone()).await?;
    let replay = core.apply(second.clone()).options(options.clone()).await?;
    assert_eq!(replay, first);
    assert!(
        core.apply(definition(FIRST))
            .options(options)
            .await
            .is_err(),
        "another request under the same ID conflicts"
    );
    let stale = core
        .apply(definition(FIRST))
        .options(ApplyOptions {
            expected_revision: Some(revision),
            ..ApplyOptions::default()
        })
        .await
        .err()
        .context("a stale revision is refused")?;
    assert!(
        format!("{stale:#}").contains("revision conflict"),
        "{stale:#}"
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn refusals_name_their_place_in_the_definition() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    let late = id(&core, "late");
    let refused = |yaml: String| {
        let core = core.clone();
        async move {
            core.apply(definition(&yaml))
                .await
                .err()
                .map(|error| locations(&error))
                .unwrap_or_default()
        }
    };
    assert_eq!(
        refused(format!("{FIRST}instance: {{id: another}}\n")).await,
        ["instance.id"]
    );
    assert_eq!(
        refused(format!(
            "{FIRST}instance: {{allowExternalComponentIds: true}}\n"
        ))
        .await,
        ["instance.allowExternalComponentIds"]
    );
    // A kind change with `id`.
    assert_eq!(
        refused(FIRST.replace(
            "  late:\n    kind: drasi.continuous-model/query",
            &format!("  late:\n    id: {late}\n    kind: drasi.source/topology")
        ))
        .await
        .first()
        .cloned(),
        Some("continuousModels.late.kind".to_owned())
    );
    // A word that names what the configuration does not have.
    let error = core
        .apply(definition(FIRST))
        .replace("late")
        .replace("nothing")
        .begin_again("nobody")
        .await
        .err()
        .context("refused")?;
    assert_eq!(locations(&error), ["replace[1]", "begin_again[0]"]);
    core.shutdown().await.result?;
    Ok(())
}

/// A plugin setting given as an environment reference is checked against the
/// plugin's schema with the value it resolves to now, on preview and on
/// apply, at the setting (3.10, 5.4).
#[tokio::test]
async fn a_reference_to_a_value_the_plugin_refuses_is_refused_at_its_setting() -> anyhow::Result<()>
{
    std::env::set_var("TOTALS_JOINS", r#"{"not": "a list"}"#);
    let core = instance(FIRST).await?;
    let yaml = FIRST.replace(
        r#"config: {query: "MATCH (o:Order) RETURN count(o) AS total"}"#,
        r#"config: {query: "MATCH (o:Order) RETURN count(o) AS total", joins: "${env-json:TOTALS_JOINS}"}"#,
    );
    let changed = definition(&yaml);
    let previewed = core
        .preview(changed.clone())
        .await
        .map(|preview| preview.change)
        .err()
        .context("the preview is refused")?;
    let applied = core
        .apply(changed.clone())
        .await
        .err()
        .context("the apply is refused")?;
    for error in [previewed, applied] {
        assert_eq!(locations(&error), ["continuousModels.totals.config.joins"]);
        assert!(
            format!("{error:#}").contains("${env-json:TOTALS_JOINS}"),
            "the refusal names the reference: {error:#}"
        );
    }

    core.shutdown().await.result?;

    // A value the plugin takes is accepted.
    std::env::set_var("TOTALS_JOINS", "[]");
    instance(&yaml).await?.shutdown().await.result?;
    Ok(())
}

/// The faults that `validate` finds, which are those that `apply` refuses with (V1).
async fn faults(core: &DrasiLib, yaml: &str) -> anyhow::Result<Vec<(String, String)>> {
    let of = |issues: Vec<drasi_lib::definition::DefinitionIssue>| -> Vec<_> {
        let each = issues.into_iter();
        each.map(|issue| (issue.location, issue.message)).collect()
    };
    let faults = of(core.validate(&definition(yaml)).await?.faults);
    let refused = core.apply(definition(yaml)).await.err();
    let refused = refused.context("the apply is refused")?;
    let drasi_lib::DrasiError::Refused(refused) = refused else {
        anyhow::bail!("not a refusal of the definition: {refused:#}");
    };
    assert_eq!(of(refused.issues.clone()), faults);
    Ok(faults)
}

/// A component whose ports are its inputs does nothing without one: the definition is
/// refused at `inputs` (T1).
#[tokio::test]
async fn a_query_and_a_view_without_an_input_are_refused() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    let revision = core.configuration()?.revision;
    let yaml = FIRST.replace(
        "    inputs: [orders]\n    config: {query: \"MATCH (o:Order) RETURN count(o) AS total\"}",
        "    config: {query: \"MATCH (o:Order) RETURN count(o) AS total\"}",
    ) + "  board: {kind: drasi.reaction/results-view}\n";
    let needs =
        |kind: &str| format!("kind `{kind}` needs an input: name the component that it reads");
    assert_eq!(
        faults(&core, &yaml).await?,
        [
            (
                "continuousModels.totals.inputs".to_owned(),
                needs("drasi.continuous-model/query")
            ),
            (
                "reactions.board.inputs".to_owned(),
                needs("drasi.reaction/results-view")
            ),
        ]
    );
    assert_eq!(core.configuration()?.revision, revision);
    core.shutdown().await.result?;
    Ok(())
}

/// The ports of a query depend on its text, so a text without a value cannot wait.
#[tokio::test]
async fn a_query_whose_text_has_no_value_is_refused_with_the_reference() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    let yaml = FIRST.replace(
        "\"MATCH (o:Order) RETURN count(o) AS total\"",
        "\"${env:TOTALS_QUERY_NOT_SET}\"",
    );
    let message = "`${env:TOTALS_QUERY_NOT_SET}` has no value, because the environment variable \
                   TOTALS_QUERY_NOT_SET is not set, and the ports of the component depend on \
                   this setting";
    assert_eq!(
        faults(&core, &yaml).await?,
        [(
            "continuousModels.totals.config.query".to_owned(),
            message.to_owned()
        )]
    );
    core.shutdown().await.result?;
    Ok(())
}

/// A query that reads itself is a cycle of one.
#[tokio::test]
async fn a_query_that_reads_itself_is_refused_at_the_input() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    let yaml = FIRST.replacen("inputs: [orders]", "inputs: [orders, late]", 1);
    let faults = faults(&core, &yaml).await?;
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(faults[0].0, "continuousModels.late.inputs[1]");
    assert!(
        faults[0].1.starts_with("`late` reads itself."),
        "{faults:?}"
    );
    core.shutdown().await.result?;
    Ok(())
}

/// Removing components needs no word: each is disposed with
/// everything it holds erased, and removing a store's declaration erases
/// nothing of its own.
#[tokio::test]
async fn removing_components_erases_everything_they_hold() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, _store) = keepers(&scripts).await?;
    core.start().await?;
    converged(&core).await?;
    let outcome = core.apply(definition("version: 1\n")).await?;
    assert!(outcome.change.directives.is_empty());
    converged(&core).await?;
    for removed in ["ledger", "journal", "scratch"] {
        let calls = scripts.script(removed).calls();
        let mut disposed = calls.iter().filter(|call| call.hook == Hook::Dispose);
        let erased = disposed.next_back().map(|call| call.with.clone());
        assert_eq!(erased, Some(With::Dispose(Data::Erase)), "{removed}");
    }
    // Each erasure ran once, and its completion is recorded.
    assert!(core.configuration()?.pending_directives.is_empty());
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_version_only_change_is_refused() -> anyhow::Result<()> {
    let (core, _store) = keepers(&Scripts::new()).await?;
    let error = core
        .apply(definition(&KEEPERS.replace(
            "  scratch:\n    kind: test.source/scripted\n    version: \"1\"",
            "  scratch:\n    kind: test.source/scripted\n    version: \"2\"",
        )))
        .await
        .err()
        .context("refused")?;
    assert_eq!(locations(&error), ["sources.scratch.version"]);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn values_made_permanent_become_literals() -> anyhow::Result<()> {
    let (core, _store) = keepers(&Scripts::new()).await?;
    let ledger = id(&core, "ledger");
    let revision = core.configuration()?.revision;
    let configuration =
        |core: &DrasiLib| -> anyhow::Result<BTreeMap<Arc<str>, ConfigurationValue>> {
            let desired = core.configuration()?.desired;
            let component = desired
                .topology
                .components
                .iter()
                .find(|component| component.descriptor.id() == &ledger)
                .context("ledger")?;
            let ComponentConstruction::Factory(specification) = &component.construction else {
                anyhow::bail!("a component of a type");
            };
            Ok(specification.configuration.clone())
        };
    // A secret is never selected.
    let error = core
        .apply(Request::make_permanent(PermanentValues::Environment(vec![
            "KEEPER_TOKEN".into(),
        ])))
        .options(ApplyOptions::default())
        .await
        .err()
        .context("a secret is never made permanent")?;
    assert!(format!("{error:#}").contains("KEEPER_TOKEN"), "{error:#}");
    let outcome = core
        .apply(Request::make_permanent(PermanentValues::Parameters(vec![
            "LIMIT".into(),
        ])))
        .options(ApplyOptions::default())
        .await?;
    assert_eq!(outcome.receipt.revision, revision + 1);
    assert_eq!(
        core.configuration_changes(revision).await?,
        [outcome.change]
    );
    let desired = core.configuration()?.desired;
    assert!(
        desired.configuration.references.is_empty(),
        "the site is gone"
    );
    assert!(
        !desired.parameters.contains_key("LIMIT"),
        "LIMIT is unused now"
    );
    assert!(
        desired.parameters.contains_key("UNUSED"),
        "only what it made unused goes"
    );
    assert_eq!(
        configuration(&core)?.get("setting"),
        Some(&ConfigurationValue::Literal(serde_json::json!(5)))
    );
    assert!(matches!(
        configuration(&core)?.get("password"),
        Some(ConfigurationValue::Reference { secret: true, .. })
    ));
    let export = exported(&core).await?;
    assert_eq!(
        export.sources["ledger"]
            .config
            .as_ref()
            .map(|config| config["setting"].clone()),
        Some(serde_json::json!(5))
    );
    // `All` leaves the secret too, and there is nothing else to make permanent.
    let again = core
        .apply(Request::make_permanent(PermanentValues::All))
        .options(ApplyOptions::default())
        .await?;
    assert_eq!(again.receipt.revision, revision + 1);
    core.shutdown().await.result?;
    Ok(())
}

/// A partial edit is a merge of one entry: an added reaction reads a query
/// the instance has.
#[tokio::test]
async fn a_partial_edit_reads_an_existing_query() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    let revision = core.configuration()?.revision;
    let entry: drasi_lib::definition::ComponentEntry = serde_json::from_value(serde_json::json!({
        "kind": "test.reaction/scripted",
        "inputs": ["totals"],
    }))?;
    core.apply(drasi_lib::management::Request::merge(
        crate::support::one_entry(
            drasi_lib::definition::RoleSection::Reactions,
            "audit",
            entry,
        ),
    ))
    .expected_revision(revision)
    .request_id("audit")
    .await?;
    let desired = core.configuration()?.desired;
    let (totals, audit) = (id(&core, "totals"), id(&core, "audit"));
    assert!(desired.topology.relationships.iter().any(|edge| {
        edge.definition.from.component == totals && edge.definition.to.component == audit
    }));
    core.start().await?;
    converged(&core).await?;
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_preview_lists_the_unread_changes_a_stopped_reader_loses() -> anyhow::Result<()> {
    let core = instance(FIRST).await?;
    core.start().await?;
    converged(&core).await?;
    // `alerts` moves from `late` to `totals`: its connection from `late` is
    // deleted while it stays.
    let moved = definition(&FIRST.replace("inputs: [late]", "inputs: [totals]"));
    let running = core
        .preview(moved.clone())
        .await
        .map(|preview| preview.change)?;
    assert!(running.erased_unread.is_empty(), "{running:?}");

    let alerts = id(&core, "alerts");
    core.stop_component("alerts").await?;
    let stopped = core
        .preview(moved.clone())
        .await
        .map(|preview| preview.change)?;
    assert_eq!(
        stopped
            .erased_unread
            .iter()
            .map(|connection| (connection.subscriber.clone(), connection.producer.clone()))
            .collect::<Vec<_>>(),
        vec![(alerts, id(&core, "late"))]
    );
    let outcome = core.apply(moved.clone()).await?;
    assert!(
        outcome.change.erased_unread.is_empty(),
        "an accepted change lists no loss"
    );
    Ok(())
}
