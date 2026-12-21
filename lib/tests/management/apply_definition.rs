// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Applying, previewing and merging definitions on a memory instance, the
//! directives a request carries and making values permanent (7, 8.2).

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::configuration_change::{
    ChangeDirective, ChangeRecord, ConfigurationChange, ConfigurationOperation, Directive,
};
use drasi_lib::definition::{DefinitionError, ExportOptions, GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::*;
use drasi_lib::management::{ApplyMode, ApplyOptions, DesiredInstance, PermanentValues};
use drasi_lib::DrasiLib;

use crate::support::definition::{self, id, Application};

/// A source, a query reading it and a reaction reading the query.
const FIRST: &str = r#"
version: 1
sources:
  orders: {kind: drasi.source/application}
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
  alerts: {kind: drasi.reaction/application, completion: accepted, inputs: [late]}
"#;

async fn instance(yaml: &str, application: &Application) -> anyhow::Result<DrasiLib> {
    Ok(application
        .reaction(
            application.source(definition::builder(yaml), "orders"),
            "alerts",
        )
        .build()
        .await?)
}

/// Waits until the instance has converged on its current revision.
async fn converged(core: &DrasiLib) -> anyhow::Result<()> {
    let mut last = None;
    let waited = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let status = core.reconcile_desired_state().await?;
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
            core.desired_configuration()?.pending_updates
        ),
    }
}

/// The exact export of `core`'s configuration.
async fn exported(core: &DrasiLib) -> anyhow::Result<GraphDefinition> {
    Ok(core.export_definition(ExportOptions::default()).await?)
}

/// What each component a keeper builds was asked to do with its data when it
/// was disposed: `true` to erase it.
type Disposals = Arc<Mutex<Vec<(ComponentId, bool)>>>;

/// A service that keeps its state in its store (`state`), and whose
/// configuration has a secret `token` and an integer `limit`. Every change is
/// recreated, keeping the data.
struct Keeper {
    descriptor: FactoryDescriptor,
    disposals: Disposals,
}

impl Keeper {
    fn new(version: &str, disposals: &Disposals) -> Arc<Self> {
        let field = |value_type, secret| ConfigurationField {
            value_type,
            required: false,
            secret,
            constraint: None,
        };
        Arc::new(Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new("test.service/keeper", version)
                    .expect("keeper"),
                role: ComponentRole::Service,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([
                        (Arc::from("token"), field(ConfigurationType::String, true)),
                        (Arc::from("limit"), field(ConfigurationType::Integer, false)),
                    ]),
                    allow_additional: false,
                },
                dependencies: BTreeMap::from([(
                    Arc::from("state"),
                    ResourceRequirement {
                        purpose: ResourcePurpose::StateStore,
                        minimum: 0,
                        maximum: Some(1),
                        concrete_type: None,
                    },
                )]),
            },
            disposals: disposals.clone(),
        })
    }
}

#[async_trait]
impl ComponentFactory for Keeper {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn declare(
        &self,
        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<InstanceDeclaration> {
        Ok(
            InstanceDeclaration::undeclared().with_fingerprints(Fingerprints::runtime_only(
                1,
                &serde_json::to_value(context.configuration)?,
            )),
        )
    }

    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration = match configuration {
            ConfigurationValue::Object(members) => members,
            ConfigurationValue::Literal(serde_json::Value::Object(members)) => members
                .into_iter()
                .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
                .collect(),
            other => anyhow::bail!("a keeper's configuration is an object, not {other:?}"),
        };
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id, vec![])?,
            role: ComponentRole::Service,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration,
            dependencies: BTreeMap::new(),
        })
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        Ok(ConstructedComponent::service(Box::new(Kept {
            descriptor: context.specification.descriptor.clone(),
            disposals: self.disposals.clone(),
        })))
    }
}

struct Kept {
    descriptor: ComponentDescriptor,
    disposals: Disposals,
}

