// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! From a configuration change to the ordered changes of the running graph
//! (7.7): a catalogue of transitions covering every row of 7.3, every plan
//! mode and `replace`, each applied to a running and to a stopped
//! instance and back again, and merges. For each apply the mutations the
//! controller executed must be those the catalogue names, by component
//! ([`check_executed`]), each with its effect, keep every ordering rule of 7.7
//! ([`ordering`]), and leave the instance converged on the new
//! configuration.

use crate::support::query::Plugins;
use crate::support::HostAccess as _;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::*;
use drasi_lib::internals::ObservedComponent;
use drasi_lib::management::{ApplyMode, ApplyOptions, DesiredInstance};
use drasi_lib::test_support::reconciliation::{checks::MutationIntent, harness, record, Recording};
use drasi_lib::DrasiLib;

use super::real_query;
use crate::support::definition;
use drasi_scripted_components::Scripts;

/// The base of the catalogue: two sources, two queries, a
/// reaction, a durable store and the two probes, which nothing reads.
const BASE: &str = r#"
version: 1
stateStores:
  main: {kind: drasi.state-store/application}
sources:
  orders: {kind: test.source/scripted}
  returns: {kind: test.source/scripted}
  probe:
    kind: test.source/scripted
    config: {liveSetting: 1, keptSetting: 1, setting: 1}
  keeper:
    kind: test.source/scripted
    stateStore: main
    config: {liveSetting: 1, keptSetting: 1, setting: 1, accepts: [indexStore]}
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
  alerts: {kind: test.reaction/scripted, bootstrap: none, config: {inputs: [in, second]}, inputs: [{from: late, toPort: in}]}
"#;

