// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Applying a definition to a recorded instance and checking what the
//! controller did: [`apply`] runs the apply until the instance settles,
//! then checks the correspondence and the order of its steps
//! ([`super::checks`]) and that the instance converged on the new
//! configuration ([`converged`]).

use super::checks::{correspondence, ordering, Correspondence, Transition, Violation};
use super::{Recording, Step};
use crate::definition::{ExportOptions, GraphDefinition, RoleSection};
use crate::graph::{
    BindingState, ComponentLifecycle, DesiredTopology, GraphSelection, RealizationState,
};
use crate::management::{apply_change, ApplyOptions, DesiredInstance};
use crate::DrasiLib;
use drasi_contracts::configuration_change::ConfigurationChange;
use std::time::Duration;

/// What one checked apply did.
#[derive(Debug)]
pub struct Checked {
    /// The change the apply made.
    pub change: ConfigurationChange,
    /// The steps the controller executed for it.
    pub steps: Vec<Step>,
    /// The executed mutations and the internal ones among them.
    pub correspondence: Correspondence,
    /// The ordering rules the steps break.
    pub violations: Vec<Violation>,
}

/// The context of an apply the instance refused: nothing was committed.
#[derive(Debug, Clone, Copy)]
pub struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the apply was refused")
    }
}

/// How long an apply may take to settle.
pub const SETTLE: Duration = Duration::from_secs(15);

/// Applies `definition` to `core` with `options`, waits until the instance
/// settles on the new revision, and checks the transition: the executed
/// mutations correspond to the change's ([`correspondence`]), and the
/// instance converged ([`converged`]); when `expected` is given, the export
/// of the new configuration is its normal form. The ordering violations are
/// returned for the caller to judge.
///
/// # Errors
///
/// The apply's refusal (with the context [`Refused`]), a correspondence
/// problem or a convergence failure.
pub async fn apply(
    core: &DrasiLib,
    recording: &Recording,
    definition: &GraphDefinition,
    options: ApplyOptions,
    expected: Option<&GraphDefinition>,
) -> anyhow::Result<Checked> {
    let before = core.desired_configuration()?;
    let observed = core.graph_control()?.observed();
    recording.take();
    let outcome = core
        .apply_definition(definition, options)
        .await
        .map_err(|error| anyhow::Error::new(error).context(Refused))?;
    settle(core).await?;
    let after = core.desired_configuration()?;
    let steps = recording.take();
    let settled = core.graph_control()?.observed();
    let changed = !outcome.change.operations.is_empty() || !outcome.change.directives.is_empty();
    let transition = Transition {
        before: &before.desired,
        after: &after.desired,
        change: changed.then_some(&outcome.change),
        observed: &observed,
        settled: &settled,
        steps: &steps,
    };
    let found = correspondence(&transition).map_err(|problems| {
        anyhow::anyhow!(
            "the executed mutations do not correspond to the change:\n  {}\nsteps: {steps:#?}\nchange: {}",
            problems.join("\n  "),
            serde_json::to_string(&outcome.change).unwrap_or_default()
        )
    })?;
    let violations = ordering(&transition);
    converged(core, expected).await?;
    Ok(Checked {
        change: outcome.change,
        steps,
        correspondence: found,
        violations,
    })
}

