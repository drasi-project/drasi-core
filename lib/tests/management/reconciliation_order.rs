// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! From a configuration change to the ordered changes of the running graph
//! (7.7): a catalogue of transitions covering every row of 7.3, every plan
//! mode and every directive, each applied to a running and to a stopped
//! instance and back again, and merges. For each apply the controller's
//! recorded steps must correspond to the change's mutations
//! ([`drasi_lib::management::intents`]), keep every ordering rule of 7.7
//! ([`ordering`]), and leave the instance converged on the new
//! configuration; the change's mutations are
//! also checked against the catalogue's own expectation, named by component.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::configuration_change::Directive;
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::*;
use drasi_lib::management::intents::{expected_mutations, MutationIntent};
use drasi_lib::management::{ApplyMode, ApplyOptions, DesiredInstance};
use drasi_lib::test_support::reconciliation::checks::{committed, ordering, Transition};
use drasi_lib::test_support::reconciliation::{
    harness, record, ComponentOperation, Recording, Step,
};
use drasi_lib::DrasiLib;

use crate::support::definition;

/// The base of the catalogue: two application sources, two queries, an
/// application reaction, a durable store and two probe services.
const BASE: &str = r#"
version: 1
stateStores:
  main: {kind: drasi.state-store/application}
sources:
  orders: {kind: drasi.source/application}
  returns: {kind: drasi.source/application}
continuousModels:
  late:
    kind: drasi.continuous-model/query
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.late RETURN o.id AS id"}
  totals:
    kind: drasi.continuous-model/query
    inputs: [orders]
    config: {query: "MATCH (o:Order) RETURN count(o) AS total"}
reactions:
  alerts: {kind: drasi.reaction/application, completion: accepted, inputs: [late]}
services:
  probe:
    kind: test.service/probe
    config: {live: 1, runtime: 1, state: 1}
  keeper:
    kind: test.service/probe
    stateStore: main
    config: {live: 1, runtime: 1, state: 1}
"#;

/// One transition of the catalogue: from [`BASE`] to `to`, then back.
struct Case {
    name: &'static str,
    /// The definition applied, as edits of [`BASE`].
    to: String,
    mode: ApplyMode,
    directives: Vec<Directive>,
    /// The directives of the way back.
    back: Vec<Directive>,
    /// The mutations the change asks for, named ([`named`]).
    expect: &'static [&'static str],
    /// The mutations of the way back, when they are not the inverse.
    expect_back: Option<&'static [&'static str]>,
    /// The definition whose normal form the export must be.
    export: Option<String>,
    /// The definition of the way back, when it is not [`BASE`].
    back_to: Option<String>,
}

impl Case {
    fn new(name: &'static str, to: impl Into<String>, expect: &'static [&'static str]) -> Self {
        Self {
            name,
            to: to.into(),
            mode: ApplyMode::Replace,
            directives: Vec::new(),
            back: Vec::new(),
            expect,
            expect_back: None,
            export: None,
            back_to: None,
        }
    }

    fn directives(mut self, directives: Vec<Directive>) -> Self {
        self.directives = directives;
        self
    }

    fn back(mut self, back: Vec<Directive>, expect: &'static [&'static str]) -> Self {
        self.back = back;
        self.expect_back = Some(expect);
        self
    }

    fn back_to(mut self, yaml: String) -> Self {
        self.back_to = Some(yaml);
        self
    }

    fn merge(mut self, export: String) -> Self {
        self.mode = ApplyMode::Merge;
        self.export = Some(export);
        self
    }
}

fn edit(from: &str, to: &str) -> String {
    assert!(BASE.contains(from), "the base has no `{from}`");
    BASE.replacen(from, to, 1)
}

const PROBE: &str =
    "  probe:\n    kind: test.service/probe\n    config: {live: 1, runtime: 1, state: 1}\n";
const KEEPER: &str = "  keeper:\n    kind: test.service/probe\n    stateStore: main\n    config: {live: 1, runtime: 1, state: 1}\n";
const TOTALS: &str = "  totals:\n    kind: drasi.continuous-model/query\n    inputs: [orders]\n    config: {query: \"MATCH (o:Order) RETURN count(o) AS total\"}\n";

/// The probe changed so that its fingerprints and its live object give the
/// plan named `plan` (inPlace, restart or recreate) with the data policy
/// `data` (preserve, or a state change otherwise) (7.3).
fn probe(plan: &str, data: &str) -> String {
    let config = match (plan, data) {
        ("inPlace", "preserve") => "{boundary: inPlace, live: 2, runtime: 1, state: 1}",
        ("restart", "preserve") => "{boundary: restart, live: 1, runtime: 2, state: 1}",
        ("recreate", "preserve") => "{live: 1, runtime: 2, state: 1}",
        (_, "rebootstrap") => "{live: 1, runtime: 1, state: 2}",
        _ => "{live: 1, runtime: 1, state: 3}",
    };
    edit(
        PROBE,
        &format!("  probe:\n    kind: test.service/probe\n    config: {config}\n"),
    )
}

