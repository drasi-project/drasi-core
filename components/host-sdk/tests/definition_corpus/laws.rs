// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The round-trip laws of 6.4 over the tier 2 documents.
//!
//! - Law 1: exporting the state a document seeds gives the document's
//!   normal form.
//! - Law 2: seeding a second instance from an export and exporting it gives
//!   the same export.
//! - Law 3: compiling an export of a stored state gives that state back,
//!   apart from the IDs DrasiLib assigns; with an exact export, including
//!   them (each of which the exact document then writes, so the record
//!   counts it as authored); with an export of the authored IDs, exactly.
//! - Law 4: applying `export(current)` to the instance it came from, as a
//!   whole graph or as a merge, is an empty change and keeps the revision.
//!
//! Seeding is compiling and storing: the stored state is the compiled one in
//! the form the configuration store keeps ([`DesiredInstance::normalized`]).
//! `seeded_instances_export_and_normalize_through_the_api` checks the same
//! through a built instance.

use std::collections::{BTreeMap, BTreeSet};

use drasi_lib::definition::{
    compile, export, normalize, CompileContext, ExportOptions, GraphDefinition, GraphDefinitionExt,
};
use drasi_lib::management::DesiredInstance;
use serde_json::Value;

use crate::corpus::{documents, Document};
use crate::host::{application_components, host, instance_id, parameters, temporary_directory};