#[async_trait]
impl Component for Kept {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
        Ok(())
    }
    async fn stop(&mut self, _context: &StopContext) -> anyhow::Result<()> {
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    async fn dispose(&mut self, context: &DisposeContext) -> anyhow::Result<()> {
        self.disposals
            .lock()
            .expect("disposals")
            .push((self.descriptor.id().clone(), context.erases_owned_state()));
        Ok(())
    }
}

#[async_trait]
impl Service for Kept {
    async fn run(&mut self) -> anyhow::Result<()> {
        std::future::pending().await
    }
}

/// Keepers on a durable store `main` the program supplies, and one on the
/// volatile `memory` store.
const KEEPERS: &str = r#"
version: 1
parameters:
  LIMIT: {default: 5}
  UNUSED: {default: 1}
stateStores:
  main: {kind: drasi.state-store/application}
services:
  ledger:
    kind: test.service/keeper
    version: "1"
    stateStore: main
    config: {token: "${env:KEEPER_TOKEN}", limit: "${param:LIMIT}"}
  journal:
    kind: test.service/keeper
    version: "1"
    stateStore: main
  scratch:
    kind: test.service/keeper
    version: "1"
"#;

struct Keepers {
    core: DrasiLib,
    disposals: Disposals,
    _store: tempfile::TempDir,
}

async fn keepers(yaml: &str) -> anyhow::Result<Keepers> {
    std::env::set_var("KEEPER_TOKEN", "s3cret");
    std::env::set_var("KEEPER_LIMIT", "9");
    let disposals = Disposals::default();
    let mut factories = FactoryRegistry::standard();
    factories.register(Keeper::new("1", &disposals))?;
    factories.register(Keeper::new("2", &disposals))?;
    let store = tempfile::tempdir()?;
    let core = DrasiLib::builder()
        .with_component_factories(factories)
        .with_management_resources(Arc::new(Unprotected(definition::host_resources())))
        .with_state_store(
            "main",
            Arc::new(drasi_state_store_rocksdb::testing::provider(store.path())),
        )
        .with_definition_yaml(yaml)
        .build()
        .await?;
    Ok(Keepers {
        core,
        disposals,
        _store: store,
    })
}

/// The host's resolver without its protection of recovery domains, so that
/// a removal reaches the directives' own rules.
struct Unprotected(drasi_host_sdk::management::HostManagementResources);

