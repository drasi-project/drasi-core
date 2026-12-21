// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host-owned components (4.7): a host's own components beside the
//! author's definition, which the author's applies, merges and previews
//! never touch.

use drasi_lib::management::Request;
use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::configuration_change::{
    ChangeDirective, ChangeRecord, ConfigurationChange, ConfigurationOperation, Directive,
};
use drasi_lib::definition::{
    ComponentEntry, DefinitionError, ExportOptions, GraphDefinition, GraphDefinitionExt, InputEntry,
};
use drasi_lib::graph::*;
use drasi_lib::management::{ApplyMode, ApplyOptions, HostChange};
use drasi_lib::DrasiLib;

use crate::support::definition::{self, id, Application};

const OWNER: &str = "drasi-server";
const VIEW: &str = "drasi-server.view";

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
    bootstrap: none
    inputs: [orders]
    config: {query: "MATCH (o:Order) RETURN count(o) AS total"}
"#;

async fn instance() -> anyhow::Result<DrasiLib> {
    let application = Application::default();
    let core = application
        .source(definition::builder(FIRST), "orders")
        .with_host_owner(OWNER)
        .build()
        .await?;
    core.register_component_factory(Arc::new(Viewer::new()))
        .await?;
    Ok(core)
}

const VIEWER_KIND: &str = "test.reaction/viewer";

/// A reaction like Drasi Server's live view: it reads query results and
/// binds its own inputs, so a change of its inputs recreates it (CW-94).
struct Viewer {
    descriptor: FactoryDescriptor,
}

impl Viewer {
    fn new() -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(VIEWER_KIND, "1").expect("viewer"),
                role: ComponentRole::Reaction,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([(
                        Arc::from("token"),
                        ConfigurationField {
                            value_type: ConfigurationType::String,
                            required: false,
                            secret: true,
                            constraint: None,
                        },
                    )]),
                    allow_additional: false,
                },
                // Like the Server's SSE reaction, it reads current output
                // through an `outputSnapshots` entry over its inputs.
                dependencies: BTreeMap::from([(
                    Arc::from("output_snapshots"),
                    ResourceRequirement {
                        purpose: ResourcePurpose::OutputCatalogue,
                        minimum: 0,
                        maximum: Some(1),
                        concrete_type: None,
                    },
                )]),
            },
        }
    }
}