fn replace(names: &[&str]) -> Directive {
    Directive::Replace(names.iter().map(|name| (*name).to_owned()).collect())
}

fn catalogue() -> Vec<Case> {
    let late_edit = |line: &str| {
        edit(
            "    inputs: [orders]\n    config: {query: \"MATCH (o:Order) WHERE o.late",
            &format!("{line}    config: {{query: \"MATCH (o:Order) WHERE o.late"),
        )
    };
    vec![
        // The `instance` and `graph` records.
        Case::new(
            "an instance setting",
            format!("{BASE}instance: {{shutdownTimeoutMs: 4321}}\n"),
            &[],
        ),
        Case::new(
            "defaults.pipeCapacity",
            format!("{BASE}defaults: {{pipeCapacity: 13}}\n"),
            &["bind late->alerts", "bind orders->late", "bind orders->totals"],
        ),
        // Components added, deleted, renamed and updated.
        Case::new(
            "add a component",
            edit("reactions:\n", "  big:\n    kind: drasi.continuous-model/query\n    inputs: [returns]\n    config: {query: \"MATCH (r) RETURN count(r) AS n\"}\nreactions:\n"),
            &["bind returns->big", "put big", "putResource processing/big"],
        )
        .back(Vec::new(), &["remove big erasing", "removeResource processing/big", "unbind returns->big"]),
        Case::new("remove a component", edit(TOTALS, ""), &[
            "remove totals erasing",
            "removeResource processing/totals",
            "unbind orders->totals",
        ]),
        Case::new(
            "rename with id",
            edit("  totals:\n", "  sum:\n    id: {totals}\n"),
            &["rename sum"],
        )
        .back(Vec::new(), &["rename totals"])
        .back_to(edit("  totals:\n", "  totals:\n    id: {sum}\n")),
        Case::new(
            "rename without id",
            edit("  totals:\n", "  sum:\n"),
            &[
                "bind orders->sum",
                "put sum",
                "putResource processing/sum",
                "remove totals erasing",
                "removeResource processing/totals",
                "unbind orders->totals",
            ],
        )
        .back(
            Vec::new(),
            &[
                "bind orders->totals",
                "put totals",
                "putResource processing/totals",
                "remove sum erasing",
                "removeResource processing/sum",
                "unbind orders->sum",
            ],
        ),
        Case::new(
            "a configuration value with a plan",
            edit("WHERE o.late RETURN", "WHERE o.late = true RETURN"),
            &["replace late"],
        ),
        Case::new(
            "autoStart",
            edit(TOTALS, &format!("{TOTALS}    autoStart: false\n")),
            &["rename totals"],
        ),
        Case::new(
            "a description",
            edit(TOTALS, &format!("{TOTALS}    description: How many orders there are.\n")),
            &[],
        ),
        Case::new(
            "waitForSubscribers",
            edit(
                "  orders: {kind: drasi.source/application}",
                "  orders: {kind: drasi.source/application, waitForSubscribers: true}",
            ),
            &["rename orders"],
        ),
        // Connections.
        Case::new(
            "add an input, with replace",
            edit("inputs: [late]", "inputs: [late, totals]"),
            &["bind totals->alerts", "replace alerts"],
        )
        .directives(vec![replace(&["alerts"])])
        .back(vec![replace(&["alerts"])], &["replace alerts", "unbind totals->alerts"]),
        Case::new(
            "a pipe capacity",
            late_edit("    inputs: [{from: orders, pipe: {capacity: 13}}]\n"),
            &["bind orders->late"],
        ),
        Case::new(
            "a pipe kind",
            late_edit("    inputs: [{from: orders, pipe: {kind: broadcast}}]\n"),
            &["bind orders->late"],
        ),
        Case::new(
            "a policy key",
            late_edit("    inputs: [{from: orders, policy: {propagateFailure: true}}]\n"),
            &["bind orders->late"],
        ),
        // Resources.
        Case::new(
            "a declared store nothing uses",
            edit("stateStores:\n", "stateStores:\n  spare: {kind: drasi.state-store/memory}\n"),
            &[],
        ),
        Case::new(
            "a component's store",
            edit(KEEPER, &KEEPER.replace("stateStore: main", "stateStore: scratch"))
                .replacen("stateStores:\n", "stateStores:\n  scratch: {kind: drasi.state-store/memory}\n", 1),
            &["putResource state-store/scratch", "removeResource state-store/main", "replace keeper"],
        ),
        // Plans.
        Case::new("in place, preserve", probe("inPlace", "preserve"), &["update probe"])
            .back(Vec::new(), &["replace probe"]),
        Case::new("restart, preserve", probe("restart", "preserve"), &["restart probe", "update probe"])
            .back(Vec::new(), &["replace probe"]),
        Case::new("recreate, preserve", probe("recreate", "preserve"), &["replace probe"]),
        Case::new("recreate, rebootstrap", probe("recreate", "rebootstrap"), &["replace probe"]),
        Case::new("recreate, reset", probe("recreate", "reset"), &["replace probe"]),
        // Directives.
        Case::new("replace", BASE, &["replace alerts", "replace probe"])
            .directives(vec![replace(&["probe", "alerts"])])
            .back(Vec::new(), &[]),
        Case::new("restart", BASE, &["restart late", "restart probe"])
            .directives(vec![Directive::Restart(vec!["probe".into(), "late".into()])])
            .back(Vec::new(), &[]),
        // A removal erases everything the component holds, with no directive.
        Case::new("a component with stored state", edit(KEEPER, ""), &["remove keeper erasing", "removeResource state-store/main"]),
        // Merges.
        Case::new(
            "a merge that adds",
            "version: 1\nservices:\n  extra:\n    kind: test.service/probe\n    config: {live: 1, runtime: 1, state: 1}\n",
            &["put extra"],
        )
        .merge(format!("{BASE}  extra:\n    kind: test.service/probe\n    config: {{live: 1, runtime: 1, state: 1}}\n")),
        Case::new(
            "a merge that updates",
            "version: 1\nservices:\n  probe:\n    kind: test.service/probe\n    config: {live: 1, runtime: 5, state: 1}\n",
            &["replace probe"],
        )
        .merge(BASE.replace("runtime: 1, state: 1}\n  keeper", "runtime: 5, state: 1}\n  keeper")),
    ]
}

