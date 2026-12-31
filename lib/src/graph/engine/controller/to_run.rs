// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Whether a component is to run ([`crate::graph::ObservedComponent::to_run`]), and whether
//! the graph starts it by itself.
//!
//! The one record of "to run" is that field. An addition, a request to start or to stop and
//! a start of the instance write it, and nothing else does: no failure, no wait, no exchange
//! of an object, and no new `autoStart`, which the next start of the instance reads. A place
//! that decides a start reads it then.
//!
//! Whether the instance runs is a fact beside it (`Graph::instance_runs`, `life` in
//! `spec/drasilib_unit.qnt`), and `ObservedGraph::instance_runs` publishes it. A component runs
//! only while the instance does, and the graph starts a Failed one again by itself only then.

use super::*;

/// What the definition says of a component (`autoStart`).
pub(super) fn starts_automatically(snapshot: &GraphSnapshot, id: &ComponentId) -> bool {
    let policy = snapshot.lifecycle_policies.get(id);
    policy.is_some_and(|policy| policy.auto_start)
}

/// Records whether these components are to run.
pub(super) fn set_to_run<'a>(
    graph: &Graph,
    ids: impl IntoIterator<Item = &'a ComponentId>,
    to_run: bool,
) {
    let observed = graph.observed();
    let differs = |id: &&ComponentId| {
        let node = observed.components.get(*id);
        node.is_some_and(|node| node.to_run != to_run)
    };
    let ids: Vec<_> = ids.into_iter().filter(differs).collect();
    if ids.is_empty() {
        return;
    }
    update(graph, |state| {
        for id in ids {
            if let Some(node) = state.components.get_mut(id) {
                node.to_run = to_run;
            }
        }
    });
}

pub(super) fn is_to_run(graph: &Graph, id: &ComponentId) -> bool {
    let observed = graph.observed();
    observed.components.get(id).is_some_and(|node| node.to_run)
}

/// Whether the graph starts the component by itself as soon as it can (`wantsRun` in
/// `spec/drasilib_unit.qnt`).
pub(super) fn starts_by_itself(graph: &Graph, id: &ComponentId) -> bool {
    graph.instance_runs && is_to_run(graph, id)
}

/// The instance starts: each component is to run as its definition says, also one that a
/// request had stopped (`start`). One that works already goes on, after an earlier start of
/// the instance that was not complete.
pub(super) fn instance_starts(graph: &mut Graph) {
    let observed = graph.observed();
    let (run, rest): (Vec<_>, Vec<_>) = observed
        .components
        .iter()
        .partition(|(id, node)| starts_automatically(&graph.snapshot, id) || is_started(node));
    set_to_run(graph, run.into_iter().map(|(id, _)| id), true);
    set_to_run(graph, rest.into_iter().map(|(id, _)| id), false);
    publish_instance_runs(graph, true);
}

/// The instance stops, and the graph starts nothing by itself (`stop`). Which components are
/// to run stays.
pub(in crate::graph::engine) fn instance_stops(graph: &mut Graph) {
    publish_instance_runs(graph, false);
}

/// The one place that writes the fact and its publication.
fn publish_instance_runs(graph: &mut Graph, runs: bool) {
    graph.instance_runs = runs;
    if graph.observed().instance_runs != runs {
        update(graph, |state| state.instance_runs = runs);
    }
}