/// Waits until `core` has applied its current revision: no update or
/// directive is pending, no creation is in flight, every connection whose
/// endpoints are built is bound and, on a running instance, every built
/// component that starts by itself and has not started yet has started,
/// failed or waits for what it depends on.
///
/// # Errors
///
/// A management error, or the state it last saw when it does not settle in
/// [`SETTLE`].
pub async fn settle(core: &DrasiLib) -> anyhow::Result<()> {
    // What the instance last showed. A reconciliation can take most of
    // `SETTLE` on a loaded machine, so the committed updates and directives
    // are described before each one is asked for: a refusal names what was
    // pending even when no pass completed.
    let mut last = String::new();
    let settled = tokio::time::timeout(SETTLE, async {
        loop {
            let running = core.is_running().await;
            let before = core.desired_configuration()?;
            last = format!(
                "no reconciliation returned; pending updates {:?}; pending directives {:?}",
                before
                    .pending_updates
                    .iter()
                    .map(|update| format!("{} {:?}", update.component_id, update.plan))
                    .collect::<Vec<_>>(),
                before.pending_directives
            );
            let status = core.reconcile_desired_state().await?;
            let committed = core.desired_configuration()?;
            let observed = core.graph_control()?.observed();
            let topology = &committed.desired.topology;
            let creating = topology.components.iter().any(|node| {
                observed
                    .components
                    .get(node.descriptor.id())
                    .is_none_or(|state| {
                        (state.build_queued() || state.realization == RealizationState::Creating)
                            && state.failure.is_none()
                    })
            });
            let built = |id: &crate::graph::ComponentId| {
                observed
                    .components
                    .get(id)
                    .is_some_and(|state| state.realization == RealizationState::Created)
            };
            let binding = topology.relationships.iter().any(|edge| {
                built(&edge.definition.from.component)
                    && built(&edge.definition.to.component)
                    && observed
                        .relationships
                        .get(&edge.definition)
                        .is_none_or(|state| {
                            matches!(state.binding, BindingState::Declared | BindingState::Binding)
                        })
            });
            let starting = running
                && topology.components.iter().any(|node| {
                    node.lifecycle.auto_start
                        && observed
                            .components
                            .get(node.descriptor.id())
                            .is_some_and(|state| {
                                state.realization == RealizationState::Created
                                    && state.failure.is_none()
                                    && (state.lifecycle == ComponentLifecycle::Starting
                                        || state.lifecycle == ComponentLifecycle::Stopped
                                            && !state.started
                                            && state.waiting_for.is_empty())
                            })
                });
            if status.error.is_none()
                && status.revision == committed.revision
                && committed.pending_updates.is_empty()
                && committed.pending_directives.is_empty()
                && !creating
                && !binding
                && !starting
            {
                return Ok::<_, anyhow::Error>(());
            }
            let pending: Vec<_> = committed
                .pending_updates
                .iter()
                .map(|update| {
                    let state = observed.components.get(&update.component_id);
                    format!(
                        "{} {:?} ({:?}, {:?}, {})",
                        update.component_id,
                        update.plan,
                        state.map(|state| state.realization),
                        state.map(|state| state.lifecycle),
                        state
                            .and_then(|state| state.failure.as_ref())
                            .map_or_else(
                                || "no failure".to_owned(),
                                |failure| format!(
                                    "{:?} {:?} failure: {}",
                                    failure.phase, failure.disposition, failure.cause
                                )
                            )
                    )
                })
                .collect();
            last = format!(
                "{status:?}; pending updates {pending:?}; pending directives {:?}; creating {creating}; binding {binding}; starting {starting}",
                committed.pending_directives
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    match settled {
        Ok(result) => result,
        Err(_) => anyhow::bail!("the instance did not settle: {last}"),
    }
}

/// Checks that `core` converged on its committed configuration: the graph
/// runs exactly the committed topology, nothing is pending, the journal
/// folds to the committed state and, when `expected` is given, the export is
/// its normal form, apart from the IDs a non-exact export omits, while an
/// exact export names every component by its committed ID.
///
/// # Errors
///
/// What differs.
pub async fn converged(core: &DrasiLib, expected: Option<&GraphDefinition>) -> anyhow::Result<()> {
    let committed = core.desired_configuration()?;
    anyhow::ensure!(
        committed.pending_updates.is_empty() && committed.pending_directives.is_empty(),
        "pending: {:?} {:?}",
        committed.pending_updates,
        committed.pending_directives
    );
    let snapshot = core.graph_control()?.desired_snapshot();
    let running = snapshot.select(GraphSelection::All)?;
    let differences = topology_differences(&committed.desired.topology, &running);
    anyhow::ensure!(
        differences.is_empty(),
        "the graph does not run the committed topology:\n  {}",
        differences.join("\n  ")
    );
    let changes = core.configuration_changes(0).await?;
    let folded = changes
        .iter()
        .try_fold(DesiredInstance::default(), |state, change| {
            apply_change(&state, &change.operations)
        })?;
    anyhow::ensure!(
        folded == committed.desired,
        "the journal does not fold to the committed state"
    );
    if let Some(expected) = expected {
        let mut export = core.export_definition(ExportOptions::default()).await?;
        let mut normal = core.normalize_definition(expected.clone())?;
        for (section, name, entry) in expected.components() {
            if let Some(id) = &entry.id {
                let stored = committed
                    .desired
                    .topology
                    .components
                    .iter()
                    .find(|node| node.name.as_str() == name)
                    .map(|node| node.descriptor.id().to_string());
                anyhow::ensure!(
                    stored == Some(id.to_string()),
                    "{section:?} {name} is stored under {stored:?}, not its `id` {id}"
                );
            }
        }
        without_ids(&mut export);
        without_ids(&mut normal);
        let (export, normal) = (
            serde_json::to_value(&export)?,
            serde_json::to_value(&normal)?,
        );
        anyhow::ensure!(
            export == normal,
            "the export is not the definition's normal form:\nexport: {export}\nnormal: {normal}"
        );
        let exact = core.export_definition(ExportOptions::exact()).await?;
        for (_, name, entry) in exact.components() {
            let stored = committed
                .desired
                .topology
                .components
                .iter()
                .find(|node| node.name.as_str() == name)
                .map(|node| node.descriptor.id().to_string());
            anyhow::ensure!(
                entry.id.as_ref().map(|id| id.to_string()) == stored && stored.is_some(),
                "the exact export names {name} {:?}, stored as {stored:?}",
                entry.id
            );
        }
    }
    Ok(())
}

/// Requires every component of `core`'s committed configuration to be
/// built, and running when `running` and it starts automatically.
///
/// # Errors
///
/// The components that are not.
pub fn realized(core: &DrasiLib, running: bool) -> anyhow::Result<()> {
    let committed = core.desired_configuration()?;
    let observed = core.graph_control()?.observed();
    let mut problems = Vec::new();
    for node in &committed.desired.topology.components {
        let id = node.descriptor.id();
        match observed.components.get(id) {
            Some(state)
                if state.realization == RealizationState::Created
                    && state.failure.is_none()
                    && (!running
                        || !node.lifecycle.auto_start
                        || state.lifecycle == ComponentLifecycle::Running) => {}
            state => problems.push(format!("{} ({id}): {state:?}", node.name)),
        }
    }
    for edge in &committed.desired.topology.relationships {
        if observed
            .relationships
            .get(&edge.definition)
            .is_none_or(|state| state.binding != BindingState::Bound)
        {
            problems.push(format!("{:?} is not bound", edge.definition));
        }
    }
    anyhow::ensure!(
        problems.is_empty(),
        "not realized:\n  {}",
        problems.join("\n  ")
    );
    Ok(())
}

fn without_ids(definition: &mut GraphDefinition) {
    for section in RoleSection::ALL {
        for entry in definition.section_mut(section).values_mut() {
            entry.id = None;
        }
    }
}

/// Where the graph's running topology differs from the committed one, apart
/// from the resources the graph adds for itself (observation resources a
/// component reports, instance-provided resources) and the order of lists.
pub fn topology_differences(committed: &DesiredTopology, running: &DesiredTopology) -> Vec<String> {
    let mut found = Vec::new();
    let mut differ = |what: String| found.push(what);
    let ids = |topology: &DesiredTopology| {
        topology
            .components
            .iter()
            .map(|node| node.descriptor.id().clone())
            .collect::<std::collections::BTreeSet<_>>()
    };
    if ids(committed) != ids(running) {
        differ(format!(
            "components {:?} != {:?}",
            ids(committed),
            ids(running)
        ));
    }
    for node in &committed.components {
        let id = node.descriptor.id();
        match running
            .components
            .iter()
            .find(|other| other.descriptor.id() == id)
        {
            Some(other) if other == node => {}
            Some(other) => differ(format!("component {id}: {node:?} != {other:?}")),
            None => {}
        }
    }
    let mut left: Vec<_> = committed.relationships.clone();
    let mut right: Vec<_> = running.relationships.clone();
    left.sort_by(|a, b| a.definition.cmp(&b.definition));
    right.sort_by(|a, b| a.definition.cmp(&b.definition));
    if left != right {
        differ(format!("relationships {left:?} != {right:?}"));
    }
    let sorted = |list: &[(crate::graph::ComponentId, crate::graph::ComponentId)]| {
        let mut list = list.to_vec();
        list.sort();
        list
    };
    if sorted(&committed.control_connections) != sorted(&running.control_connections) {
        differ("control connections".into());
    }
    if sorted(&committed.subscriptions) != sorted(&running.subscriptions) {
        differ("subscriptions".into());
    }
    if committed.readiness_required != running.readiness_required {
        differ("readiness".into());
    }
    for spec in &committed.resources {
        let other = running
            .resources
            .iter()
            .find(|candidate| candidate.id == spec.id);
        if other != Some(spec) {
            differ(format!("resource {}: {spec:?} != {other:?}", spec.id));
        }
        if committed.resource_configurations.get(&spec.id)
            != running.resource_configurations.get(&spec.id)
        {
            differ(format!("resource entry {}", spec.id));
        }
        let dependencies = |topology: &DesiredTopology| {
            topology
                .resource_dependencies
                .get(&spec.id)
                .filter(|dependencies| !dependencies.is_empty())
                .cloned()
        };
        if dependencies(committed) != dependencies(running) {
            differ(format!("resource dependencies of {}", spec.id));
        }
    }
    for (id, resources) in &committed.component_resources {
        let other = running.component_resources.get(id);
        if !resources.is_empty() && other.is_none_or(|other| !resources.is_subset(other)) {
            differ(format!("resources provided to {id}"));
        }
    }
    found
}