/// Runs `body` with the context a document compiles in, in the test host.
pub(crate) fn in_context<T>(
    definition: &GraphDefinition,
    temporary: &std::path::Path,
    current: Option<&DesiredInstance>,
    body: impl FnOnce(&CompileContext<'_>) -> T,
) -> T {
    let host = host();
    let parameters = parameters(definition);
    let names = application_components(definition);
    let instance = instance_id(definition);
    let facts = crate::host::host_facts(temporary, names);
    let mut context = CompileContext::new(&host.factories, &instance)
        .with_provider_registry(&host.providers)
        .with_host_facts(&facts)
        .with_parameters(&parameters);
    if let Some(current) = current {
        context = context.with_current(current);
    }
    body(&context)
}

/// The state `definition` seeds, as the configuration store keeps it.
pub(crate) fn seed(
    definition: &GraphDefinition,
    temporary: &std::path::Path,
    current: Option<&DesiredInstance>,
) -> Result<DesiredInstance, String> {
    in_context(definition, temporary, current, |context| {
        compile(definition, context).map_err(|error| error.to_string())
    })?
    .normalized()
    .map_err(|error| error.to_string())
}

pub(crate) fn exported(
    desired: &DesiredInstance,
    definition: &GraphDefinition,
    temporary: &std::path::Path,
    exact: bool,
) -> Result<GraphDefinition, String> {
    in_context(definition, temporary, None, |context| {
        export(
            desired,
            context,
            ExportOptions {
                exact,
                ..ExportOptions::default()
            },
        )
        .map_err(|error| error.to_string())
    })
}

fn normalized(
    definition: &GraphDefinition,
    temporary: &std::path::Path,
) -> Result<GraphDefinition, String> {
    in_context(definition, temporary, None, |context| {
        normalize(definition, context).map_err(|error| error.to_string())
    })
}

pub(crate) fn tier_two() -> Vec<Document> {
    documents()
        .into_iter()
        .filter(|document| !document.tier_one())
        .collect()
}

/// Every JSON path at which `left` and `right` differ, with both values.
fn differences(left: &Value, right: &Value, path: &str, found: &mut Vec<String>) {
    match (left, right) {
        (Value::Object(left), Value::Object(right)) => {
            let keys: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
            for key in keys {
                differences(
                    left.get(key).unwrap_or(&Value::Null),
                    right.get(key).unwrap_or(&Value::Null),
                    &format!("{path}/{key}"),
                    found,
                );
            }
        }
        (Value::Array(left), Value::Array(right)) if left.len() == right.len() => {
            for (index, (left, right)) in left.iter().zip(right).enumerate() {
                differences(left, right, &format!("{path}/{index}"), found);
            }
        }
        _ if left != right => found.push(format!("  {path}: {left} != {right}")),
        _ => {}
    }
}

fn compare<T: serde::Serialize>(name: &str, left: &T, right: &T, failures: &mut Vec<String>) {
    let (left, right) = (
        serde_json::to_value(left).expect("serializable"),
        serde_json::to_value(right).expect("serializable"),
    );
    let mut found = Vec::new();
    differences(&left, &right, "", &mut found);
    if !found.is_empty() {
        found.truncate(20);
        failures.push(format!("{name}:\n{}", found.join("\n")));
    }
}

fn report(law: &str, total: usize, failures: Vec<String>) {
    assert!(
        failures.is_empty(),
        "{law} fails for {} of {total} documents:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn law_1_the_export_of_a_seeded_document_is_its_normal_form() {
    let temporary = temporary_directory();
    let documents = tier_two();
    let mut failures = Vec::new();
    for document in &documents {
        let definition = document.load();
        let outcome = seed(&definition, temporary.path(), None).and_then(|seeded| {
            Ok((
                exported(&seeded, &definition, temporary.path(), false)?,
                normalized(&definition, temporary.path())?,
            ))
        });
        match outcome {
            Ok((export, normal)) => compare(&document.name, &export, &normal, &mut failures),
            Err(error) => failures.push(format!("{}: {error}", document.name)),
        }
    }
    report("law 1", documents.len(), failures);
}

#[test]
fn law_2_an_export_seeds_an_instance_that_exports_it_again() {
    let temporary = temporary_directory();
    let documents = tier_two();
    let mut failures = Vec::new();
    for document in &documents {
        let definition = document.load();
        let outcome = seed(&definition, temporary.path(), None).and_then(|first| {
            let export = exported(&first, &definition, temporary.path(), false)?;
            // The export goes through its text, as it would to another host.
            let text = export.to_yaml();
            let read = GraphDefinition::from_yaml(&text).map_err(|error| error.to_string())?;
            let second = seed(&read, temporary.path(), None)?;
            Ok((export, exported(&second, &read, temporary.path(), false)?))
        });
        match outcome {
            Ok((first, second)) => compare(&document.name, &first, &second, &mut failures),
            Err(error) => failures.push(format!("{}: {error}", document.name)),
        }
    }
    report("law 2", documents.len(), failures);
}

#[test]
fn law_3_an_exact_export_compiles_to_the_stored_state_it_came_from() {
    let temporary = temporary_directory();
    let documents = tier_two();
    let mut failures = Vec::new();
    for document in &documents {
        let definition = document.load();
        let outcome = seed(&definition, temporary.path(), None).and_then(|stored| {
            let export = exported(&stored, &definition, temporary.path(), true)?;
            let again = seed(&export, temporary.path(), Some(&stored))?;
            let authored = in_context(&definition, temporary.path(), None, |context| {
                export_with(&stored, context, ExportOptions::authored_ids())
            })?;
            let kept = seed(&authored, temporary.path(), Some(&stored))?;
            Ok((stored, again, kept))
        });
        match outcome {
            Ok((stored, again, kept)) => {
                compare(
                    &document.name,
                    &without_authored_ids(&stored),
                    &without_authored_ids(&again),
                    &mut failures,
                );
                compare(
                    &format!("{} (authored IDs)", document.name),
                    &stored,
                    &kept,
                    &mut failures,
                );
            }
            Err(error) => failures.push(format!("{}: {error}", document.name)),
        }
    }
    report("law 3 (exact)", documents.len(), failures);
}

#[test]
fn law_3_an_export_compiles_to_the_stored_state_apart_from_assigned_ids() {
    let temporary = temporary_directory();
    let documents = tier_two();
    let mut failures = Vec::new();
    for document in &documents {
        let definition = document.load();
        let outcome = seed(&definition, temporary.path(), None).and_then(|stored| {
            let export = exported(&stored, &definition, temporary.path(), false)?;
            // Matched to the stored components by name, the new state keeps
            // their IDs (7.2) ...
            let matched = seed(&export, temporary.path(), Some(&stored))?;
            // ... and a fresh instance assigns its own.
            let fresh = seed(&export, temporary.path(), None)?;
            Ok((stored, matched, fresh))
        });
        match outcome {
            Ok((stored, matched, fresh)) => {
                compare(&document.name, &stored, &matched, &mut failures);
                // The export writes no ID, so a fresh instance records none
                // as authored.
                // Recorded fingerprints hash the IDs a component's state
                // depends on (its producers'), which the fresh instance
                // assigned anew.
                let fresh = without_fingerprints(&with_ids_of(&fresh, &stored, &definition));
                compare(
                    &format!("{} (fresh)", document.name),
                    &without_fingerprints(&without_authored_ids(&stored)),
                    &fresh,
                    &mut failures,
                );
            }
            Err(error) => failures.push(format!("{}: {error}", document.name)),
        }
    }
    report("law 3", documents.len(), failures);
}

fn export_with(
    desired: &DesiredInstance,
    context: &CompileContext<'_>,
    options: ExportOptions,
) -> Result<GraphDefinition, String> {
    export(desired, context, options).map_err(|error| error.to_string())
}

/// `desired` without the record of which IDs were authored.
fn without_authored_ids(desired: &DesiredInstance) -> DesiredInstance {
    let mut desired = desired.clone();
    for record in desired.configuration.components.values_mut() {
        record.authored_ids.clear();
    }
    desired
        .configuration
        .components
        .retain(|_, record| !record.is_empty());
    desired
}

fn without_fingerprints(desired: &DesiredInstance) -> DesiredInstance {
    let mut desired = desired.clone();
    for record in desired.configuration.components.values_mut() {
        record.fingerprints = None;
    }
    desired
        .configuration
        .components
        .retain(|_, record| !record.is_empty());
    desired
}

/// `fresh` with each ID DrasiLib assigned it replaced by the one `stored`
/// has for the same component, step or record namespace.
fn with_ids_of(
    fresh: &DesiredInstance,
    stored: &DesiredInstance,
    definition: &GraphDefinition,
) -> DesiredInstance {
    let instance = instance_id(definition);
    let mut text = serde_json::to_string(fresh).expect("serializable");
    let names = |desired: &DesiredInstance| -> BTreeMap<String, String> {
        desired
            .topology
            .components
            .iter()
            .map(|component| {
                (
                    component.name.to_string(),
                    component.descriptor.id().to_string(),
                )
            })
            .collect()
    };
    // Generated components are named after the component they serve, so
    // their names match once the components they serve do.
    for _ in 0..2 {
        let current: DesiredInstance = serde_json::from_str(&text).expect("a desired state");
        let (old, new) = (names(stored), names(&current));
        let mut replacements = Vec::new();
        for (name, new_id) in &new {
            if let Some(old_id) = old.get(name) {
                if old_id != new_id {
                    replacements.push((new_id.clone(), old_id.clone()));
                }
            }
        }
        for (name, component) in current
            .topology
            .components
            .iter()
            .map(|component| (component.name.to_string(), component))
        {
            let Some(original) = stored
                .topology
                .components
                .iter()
                .find(|stored| stored.name.as_str() == name)
            else {
                continue;
            };
            for port in component.descriptor.ports() {
                let namespace = |id| {
                    drasi_contracts::output::identity::dataset_namespace(
                        &instance,
                        &current.topology.graph_id,
                        id,
                        port.id(),
                    )
                    .ok()
                };
                if let (Some(new), Some(old)) = (
                    namespace(component.descriptor.id()),
                    namespace(original.descriptor.id()),
                ) {
                    replacements.push((new, old));
                }
            }
            replacements.extend(step_ids(component, original));
        }
        for (new, old) in replacements {
            text = text.replace(&new, &old);
        }
    }
    let remapped: DesiredInstance = serde_json::from_str(&text).expect("a desired state");
    // Components and connections are kept in the order of their IDs.
    remapped.normalized().expect("a valid desired state")
}

/// The ID of each step of `fresh` paired with the stored step of its name.
fn step_ids(
    fresh: &drasi_lib::graph::DesiredComponent,
    stored: &drasi_lib::graph::DesiredComponent,
) -> Vec<(String, String)> {
    let steps = |component: &drasi_lib::graph::DesiredComponent| -> BTreeMap<String, String> {
        let Ok(Value::Object(component)) = serde_json::to_value(&component.construction) else {
            return BTreeMap::new();
        };
        let mut found = BTreeMap::new();
        collect_steps(&Value::Object(component), &mut found);
        found
    };
    let (new, old) = (steps(fresh), steps(stored));
    new.into_iter()
        .filter_map(|(name, id)| Some((id, old.get(&name)?.clone())))
        .collect()
}

fn collect_steps(value: &Value, found: &mut BTreeMap<String, String>) {
    match value {
        Value::Object(members) => {
            if let (Some(Value::String(name)), Some(Value::String(id)), Some(_)) = (
                members.get("name"),
                members.get("id"),
                members.get("implementation"),
            ) {
                found.insert(name.clone(), id.clone());
            }
            for member in members.values() {
                collect_steps(member, found);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_steps(item, found);
            }
        }
        _ => {}
    }
}

/// `coverage/normal-form.yaml` is written in spellings an export does not
/// write; its export is the spelling of 3.13. The structural fields it
/// writes equal to their defaults stay as written (rule 5).
#[test]
fn the_normal_form_document_exports_in_normal_form() {
    let temporary = temporary_directory();
    let document = tier_two()
        .into_iter()
        .find(|document| document.name == "coverage/normal-form.yaml")
        .expect("the normal form document");
    let definition = document.load();
    let stored = seed(&definition, temporary.path(), None).expect("it seeds");
    let export = exported(&stored, &definition, temporary.path(), false).expect("it exports");
    let value = serde_json::to_value(&export).expect("serializable");
    assert_eq!(
        value["instance"],
        serde_json::json!({
            "allowExternalComponentIds": false,
            "shutdownTimeoutMs": 60000,
            "telemetry": {"profile": "off", "tracing": true, "linkLimits": {"maxLinks": 128}}
        })
    );
    assert_eq!(
        value["defaults"],
        serde_json::json!({
            "stateStore": "memory",
            "autoStart": true,
            "pipeCapacity": 32,
            "bootstrapPipeCapacity": 32,
            "snapshots": {"maxReaders": 16, "timeoutMs": 300000}
        })
    );
    assert_eq!(value["stateStores"]["main"]["temporary"], false);
    assert_eq!(value["stateStores"]["main"]["version"], "1");
    assert_eq!(
        value["sources"]["orders"]["config"]["password"],
        "${secret:PG_PASSWORD}"
    );
    assert_eq!(value["sources"]["orders"]["autoStart"], true);
    assert_eq!(value["sources"]["orders"]["waitForSubscribers"], false);
    let query = &value["continuousModels"]["late-orders"];
    assert_eq!(query["stateStore"], "memory");
    assert_eq!(query["publication"], "atomic");
    assert_eq!(query["inputMerge"], "arrival");
    // `bootstrap: inputs` with every input declining starting state says
    // `bootstrap: none`.
    assert_eq!(query["bootstrap"], "none");
    assert_eq!(
        query["inputs"],
        serde_json::json!([{
            "from": "orders",
            "pipe": {"kind": "bounded", "capacity": 32},
            "policy": {"requiredForBinding": true, "orphanPermitted": false}
        }])
    );
    assert_eq!(value["reactions"]["log"]["identity"], "none");
    assert_eq!(
        value["reactions"]["log"]["inputs"],
        serde_json::json!([{"from": "late-orders", "as": "late-orders"}])
    );
}

/// An instance seeded from `definition` in the test host, without starting
/// it: application components are declared with constructors that build
/// nothing, and application stores and secret stores are supplied.
async fn seeded_instance(
    definition: &GraphDefinition,
    directory: &std::path::Path,
) -> anyhow::Result<drasi_lib::DrasiLib> {
    use drasi_host_sdk::management::{ApplicationProvider, HostManagementResources};
    use drasi_lib::definition::is_application_kind;
    let host = host();
    let mut resources = HostManagementResources::new(
        &host.plugins,
        drasi_continuous_model_query::default_middleware_registry(),
    )?
    .with_storage_root(directory.join("storage"));
    for (name, store) in &definition.state_stores {
        if is_application_kind(&store.kind) {
            resources = resources.with_application_provider(
                name,
                ApplicationProvider::StateStore(std::sync::Arc::new(
                    drasi_state_store_rocksdb::testing::provider(directory.join(name)),
                )),
            )?;
        }
    }
    for (name, store) in &definition.secret_stores {
        if is_application_kind(&store.kind) {
            resources = resources.with_application_provider(
                name,
                ApplicationProvider::SecretStore(std::sync::Arc::new(NoSecrets)),
            )?;
        }
    }
    let temporary = directory.join("temporary");
    std::fs::create_dir_all(&temporary)?;
    // Like a Drasi Server with a `configurationStore`: a persistent
    // configuration store gives the components their stable IDs (5.5).
    let configuration = drasi_config_store_redb::RedbConfigurationStore::new(
        directory.join("configuration.redb"),
        [7; 32],
    )?;
    let mut builder = drasi_lib::DrasiLib::builder()
        .with_component_factories(host.factories.clone())
        .with_provider_registry(host.plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(std::sync::Arc::new(resources))
        .with_configuration_store(std::sync::Arc::new(configuration))
        .with_temporary_directory(temporary)
        .with_parameters(parameters(definition))
        .with_definition(definition.clone());
    for name in application_components(definition) {
        builder = builder.with_application_component(
            &name,
            |_: drasi_lib::application::ApplicationContext| {
                anyhow::bail!("law 4 builds no application component")
            },
        );
    }
    Ok(builder.build().await?)
}

/// The documents whose `instance.telemetry` needs a host metric
/// registration or a distributed trace adapter, which this process does not
/// have, so no instance of them is built here; their export and diff are
/// checked by the other laws and by `diff`.
pub(crate) const UNRUNNABLE_TELEMETRY: &[&str] = &[
    "coverage/instance.yaml",
    "drasi-core/examples/lib/observability.follow.yaml",
    "drasi-core/examples/lib/observability.latency.yaml",
    "drasi-core/examples/lib/observability.postgres.yaml",
    "drasi-server/examples/observability/drasi-server.yaml",
    "drasi-server/examples/observability/postgres-config.yaml",
];

/// An application secret store with no secrets: law 4 builds no component
/// that reads one.
struct NoSecrets;

#[async_trait::async_trait]
impl drasi_lib::graph::ConfigurationResolver for NoSecrets {
    fn validate_reference(&self, _key: &str) -> anyhow::Result<()> {
        Ok(())
    }

    async fn resolve(&self, key: &str) -> anyhow::Result<Value> {
        anyhow::bail!("no secret `{key}`")
    }
}

/// How many shards law 4's documents are split into, one test each.
const LAW_4_SHARDS: usize = 4;

async fn law_4(shard: usize) {
    use drasi_lib::management::{ApplyMode, ApplyOptions};
    let documents: Vec<Document> = tier_two()
        .into_iter()
        .enumerate()
        .filter(|(index, _)| index % LAW_4_SHARDS == shard)
        .map(|(_, document)| document)
        .collect();
    let mut failures = Vec::new();
    for document in &documents {
        let definition = document.load();
        let directory = temporary_directory();
        let outcome = async {
            let core = match seeded_instance(&definition, directory.path()).await {
                Ok(core) => core,
                Err(error)
                    if UNRUNNABLE_TELEMETRY.contains(&document.name.as_str())
                        && format!("{error:#}").contains("invalid telemetry settings") =>
                {
                    return Ok(Vec::new())
                }
                Err(error) => return Err(error),
            };
            let revision = core.configuration()?.revision;
            let export = core.export_definition(ExportOptions::default()).await?;
            let mut problems = Vec::new();
            for mode in [ApplyMode::Replace, ApplyMode::Merge] {
                let options = ApplyOptions {
                    mode,
                    ..ApplyOptions::default()
                };
                let preview = core
                    .preview(export.clone())
                    .options(options.clone())
                    .await?
                    .change;
                let applied = core.apply(export.clone()).options(options).await?;
                for (what, change) in [("preview", &preview), ("apply", &applied.change)] {
                    if !change.operations.is_empty() {
                        problems.push(format!(
                            "{mode:?} {what}: {}",
                            serde_json::to_string(&change.operations)?
                        ));
                    }
                }
                if applied.receipt.revision != revision {
                    problems.push(format!(
                        "{mode:?}: the revision moved from {revision} to {}",
                        applied.receipt.revision
                    ));
                }
            }
            core.shutdown().await.result?;
            Ok::<_, anyhow::Error>(problems)
        }
        .await;
        match outcome {
            Ok(problems) if problems.is_empty() => {}
            Ok(problems) => {
                failures.push(format!("{}:\n  {}", document.name, problems.join("\n  ")))
            }
            Err(error) => failures.push(format!("{}: {error:#}", document.name)),
        }
    }
    report(&format!("law 4, shard {shard}"), documents.len(), failures);
}

#[tokio::test]
async fn law_4_applying_the_export_of_an_instance_changes_nothing_shard_0() {
    law_4(0).await;
}

#[tokio::test]
async fn law_4_applying_the_export_of_an_instance_changes_nothing_shard_1() {
    law_4(1).await;
}

#[tokio::test]
async fn law_4_applying_the_export_of_an_instance_changes_nothing_shard_2() {
    law_4(2).await;
}

#[tokio::test]
async fn law_4_applying_the_export_of_an_instance_changes_nothing_shard_3() {
    law_4(3).await;
}

/// A reaction whose factory binds its own inputs cannot change its inputs
/// once it is built (7.3): the apply is refused at the inputs, and the
/// `replace` directive recreates it with them.
#[tokio::test]
async fn new_inputs_of_a_built_reaction_need_replace() -> anyhow::Result<()> {
    use drasi_contracts::configuration_change::{ChangeDirective, Directive};
    use drasi_lib::management::ApplyOptions;
    const GRAPH: &str = r#"
version: 1
sources:
  feed:
    kind: drasi.source/mock
    config: {intervalMs: 60000, dataType: {type: generic}}
continuousModels:
  first:
    kind: drasi.continuous-model/query
    inputs: [feed]
    config: {query: "MATCH (n) RETURN elementId(n) AS id"}
  second:
    kind: drasi.continuous-model/query
    inputs: [feed]
    config: {query: "MATCH (n) RETURN count(n) AS n"}
reactions:
  logger:
    kind: drasi.reaction/log
    inputs: [first]
"#;
    let directory = temporary_directory();
    let definition = GraphDefinition::from_yaml(GRAPH)?;
    let core = seeded_instance(&definition, directory.path()).await?;
    let logger = core
        .graph_control()?
        .component_handle_by_name(&drasi_lib::ComponentName::try_new("logger")?)?
        .id()
        .clone();
    // The refusal is for a running reaction, so start it and wait until it runs.
    core.start().await?;
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while core.component("logger").await?.state != drasi_lib::graph::LifecycleState::Running {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        anyhow::Ok(())
    })
    .await??;
    let moved = GraphDefinition::from_yaml(&GRAPH.replace("inputs: [first]", "inputs: [second]"))?;
    let error = core
        .apply(moved.clone())
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("new inputs of a built reaction are refused"))?;
    let refusal = match &error {
        drasi_lib::DrasiError::Refused(cause) => Some(cause),
        other => std::error::Error::source(other)
            .and_then(|source| source.downcast_ref::<drasi_lib::definition::DefinitionError>()),
    }
    .ok_or_else(|| anyhow::anyhow!("a located refusal: {error:#}"))?;
    assert_eq!(
        refusal
            .issues
            .iter()
            .map(|issue| issue.location.as_str())
            .collect::<Vec<_>>(),
        ["reactions.logger.inputs"]
    );
    let outcome = core
        .apply(moved.clone())
        .options(ApplyOptions {
            directives: vec![Directive::Replace(vec!["logger".into()])],
            ..ApplyOptions::default()
        })
        .await?;
    assert_eq!(
        outcome.change.directives,
        [ChangeDirective::Replace(vec![logger])]
    );
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let status = core.reconcile_desired_state().await?;
            anyhow::ensure!(status.error.is_none(), "{status:?}");
            if core.configuration()?.pending_updates.is_empty() {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await??;
    core.shutdown().await.result?;
    Ok(())
}

/// Starting state (3.6): a source that names no bootstrap provider is
/// working and has no state, so a query reading it with the default
/// `bootstrap: inputs` starts with an empty starting state and then follows
/// the source's changes; a source whose provider fails cannot answer, and
/// the query reading it does not become ready.
#[tokio::test]
async fn a_source_without_a_provider_gives_an_empty_starting_state() -> anyhow::Result<()> {
    use std::time::Duration;
    const GRAPH: &str = r#"
version: 1
sources:
  feed:
    kind: drasi.source/mock
    config: {intervalMs: 100, dataType: {type: generic}}
continuousModels:
  everything:
    kind: drasi.continuous-model/query
    inputs: [feed]
    config: {query: "MATCH (n) RETURN elementId(n) AS id"}
"#;
    let directory = temporary_directory();
    let core = seeded_instance(&GraphDefinition::from_yaml(GRAPH)?, directory.path()).await?;
    let name = drasi_lib::ComponentName::try_new("everything")?;
    core.start().await?;
    tokio::time::timeout(
        Duration::from_secs(30),
        core.graph_control()?
            .component_handle_by_name(&name)?
            .wait_started(),
    )
    .await??;
    // The rows come from the source's changes: a starting state from a
    // provider would hold `bootstrap_` nodes.
    let rows = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let rows = drasi_lib::test_support::results::query_rows_by_name(
                &core,
                name.as_str(),
                std::time::Duration::from_secs(10),
            )
            .await?;
            if !rows.is_empty() {
                return anyhow::Ok(rows);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    anyhow::ensure!(
        rows.iter()
            .all(|row| row["id"].as_str().is_some_and(|id| id.contains("generic_"))),
        "{rows:?}"
    );
    core.shutdown().await.result?;

    // A provider that cannot answer (nothing listens at its endpoint).
    let failing = GRAPH.replace(
        "    config: {intervalMs: 100",
        "    bootstrap: {provider: broken}\n    config: {intervalMs: 100",
    ) + r#"
bootstrapProviders:
  broken:
    kind: drasi.bootstrap-provider/http
    config:
      settings:
        endpoints:
        - url: http://127.0.0.1:9/items
          response:
            itemsPath: $.items
            mappings:
            - elementType: node
              template: {id: '{{item.id}}', labels: [Item]}
        timeoutMs: 500
        maxRetries: 0
"#;
    let directory = temporary_directory();
    let core = seeded_instance(&GraphDefinition::from_yaml(&failing)?, directory.path()).await?;
    let _ = tokio::time::timeout(Duration::from_secs(10), core.start()).await;
    let query = core.graph_control()?.component_handle_by_name(&name)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let observed = query.observed()?;
        anyhow::ensure!(
            observed.lifecycle != drasi_lib::graph::ComponentLifecycle::Running,
            "the query is ready although its source cannot answer: {observed:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    core.shutdown().await.result?;
    Ok(())
}
