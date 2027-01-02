// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The lines that the graph writes about its components: one line for each failure, each
//! retry that the graph makes, each reader that loses its place at an input (S3, G9) or is
//! slow (S7), each start that ends an error, each wait when it begins (P13), and the work that a
//! change ends at once (P5).
//!
//! This is the only place that makes them. It compares two publications of the observed
//! graph, and reads what the runner told of its readers. Each line is in the log of its
//! component and in the log of the program.

use drasi_graph_runner::{Doing, Event, LostInput};
use log::Level;

use super::*;
use crate::{
    graph::{DependencyWait, FailureDisposition, LifecycleState},
    lib_core::api::state::resource_name,
};

/// What the lines of a component said that is still so.
#[derive(Default)]
pub(in crate::graph::engine) struct Told(Mutex<BTreeMap<ComponentId, Said>>);

#[derive(Default)]
struct Said {
    /// The failure that no start has ended yet.
    failure: Option<Arc<GraphError>>,
    /// What it waits for.
    waits: Vec<String>,
    /// It is Running and waits for the object of a sender (G10).
    waits_for_an_object: bool,
}

impl Said {
    fn lost(&self) -> Option<&[LostInput]> {
        self.failure.as_deref().and_then(data_flow::lost_inputs)
    }
}

/// Writes what `after` has and `before` had not.
pub(super) fn of_a_change(graph: &Graph, before: &ObservedGraph, after: &ObservedGraph) {
    if before.components.ptr_eq(&after.components) {
        return;
    }
    let mut told = graph.told.0.lock_recover();
    told.retain(|id, _| after.components.contains_key(id));
    for (id, now) in &after.components {
        let was = before.components.get(id);
        if was == Some(now) && now.waiting_for.is_empty() {
            continue;
        }
        let said = told.entry(id.clone()).or_default();
        let line = |level, what: String| write(graph, id, level, &what);
        failure(said, was, now, after.retry_limit, line);
        start(said, was, now, line);
        waits(said, graph, id, now, after, line);
    }
}

/// Writes what the runner told since the last call.
pub(in crate::graph::engine) fn of_the_flow(graph: &Graph) {
    for event in graph.data_flow.told() {
        match event {
            Event::IsSlow { component, input } => {
                let what = format!("is slow to process {}", inputs(&[input]));
                write(graph, &component, Level::Warn, &what);
            }
            Event::LostItsPlace {
                component,
                inputs: lost,
            } => {
                let what = format!(
                    "lost its place at {} while it did not run: its next start ends in this error, and the start after that begins it again",
                    inputs(&lost)
                );
                write(graph, &component, Level::Error, &what);
            }
            _ => {}
        }
    }
    lost_places(graph);
    objects(graph);
}

/// G9: a component runs again without the error that it lost its place. The runner refuses the
/// start that the graph makes by itself, so a start alone does not say that the error ended.
fn lost_places(graph: &Graph) {
    let flow = graph.data_flow.view();
    let observed = graph.observed();
    for (id, said) in graph.told.0.lock_recover().iter_mut() {
        let Some(lost) = said.lost() else {
            continue;
        };
        let node = observed.components.get(id);
        let is_in_error = || flow.flow_of(id).is_some_and(|it| it.doing == Doing::Failed);
        if node.is_none_or(|node| node.state() != LifecycleState::Running) || is_in_error() {
            continue;
        }
        let what = format!(
            "is started again, which ends the error that it lost its place at {}: it begins again",
            inputs(lost)
        );
        write(graph, id, Level::Info, &what);
        said.failure = None;
    }
}

fn inputs(inputs: &[LostInput]) -> String {
    let inputs = inputs.iter();
    let inputs =
        inputs.map(|LostInput { port, sender }| format!("its input `{port}` from `{sender}`"));
    inputs.collect::<Vec<_>>().join(" and ")
}

/// The object that the new settings of a component need could not be built.
pub(super) fn not_built(graph: &Graph, id: &ComponentId, cause: &GraphError) {
    let what = format!("goes on as it was: the object for its new settings could not be built, and the graph does not try again: {cause}");
    write(graph, id, Level::Error, &what);
}

/// A change stops the component, which has work, and the request said how.
pub(super) fn ends_at_once(graph: &Graph, id: &ComponentId) {
    let what = "ends its work at once, as the change says: a step that runs is cut, and what waits is not processed now";
    write(graph, id, Level::Info, what);
}

/// The object that the new settings of a component need cannot be built yet.
pub(super) fn waits_to_build(graph: &Graph, id: &ComponentId, waits: &[DependencyWait]) {
    if waits.is_empty() {
        return;
    }
    let waits: Vec<_> = waits.iter().map(what_is_absent).collect();
    let what = format!(
        "goes on as it was: the object for its new settings waits for what is not there: {}",
        waits.join(", ")
    );
    write(graph, id, Level::Info, &what);
}

fn what_is_absent(wait: &DependencyWait) -> String {
    match wait {
        DependencyWait::Resource { id } => resource_name(id),
        wait => wait.to_string(),
    }
}

/// The object that a new one has replaced could not be disposed.
pub(super) fn not_disposed(graph: &Graph, id: &ComponentId, cause: &GraphError) {
    let what = format!("has its new object, and its old one could not be disposed: {cause}");
    write(graph, id, Level::Error, &what);
}

fn write(graph: &Graph, id: &ComponentId, level: Level, what: &str) {
    let Some(node) = graph.ids.get(id).and_then(|index| graph.nodes.get(*index)) else {
        return;
    };
    let span = tracing::info_span!("graph_component",
        instance_id = %graph.execution_scope,
        component_id = %id,
        component_role = node.role.as_str());
    span.in_scope(|| log::log!(level, "`{}` {what}", node.name));
}