#[async_trait]
impl ComponentFactory for Viewer {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn declare(
        &self,
        _context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<InstanceDeclaration> {
        Ok(InstanceDeclaration::undeclared())
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    fn binds_inputs(&self) -> bool {
        true
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration = match configuration {
            ConfigurationValue::Object(members) => members,
            _ => BTreeMap::new(),
        };
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(
                id,
                vec![PortDescriptor::new(
                    PortId::try_new("in")?,
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )?,
            role: ComponentRole::Reaction,
            completion: Some(ReactionCompletion::Accepted),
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
        Ok(ConstructedComponent::reaction(Box::new(View {
            descriptor: context.specification.descriptor.clone(),
        })))
    }
}

struct View {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl Component for View {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Reaction for View {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Accepted
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

async fn converged(core: &DrasiLib) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if core.reconcile_desired_state().await?.converged() {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("the instance did not converge")?
}

/// Waits until the accepted revision settles: what can run runs and each
/// component that waits says what it waits for (a waiting component never
/// converges, so a test with one waits for this instead).
async fn settled(core: &DrasiLib) -> anyhow::Result<()> {
    let revision = core.status().await?.accepted_revision;
    tokio::time::timeout(Duration::from_secs(30), core.settled(revision))
        .await
        .context("the revision did not settle")??;
    Ok(())
}

fn definition(yaml: &str) -> GraphDefinition {
    GraphDefinition::from_yaml(yaml).expect("a definition")
}

/// The host's live view over `inputs`.
fn view(name: &str, inputs: &[&str]) -> (String, ComponentEntry) {
    (
        name.to_owned(),
        ComponentEntry {
            kind: VIEWER_KIND.into(),
            inputs: inputs
                .iter()
                .map(|input| InputEntry::Name((*input).into()))
                .collect(),
            ..ComponentEntry::default()
        },
    )
}

fn put(views: Vec<(String, ComponentEntry)>) -> HostChange {
    let mut put = GraphDefinition::new();
    put.reactions.extend(views);
    HostChange {
        owner: OWNER.into(),
        put,
        remove: Vec::new(),
    }
}

fn components(change: &ConfigurationChange) -> Vec<(&'static str, String)> {
    let mut found: Vec<_> = change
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
        .collect();
    found.sort();
    found
}

/// The names of the producers `name` reads in the committed configuration.
fn inputs(core: &DrasiLib, name: &str) -> anyhow::Result<Vec<String>> {
    let desired = core.configuration()?.desired;
    let subscriber = id(core, name);
    let mut names: Vec<String> = desired
        .topology
        .relationships
        .iter()
        .filter(|edge| edge.definition.to.component == subscriber)
        .filter_map(|edge| {
            desired
                .topology
                .components
                .iter()
                .find(|component| component.descriptor.id() == &edge.definition.from.component)
                .map(|component| component.name.to_string())
        })
        .collect();
    names.sort();
    Ok(names)
}

/// The producers `name` waits for, as its entry writes them: the inputs
/// it keeps while their producer is absent (`graph_topology.qnt`, T2, T3).
fn awaited(core: &DrasiLib, name: &str) -> anyhow::Result<Vec<String>> {
    let desired = core.configuration()?.desired;
    let mut names: Vec<String> = desired
        .configuration
        .components
        .get(&id(core, name))
        .map(|record| {
            record
                .awaiting
                .inputs
                .iter()
                .map(|input| match &input.entry {
                    InputEntry::Name(text) => text.clone(),
                    InputEntry::Map(settings) => settings.from.clone(),
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    Ok(names)
}

/// Whether what needs fixing names `producer` as not in the graph, holding
/// back `reader`.
async fn waits_for(core: &DrasiLib, reader: &str, producer: &str) -> anyhow::Result<bool> {
    Ok(core.needs_fixing().await?.iter().any(|cause| {
        cause.component == producer
            && cause.problem == drasi_lib::status::Problem::NotInGraph
            && cause.holds_back.iter().any(|name| name == reader)
    }))
}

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

#[tokio::test]
async fn a_host_changes_its_own_components_recorded_with_their_owner() -> anyhow::Result<()> {
    let core = instance().await?;
    core.start().await?;
    converged(&core).await?;
    let revision = core.configuration()?.revision;

    let added = core
        .apply(Request::host(put(vec![view(VIEW, &["late"])])))
        .await?;
    assert_eq!(added.change.owner.as_deref(), Some(OWNER));
    assert_eq!(components(&added.change), [("added", VIEW.to_owned())]);
    let record = added
        .change
        .operations
        .iter()
        .find_map(|operation| match operation {
            ConfigurationOperation::Added {
                record: ChangeRecord::Component(component),
            } => Some(component),
            _ => None,
        })
        .context("the added component")?;
    assert_eq!(record.owner.as_deref(), Some(OWNER));
    let view_id = id(&core, VIEW);
    let committed = core.configuration()?;
    assert_eq!(
        committed.desired.configuration.owner(&view_id),
        Some(OWNER),
        "the owner is a stored fact"
    );
    assert_eq!(
        core.configuration_changes(revision).await?,
        vec![added.change.clone()],
        "the host's change is journaled"
    );
    converged(&core).await?;

    // The export leaves the host's component out.
    let export = core.export_definition(ExportOptions::default()).await?;
    assert!(export.components().all(|(_, name, _)| name != VIEW));
    assert_eq!(
        export,
        core.export_definition(ExportOptions::default()).await?
    );

    // A new input of the built view recreates it (CW-94).
    let rebound = core
        .apply(Request::host(put(vec![view(VIEW, &["late", "totals"])])))
        .await?;
    assert_eq!(rebound.change.owner.as_deref(), Some(OWNER));
    assert_eq!(components(&rebound.change), [("updated", VIEW.to_owned())]);
    assert_eq!(
        rebound.change.directives,
        [ChangeDirective::Replace(vec![view_id.clone()])]
    );
    assert_eq!(id(&core, VIEW), view_id, "the view keeps its ID");
    assert_eq!(inputs(&core, VIEW)?, ["late", "totals"]);
    converged(&core).await?;

    let removed = core
        .apply(Request::host(HostChange {
            owner: OWNER.into(),
            put: GraphDefinition::new(),
            remove: vec![VIEW.into()],
        }))
        .await?;
    assert_eq!(components(&removed.change), [("deleted", VIEW.to_owned())]);
    assert_eq!(removed.change.owner.as_deref(), Some(OWNER));
    assert!(core
        .graph_control()
        .unwrap()
        .component_handle_by_name(&ComponentName::try_new(VIEW)?)
        .is_err());
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn an_authors_apply_merge_and_preview_never_touch_a_hosts_components() -> anyhow::Result<()> {
    let core = instance().await?;
    core.start().await?;
    converged(&core).await?;
    core.apply(Request::host(put(vec![view(VIEW, &["late"])])))
        .await?;
    converged(&core).await?;
    let before = core.configuration()?;

    // Applying the export changes nothing (6.4 law 4).
    let export = core.export_definition(ExportOptions::default()).await?;
    let same = core.apply(export.clone()).await?;
    assert!(same.change.operations.is_empty(), "{:?}", same.change);
    assert_eq!(core.configuration()?.revision, before.revision);

    // An unrelated change adds, updates and removes nothing of the host's.
    let changed = FIRST.replace("count(o) AS total", "count(o) AS n");
    let preview = core
        .preview(definition(&changed))
        .await
        .map(|preview| preview.change)?;
    assert_eq!(components(&preview), [("updated", "totals".to_owned())]);
    assert_eq!(preview.owner, None);
    let applied = core.apply(definition(&changed)).await?;
    assert_eq!(
        components(&applied.change),
        [("updated", "totals".to_owned())]
    );
    let merged = core
        .apply(definition(
            r#"
version: 1
continuousModels:
  extra:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [orders]
    config: {query: "MATCH (o:Order) RETURN o.id AS id"}
"#,
        ))
        .options(ApplyOptions {
            mode: ApplyMode::Merge,
            ..ApplyOptions::default()
        })
        .await?;
    assert_eq!(components(&merged.change), [("added", "extra".to_owned())]);
    let after = core.configuration()?.desired;
    let view_id = id(&core, VIEW);
    assert_eq!(
        after
            .topology
            .components
            .iter()
            .find(|component| component.descriptor.id() == &view_id),
        before
            .desired
            .topology
            .components
            .iter()
            .find(|component| component.descriptor.id() == &view_id),
        "the host's component is as it was"
    );
    assert_eq!(after.configuration.owner(&view_id), Some(OWNER));
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn an_authors_removal_leaves_and_a_rename_keeps_the_input_a_host_component_reads(
) -> anyhow::Result<()> {
    let core = instance().await?;
    core.start().await?;
    settled(&core).await?;
    core.apply(Request::host(put(vec![view(VIEW, &["late", "totals"])])))
        .await?;
    settled(&core).await?;
    let view_id = id(&core, VIEW);

    // `late` is removed: the view keeps its input as written and waits for
    // it; its connection goes in the same change, and it is recreated with
    // its new inputs (CW-94).
    let without_late = FIRST.replace(
        "  late:\n    kind: drasi.continuous-model/query\n    bootstrap: none\n    inputs: [orders]\n    config: {query: \"MATCH (o:Order) WHERE o.late RETURN o.id AS id\"}\n",
        "",
    );
    let preview = core
        .preview(definition(&without_late))
        .await
        .map(|preview| preview.change)?;
    assert_eq!(
        components(&preview),
        [("deleted", "late".to_owned()), ("updated", VIEW.to_owned())]
    );
    let applied = core.apply(definition(&without_late)).await?;
    assert_eq!(components(&applied.change), components(&preview));
    assert_eq!(
        applied.change.directives,
        [ChangeDirective::Replace(vec![view_id.clone()])]
    );
    assert_eq!(applied.change.owner, None, "the author's change");
    assert_eq!(inputs(&core, VIEW)?, ["totals"]);
    assert_eq!(awaited(&core, VIEW)?, ["late"]);
    settled(&core).await?;
    assert!(waits_for(&core, VIEW, "late").await?);

    // A rename with `id` is the same component: the view keeps reading it,
    // under its new name, and its connection is untouched.
    let totals = id(&core, "totals");
    let renamed = without_late.replace("  totals:\n", &format!("  sums:\n    id: {totals}\n"));
    let applied = core.apply(definition(&renamed)).await?;
    assert_eq!(
        components(&applied.change),
        [("updated", "sums".to_owned())]
    );
    assert!(!applied.change.operations.iter().any(|operation| matches!(
        operation,
        ConfigurationOperation::Deleted {
            before: ChangeRecord::Connection(connection),
        } if connection.subscriber == view_id
    )));
    assert!(applied.change.directives.is_empty());
    assert_eq!(inputs(&core, VIEW)?, ["sums"]);
    assert_eq!(awaited(&core, VIEW)?, ["late"]);
    assert_eq!(id(&core, VIEW), view_id);
    settled(&core).await?;

    // A rename without `id` is a removal and an addition: the input keeps
    // the old name and waits for it.
    let readded = renamed.replace(&format!("  sums:\n    id: {totals}\n"), "  counts:\n");
    let applied = core.apply(definition(&readded)).await?;
    assert_eq!(
        components(&applied.change),
        [
            ("added", "counts".to_owned()),
            ("deleted", "sums".to_owned()),
            ("updated", VIEW.to_owned())
        ]
    );
    // The view already waits for `late`, so it is not running: its new
    // inputs are its planned update, applied when it next starts, and no
    // directive rebuilds it now.
    assert!(applied.change.directives.is_empty());
    assert_eq!(inputs(&core, VIEW)?, Vec::<String>::new());
    assert_eq!(awaited(&core, VIEW)?, ["late", "sums"]);
    assert_eq!(id(&core, VIEW), view_id);
    settled(&core).await?;
    assert!(waits_for(&core, VIEW, "sums").await?);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn refusals_of_host_owned_components_name_their_place() -> anyhow::Result<()> {
    let core = instance().await?;
    core.apply(Request::host(put(vec![view(VIEW, &["late"])])))
        .await?;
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
    // An authored name may not begin with a reserved prefix.
    assert_eq!(
        refused(FIRST.replace("  totals:", "  drasi-server.totals:")).await,
        ["continuousModels.drasi-server.totals"]
    );
    // A definition that names a host's component, as an entry or an input,
    // names an unknown component.
    assert_eq!(
        refused(FIRST.replace(
            "inputs: [orders]\n    config: {query: \"MATCH (o:Order) RETURN count",
            "inputs: [drasi-server.view]\n    config: {query: \"MATCH (o:Order) RETURN count"
        ))
        .await,
        ["continuousModels.totals.inputs[0]"]
    );
    let merge = core
        .apply(definition(&format!(
                "version: 1\ncontinuousModels:\n  extra:\n    kind: drasi.continuous-model/query\n    bootstrap: none\n    inputs: [{VIEW}]\n    config: {{query: \"MATCH (o) RETURN o.id AS id\"}}\n"
            ))).options(ApplyOptions {
                mode: ApplyMode::Merge,
                ..ApplyOptions::default()
            })
        .await
        .err()
        .context("refused")?;
    assert_eq!(locations(&merge), ["continuousModels.extra.inputs[0]"]);
    let directed = core
        .apply(definition(FIRST))
        .options(ApplyOptions {
            directives: vec![Directive::Replace(vec![VIEW.into()])],
            ..ApplyOptions::default()
        })
        .await
        .err()
        .context("refused")?;
    assert_eq!(locations(&directed), ["directives[0].replace[0]"]);
    assert!(core
        .normalize_definition(definition(&FIRST.replace("  totals:", "  drasi-server.x:")))
        .is_err());

    // A host's own change.
    let host = |change: HostChange| {
        let core = core.clone();
        async move {
            core.apply(Request::host(change))
                .await
                .err()
                .map(|error| locations(&error))
                .unwrap_or_default()
        }
    };
    assert_eq!(
        host(HostChange {
            owner: "another".into(),
            ..put(vec![view("another.view", &["late"])])
        })
        .await,
        ["owner"]
    );
    assert_eq!(
        host(put(vec![view("view", &["late"])])).await,
        ["put.reactions.view"]
    );
    assert_eq!(
        host(put(vec![view("totals", &["late"])])).await,
        ["put.reactions.totals"]
    );
    let mut isolated = view("drasi-server.isolated", &["late"]);
    isolated.1.isolation = Some("gpu".into());
    assert!(host(put(vec![isolated]))
        .await
        .contains(&"put.reactions.drasi-server.isolated.isolation".to_owned()));
    assert_eq!(
        host(HostChange {
            owner: OWNER.into(),
            put: GraphDefinition::new(),
            remove: vec!["late".into()],
        })
        .await,
        ["remove[0]"]
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_seed_refuses_a_name_with_a_reserved_prefix() -> anyhow::Result<()> {
    let error = definition::builder(&FIRST.replace("  totals:", "  drasi-server.totals:"))
        .with_host_owner(OWNER)
        .with_application_component("orders", |context| {
            let (source, _) = drasi_lib::application::ApplicationSource::channel_for(
                &context,
                std::num::NonZeroUsize::new(8).expect("capacity"),
            )?;
            Ok(drasi_lib::graph::ConstructedComponent::source(Box::new(
                source,
            )))
        })
        .build()
        .await
        .err()
        .context("refused")?;
    assert!(
        format!("{error:#}").contains("continuousModels.drasi-server.totals"),
        "{error:#}"
    );
    Ok(())
}

#[tokio::test]
async fn removing_a_component_a_host_component_reads_leaves_that_input_waiting(
) -> anyhow::Result<()> {
    let core = instance().await?;
    core.start().await?;
    settled(&core).await?;
    core.apply(Request::host(put(vec![view(VIEW, &["late", "totals"])])))
        .await?;
    settled(&core).await?;
    let view_id = id(&core, VIEW);
    let revision = core.configuration()?.revision;

    // The check agrees with the removal: the host's view does not count.
    core.preview(drasi_lib::management::Request::removal("late"))
        .await?;
    let receipt = core
        .apply(drasi_lib::management::Request::removal("late"))
        .await?
        .receipt;
    let change = core
        .configuration_changes(revision)
        .await?
        .into_iter()
        .find(|change| change.revision == receipt.revision)
        .context("the removal's change")?;
    assert!(components(&change).contains(&("deleted", "late".to_owned())));
    assert_eq!(
        change.directives,
        [ChangeDirective::Replace(vec![view_id.clone()])]
    );
    assert_eq!(inputs(&core, VIEW)?, ["totals"]);
    assert_eq!(awaited(&core, VIEW)?, ["late"]);
    assert_eq!(id(&core, VIEW), view_id);
    settled(&core).await?;
    assert_eq!(
        core.component(VIEW).await?.state,
        drasi_lib::graph::LifecycleState::Blocked
    );
    assert!(waits_for(&core, VIEW, "late").await?);

    // Adding `late` again connects the view's input.
    core.apply(Request::merge(definition(
        r#"
version: 1
continuousModels:
  late:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.late RETURN o.id AS id"}
"#,
    )))
    .await?;
    settled(&core).await?;
    assert_eq!(inputs(&core, VIEW)?, ["late", "totals"]);
    assert!(awaited(&core, VIEW)?.is_empty());
    assert!(core.needs_fixing().await?.is_empty());
    assert_eq!(id(&core, VIEW), view_id);
    core.shutdown().await.result?;
    Ok(())
}

/// A host removes its own Continuous Query, which its own view reads: the
/// removal is accepted, the view keeps the input and waits for it, and the
/// host's change that puts the query again connects it.
#[tokio::test]
async fn a_host_removes_its_own_producer_and_its_reader_waits() -> anyhow::Result<()> {
    const QUERY: &str = "drasi-server.late";
    let core = instance().await?;
    core.start().await?;
    settled(&core).await?;
    let query = || -> anyhow::Result<GraphDefinition> {
        Ok(definition(&format!(
            r#"
version: 1
continuousModels:
  {QUERY}:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [orders]
    config: {{query: "MATCH (o:Order) WHERE o.late RETURN o.id AS id"}}
"#
        )))
    };
    let mut change = put(vec![view(VIEW, &[QUERY])]);
    change.put.continuous_models = query()?.continuous_models;
    core.apply(Request::host(change)).await?;
    settled(&core).await?;
    let view_id = id(&core, VIEW);
    assert_eq!(inputs(&core, VIEW)?, [QUERY]);

    let removed = core
        .apply(Request::host(HostChange {
            owner: OWNER.into(),
            put: GraphDefinition::new(),
            remove: vec![QUERY.into()],
        }))
        .await?;
    assert!(components(&removed.change).contains(&("deleted", QUERY.to_owned())));
    assert_eq!(inputs(&core, VIEW)?, Vec::<String>::new());
    assert_eq!(awaited(&core, VIEW)?, [QUERY]);
    assert_eq!(id(&core, VIEW), view_id);
    settled(&core).await?;
    assert!(waits_for(&core, VIEW, QUERY).await?);

    let mut change = put(Vec::new());
    change.put.continuous_models = query()?.continuous_models;
    core.apply(Request::host(change)).await?;
    settled(&core).await?;
    assert_eq!(inputs(&core, VIEW)?, [QUERY]);
    assert!(core.needs_fixing().await?.is_empty());
    core.shutdown().await.result?;
    Ok(())
}

const SECRETS: &str = "drasi-server.secrets";

#[tokio::test]
async fn a_host_owned_secret_store_stays_out_of_the_authors_definition() -> anyhow::Result<()> {
    let application = Application::default();
    let secrets = drasi_host_sdk::management::HostConfigurationResolver::new()
        .with_secret("token", "a-token-of-the-host");
    let resources = definition::host_resources().with_application_provider(
        SECRETS,
        drasi_host_sdk::management::ApplicationProvider::SecretStore(Arc::new(secrets)),
    )?;
    let core = application
        .source(definition::builder(FIRST), "orders")
        .with_management_resources(Arc::new(resources))
        .with_host_owner(OWNER)
        .build()
        .await?;
    core.register_component_factory(Arc::new(Viewer::new()))
        .await?;
    core.start().await?;
    converged(&core).await?;
    let export = core.export_definition(ExportOptions::default()).await?;

    // The host declares its own secret store, and its view reads the token
    // from it.
    let mut change = put(vec![view(VIEW, &["late"])]);
    change.put.secret_stores.insert(
        SECRETS.into(),
        serde_json::from_value(serde_json::json!({"kind": "drasi.secret-store/application"}))?,
    );
    change
        .put
        .reactions
        .get_mut(VIEW)
        .context("the view")?
        .config = Some(serde_json::from_value(
        serde_json::json!({"token": format!("${{secret:{SECRETS}/token}}")}),
    )?);
    let applied = core.apply(Request::host(change)).await?;
    assert_eq!(applied.change.owner.as_deref(), Some(OWNER));
    let stored = core.configuration()?.desired;
    let store = stored
        .providers
        .iter()
        .find(|provider| provider.name == SECRETS)
        .context("the host's store")?;
    assert_eq!(store.owner.as_deref(), Some(OWNER));
    let declared = applied
        .change
        .operations
        .iter()
        .find_map(|operation| match operation {
            ConfigurationOperation::Added {
                record: ChangeRecord::Resource(resource),
            } => resource.declaration.clone(),
            _ => None,
        })
        .context("the store's declaration")?;
    assert_eq!(declared.owner.as_deref(), Some(OWNER));
    converged(&core).await?;

    // The author's export, and an apply of it, leave the store alone.
    assert_eq!(
        core.export_definition(ExportOptions::default()).await?,
        export
    );
    let same = core.apply(export.clone()).await?;
    assert!(same.change.operations.is_empty(), "{:?}", same.change);
    let changed = core
        .apply(definition(
            &FIRST.replace("count(o) AS total", "count(o) AS n"),
        ))
        .await?;
    assert_eq!(
        components(&changed.change),
        [("updated", "totals".to_owned())]
    );
    assert!(core
        .configuration()?
        .desired
        .providers
        .iter()
        .any(|provider| provider.name == SECRETS));

    // The author can neither declare a store with the host's prefix nor read
    // the host's store.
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
        refused(format!(
            "{FIRST}secretStores:\n  {SECRETS}: {{kind: drasi.secret-store/application}}\n"
        ))
        .await,
        [format!("secretStores.{SECRETS}")]
    );
    assert!(!refused(format!(
        "{FIRST}reactions:\n  reader:\n    kind: {VIEWER_KIND}\n    inputs: [late]\n    config: {{token: \"${{secret:{SECRETS}/token}}\"}}\n"
    ))
    .await
    .is_empty());

    // A store a component of the host still reads is not removed.
    let remove = |names: Vec<&str>| HostChange {
        owner: OWNER.into(),
        put: GraphDefinition::new(),
        remove: names.into_iter().map(str::to_owned).collect(),
    };
    let error = core
        .apply(Request::host(remove(vec![SECRETS])))
        .await
        .err()
        .context("refused")?;
    assert_eq!(locations(&error), ["remove"]);
    core.apply(Request::host(remove(vec![VIEW, SECRETS])))
        .await?;
    assert!(core
        .configuration()?
        .desired
        .providers
        .iter()
        .all(|provider| provider.name != SECRETS));
    core.shutdown().await.result?;
    Ok(())
}

/// `FIRST` with its queries on a durable store `main`, fed through the
/// source's journal. Their data on `main` is found again after a restart
/// only under the same IDs: with a memory configuration store, each writes
/// its `id` (5.5, M1.i).
const DURABLE: &str = r#"
version: 1
instance:
  allowExternalComponentIds: true
stateStores:
  main: {kind: drasi.state-store/application}
sources:
  orders: {id: 00000000-0000-4000-8000-0000000000a1, kind: drasi.source/application, admission: {stateStore: main}}
continuousModels:
  late:
    id: 00000000-0000-4000-8000-0000000000a2
    kind: drasi.continuous-model/query
    stateStore: main
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.late RETURN o.id AS id"}
  totals:
    id: 00000000-0000-4000-8000-0000000000a3
    kind: drasi.continuous-model/query
    stateStore: main
    inputs: [orders]
    config: {query: "MATCH (o:Order) RETURN count(o) AS total"}
"#;

/// A live view holds nothing durable, so a change of its inputs on a
/// durable instance recreates it like on a volatile one (4.7, 7.3).
#[tokio::test]
async fn a_live_views_inputs_change_on_a_durable_instance() -> anyhow::Result<()> {
    let store = tempfile::tempdir()?;
    let core = Application::default()
        .source(definition::builder(DURABLE), "orders")
        .with_state_store(
            "main",
            Arc::new(drasi_state_store_rocksdb::testing::provider(store.path())),
        )
        .with_host_owner(OWNER)
        .build()
        .await?;
    core.register_component_factory(Arc::new(Viewer::new()))
        .await?;
    core.start().await?;
    converged(&core).await?;

    core.apply(Request::host(put(vec![view(VIEW, &["late"])])))
        .await?;
    converged(&core).await?;
    let view_id = id(&core, VIEW);

    let rebound = core
        .apply(Request::host(put(vec![view(VIEW, &["late", "totals"])])))
        .await?;
    assert_eq!(
        rebound.change.directives,
        [ChangeDirective::Replace(vec![view_id.clone()])]
    );
    assert_eq!(inputs(&core, VIEW)?, ["late", "totals"]);
    converged(&core).await?;

    let narrowed = core
        .apply(Request::host(put(vec![view(VIEW, &["totals"])])))
        .await?;
    assert_eq!(
        narrowed.change.directives,
        [ChangeDirective::Replace(vec![view_id.clone()])]
    );
    assert_eq!(inputs(&core, VIEW)?, ["totals"]);
    converged(&core).await?;

    // With no input the view reads no current output.
    core.apply(Request::host(put(vec![view(VIEW, &[])])))
        .await?;
    assert_eq!(inputs(&core, VIEW)?, Vec::<String>::new());
    converged(&core).await?;
    core.apply(Request::host(put(vec![view(VIEW, &["late"])])))
        .await?;
    converged(&core).await?;

    core.apply(Request::host(HostChange {
        owner: OWNER.into(),
        put: GraphDefinition::new(),
        remove: vec![VIEW.into()],
    }))
    .await?;
    converged(&core).await?;
    core.shutdown().await.result?;
    Ok(())
}