#[async_trait]
impl drasi_lib::management::ManagementResourceResolver for Unprotected {
    fn application_stores(
        &self,
    ) -> std::collections::BTreeMap<String, Vec<drasi_lib::graph::Claim>> {
        self.0.application_stores()
    }
    async fn resolve(
        &self,
        instance_id: &str,
        graph_id: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        self.0
            .resolve(instance_id, graph_id, specification, entry)
            .await
    }
    async fn resolve_with_dependencies(
        &self,
        instance_id: &str,
        graph_id: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<ResourceHandle> {
        self.0
            .resolve_with_dependencies(instance_id, graph_id, specification, entry, dependencies)
            .await
    }
}

fn erasure(disposals: &Disposals, id: &ComponentId) -> Option<bool> {
    disposals
        .lock()
        .expect("disposals")
        .iter()
        .rev()
        .find(|(each, _)| each == id)
        .map(|(_, erased)| *erased)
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
    let cause = std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<DefinitionError>())
        .unwrap_or_else(|| panic!("a refusal located in the definition: {error:#}"));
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
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    assert!(!core.allow_external_component_ids());
    core.start().await?;
    converged(&core).await?;
    let late = id(&core, "late");
    let totals = id(&core, "totals");
    let revision = core.desired_configuration()?.revision;
    // `late` is renamed `overdue` with its ID and its query changes;
    // `totals` is removed; `count` is new.
    let second = format!(
        r#"
version: 1
sources:
  orders: {{kind: drasi.source/application}}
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
  alerts: {{kind: drasi.reaction/application, completion: accepted, inputs: [overdue]}}
"#
    );
    let preview = core
        .preview_definition(&definition(&second), &ApplyOptions::default())
        .await?;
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
        core.desired_configuration()?.revision,
        revision,
        "a preview commits nothing"
    );

    let outcome = core
        .apply_definition(&definition(&second), ApplyOptions::default())
        .await?;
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
        .component_by_name(&drasi_lib::ComponentName::try_new("totals")?)
        .is_err());
    assert_ne!(id(&core, "count"), totals);
    assert_eq!(
        core.configuration_changes(revision).await?,
        vec![outcome.change.clone()]
    );
    converged(&core).await?;

    // The result equals a fresh seed of the second definition, apart from IDs
    // and the record of the one the author wrote.
    let fresh = instance(
        &second.replace(&format!("    id: {late}\n"), ""),
        &Application::default(),
    )
    .await?;
    let mut applied = core.desired_configuration()?.desired;
    let authored = applied
        .configuration
        .components
        .remove(&late)
        .context("the renamed component's record")?;
    assert!(authored.fingerprints.is_some());
    assert_eq!(
        drasi_lib::management::ComponentRecord {
            fingerprints: None,
            ..authored
        },
        drasi_lib::management::ComponentRecord {
            authored_ids: [late.clone()].into(),
            ..Default::default()
        }
    );
    assert_eq!(
        without_ids(&applied),
        without_ids(&fresh.desired_configuration()?.desired)
    );
    fresh.shutdown().await?;
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_rename_without_id_previews_as_a_removal_and_an_addition() -> anyhow::Result<()> {
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    let renamed = FIRST.replace("  totals:", "  sums:");
    let preview = core
        .preview_definition(&definition(&renamed), &ApplyOptions::default())
        .await?;
    let mut changed = components(&preview);
    changed.sort();
    assert_eq!(
        changed,
        [("added", "sums".to_owned()), ("deleted", "totals".to_owned())]
    );
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn applying_the_export_of_an_instance_changes_nothing() -> anyhow::Result<()> {
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    let revision = core.desired_configuration()?.revision;
    let export = exported(&core).await?;
    for mode in [ApplyMode::Replace, ApplyMode::Merge] {
        let options = ApplyOptions {
            mode,
            ..ApplyOptions::default()
        };
        assert!(core
            .preview_definition(&export, &options)
            .await?
            .operations
            .is_empty());
        let outcome = core.apply_definition(&export, options).await?;
        assert_eq!(outcome.receipt.revision, revision, "{mode:?}");
        assert!(outcome.change.operations.is_empty(), "{mode:?}");
        assert_eq!(outcome.change.revision, revision);
    }
    assert!(core.configuration_changes(revision).await?.is_empty());
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_merge_adds_and_updates_and_removes_nothing() -> anyhow::Result<()> {
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    let before = core.desired_configuration()?;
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
        .apply_definition(
            &merge,
            ApplyOptions {
                mode: ApplyMode::Merge,
                ..ApplyOptions::default()
            },
        )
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
    let after = core.desired_configuration()?.desired;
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
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_merge_refuses_instance_and_defaults() -> anyhow::Result<()> {
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    let error = core
        .apply_definition(
            &definition(
                "version: 1\ninstance: {feedbackShutdown: true}\ndefaults: {autoStart: false}\n",
            ),
            ApplyOptions {
                mode: ApplyMode::Merge,
                ..ApplyOptions::default()
            },
        )
        .await
        .err()
        .context("refused")?;
    assert_eq!(locations(&error), ["instance", "defaults"]);
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_application_constructor_runs_again_after_replace() -> anyhow::Result<()> {
    let application = Application::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let receivers = Arc::new(Mutex::new(Vec::new()));
    let kept = receivers.clone();
    let core = application
        .source(definition::builder(FIRST), "orders")
        .with_application_component(
            "alerts",
            move |context: drasi_lib::application::ApplicationContext| {
                counted.fetch_add(1, Ordering::SeqCst);
                let (reaction, receiver) =
                    drasi_lib::application::ApplicationReaction::channel_for(
                        &context,
                        std::num::NonZeroUsize::new(8).expect("capacity"),
                    )?;
                kept.lock().expect("receivers").push(receiver);
                Ok(ConstructedComponent::reaction(Box::new(reaction)))
            },
        )
        .build()
        .await?;
    core.start().await?;
    converged(&core).await?;
    let built = calls.load(Ordering::SeqCst);
    assert!(built >= 1);
    let alerts = id(&core, "alerts");
    let revision = core.desired_configuration()?.revision;
    let export = exported(&core).await?;
    let replace = ApplyOptions {
        request_id: Some("replace".into()),
        directives: vec![Directive::Replace(vec!["alerts".into()])],
        ..ApplyOptions::default()
    };
    let outcome = core.apply_definition(&export, replace.clone()).await?;
    // A directive with no difference is still a change.
    assert_eq!(outcome.receipt.revision, revision + 1);
    assert!(outcome.change.operations.is_empty());
    assert_eq!(
        outcome.change.directives,
        [ChangeDirective::Replace(vec![alerts.clone()])]
    );
    converged(&core).await?;
    assert_eq!(calls.load(Ordering::SeqCst), built + 1, "built again once");
    // Its completion is recorded, and it does not run again, even when the
    // request is replayed.
    assert!(core.desired_configuration()?.pending_directives.is_empty());
    assert_eq!(core.apply_definition(&export, replace).await?, outcome);
    assert_eq!(
        core.configuration_changes(revision).await?,
        std::slice::from_ref(&outcome.change)
    );
    let again = core
        .apply_definition(&export, ApplyOptions::default())
        .await?;
    assert_eq!(again.receipt.revision, revision + 1);
    converged(&core).await?;
    assert_eq!(calls.load(Ordering::SeqCst), built + 1);
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn restart_runs_once_and_its_completion_is_recorded() -> anyhow::Result<()> {
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    core.start().await?;
    converged(&core).await?;
    let late = id(&core, "late");
    let mut events = core.subscribe_all_component_events();
    let export = exported(&core).await?;
    let outcome = core
        .apply_definition(
            &export,
            ApplyOptions {
                directives: vec![Directive::Restart(vec!["late".into()])],
                ..ApplyOptions::default()
            },
        )
        .await?;
    assert!(outcome.change.operations.is_empty());
    assert_eq!(
        outcome.change.directives,
        [ChangeDirective::Restart(vec![late.clone()])]
    );
    converged(&core).await?;
    assert!(core.desired_configuration()?.pending_directives.is_empty());
    let mut stopped = false;
    while let Ok(event) = events.try_recv() {
        if event.component_id == late && event.status == drasi_lib::ComponentStatus::Stopped {
            stopped = true;
        }
    }
    assert!(stopped, "the query was stopped and started again");
    core.component_by_id(&late)?.wait_started().await?;
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn idempotent_requests_and_revision_conflicts() -> anyhow::Result<()> {
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    let revision = core.desired_configuration()?.revision;
    let second = definition(&FIRST.replace("count(o) AS total", "count(o) AS all"));
    let options = ApplyOptions {
        request_id: Some("one".into()),
        expected_revision: Some(revision),
        ..ApplyOptions::default()
    };
    let first = core.apply_definition(&second, options.clone()).await?;
    let replay = core.apply_definition(&second, options.clone()).await?;
    assert_eq!(replay, first);
    assert!(
        core.apply_definition(&definition(FIRST), options)
            .await
            .is_err(),
        "another request under the same ID conflicts"
    );
    let stale = core
        .apply_definition(
            &definition(FIRST),
            ApplyOptions {
                expected_revision: Some(revision),
                ..ApplyOptions::default()
            },
        )
        .await
        .err()
        .context("a stale revision is refused")?;
    assert!(
        format!("{stale:#}").contains("revision conflict"),
        "{stale:#}"
    );
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn refusals_name_their_place_in_the_definition() -> anyhow::Result<()> {
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    let late = id(&core, "late");
    let refused = |yaml: String| {
        let core = core.clone();
        async move {
            core.apply_definition(&definition(&yaml), ApplyOptions::default())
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
    // An application component changed in place.
    assert_eq!(
        refused(FIRST.replace("completion: accepted", "completion: handled")).await,
        ["reactions.alerts"]
    );
    // A directive naming what it cannot apply to.
    let error = core
        .apply_definition(
            &definition(FIRST),
            ApplyOptions {
                directives: vec![Directive::Replace(vec!["nothing".into()])],
                ..ApplyOptions::default()
            },
        )
        .await
        .err()
        .context("refused")?;
    assert_eq!(locations(&error), ["directives[0].replace[0]"]);
    core.shutdown().await?;
    Ok(())
}

/// A plugin setting given as an environment reference is checked against the
/// plugin's schema with the value it resolves to now, on preview and on
/// apply, at the setting (3.10, 5.4).
#[tokio::test]
async fn a_reference_to_a_value_the_plugin_refuses_is_refused_at_its_setting() -> anyhow::Result<()>
{
    std::env::set_var("TOTALS_JOINS", r#"{"not": "a list"}"#);
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    let yaml = FIRST.replace(
        r#"config: {query: "MATCH (o:Order) RETURN count(o) AS total"}"#,
        r#"config: {query: "MATCH (o:Order) RETURN count(o) AS total", joins: "${env-json:TOTALS_JOINS}"}"#,
    );
    let changed = definition(&yaml);
    let previewed = core
        .preview_definition(&changed, &ApplyOptions::default())
        .await
        .err()
        .context("the preview is refused")?;
    let applied = core
        .apply_definition(&changed, ApplyOptions::default())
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

    core.shutdown().await?;

    // A value the plugin takes is accepted.
    std::env::set_var("TOTALS_JOINS", "[]");
    instance(&yaml, &Application::default())
        .await?
        .shutdown()
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_missing_application_constructor_is_refused_until_supplied() -> anyhow::Result<()> {
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    let added =
        format!("{FIRST}  audit: {{kind: drasi.reaction/application, completion: accepted, inputs: [totals]}}\n");
    let error = core
        .apply_definition(&definition(&added), ApplyOptions::default())
        .await
        .err()
        .context("no constructor")?;
    assert_eq!(locations(&error), ["reactions.audit.kind"]);
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let receivers = Arc::new(Mutex::new(Vec::new()));
    let kept = receivers.clone();
    core.supply_application_component(
        "audit",
        move |context: drasi_lib::application::ApplicationContext| {
            counted.fetch_add(1, Ordering::SeqCst);
            let (reaction, receiver) = drasi_lib::application::ApplicationReaction::channel_for(
                &context,
                std::num::NonZeroUsize::new(8).expect("capacity"),
            )?;
            kept.lock().expect("receivers").push(receiver);
            Ok(ConstructedComponent::reaction(Box::new(reaction)))
        },
    )?;
    core.apply_definition(&definition(&added), ApplyOptions::default())
        .await?;
    core.start().await?;
    converged(&core).await?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    core.shutdown().await?;
    Ok(())
}

/// Removing components needs no directive: each is disposed with
/// everything it holds erased, and removing a store's declaration erases
/// nothing of its own.
#[tokio::test]
async fn removing_components_erases_everything_they_hold() -> anyhow::Result<()> {
    let Keepers {
        core, disposals, ..
    } = keepers(KEEPERS).await?;
    core.start().await?;
    converged(&core).await?;
    let (ledger, journal, scratch) = (
        id(&core, "ledger"),
        id(&core, "journal"),
        id(&core, "scratch"),
    );
    let outcome = core
        .apply_definition(&definition("version: 1\n"), ApplyOptions::default())
        .await?;
    assert!(outcome.change.directives.is_empty());
    converged(&core).await?;
    for removed in [&ledger, &journal, &scratch] {
        assert_eq!(erasure(&disposals, removed), Some(true));
    }
    // Each erasure ran once, and its completion is recorded.
    assert!(core.desired_configuration()?.pending_directives.is_empty());
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_version_only_change_is_refused() -> anyhow::Result<()> {
    let Keepers { core, .. } = keepers(KEEPERS).await?;
    let error = core
        .apply_definition(
            &definition(&KEEPERS.replace(
                "  scratch:\n    kind: test.service/keeper\n    version: \"1\"",
                "  scratch:\n    kind: test.service/keeper\n    version: \"2\"",
            )),
            ApplyOptions::default(),
        )
        .await
        .err()
        .context("refused")?;
    assert_eq!(locations(&error), ["services.scratch.version"]);
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn values_made_permanent_become_literals() -> anyhow::Result<()> {
    let Keepers { core, .. } = keepers(KEEPERS).await?;
    let ledger = id(&core, "ledger");
    let revision = core.desired_configuration()?.revision;
    let configuration =
        |core: &DrasiLib| -> anyhow::Result<BTreeMap<Arc<str>, ConfigurationValue>> {
            let desired = core.desired_configuration()?.desired;
            let component = desired
                .topology
                .components
                .iter()
                .find(|component| component.descriptor.id() == &ledger)
                .context("ledger")?;
            let ComponentConstruction::Factory(specification) = &component.construction else {
                anyhow::bail!("a factory component");
            };
            Ok(specification.configuration.clone())
        };
    // A secret is never selected.
    let error = core
        .make_values_permanent(
            PermanentValues::Environment(vec!["KEEPER_TOKEN".into()]),
            ApplyOptions::default(),
        )
        .await
        .err()
        .context("a secret is never made permanent")?;
    assert!(format!("{error:#}").contains("KEEPER_TOKEN"), "{error:#}");
    let outcome = core
        .make_values_permanent(
            PermanentValues::Parameters(vec!["LIMIT".into()]),
            ApplyOptions::default(),
        )
        .await?;
    assert_eq!(outcome.receipt.revision, revision + 1);
    assert_eq!(
        core.configuration_changes(revision).await?,
        [outcome.change]
    );
    let desired = core.desired_configuration()?.desired;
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
        configuration(&core)?.get("limit"),
        Some(&ConfigurationValue::Literal(serde_json::json!(5)))
    );
    assert!(matches!(
        configuration(&core)?.get("token"),
        Some(ConfigurationValue::Reference { secret: true, .. })
    ));
    let export = exported(&core).await?;
    assert_eq!(
        export.services["ledger"]
            .config
            .as_ref()
            .map(|config| config["limit"].clone()),
        Some(serde_json::json!(5))
    );
    // `All` leaves the secret too, and there is nothing else to make permanent.
    let again = core
        .make_values_permanent(PermanentValues::All, ApplyOptions::default())
        .await?;
    assert_eq!(again.receipt.revision, revision + 1);
    core.shutdown().await?;
    Ok(())
}

/// A merge compiles only its entries, so it works on an instance whose
/// state cannot be exported: here one with a query the query adapter
/// declared, which a merged entry reads by name.
#[tokio::test]
async fn a_merge_into_an_instance_that_cannot_be_exported() -> anyhow::Result<()> {
    let application = Application::default();
    let core = application
        .reaction(
            application.source(
                // The adapter's process-local resources have no entry for the
                // host's protection of recovery domains to read.
                DrasiLib::builder()
                    .with_component_factories(crate::support::query::registry())
                    .with_management_resources(Arc::new(Unprotected(definition::host_resources())))
                    .with_query_factory(crate::support::query::query_factory())
                    .with_definition_yaml(FIRST),
                "orders",
            ),
            "alerts",
        )
        .build()
        .await?;
    core.add_continuous_model(
        drasi_lib::Query::cypher(drasi_lib::ComponentName::try_new("adapted")?)
            .query("MATCH (o:Order) RETURN o.id AS id")
            .with_input_by_name(drasi_lib::ComponentName::try_new("orders")?)
            .enable_bootstrap(false)
            .build(),
    )
    .await?;
    assert!(
        exported(&core).await.is_err(),
        "the adapter's query cannot be exported"
    );
    let before = core.desired_configuration()?;
    let adapted = id(&core, "adapted");
    let outcome = core
        .apply_definition(
            &definition(
                r#"
version: 1
continuousModels:
  downstream:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [adapted]
    config: {query: "MATCH (o) RETURN count(o) AS n"}
"#,
            ),
            ApplyOptions {
                mode: ApplyMode::Merge,
                ..ApplyOptions::default()
            },
        )
        .await?;
    assert_eq!(
        components(&outcome.change),
        [("added", "downstream".to_owned())]
    );
    let after = core.desired_configuration()?.desired;
    let downstream = id(&core, "downstream");
    assert!(after.topology.relationships.iter().any(|edge| {
        edge.definition.from.component == adapted && edge.definition.to.component == downstream
    }));
    // Everything the instance had is kept as it is.
    for component in &before.desired.topology.components {
        assert!(
            after.topology.components.contains(component),
            "{} is kept",
            component.name
        );
    }
    core.start().await?;
    converged(&core).await?;
    core.shutdown().await?;
    Ok(())
}

/// A partial edit is a merge of one entry: an added reaction reads a query
/// the instance has.
#[tokio::test]
async fn a_partial_edit_reads_an_existing_query() -> anyhow::Result<()> {
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    let receivers = Arc::new(Mutex::new(Vec::new()));
    let kept = receivers.clone();
    core.supply_application_component(
        "audit",
        move |context: drasi_lib::application::ApplicationContext| {
            let (reaction, receiver) = drasi_lib::application::ApplicationReaction::channel_for(
                &context,
                std::num::NonZeroUsize::new(8).expect("capacity"),
            )?;
            kept.lock().expect("receivers").push(receiver);
            Ok(ConstructedComponent::reaction(Box::new(reaction)))
        },
    )?;
    let revision = core.desired_configuration()?.revision;
    let entry: drasi_lib::definition::ComponentEntry = serde_json::from_value(serde_json::json!({
        "kind": "drasi.reaction/application",
        "completion": "accepted",
        "inputs": ["totals"],
    }))?;
    core.create_managed_component(
        revision,
        "audit",
        drasi_lib::management::ComponentDefinition {
            section: drasi_lib::definition::RoleSection::Reactions,
            name: drasi_lib::ComponentName::try_new("audit")?,
            entry,
        },
    )
    .await?;
    let desired = core.desired_configuration()?.desired;
    let (totals, audit) = (id(&core, "totals"), id(&core, "audit"));
    assert!(desired.topology.relationships.iter().any(|edge| {
        edge.definition.from.component == totals && edge.definition.to.component == audit
    }));
    core.start().await?;
    converged(&core).await?;
    assert_eq!(receivers.lock().expect("receivers").len(), 1);
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_preview_lists_the_unread_changes_a_stopped_reader_loses() -> anyhow::Result<()> {
    let application = Application::default();
    let core = instance(FIRST, &application).await?;
    core.start().await?;
    converged(&core).await?;
    // `alerts` moves from `late` to `totals`: its connection from `late` is
    // deleted while it stays.
    let moved = definition(&FIRST.replace("inputs: [late]", "inputs: [totals]"));
    let running = core
        .preview_definition(&moved, &ApplyOptions::default())
        .await?;
    assert!(running.erased_unread.is_empty(), "{running:?}");

    let alerts = id(&core, "alerts");
    core.stop_reaction_by_id(&alerts).await?;
    let stopped = core
        .preview_definition(&moved, &ApplyOptions::default())
        .await?;
    assert_eq!(
        stopped
            .erased_unread
            .iter()
            .map(|connection| (connection.subscriber.clone(), connection.producer.clone()))
            .collect::<Vec<_>>(),
        vec![(alerts, id(&core, "late"))]
    );
    let outcome = core
        .apply_definition(&moved, ApplyOptions::default())
        .await?;
    assert!(
        outcome.change.erased_unread.is_empty(),
        "an accepted change lists no loss"
    );
    Ok(())
}