fn failure(
    said: &mut Said,
    was: Option<&ObservedComponent>,
    now: &ObservedComponent,
    limit: u32,
    line: impl Fn(Level, String),
) {
    if was.is_some_and(|was| was.retries < now.retries) {
        let time = now.retries;
        line(
            Level::Warn,
            format!("is tried again by the graph, for the time {time} of {limit}"),
        );
    }
    let had = was.and_then(|was| was.failure.as_ref());
    let Some(failure) = &now.failure else {
        return;
    };
    let cause = &failure.cause;
    if had.is_some_and(|had| Arc::ptr_eq(&had.cause, cause)) {
        return;
    }
    said.failure = Some(cause.clone());
    if let Some(lost) = data_flow::lost_inputs(cause) {
        let inputs = inputs(lost);
        line(
            Level::Error,
            format!("has failed: it was too slow and lost its place at {inputs}. A start begins it again"),
        );
    } else if failure.disposition == FailureDisposition::Retryable && now.retries < limit {
        line(
            Level::Warn,
            format!("has failed, and the graph tries it again: {cause}"),
        );
    } else {
        line(Level::Error, format!("has failed: {cause}"));
    }
}

/// A start ends the failure of the component. A retry of the graph has its line already, and
/// [`lost_places`] writes the end of the error of a lost place.
fn start(
    said: &mut Said,
    was: Option<&ObservedComponent>,
    now: &ObservedComponent,
    line: impl Fn(Level, String),
) {
    if said.lost().is_some() {
        return;
    }
    let starts = |node: &ObservedComponent| node.lifecycle == ComponentLifecycle::Starting;
    if !starts(now) || was.is_some_and(starts) || now.failure.is_some() {
        return;
    }
    let ended = said.failure.take();
    if ended.is_some() && now.retries == 0 {
        line(Level::Info, "is started again after its failure".to_owned());
    }
}

/// A wait has one line when it begins, also when the graph publishes it in several steps.
fn waits(
    said: &mut Said,
    graph: &Graph,
    id: &ComponentId,
    now: &ObservedComponent,
    after: &ObservedGraph,
    line: impl Fn(Level, String),
) {
    if !is_blocked(now) {
        // A start that has to wait again is the same wait.
        if !graph.snapshot.awaiting.contains_key(id) || now.lifecycle != ComponentLifecycle::Stopped
        {
            said.waits.clear();
        }
        return;
    }
    let causes = causes(graph, after, now);
    for cause in &causes {
        if !said.waits.contains(cause) {
            line(Level::Info, format!("waits{cause}"));
        }
    }
    said.waits = causes;
}

/// It is not built or not started, until something changes in the graph.
fn is_blocked(node: &ObservedComponent) -> bool {
    node.state() == LifecycleState::Blocked || node.build_deferred()
}

/// What a component waits for, without what comes by itself.
fn causes(graph: &Graph, observed: &ObservedGraph, node: &ObservedComponent) -> Vec<String> {
    let waits = node.waiting_for.iter();
    let causes = waits.filter_map(|wait| match wait {
        DependencyWait::ComponentName { name } => {
            Some(format!(" for `{name}`, which is not in the graph"))
        }
        DependencyWait::Resource { id } => Some(format!(
            " for {}, which is not in the graph",
            resource_name(id)
        )),
        DependencyWait::Component { id } => {
            let part = observed.components.get(id)?;
            let name = &graph.nodes.get(*graph.ids.get(id)?)?.name;
            let waits = is_blocked(part);
            let why = match &part.failure {
                Some(_) => "has failed",
                None if waits => "waits too",
                None => return None,
            };
            Some(format!(" for `{name}`, which {why}"))
        }
        DependencyWait::Connection { .. } => None,
        DependencyWait::Port { reason, .. } => {
            Some(format!(": a connection does not fit ({reason})"))
        }
        DependencyWait::ComponentType { .. }
        | DependencyWait::Need { .. }
        | DependencyWait::Function
        | DependencyWait::ItsChange { .. } => Some(format!(": {wait}")),
    });
    causes.collect()
}

/// G7, G10: a Running reader begins to wait for the object of a sender, and has its place.
/// The wait has one line for each, also when one of several senders is built.
fn objects(graph: &Graph) {
    let flow = graph.data_flow.view();
    let mut told = graph.told.0.lock_recover();
    for (id, node) in &graph.observed().components {
        let runs = node.state() == LifecycleState::Running;
        let senders = match runs {
            true => flow.waits_for_the_object_of(id),
            false => Vec::new(),
        };
        let waits = !senders.is_empty();
        let waited = told.get(id).is_some_and(|said| said.waits_for_an_object);
        if waits == waited {
            continue;
        }
        told.entry(id.clone()).or_default().waits_for_an_object = waits;
        if waits {
            let nodes = senders.iter().filter_map(|id| graph.ids.get(id));
            let nodes = nodes.filter_map(|index| graph.nodes.get(*index));
            let names: Vec<_> = nodes.map(|node| format!("`{}`", node.name)).collect();
            let what = format!(
                "waits for the object of {}, and reads nothing until then",
                names.join(" and ")
            );
            write(graph, id, Level::Info, &what);
        } else if runs
            && flow
                .flow_of(id)
                .is_some_and(|flow| flow.senders_without_an_object.is_empty())
        {
            // A stop, a failure or its switch ends the wait without a place.
            let what = "waits for no object any more: each of its senders has one";
            write(graph, id, Level::Info, what);
        }
    }
}