/// A service whose settings are each of one change class (`state`,
/// `runtime`, `live`), whose live object takes a change at the boundary its
/// proposed `boundary` names (inPlace or restart), with an optional store
/// (`storage`).
struct ProbeFactory {
    descriptor: FactoryDescriptor,
}

fn probe_factory() -> Arc<ProbeFactory> {
    let field = |value_type| ConfigurationField {
        value_type,
        required: false,
        secret: false,
        constraint: None,
    };
    Arc::new(ProbeFactory {
        descriptor: FactoryDescriptor {
            implementation: ImplementationIdentity::try_new("test.service/probe", "1")
                .expect("probe"),
            role: ComponentRole::Service,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::from([
                    (Arc::from("boundary"), field(ConfigurationType::String)),
                    (Arc::from("live"), field(ConfigurationType::Integer)),
                    (Arc::from("runtime"), field(ConfigurationType::Integer)),
                    (Arc::from("state"), field(ConfigurationType::Integer)),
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
    })
}

fn setting(specification: &ComponentSpecification, key: &str) -> Option<String> {
    match specification.configuration.get(key) {
        Some(ConfigurationValue::Literal(serde_json::Value::String(text))) => Some(text.clone()),
        _ => None,
    }
}

#[async_trait]
impl ComponentFactory for ProbeFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn declare(
        &self,
        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<InstanceDeclaration> {
        let value = |key: &str| context.configuration.get(key).cloned();
        Ok(
            InstanceDeclaration::undeclared().with_fingerprints(Fingerprints::of(
                1,
                &serde_json::json!({"state": value("state")}),
                &serde_json::json!({"state": value("state"), "runtime": value("runtime")}),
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
            other => anyhow::bail!("a probe's configuration is an object, not {other:?}"),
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
    fn supports_state_reconstruction(&self) -> bool {
        true
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        Ok(ConstructedComponent::service(Box::new(Probe {
            descriptor: context.specification.descriptor.clone(),
        })))
    }
}

struct Probe {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl Component for Probe {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn management(&self) -> Option<&dyn ComponentManagement> {
        Some(self)
    }
    fn management_mut(&mut self) -> Option<&mut dyn ComponentManagement> {
        Some(self)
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
    async fn dispose(&mut self, _context: &DisposeContext) -> anyhow::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl ComponentManagement for Probe {
    fn assess(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<Option<Assessment>> {
        Boundary.answer(current, proposed)
    }
    fn live_assessor(&self) -> Option<Arc<dyn LiveAssessor>> {
        Some(Arc::new(Boundary))
    }
    async fn apply(
        &mut self,
        _apply: &ApplyContext,
        _context: ComponentUpdateContext,
    ) -> std::result::Result<(), ApplyError> {
        Ok(())
    }
}

/// The probe takes a change at the boundary its proposed `boundary` names.
struct Boundary;

impl Boundary {
    fn answer(
        &self,
        _current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<Option<Assessment>> {
        Ok(match setting(proposed, "boundary").as_deref() {
            Some("inPlace") => Some(Assessment::supported(
                UpdateBoundary::Pause,
                ComponentUpdateData::Preserve,
            )),
            Some("restart") => Some(Assessment::supported(
                UpdateBoundary::Stop,
                ComponentUpdateData::Preserve,
            )),
            _ => None,
        })
    }
}

impl LiveAssessor for Boundary {
    fn assess(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<LiveAnswer> {
        Ok(LiveAnswer::Assessed(self.answer(current, proposed)?))
    }
}

#[async_trait]
impl Service for Probe {
    async fn run(&mut self) -> anyhow::Result<()> {
        std::future::pending().await
    }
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

struct Instance {
    core: DrasiLib,
    endpoints: Endpoints,
    recording: Recording,
    _store: tempfile::TempDir,
}

/// The application sources and the reaction of the catalogue, rebuilt with
/// each construction.
#[derive(Clone, Default)]
struct Endpoints {
    orders: Arc<std::sync::Mutex<Option<drasi_lib::application::ApplicationSourceHandle>>>,
    alerts: Arc<std::sync::Mutex<Option<tokio::sync::mpsc::Receiver<InputEnvelope>>>>,
}

impl Endpoints {
    fn supply(
        &self,
        builder: drasi_lib::DrasiLibBuilder,
        declared: &BTreeSet<String>,
    ) -> drasi_lib::DrasiLibBuilder {
        use drasi_lib::application::{ApplicationContext, ApplicationReaction, ApplicationSource};
        let capacity = std::num::NonZeroUsize::new(64).expect("capacity");
        let mut builder = builder;
        for name in ["orders", "returns"]
            .into_iter()
            .filter(|name| declared.contains(*name))
        {
            let orders = self.orders.clone();
            builder =
                builder.with_application_component(name, move |context: ApplicationContext| {
                    let (source, handle) = ApplicationSource::channel_for(&context, capacity)?;
                    if context.name.as_str() == "orders" {
                        *orders.lock().expect("orders") = Some(handle);
                    }
                    Ok(ConstructedComponent::source(Box::new(source)))
                });
        }
        if !declared.contains("alerts") {
            return builder;
        }
        let alerts = self.alerts.clone();
        builder.with_application_component("alerts", move |context: ApplicationContext| {
            let (reaction, receiver) = ApplicationReaction::channel_for(&context, capacity)?;
            *alerts.lock().expect("alerts") = Some(receiver);
            Ok(ConstructedComponent::reaction(Box::new(reaction)))
        })
    }
}

async fn instance(id: &str, yaml: &str, running: bool) -> anyhow::Result<Instance> {
    instance_with(id, yaml, running, true).await
}

/// An instance of `yaml`; `unprotected` leaves out the host resolver's
/// protection of recovery domains.
async fn instance_with(
    id: &str,
    yaml: &str,
    running: bool,
    unprotected: bool,
) -> anyhow::Result<Instance> {
    let mut factories = crate::support::query::registry();
    factories.register(probe_factory())?;
    let store = tempfile::tempdir()?;
    let endpoints = Endpoints::default();
    let builder = DrasiLib::builder()
        .with_id(id)
        .with_component_factories(factories)
        .with_management_resources(if unprotected {
            Arc::new(Unprotected(definition::host_resources()))
                as Arc<dyn drasi_lib::management::ManagementResourceResolver>
        } else {
            Arc::new(definition::host_resources())
        })
        .with_state_store(
            "main",
            Arc::new(drasi_state_store_rocksdb::testing::provider(store.path())),
        )
        .with_definition_yaml(yaml);
    let declared = GraphDefinition::from_yaml(yaml)?
        .components()
        .filter(|(_, _, entry)| drasi_lib::definition::is_application_kind(&entry.kind))
        .map(|(_, name, _)| name.clone())
        .collect();
    let core = endpoints.supply(builder, &declared).build().await?;
    let recording = record(id);
    if running {
        core.start().await?;
    }
    harness::settle(&core).await?;
    Ok(Instance {
        core,
        endpoints,
        recording,
        _store: store,
    })
}

/// `text` with every component ID of `states` replaced by its name.
fn named(text: String, states: &[&DesiredInstance]) -> String {
    let mut text = text;
    for state in states {
        for node in &state.topology.components {
            text = text.replace(node.descriptor.id().as_str(), node.name.as_str());
        }
    }
    text
}

/// A mutation, with the components it names by name.
fn render(intent: &MutationIntent, states: &[&DesiredInstance]) -> String {
    let edge = |edge: &EdgeDefinition| format!("{}->{}", edge.from.component, edge.to.component);
    let text = match intent {
        MutationIntent::PutComponent(id) => format!("put {id}"),
        MutationIntent::RenameComponent(id) => format!("rename {id}"),
        MutationIntent::UpdateComponent(id) => format!("update {id}"),
        MutationIntent::ReplaceComponent(id) => format!("replace {id}"),
        MutationIntent::RemoveComponents { component, erase } => {
            format!("remove {component}{}", if *erase { " erasing" } else { "" })
        }
        MutationIntent::Restart(id) => format!("restart {id}"),
        MutationIntent::Bind(bound) => format!("bind {}", edge(bound)),
        MutationIntent::Unbind(bound) => format!("unbind {}", edge(bound)),
        MutationIntent::PutResource(id) => format!("putResource {id}"),
        MutationIntent::RebindResource(id) => format!("rebindResource {id}"),
        MutationIntent::RemoveResource(id) => format!("removeResource {id}"),
    };
    named(text, states)
}

/// The definition `yaml` with `{name}` replaced by the ID of the component
/// `name` of `core`.
fn resolve(yaml: &str, core: &DrasiLib) -> anyhow::Result<GraphDefinition> {
    let mut text = yaml.to_owned();
    for node in &core.desired_configuration()?.desired.topology.components {
        text = text.replace(&format!("{{{}}}", node.name), node.descriptor.id().as_str());
    }
    Ok(GraphDefinition::from_yaml(&text)?)
}

/// The tallies of a run of the catalogue.
#[derive(Default, Debug)]
struct Tally {
    applies: usize,
    internal: BTreeMap<String, usize>,
    idle_directives: usize,
}

/// Applies `definition` and checks it: the change's mutations are
/// `expect`, the steps correspond and keep the ordering rules, and the
/// instance converged.
async fn step(
    instance: &Instance,
    definition: &GraphDefinition,
    options: ApplyOptions,
    export: Option<&GraphDefinition>,
    expect: &[&str],
    tally: &mut Tally,
) -> anyhow::Result<()> {
    let before = instance.core.desired_configuration()?.desired;
    let checked = harness::apply(
        &instance.core,
        &instance.recording,
        definition,
        options,
        export,
    )
    .await?;
    let after = instance.core.desired_configuration()?.desired;
    let mut asked: Vec<String> = expected_mutations(&checked.change)
        .iter()
        .map(|intent| render(intent, &[&after, &before]))
        .collect();
    asked.sort();
    asked.dedup();
    let mut wanted: Vec<String> = expect.iter().map(|text| (*text).to_owned()).collect();
    wanted.sort();
    anyhow::ensure!(
        asked == wanted,
        "the change asks for {asked:?}, the catalogue for {wanted:?}"
    );
    anyhow::ensure!(
        checked.violations.is_empty(),
        "ordering rules broken: {:#?}\nsteps: {:#?}",
        checked.violations,
        checked.steps
    );
    tally.applies += 1;
    for (intent, reason) in &checked.correspondence.internal {
        *tally
            .internal
            .entry(format!(
                "{reason:?}: {}",
                render(intent, &[&before, &after])
                    .split(' ')
                    .next()
                    .unwrap_or_default()
            ))
            .or_default() += 1;
    }
    tally.idle_directives += checked.correspondence.idle_directives.len();
    Ok(())
}

/// Sends a late order and waits until the reaction receives it.
async fn flows(instance: &Instance) -> anyhow::Result<()> {
    let mut alerts = instance
        .endpoints
        .alerts
        .lock()
        .expect("alerts")
        .take()
        .context("the reaction was not built")?;
    let source = instance
        .endpoints
        .orders
        .lock()
        .expect("orders")
        .clone()
        .context("the source was not built")?;
    let id = format!("order-{}", uuid::Uuid::new_v4());
    source
        .send_node_insert(
            id.clone(),
            vec!["Order"],
            drasi_lib::application::PropertyMapBuilder::new()
                .with_string("id", id.clone())
                .with_bool("late", true)
                .build(),
        )
        .await?;
    let received = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let received = alerts.recv().await.context("the reaction closed")?;
            if format!("{:?}", received.envelope).contains(&id) {
                return anyhow::Ok(());
            }
        }
    })
    .await
    .context("no alert arrived");
    let mut slot = instance.endpoints.alerts.lock().expect("alerts");
    if slot.is_none() {
        *slot = Some(alerts);
    }
    received?
}

async fn run_catalogue(running: bool) -> anyhow::Result<Tally> {
    let id = if running {
        "catalogue-running"
    } else {
        "catalogue-stopped"
    };
    let instance = instance(id, BASE, running).await?;
    let base = GraphDefinition::from_yaml(BASE)?;
    let mut tally = Tally::default();
    let mut failures = Vec::new();
    for case in catalogue() {
        let outcome = async {
            let to = resolve(&case.to, &instance.core)?;
            let export = match &case.export {
                Some(export) => Some(GraphDefinition::from_yaml(export)?),
                None if case.mode == ApplyMode::Replace => Some(to.clone()),
                None => None,
            };
            step(
                &instance,
                &to,
                ApplyOptions {
                    mode: case.mode,
                    directives: case.directives.clone(),
                    ..ApplyOptions::default()
                },
                export.as_ref(),
                case.expect,
                &mut tally,
            )
            .await
            .context("forward")?;
            if running {
                flows(&instance).await.context("data after the change")?;
            }
            let back = inverse(case.expect);
            let expect_back: Vec<&str> = match case.expect_back {
                Some(expect) => expect.to_vec(),
                None => back.iter().map(String::as_str).collect(),
            };
            let back_to = match &case.back_to {
                Some(yaml) => resolve(yaml, &instance.core)?,
                None => base.clone(),
            };
            step(
                &instance,
                &back_to,
                ApplyOptions {
                    directives: case.back.clone(),
                    ..ApplyOptions::default()
                },
                Some(&back_to),
                &expect_back,
                &mut tally,
            )
            .await
            .context("back")?;
            if running {
                flows(&instance).await.context("data after the way back")?;
            }
            anyhow::Ok(())
        }
        .await;
        if let Err(error) = outcome {
            failures.push(format!("{} ({id}): {error:#}", case.name));
        }
    }
    if let Err(error) = instance.core.shutdown().await {
        failures.push(format!("shutdown ({id}): {error:#}"));
    }
    anyhow::ensure!(
        failures.is_empty(),
        "{} cases fail:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    Ok(tally)
}

/// The mutations that undo `expect`.
fn inverse(expect: &[&str]) -> Vec<String> {
    expect
        .iter()
        .map(|line| {
            let (kind, rest) = line.split_once(' ').unwrap_or((line, ""));
            let kind = match kind {
                "put" => "remove",
                "remove" => "put",
                "bind" if !rest.contains("->") => "bind",
                "unbind" => "bind",
                "putResource" => "removeResource",
                "removeResource" => "putResource",
                other => other,
            };
            let rest = rest.trim_end_matches(" erasing");
            // Every removal erases.
            if kind == "remove" {
                format!("remove {rest} erasing")
            } else {
                format!("{kind} {rest}")
            }
        })
        .collect()
}

#[tokio::test]
async fn the_catalogue_on_a_running_instance() -> anyhow::Result<()> {
    let tally = run_catalogue(true).await?;
    eprintln!("running: {tally:#?}");
    Ok(())
}

#[tokio::test]
async fn the_catalogue_on_a_stopped_instance() -> anyhow::Result<()> {
    let tally = run_catalogue(false).await?;
    eprintln!("stopped: {tally:#?}");
    Ok(())
}

/// Chains added to and removed from a running instance, with IDs that sort
/// each subscriber before its producer, so neither ID nor storage order can
/// produce the order of 7.7: removing a query reading a running source and
/// a second query reading the first, and a source with two such queries,
/// unbinds their connections first, then disposes subscribers before their
/// producers; adding them again creates each producer first, binds the
/// upstream connections first and starts nothing until every connection is
/// bound.
#[tokio::test]
async fn a_chain_is_built_and_removed_in_data_order() -> anyhow::Result<()> {
    const CHAIN: &str = r#"
version: 1
instance: {allowExternalComponentIds: true}
sources:
  orders: {kind: drasi.source/application, id: 30000000-0000-4000-8000-000000000000}
  returns: {kind: drasi.source/application, id: 60000000-0000-4000-8000-000000000000}
continuousModels:
  late:
    id: 20000000-0000-4000-8000-000000000000
    kind: drasi.continuous-model/query
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.late RETURN o.id AS id"}
  later:
    id: 10000000-0000-4000-8000-000000000000
    kind: drasi.continuous-model/query
    inputs: [late]
    config: {query: "MATCH (o) RETURN o.id AS id"}
  refunds:
    id: 50000000-0000-4000-8000-000000000000
    kind: drasi.continuous-model/query
    inputs: [returns]
    config: {query: "MATCH (r:Return) RETURN r.id AS id"}
  refunded:
    id: 40000000-0000-4000-8000-000000000000
    kind: drasi.continuous-model/query
    inputs: [refunds]
    config: {query: "MATCH (r) RETURN r.id AS id"}
"#;
    const EMPTY: &str = "version: 1\ninstance: {allowExternalComponentIds: true}\nsources:\n  orders: {kind: drasi.source/application, id: 30000000-0000-4000-8000-000000000000}\n";
    // Seeded with the chains, so the program supplies `returns`.
    let instance = instance("data-order", CHAIN, true).await?;
    let mut recorded = Vec::new();
    for yaml in [EMPTY, CHAIN] {
        let before = instance.core.desired_configuration()?;
        let observed = instance.core.graph_control()?.observed();
        instance.recording.take();
        let outcome = instance
            .core
            .apply_definition(&GraphDefinition::from_yaml(yaml)?, ApplyOptions::default())
            .await?;
        harness::settle(&instance.core).await?;
        let after = instance.core.desired_configuration()?;
        let steps = instance.recording.take();
        let settled = instance.core.graph_control()?.observed();
        let transition = Transition {
            before: &before.desired,
            after: &after.desired,
            change: Some(&outcome.change),
            observed: &observed,
            settled: &settled,
            steps: &steps,
        };
        assert!(!committed(&steps).is_empty());
        let violations = ordering(&transition);
        assert!(violations.is_empty(), "{violations:#?}\n{steps:#?}");
        let states = [&before.desired, &after.desired];
        let edge = |edge: &EdgeDefinition| {
            named(
                format!("{}->{}", edge.from.component, edge.to.component),
                &states,
            )
        };
        recorded.push(
            steps
                .iter()
                .filter_map(|step| match step {
                    Step::Launched {
                        component,
                        operation,
                    } => {
                        let operation = match operation {
                            ComponentOperation::Create => "create",
                            ComponentOperation::Start => "start",
                            ComponentOperation::Dispose(_) => "dispose",
                            _ => return None,
                        };
                        Some(format!(
                            "{operation} {}",
                            named(component.to_string(), &states)
                        ))
                    }
                    Step::Bound(bound) => Some(format!("bind {}", edge(bound))),
                    Step::Unbound(unbound) => Some(format!("unbind {}", edge(unbound))),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        );
    }
    instance.core.shutdown().await?;
    let [removed, added] = <[Vec<String>; 2]>::try_from(recorded).expect("two applies");
    let at = |steps: &[String], wanted: &str| {
        steps
            .iter()
            .position(|step| step == wanted)
            .unwrap_or_else(|| panic!("{wanted} missing from {steps:?}"))
    };
    // Created producers first, each subscriber bound as soon as it and its
    // producer exist, and started only once both connections are bound.
    for (source, first, second) in [("orders", "late", "later"), ("returns", "refunds", "refunded")]
    {
        assert!(
            at(&added, &format!("create {first}")) < at(&added, &format!("create {second}")),
            "{added:?}"
        );
        assert!(
            at(&added, &format!("bind {source}->{first}"))
                < at(&added, &format!("bind {first}->{second}")),
            "{added:?}"
        );
        assert!(
            at(&added, &format!("create {second}"))
                < at(&added, &format!("bind {first}->{second}")),
            "{added:?}"
        );
    }
    assert!(at(&added, "start returns") > 0, "{added:?}");
    let last_bind = added
        .iter()
        .rposition(|step| step.starts_with("bind"))
        .expect("binds");
    assert!(
        added
            .iter()
            .enumerate()
            .all(|(index, step)| !step.starts_with("start") || index > last_bind),
        "{added:?}"
    );
    // Unbound first, then disposed subscribers before their producers.
    assert!(
        at(&removed, "dispose later") < at(&removed, "dispose late"),
        "{removed:?}"
    );
    assert!(
        at(&removed, "dispose refunded") < at(&removed, "dispose refunds"),
        "{removed:?}"
    );
    assert!(
        at(&removed, "dispose refunds") < at(&removed, "dispose returns"),
        "{removed:?}"
    );
    let first_dispose = removed
        .iter()
        .position(|step| step.starts_with("dispose"))
        .expect("disposals");
    assert!(
        removed
            .iter()
            .enumerate()
            .all(|(index, step)| !step.starts_with("unbind") || index < first_dispose),
        "{removed:?}"
    );
    Ok(())
}

/// The graph the merges below are applied to.
const ORDERS_AND_LATE: &str = r#"
version: 1
sources:
  orders: {kind: drasi.source/application}
continuousModels:
  late:
    kind: drasi.continuous-model/query
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.late RETURN o.id AS id"}
"#;

/// A running instance of [`ORDERS_AND_LATE`] whose reconciliations have a
/// deadline four times as long as [`within_settle`] waits.
async fn orders_and_late(id: &str) -> anyhow::Result<DrasiLib> {
    let builder = definition::builder(ORDERS_AND_LATE)
        .with_id(id)
        .with_cleanup_timeout_ms(4 * u64::try_from(harness::SETTLE.as_millis())?);
    let core = Endpoints::default()
        .supply(builder, &BTreeSet::from(["orders".to_owned()]))
        .build()
        .await?;
    core.start().await?;
    harness::settle(&core).await?;
    Ok(core)
}

/// Merges `added` into `core` and waits, reading published state only, until
/// `reached` holds for the named components' states; [`harness::settle`]
/// would send the controller a command each time it looks, and a command
/// advances a start group that nothing else does.
async fn within_settle(
    core: &DrasiLib,
    added: &str,
    names: &[&str],
    reached: impl Fn(&[&ObservedComponent]) -> bool,
) -> anyhow::Result<Vec<ComponentId>> {
    let control = core.graph_control()?;
    let merged = tokio::time::timeout(harness::SETTLE, async {
        core.apply_definition(
            &GraphDefinition::from_yaml(added)?,
            ApplyOptions {
                mode: ApplyMode::Merge,
                ..ApplyOptions::default()
            },
        )
        .await?;
        let state = core.desired_configuration()?.desired;
        let ids = names
            .iter()
            .map(|name| {
                state
                    .topology
                    .components
                    .iter()
                    .find(|node| node.name.as_str() == *name)
                    .map(|node| node.descriptor.id().clone())
                    .with_context(|| format!("no component {name}"))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        loop {
            let observed = control.observed();
            let states: Vec<_> = ids
                .iter()
                .filter_map(|id| observed.components.get(id))
                .collect();
            if states.len() == ids.len() && reached(&states) {
                return Ok::<_, anyhow::Error>(ids);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    match merged {
        Ok(ids) => ids,
        Err(_) => {
            let observed = control.observed();
            anyhow::bail!(
                "the merge did not settle in time: {:?}",
                observed
                    .components
                    .values()
                    .map(|state| (
                        state.realization,
                        state.lifecycle,
                        state.started,
                        &state.waiting_for
                    ))
                    .collect::<Vec<_>>()
            )
        }
    }
}

/// A merge that adds a query that does not start by itself together with a
/// query reading it leaves the reader waiting for its producer at once, and
/// the reader starts when the producer is started. The start at the end of
/// the reconciliation decided the producer without a Start, which completes
/// no operation, and decided the reader only when something else woke the
/// controller: a command, or the reconciliation's deadline.
async fn a_reader_added_with_a_producer_that_does_not_start_waits_at_once() -> anyhow::Result<()> {
    const ADDED: &str = r#"
version: 1
continuousModels:
  open:
    kind: drasi.continuous-model/query
    autoStart: false
    inputs: [orders]
    config: {query: "MATCH (o:Order) RETURN o.id AS id"}
  listed:
    kind: drasi.continuous-model/query
    inputs: [open]
    config: {query: "MATCH (o) RETURN o.id AS id"}
"#;
    let core = orders_and_late("waits-at-once").await?;
    let ids = within_settle(&core, ADDED, &["open", "listed"], |states| {
        // A reader not yet built waits for its producer too.
        states[1].realization == RealizationState::Created
            && matches!(
                states[1].waiting_for.as_slice(),
                [DependencyWait::Component { .. }]
            )
    })
    .await?;
    let observed = core.graph_control()?.observed();
    assert_eq!(
        observed.components[&ids[1]].waiting_for,
        vec![DependencyWait::Component { id: ids[0].clone() }]
    );
    for id in &ids {
        assert_eq!(
            observed.components[id].lifecycle,
            ComponentLifecycle::Stopped
        );
    }
    core.start_continuous_model_by_id(&ids[0]).await?;
    harness::settle(&core).await?;
    let observed = core.graph_control()?.observed();
    for id in &ids {
        assert!(
            observed.components[id].started
                && observed.components[id].lifecycle == ComponentLifecycle::Running,
            "{:?}",
            observed.components[id]
        );
    }
    core.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_reader_of_a_producer_that_does_not_start_current_thread() -> anyhow::Result<()> {
    a_reader_added_with_a_producer_that_does_not_start_waits_at_once().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reader_of_a_producer_that_does_not_start_multi_thread() -> anyhow::Result<()> {
    a_reader_added_with_a_producer_that_does_not_start_waits_at_once().await
}

/// A merge that adds a query together with two queries reading it starts all
/// three at once. When the second reader is built while the first reader's
/// connection is bound, that reconciliation ends with a start of the
/// producer, still blocked on the second reader's connection, and of the
/// first reader, which waits behind it: the same undecided start group.
async fn a_producer_added_with_two_readers_starts_at_once() -> anyhow::Result<()> {
    const ADDED: &str = r#"
version: 1
continuousModels:
  open:
    kind: drasi.continuous-model/query
    inputs: [orders]
    config: {query: "MATCH (o:Order) RETURN o.id AS id"}
  counted:
    kind: drasi.continuous-model/query
    inputs: [open]
    config: {query: "MATCH (o) RETURN count(o) AS total"}
  listed:
    kind: drasi.continuous-model/query
    inputs: [open]
    config: {query: "MATCH (o) RETURN o.id AS id"}
"#;
    let core = orders_and_late("two-readers").await?;
    within_settle(&core, ADDED, &["open", "counted", "listed"], |states| {
        states
            .iter()
            .all(|state| state.started && state.lifecycle == ComponentLifecycle::Running)
    })
    .await?;
    core.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_producer_added_with_two_readers_current_thread() -> anyhow::Result<()> {
    a_producer_added_with_two_readers_starts_at_once().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_producer_added_with_two_readers_multi_thread() -> anyhow::Result<()> {
    a_producer_added_with_two_readers_starts_at_once().await
}