/// One transition of the catalogue: from [`BASE`] to `to`, then back.
struct Case {
    name: &'static str,
    /// The definition applied, as edits of [`BASE`].
    to: String,
    mode: ApplyMode,
    /// The components that the request replaces.
    replace: &'static [&'static str],
    /// The mutations the controller executes for the change, named ([`named`]).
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
            replace: &[],
            expect,
            expect_back: None,
            export: None,
            back_to: None,
        }
    }

    /// Replaces `names`. The way back has nothing to do.
    fn replaces(mut self, names: &'static [&'static str]) -> Self {
        self.replace = names;
        self.expect_back = Some(&[]);
        self
    }

    fn back(mut self, expect: &'static [&'static str]) -> Self {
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
    "  probe:\n    kind: test.source/scripted\n    config: {liveSetting: 1, keptSetting: 1, setting: 1}\n";
const KEEPER: &str = "  keeper:\n    kind: test.source/scripted\n    stateStore: main\n    config: {liveSetting: 1, keptSetting: 1, setting: 1, accepts: [indexStore]}\n";
const TOTALS: &str = "  totals:\n    kind: drasi.continuous-model/query\n    inputs: [orders]\n    config: {query: \"MATCH (o:Order) RETURN count(o) AS total\"}\n";

/// The probe with these settings.
fn probe(config: &str) -> String {
    let changed = format!("  probe:\n    kind: test.source/scripted\n    config: {config}\n");
    edit(PROBE, &changed)
}

fn catalogue() -> Vec<Case> {
    vec![
        // The `instance` and `graph` records.
        Case::new(
            "an instance setting",
            format!("{BASE}instance: {{shutdownTimeoutMs: 4321}}\n"),
            &[],
        ),
        // Components added, deleted, renamed and updated.
        Case::new(
            "add a component",
            edit("reactions:\n", "  big:\n    kind: drasi.continuous-model/query\n    inputs: [returns]\n    config: {query: \"MATCH (r) RETURN count(r) AS n\"}\nreactions:\n"),
            &["bind returns->big", "put big"],
        )
        .back(&["remove big erasing", "unbind returns->big"]),
        Case::new("remove a component", edit(TOTALS, ""), &[
            "remove totals erasing",
            "unbind orders->totals",
        ]),
        Case::new(
            "rename with id",
            edit("  totals:\n", "  sum:\n    id: {totals}\n"),
            &["rename sum"],
        )
        .back(&["rename totals"])
        .back_to(edit("  totals:\n", "  totals:\n    id: {sum}\n")),
        Case::new(
            "rename without id",
            edit("  totals:\n", "  sum:\n"),
            &[
                "bind orders->sum",
                "put sum",
                "remove totals erasing",
                "unbind orders->totals",
            ],
        )
        .back(
            &[
                "bind orders->totals",
                "put totals",
                "remove sum erasing",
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
        // Connections.
        Case::new(
            "add an input",
            edit("toPort: in}]", "toPort: in}, {from: totals, toPort: second}]"),
            &["bind totals->alerts", "replace alerts (has run)"],
        )
        .back(&["replace alerts (has run)", "unbind totals->alerts"]),
        Case::new(
            "the size of a buffer",
            edit(
                "  orders: {kind: test.source/scripted}",
                "  orders: {kind: test.source/scripted, ports: {out: {buffer: 13}}}",
            ),
            // Its readers keep their objects, and begin again with it (C2, B7).
            &["replace orders"],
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
                .replacen("stateStores:\n", "stateStores:\n  scratch: {kind: drasi.state-store/application}\n", 1),
            &["putResource state-store/scratch", "removeResource state-store/main", "replace keeper"],
        ),
        // Plans.
        Case::new(
            "in place, preserve",
            probe("{liveSetting: 2, keptSetting: 1, setting: 1}"),
            &["update probe"],
        ),
        Case::new(
            "recreate, preserve",
            probe("{liveSetting: 1, keptSetting: 2, setting: 1}"),
            &["replace probe"],
        ),
        Case::new(
            "recreate, reset",
            probe("{liveSetting: 1, keptSetting: 1, setting: 2}"),
            &["replace probe"],
        ),
        // A word of the request.
        Case::new("replace", BASE, &["replace alerts", "replace probe"])
            .replaces(&["probe", "alerts"]),
        // A removal erases everything the component holds, with no word.
        Case::new("a component with stored state", edit(KEEPER, ""), &["remove keeper erasing", "removeResource state-store/main"]),
        // Merges.
        Case::new(
            "a merge that adds",
            "version: 1\nsources:\n  extra: {kind: test.source/scripted}\n",
            &["put extra"],
        )
        .merge(edit("sources:\n", "sources:\n  extra: {kind: test.source/scripted}\n")),
        Case::new(
            "a merge that updates",
            "version: 1\nsources:\n  probe:\n    kind: test.source/scripted\n    config: {liveSetting: 1, keptSetting: 5, setting: 1}\n",
            &["replace probe"],
        )
        .merge(probe("{liveSetting: 1, keptSetting: 5, setting: 1}")),
    ]
}

struct Instance {
    core: DrasiLib,
    recording: Recording,
    running: bool,
    _store: tempfile::TempDir,
}

async fn instance(id: &str, yaml: &str, running: bool) -> anyhow::Result<Instance> {
    let store = tempfile::tempdir()?;
    let provider = |name: &str| {
        let folder = store.path().join(name);
        Arc::new(drasi_state_store_rocksdb::testing::provider(&folder))
    };
    let core = real_query::builder(&Scripts::of(id), yaml)
        .with_plugins(&Plugins::new(Arc::new(definition::host_resources())))
        .with_state_store("main", provider("main"))
        .with_state_store("scratch", provider("scratch"))
        .build()
        .await?;
    let recording = record(id);
    if running {
        core.start().await?;
    }
    harness::settle(&core).await?;
    Ok(Instance {
        core,
        recording,
        running,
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
    for node in &core.configuration()?.desired.topology.components {
        text = text.replace(&format!("{{{}}}", node.name), node.descriptor.id().as_str());
    }
    Ok(GraphDefinition::from_yaml(&text)?)
}

/// Requires `executed` to be what the catalogue names, `wanted`, and what follows from it: a
/// connection of a component that is built again, updated or restarted, or of a connection
/// that changes, is bound again, and an end of a connection that is bound or unbound can
/// restart. A `restart` has nothing to do on a stopped instance, and nor has a line that
/// ends in `(has run)`.
fn check_executed(
    executed: &BTreeSet<String>,
    wanted: &BTreeSet<String>,
    running: bool,
) -> anyhow::Result<()> {
    let ends = |line: &str| -> BTreeSet<String> {
        let (_, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim_end_matches(" erasing");
        rest.split("->").map(str::to_owned).collect()
    };
    const HAS_RUN: &str = " (has run)";
    let wanted: BTreeSet<_> = wanted
        .iter()
        .filter(|line| running || !line.ends_with(HAS_RUN))
        .map(|line| line.trim_end_matches(HAS_RUN).to_owned())
        .collect();
    let wanted = &wanted;
    let missing: Vec<_> = wanted
        .difference(executed)
        .filter(|line| running || !line.starts_with("restart "))
        .collect();
    let touched: BTreeSet<_> = wanted.iter().flat_map(|line| ends(line)).collect();
    let edges = executed.iter().filter(|line| line.contains("->"));
    let connected: BTreeSet<_> = edges.flat_map(|line| ends(line)).collect();
    let unexpected: Vec<_> = executed
        .difference(wanted)
        .filter(|line| {
            let known = match line.split(' ').next() {
                Some("bind") => &touched,
                Some("restart") => &connected,
                _ => return true,
            };
            ends(line).is_disjoint(known)
        })
        .collect();
    anyhow::ensure!(
        missing.is_empty() && unexpected.is_empty(),
        "missing {missing:?}, unexpected {unexpected:?}; the controller executed {executed:?}"
    );
    Ok(())
}

/// Applies `definition` and checks it: the executed mutations are `expect`
/// and what follows from it, each with its effect, in the order of the rules,
/// and the instance converged.
async fn step(
    instance: &Instance,
    definition: &GraphDefinition,
    options: ApplyOptions,
    export: Option<&GraphDefinition>,
    expect: &[&str],
) -> anyhow::Result<()> {
    let before = instance.core.configuration()?.desired;
    let checked = harness::apply(
        &instance.core,
        &instance.recording,
        definition,
        options,
        export,
    )
    .await?;
    let after = instance.core.configuration()?.desired;
    let executed = checked.executed.iter();
    let executed = executed.map(|intent| render(intent, &[&after, &before]));
    let wanted = expect.iter().map(|text| (*text).to_owned()).collect();
    check_executed(&executed.collect(), &wanted, instance.running)?;
    anyhow::ensure!(
        checked.violations.is_empty(),
        "ordering rules broken: {:#?}\nsteps: {:#?}",
        checked.violations,
        checked.steps
    );
    Ok(())
}

async fn run_catalogue(running: bool) -> anyhow::Result<()> {
    let id = if running {
        "catalogue-running"
    } else {
        "catalogue-stopped"
    };
    let instance = instance(id, BASE, running).await?;
    let base = GraphDefinition::from_yaml(BASE)?;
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
                    replace: case.replace.iter().map(ToString::to_string).collect(),
                    ..ApplyOptions::default()
                },
                export.as_ref(),
                case.expect,
            )
            .await
            .context("forward")?;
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
                ApplyOptions::default(),
                Some(&back_to),
                &expect_back,
            )
            .await
            .context("back")?;
            anyhow::Ok(())
        }
        .await;
        if let Err(error) = outcome {
            failures.push(format!("{} ({id}): {error:#}", case.name));
        }
    }
    if let Err(error) = instance.core.shutdown().await.result {
        failures.push(format!("shutdown ({id}): {error:#}"));
    }
    anyhow::ensure!(
        failures.is_empty(),
        "{} cases fail:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    Ok(())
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
    run_catalogue(true).await
}

#[tokio::test]
async fn the_catalogue_on_a_stopped_instance() -> anyhow::Result<()> {
    run_catalogue(false).await
}

/// The graph the merges below are applied to.
const ORDERS_AND_LATE: &str = r#"
version: 1
sources:
  orders: {kind: test.source/scripted}
continuousModels:
  late:
    kind: drasi.continuous-model/query
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.late RETURN o.id AS id"}
"#;

/// A running instance of [`ORDERS_AND_LATE`] whose reconciliations have a
/// deadline four times as long as [`within_settle`] waits.
async fn orders_and_late(id: &str) -> anyhow::Result<DrasiLib> {
    let limit = 4 * harness::SETTLE.as_millis();
    let limited = ORDERS_AND_LATE.replace(
        "version: 1\n",
        &format!("version: 1\ninstance: {{cleanupTimeoutMs: {limit}}}\n"),
    );
    let core = real_query::builder(&Scripts::of(id), &limited)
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
        core.apply(GraphDefinition::from_yaml(added)?)
            .options(ApplyOptions {
                mode: ApplyMode::Merge,
                ..ApplyOptions::default()
            })
            .await?;
        let state = core.configuration()?.desired;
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
    core.shutdown().await.result?;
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
