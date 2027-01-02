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

//! The switch of a component to a new object (rules 35 to 43 and 50 of
//! `spec/rules/drasilib-as-a-unit.md`; `stage`, `switchStop`, `switched` and `discard` of
//! `spec/unit_change.qnt`).
//!
//! The accepted change gives a component a [`Switch`]. The object is built beside the
//! active one, which works on. When it is ready, the component is stopped with a drain, and
//! the operation that calls the hook `stop` exchanges the two objects before it ends
//! ([`super::launch`]), so nothing comes between the two. Then the component starts, if it
//! is to run, and the old object is disposed ([`OldObject`]). These are steps of the
//! controller's own loop: no request waits for them.
//!
//! The new object can have other ports, another flow or other inputs. Its place in the data
//! flow is prepared before the build ([`data_flow::NewPlace`]), and the component has it from
//! the exchange on. Then the connections are made that waited for that
//! ([`Operations::follows_the_exchange`]).
//!
//! In a logged graph all this is the same. The exchange can wait there for the store (L2), and while
//! a part of it waits, the runner cannot say whether it has the place of another object. So that
//! build stays due ([`Build::Due`]), and the controller asks again when the store has gone on.

use super::*;
use crate::graph::{engine::ComponentUpdateExecution, DependencyWait, DisposeReason, ResourceId};
use drasi_contracts::contract::Loss;
use std::time::Duration;
use tokio::time::Instant;

const DISPOSE_AGAIN_INITIAL: Duration = Duration::from_millis(100);
const DISPOSE_AGAIN_MAX: Duration = Duration::from_secs(10);

/// The new object of a component, from the commit of the change to the exchange.
pub(super) struct Switch {
    /// It loses what each change before it lost that was not carried out.
    pub(super) update: ComponentUpdateExecution,
    build: Build,
    stops: Option<Stops>,
    /// The change says that the component stops at once (P5), and not after a drain.
    pub(super) at_once: bool,
    /// The component is at rest for the exchange of a sender, and goes on after it.
    rests_for_a_sender: bool,
    /// What the log says that it waits for.
    said: Vec<DependencyWait>,
}

/// How far the new object is.
pub(super) enum Build {
    /// It is to be built (`stageDue`), as soon as what it needs is there
    /// ([`Operations::waits_to_build`]).
    Due,
    GoesOn(oneshot::Receiver<GraphResult<()>>),
    Ready,
    /// The graph does not build it again by itself (`stale`).
    Failed(ComponentFailure),
    /// The change was put back before the exchange. A stop that has begun ends, and the
    /// component goes on with the object that it has.
    GivenUp,
}

/// A build has ended with this error, or could not begin.
fn ended(error: GraphError) -> Build {
    match error.underlying() {
        // What cut it has gone, or what it waits for comes, and the object is still wanted.
        GraphError::Cancelled | GraphError::OperationInProgress => Build::Due,
        _ => Build::Failed(failure(error, FailurePhase::Creation)),
    }
}

/// Looks at the build that goes on.
pub(super) fn poll_build(build: &mut Build) {
    if let Build::GoesOn(answer) = build {
        *build = match answer.try_recv() {
            Err(oneshot::error::TryRecvError::Empty) => return,
            Ok(Ok(())) => Build::Ready,
            Ok(Err(error)) => ended(error),
            Err(oneshot::error::TryRecvError::Closed) => Build::Due,
        };
    }
}

/// The stop of a component that runs, for the exchange.
#[derive(Clone, Copy)]
enum Stops {
    /// It drains until then.
    Drains(Instant),
    /// It ends its work at once: the change says so, or the time limit has ended the drain.
    IsCut,
}

/// The object that another one has replaced. It waits in the second place for its `dispose`.
pub(super) struct OldObject {
    /// It stays until the open change ends (rule 41). None: nothing keeps it.
    kept: Option<Kept>,
    /// A damaged object waits for nothing (`keptAtSwitch`).
    at_once: bool,
    answer: Option<oneshot::Receiver<GraphResult<()>>>,
    failure: Option<ComponentFailure>,
    retries: u32,
    /// When the graph calls a `dispose` that failed again.
    next_try: Option<Instant>,
}

/// The damage of an object with the failure that its component had.
pub(super) type Damage = (Arc<GraphError>, Option<ComponentFailure>);

/// An object that the open change keeps, so that a put-back can switch back to it. A damaged
/// one is kept too.
pub(super) struct Kept {
    damage: Option<Damage>,
    /// It has refused an update, so it is not used again (`needsNew`).
    has_refused: bool,
}

impl Kept {
    /// Of the active object of `slot`, whose component has this failure.
    pub(super) fn new(slot: &InstanceSlot, failure: Option<ComponentFailure>) -> Self {
        Self {
            damage: slot.damage().map(|cause| (cause, failure)),
            has_refused: slot.refusal().is_some(),
        }
    }
}

impl Switch {
    /// Why its object could not be built.
    pub(super) fn why_not_built(&self) -> Option<&ComponentFailure> {
        match &self.build {
            Build::Failed(failure) => Some(failure),
            _ => None,
        }
    }
}

impl OldObject {
    /// Whether the graph still has something to do for it by itself. It waits until the switch
    /// has settled, and only a person can bring that when the component cannot be stopped
    /// (`switchSettled` and `noStagedObjectIsLeft`).
    fn is_under_way(&self, cannot_be_stopped: bool) -> bool {
        let is_disposed = self.next_try.is_some() || self.answer.is_some();
        let waits = self.failure.is_none() && !cannot_be_stopped;
        self.kept.is_none() && (is_disposed || waits)
    }

    pub(super) fn is_kept(&self) -> bool {
        self.kept.is_some()
    }

    pub(super) fn has_refused(&self) -> bool {
        self.kept.as_ref().is_some_and(|kept| kept.has_refused)
    }

    /// The damage that it had when another object replaced it.
    pub(super) fn damage(self) -> Option<Damage> {
        self.kept.and_then(|kept| kept.damage)
    }

    /// The change has ended, or nobody goes back to the object, so it goes as after every other
    /// switch.
    pub(super) fn is_let_go(&mut self) {
        if let Some(kept) = self.kept.take() {
            self.at_once = kept.damage.is_some();
        }
    }

    /// Whether its `dispose` has failed.
    pub(super) fn has_failed(&self) -> bool {
        self.failure.is_some()
    }

    fn again(&mut self) {
        self.retries = 0;
        if self.failure.is_some() {
            self.next_try = Some(Instant::now());
        }
    }
}

/// What a host reads of the objects of a component beside its state.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct NewObject {
    /// A build, an exchange or a `dispose` is due, and the graph does it by itself.
    pub(crate) under_way: bool,
    /// The update whose object is not the active one yet.
    pub(crate) switches_to: Option<Arc<str>>,
    /// What the new settings need and the graph does not have. The active object goes on
    /// until it is there, and the graph then builds the new one by itself.
    pub(crate) waits_for: Vec<DependencyWait>,
    /// The resources of the active object, while `switches_to` has a value.
    pub(crate) active_resources: BTreeSet<ResourceId>,
    /// Why the object that the new settings need could not be built.
    pub(crate) not_built: Option<ComponentFailure>,
    /// Why the old object could not be disposed.
    pub(crate) not_disposed: Option<ComponentFailure>,
}

/// The answer of a change that waits for the switches of its components.
pub(super) struct Answering {
    pub(super) components: BTreeSet<ComponentId>,
    pub(super) report: reconcile::ReconciliationReport,
    pub(super) reply: oneshot::Sender<GraphResult<reconcile::ReconciliationReport>>,
}

fn rests(node: &ObservedComponent) -> bool {
    matches!(
        node.realization,
        RealizationState::Created | RealizationState::Blocked
    ) && matches!(
        node.lifecycle,
        ComponentLifecycle::Stopped | ComponentLifecycle::Failed
    )
}

/// The change is applied, so its object that is ready gets its place in the data flow.
fn gives_place(graph: &Graph, index: usize, update: &ComponentUpdateExecution) -> GraphResult<()> {
    let slot = &graph.components[index];
    let had = slot.place_before(&update.operation_id);
    let place = graph.data_flow.new_place(&slot.id, had)?;
    let side = match &place {
        Some(place) => place.graph_side(),
        None => {
            let link = graph.data_flow.link(&slot.id);
            let link = link.ok_or_else(|| topology("a new object is not in the data flow"))?;
            link.graph_side()?
        }
    };
    slot.gives_place(&update.operation_id, place, side);
    Ok(())
}

impl Operations {
    /// The accepted change gives the component at `index` a new object with the settings of
    /// `update`. A change that came before and is not carried out goes: the newest one
    /// counts, and it loses what that one lost. `at_once` is how the component stops for it.
    pub(super) fn switch_to(
        &mut self,
        graph: &Graph,
        index: usize,
        update: ComponentUpdateExecution,
        generation: ComponentGeneration,
        at_once: bool,
    ) {
        let slot = &graph.components[index];
        let earlier = self.switches.remove(&index);
        slot.clear_failed_build();
        slot.switches_to(Some((update.operation_id.clone(), generation)));
        // The settings that the object waited for are older ones.
        if let Ok(mut lease) = slot.take() {
            lease.pending_update = None;
        }
        if let Some(old) = self.old_objects.get_mut(&index) {
            old.again();
        }
        // A stop that goes on comes to its end.
        let stops = earlier.as_ref().and_then(|earlier| earlier.stops);
        let mut update = update;
        if earlier.as_ref().is_some_and(|it| it.update.loses_data()) {
            update.plan.loses = Loss::Data;
        }
        let switch = Switch {
            update,
            build: Build::Due,
            stops,
            at_once,
            rests_for_a_sender: earlier.is_some_and(|earlier| earlier.rests_for_a_sender),
            said: Vec::new(),
        };
        self.switches.insert(index, switch);
    }

    /// Whether a change that was not carried out loses the data of the component.
    pub(super) fn loses_data_at_switch(&self, index: usize) -> bool {
        let switch = self.switches.get(&index);
        switch.is_some_and(|switch| switch.update.loses_data())
    }

    /// The component leaves the graph, or its object goes before another one is built.
    pub(super) fn forget_switch(&mut self, graph: &Graph, index: usize) {
        let slot = &graph.components[index];
        slot.switches_to(None);
        slot.clear_failed_build();
        self.old_objects.remove(&index);
        self.switches.remove(&index);
        self.come_back.remove(&slot.id);
    }

    /// The new object that takes the place of the active one when the stop that begins now
    /// has returned, with whether it goes on with the data.
    pub(super) fn ready_switch(&self, graph: &Graph, index: usize) -> Option<(Arc<str>, bool)> {
        let switch = self.switches.get(&index).filter(|_| !self.terminal_stop)?;
        let update = &switch.update.operation_id;
        let ready =
            matches!(switch.build, Build::Ready) && graph.components[index].is_ready_for(update);
        ready.then(|| (update.clone(), !switch.update.loses_data()))
    }

    /// Whether the exchange has begun or is the next step, so that no start is of the old
    /// object any more (`theOldObjectIsNotStartedAgain`).
    pub(super) fn holds_starts(&self, index: usize) -> bool {
        self.held_for_a_sender.contains(&index) || self.has_begun_or_is_ready(index)
    }

    fn has_begun_or_is_ready(&self, index: usize) -> bool {
        // One whose `stop` failed waits for the next call of it, and holds nothing.
        let mut switch = self.switches.get(&index).into_iter();
        switch.any(|it| it.stops.is_some() || matches!(it.build, Build::Ready))
            && !self.stop_failed.contains(&index)
    }

    /// What the new object waits for before it can be built. The active one goes on until
    /// then (rules 43, 50 and 59; `canStage` in `spec/drasilib_unit.qnt`).
    fn waits_to_build(&self, graph: &Graph, index: usize) -> Vec<DependencyWait> {
        let switch = self.switches.get(&index);
        match switch.map(|switch| &switch.build) {
            Some(Build::Due) => {
                let mut waits = absent_for_build(graph, index);
                let senders = self.senders_that_switch_first(graph, index).into_iter();
                let senders = senders.filter(|sender| !self.switch_goes_on(graph, *sender));
                waits.extend(senders.map(|sender| DependencyWait::Component {
                    id: graph.components[sender].id.clone(),
                }));
                waits
            }
            _ => Vec::new(),
        }
    }

    /// The senders whose new objects bring a port that the new object of the component reads.
    /// They get theirs first. There is no cycle, because there is none of connections (K6).
    fn senders_that_switch_first(&self, graph: &Graph, index: usize) -> Vec<usize> {
        let senders = graph
            .data_flow
            .waits_for_a_port_of(&graph.components[index].id);
        let senders = senders.iter().filter_map(|id| graph.ids.get(id).copied());
        senders.collect()
    }

    /// Whether the graph has a step to do for the new object by itself. One that waits for
    /// what is absent has none, but the change that goes on can still bring it.
    pub(super) fn switch_goes_on(&self, graph: &Graph, index: usize) -> bool {
        let Some(switch) = self.switches.get(&index) else {
            return false;
        };
        match switch.build {
            Build::Failed(_) | Build::GivenUp => false,
            Build::Ready => !self.stop_failed.contains(&index),
            // No object is built while an older one could not be disposed.
            Build::Due | Build::GoesOn(_) => {
                (!self.old_objects.contains_key(&index) || self.old_object_is_under_way(index))
                    && (self.reconciliation.is_some()
                        || self.waits_to_build(graph, index).is_empty())
            }
        }
    }

    /// The object in the second place is not wanted any more. A failure of its `dispose` is named
    /// and waits for a request, as the one of an object that was replaced.
    pub(super) fn disposes_the_second(&mut self, graph: &Graph, index: usize) {
        let answer = self.discard(graph, index, DisposeReason::Replacement);
        self.old_objects.entry(index).or_insert(OldObject {
            kept: None,
            at_once: true,
            answer: Some(answer),
            failure: None,
            retries: 0,
            next_try: None,
        });
    }

    /// The change is put back, and the component keeps the object that it has.
    pub(super) fn gives_up_the_switch(&mut self, index: usize) {
        if let Some(switch) = self.switches.get_mut(&index) {
            switch.build = Build::GivenUp;
            switch.said.clear();
        }
    }

    pub(super) fn is_given_up(&self, index: usize) -> bool {
        let switch = self.switches.get(&index);
        switch.is_some_and(|switch| matches!(switch.build, Build::GivenUp))
    }

    /// Whether the build that goes on is for an accepted change. Its switch can also have failed or
    /// wait, and then an open change builds in that place.
    pub(super) fn builds_for_a_switch(&self, index: usize) -> bool {
        let switch = self.switches.get(&index);
        switch.is_some_and(|switch| matches!(switch.build, Build::GoesOn(_)))
    }

    pub(super) fn old_object_is_under_way(&self, index: usize) -> bool {
        let old = self.old_objects.get(&index);
        old.is_some_and(|old| old.is_under_way(self.stop_failed.contains(&index)))
    }

    /// Whether the graph starts the component when it has its new object.
    pub(super) fn is_to_run_after_switch(&self, graph: &Graph, index: usize) -> bool {
        let id = &graph.components[index].id;
        self.switch_goes_on(graph, index) && starts_by_itself(graph, id)
    }

    /// Whether nothing is under way for a new or an old object.
    pub(super) fn switches_rest(&self, graph: &Graph) -> bool {
        !self
            .switches
            .keys()
            .any(|index| self.switch_goes_on(graph, *index))
            && !self
                .old_objects
                .keys()
                .any(|index| self.old_object_is_under_way(*index))
    }

    /// The component has stopped and has the old object still. When a newer definition came
    /// during the stop, that object works on until the newest one is built.
    pub(super) fn stops_without_exchange(&mut self, graph: &Graph, index: usize) {
        let Some(switch) = self.switches.get_mut(&index) else {
            return;
        };
        if switch.stops.take().is_some()
            && !switch.rests_for_a_sender
            && !matches!(switch.build, Build::Ready)
        {
            self.starts_when_it_can(graph, index);
        }
    }

    /// The graph starts the component as soon as it can, if that is to run.
    fn starts_when_it_can(&mut self, graph: &Graph, index: usize) {
        if starts_by_itself(graph, &graph.components[index].id) {
            self.pending_auto_start.insert(index, Default::default());
        }
    }

    /// Whether the component starts with its new object, which comes first. While that one
    /// waits for what is absent, the component starts with the object that it has
    /// (`canStart`).
    pub(super) fn starts_with_its_new_object(&self, graph: &Graph, index: usize) -> bool {
        self.switch_goes_on(graph, index) && self.waits_to_build(graph, index).is_empty()
    }

    /// Whether the next start is the one of the new object: it is built
    /// (`theOldObjectIsNotStartedAgain`), or the component begins again with it, so what the old
    /// one has is lost whatever that does. One that keeps its data works on meanwhile. So does one
    /// whose second place is not free: the object there goes when this one has started, and no
    /// other one is built before.
    pub(super) fn has_a_new_object_to_start(&self, graph: &Graph, index: usize) -> bool {
        let slot = &graph.components[index];
        let switch = self.switches.get(&index);
        switch.is_some_and(|switch| {
            let begins_again = switch.update.plan.loses == Loss::Data;
            matches!(switch.build, Build::Ready)
                || matches!(switch.build, Build::Due)
                    && slot.is_prepared_for(&switch.update.operation_id)
                || begins_again
                    && !self.old_objects.contains_key(&index)
                    && self.starts_with_its_new_object(graph, index)
        })
    }

    /// A stop of a component that runs or that failed takes back that its new object could not
    /// be built (`requestStop`). One that refused an update keeps both, and a stop of the
    /// instance takes nothing back (`stop`).
    pub(super) fn builds_again_after_a_stop(&mut self, graph: &Graph, selected: &BTreeSet<usize>) {
        for index in selected {
            let Some(switch) = self.switches.get_mut(index) else {
                continue;
            };
            let slot = &graph.components[*index];
            let observed = graph.observed();
            let node = &observed.components[&slot.id];
            let has_failed = !node.update_failed()
                && matches!(
                    node.lifecycle,
                    ComponentLifecycle::Failed | ComponentLifecycle::Stopping
                );
            if (is_started(node) || has_failed) && matches!(switch.build, Build::Failed(_)) {
                slot.clear_failed_build();
                switch.build = Build::Due;
            }
        }
    }

    /// A person asks for a retry (`requestRetry`): the new object is built again, or the
    /// `dispose` of the old one is called again. Returns whether there is anything to retry.
    pub(super) fn retry_new_object(&mut self, graph: &Graph, index: usize) -> bool {
        let mut retries = false;
        if let Some(switch) = self.switches.get_mut(&index) {
            if matches!(switch.build, Build::Failed(_)) {
                let slot = &graph.components[index];
                slot.clear_failed_build();
                switch.build = Build::Due;
                retries = true;
            }
        }
        if let Some(old) = self.old_objects.get_mut(&index) {
            retries |= old.failure.is_some();
            old.again();
        }
        retries
    }

    pub(super) fn next_switch_deadline(&self) -> Option<Instant> {
        if self.terminal_stop {
            return None;
        }
        let works = |index| {
            let active: Option<&Active> = self.active.get(index);
            active.is_some_and(|active| active.operation == Operation::Process)
        };
        let stops = self.switches.iter();
        let stops = stops.filter_map(|(index, switch)| match switch.stops {
            Some(Stops::Drains(until)) if works(index) => Some(until),
            _ => None,
        });
        let tries = self.old_objects.values().filter_map(|old| old.next_try);
        stops.chain(tries).min()
    }

    /// One pass over the new and the old objects. While a change is carried out nothing
    /// begins here, and what goes on comes to its end.
    pub(super) fn advance_switches(&mut self, graph: &Graph) -> GraphResult<()> {
        if self.terminal_stop {
            return Ok(());
        }
        // Before the graph tries what failed again by itself.
        self.tells_failures(graph);
        self.advance_old_objects(graph);
        self.held_for_a_sender = self.readers_to_hold(graph);
        for index in graph.order.iter().copied() {
            let Some(mut switch) = self.switches.remove(&index) else {
                continue;
            };
            let had_failed = switch.why_not_built().is_some();
            self.advance_build(graph, index, &mut switch);
            if !had_failed && switch.why_not_built().is_some() {
                self.goes_on_without_a_new_object(graph, index);
            }
            self.goes_on_after_its_sender(graph, index, &mut switch);
            if matches!(switch.build, Build::GivenUp)
                && switch.stops.is_none()
                && !switch.rests_for_a_sender
            {
                graph.components[index].switches_to(None);
                continue;
            }
            // The operation that it launches looks for it.
            let goes_on = matches!(switch.build, Build::Ready) || switch.stops.is_some();
            self.switches.insert(index, switch);
            if goes_on {
                self.advance_exchange(graph, index)?;
            }
        }
        self.answer_changes(graph);
        Ok(())
    }

    /// The readers that lose a port at an exchange which is the next step of its component.
    fn readers_to_hold(&self, graph: &Graph) -> BTreeSet<usize> {
        let ready = self.switches.keys();
        let ready = ready.filter(|index| self.has_begun_or_is_ready(**index));
        let readers = ready.flat_map(|index| {
            let id = &graph.components[*index].id;
            graph.data_flow.readers_that_lose_a_port_of(id)
        });
        let readers = readers.filter_map(|id| graph.ids.get(&id).copied());
        readers.collect()
    }

    /// The new object could not be built. While it was to come, it was the one to be started
    /// ([`Self::starts_with_its_new_object`]), so a component at rest starts with its own now.
    fn goes_on_without_a_new_object(&mut self, graph: &Graph, index: usize) {
        let id = &graph.components[index].id;
        let observed = graph.observed();
        let node = observed.components.get(id);
        let rests = node.is_some_and(|node| node.lifecycle == ComponentLifecycle::Stopped);
        if rests && starts_by_itself(graph, id) {
            self.pending_auto_start.entry(index).or_default();
        }
    }

    /// A reader was stopped for the exchange of its sender, and that is over. When its own
    /// new object does not come, it goes on with the one that it has.
    fn goes_on_after_its_sender(&mut self, graph: &Graph, index: usize, switch: &mut Switch) {
        if !switch.rests_for_a_sender
            || self.held_for_a_sender.contains(&index)
            || switch.stops.is_some()
        {
            return;
        }
        let comes = match switch.build {
            Build::GoesOn(_) | Build::Ready => true,
            Build::Failed(_) | Build::GivenUp => false,
            Build::Due => switch.said.is_empty(),
        };
        if comes {
            return;
        }
        switch.rests_for_a_sender = false;
        self.starts_when_it_can(graph, index);
        log::debug!("{} goes on without the port", graph.components[index].id);
    }

    /// Whether the connections turn round: the new inputs of the component make a cycle with
    /// those that another one has until it switches.
    fn waits_for_an_old_input(&self, graph: &Graph, index: usize) -> bool {
        let makes_a_cycle = |index: usize| {
            let id = &graph.components[index].id;
            graph.data_flow.makes_a_cycle(id)
        };
        let mut others = self.switches.keys().filter(|other| **other != index);
        makes_a_cycle(index)
            && others.any(|other| self.switch_goes_on(graph, *other) && !makes_a_cycle(*other))
    }

    fn advance_build(&mut self, graph: &Graph, index: usize, switch: &mut Switch) {
        let slot = &graph.components[index];
        if matches!(switch.build, Build::GoesOn(_)) {
            poll_build(&mut switch.build);
            if let Build::Failed(failure) = &switch.build {
                component_log::not_built(graph, &slot.id, &failure.cause);
            }
        }
        // The object is gone without an exchange, which an operation makes. An open change can
        // have taken its place while a `stop` that failed holds the exchange up.
        if matches!(switch.build, Build::Ready)
            && !self.active.contains_key(&index)
            && !self.stop_failed.contains(&index)
            && !slot.is_ready_for(&switch.update.operation_id)
        {
            switch.build = Build::Due;
        }
        // The definition gave the component another place since the build.
        if matches!(switch.build, Build::Ready) {
            let settings = slot.ready_settings(&switch.update.operation_id);
            let is_stale = settings.is_some_and(|settings| {
                let flow = &graph.data_flow;
                !flow.is_desired(&slot.id, settings.place.as_deref())
            });
            if is_stale {
                switch.build = Build::Due;
            }
        }
        let first = self.senders_that_switch_first(graph, index);
        // A producer is built before its subscribers (7.7).
        let producer_is_built = !graph.snapshot.edges.iter().any(|edge| {
            let from = graph.ids.get(&edge.definition.from.component);
            edge.definition.to.component == slot.id
                && from.is_some_and(|from| {
                    let switch = self.switches.get(from);
                    self.switch_goes_on(graph, *from)
                        && switch
                            .is_some_and(|it| matches!(it.build, Build::Due | Build::GoesOn(_)))
                })
        });
        if !matches!(switch.build, Build::Due)
            || self.reconciliation.is_some()
            || self.old_objects.contains_key(&index)
            || slot.is_exchanging()
            || !producer_is_built
            || first
                .iter()
                .any(|sender| self.switch_goes_on(graph, *sender))
            || self.waits_for_an_old_input(graph, index)
        {
            return;
        }
        if slot.is_prepared_for(&switch.update.operation_id) {
            switch.build = match gives_place(graph, index, &switch.update) {
                Ok(()) => Build::Ready,
                Err(error) => ended(error),
            };
            if let Build::Failed(failure) = &switch.build {
                component_log::not_built(graph, &slot.id, &failure.cause);
            }
            return;
        }
        let mut waits = absent_for_build(graph, index);
        waits.extend(first.into_iter().map(|sender| DependencyWait::Component {
            id: graph.components[sender].id.clone(),
        }));
        if switch.said != waits {
            component_log::waits_to_build(graph, &slot.id, &waits);
            switch.said.clone_from(&waits);
        }
        if !waits.is_empty() {
            return;
        }
        switch.build = match self.stage(graph, index, switch.update.clone().into()) {
            Ok(answer) => Build::GoesOn(answer),
            Err(error) => ended(error),
        };
        // One that could not begin is answered already.
        poll_build(&mut switch.build);
        if let Build::Failed(failure) = &switch.build {
            component_log::not_built(graph, &slot.id, &failure.cause);
        }
    }

    /// The new object of the component is ready: stops the component if it runs, and
    /// launches the operation that exchanges the two when it is at rest.
    fn advance_exchange(&mut self, graph: &Graph, index: usize) -> GraphResult<()> {
        let id = &graph.components[index].id;
        let observed = graph.observed();
        let node = &observed.components[id];
        let active = self.active.get(&index).map(|active| active.operation);
        let works = active == Some(Operation::Process);
        let Some(switch) = self.switches.get_mut(&index) else {
            return Ok(());
        };
        if let Some(Stops::Drains(until)) = switch.stops {
            if works && Instant::now() >= until {
                switch.stops = Some(Stops::IsCut);
                self.pause_for_drain(graph, index, Ask::Stop(StopMode::Abort));
                return Ok(());
            }
        }
        let is_of_others = self.failure_stop.contains(&index)
            || self.stop_again.contains(&index)
            || self.stop_failed.contains(&index)
            || self.stop_after_abort.contains(&index)
            || self.conflicts_with_groups(&BTreeSet::from([index]));
        // The stop that a person or a failure leads to carries the exchange too.
        if is_of_others || active.is_some() && !works {
            return Ok(());
        }
        if let Some(switch) = self.switches.get(&index).filter(|_| works) {
            if switch.stops.is_some() {
                return Ok(());
            }
        }
        let has_begun = self
            .switches
            .get(&index)
            .is_some_and(|switch| switch.stops.is_some());
        if !has_begun && self.reconciliation.is_some() {
            return Ok(());
        }
        let is_ready = self
            .switches
            .get(&index)
            .is_some_and(|switch| matches!(switch.build, Build::Ready));
        if is_ready && !self.readers_rest(graph, index) {
            return Ok(());
        }
        if !has_begun && !rests(node) {
            if !is_started(node) || node.lifecycle == ComponentLifecycle::Quiescing {
                return Ok(());
            }
            self.begins_to_stop(graph, index);
            if works {
                return Ok(());
            }
        }
        match self.launch(graph, index, Operation::Stop) {
            Ok(()) | Err(GraphError::OperationInProgress) => {}
            Err(error) => {
                self.fail_operation(graph, index, Operation::Stop, error)?;
            }
        }
        Ok(())
    }

    /// The stop of a component that is started, as its change says: with a drain and its time
    /// limit, or at once.
    fn begins_to_stop(&mut self, graph: &Graph, index: usize) {
        let id = &graph.components[index].id;
        super::publish_stopping_if_started(graph, id);
        let until = Instant::now().checked_add(graph.cleanup_timeout);
        let Some(switch) = self.switches.get_mut(&index) else {
            return;
        };
        let (mode, stops) = match switch.at_once {
            true => (StopMode::Abort, Stops::IsCut),
            false => (StopMode::Drain, until.map_or(Stops::IsCut, Stops::Drains)),
        };
        switch.stops = Some(stops);
        let active = self.active.get(&index);
        if active.is_some_and(|active| active.operation == Operation::Process) {
            self.pause_for_drain(graph, index, Ask::Stop(mode));
            if mode == StopMode::Abort {
                component_log::ends_at_once(graph, id);
            }
        }
    }

    /// Whether each reader of a port that goes with the exchange of the component is at rest
    /// (P7). One whose input still names the port is Blocked since the commit. One that reads
    /// something else with its own new object is stopped here.
    fn readers_rest(&mut self, graph: &Graph, index: usize) -> bool {
        let id = &graph.components[index].id;
        let mut all_rest = true;
        for reader in graph.data_flow.readers_that_lose_a_port_of(id) {
            let Some(&reader) = graph.ids.get(&reader) else {
                continue;
            };
            let observed = graph.observed();
            let node = &observed.components[&graph.components[reader].id];
            let active = self.active.get(&reader).map(|active| active.operation);
            if active.is_none() && rests(node) {
                continue;
            }
            all_rest = false;
            self.held_for_a_sender.insert(reader);
            let works = active == Some(Operation::Process);
            if (active.is_none() || works)
                && is_started(node)
                && node.lifecycle != ComponentLifecycle::Quiescing
                && !self.conflicts_with_groups(&BTreeSet::from([reader]))
            {
                if let Some(switch) = self.switches.get_mut(&reader) {
                    if switch.stops.is_none() {
                        switch.rests_for_a_sender = true;
                        self.begins_to_stop(graph, reader);
                    }
                }
            }
        }
        all_rest
    }

    /// The component has the place of its new object, or its exchange did not end. The
    /// connections that waited for it are made, and their readers can start.
    pub(super) fn follows_the_exchange(&mut self, graph: &Graph, index: usize) {
        let slot = &graph.components[index];
        if let Some(place) = graph.data_flow.old_place(&slot.id) {
            slot.has_replaced(place);
        }
        let decided = graph.data_flow.decided(graph.snapshot.edges.iter());
        self.publishes(graph, &decided);
    }

    /// The store has gone on, and the connections that had no room are made (L2). Returns whether
    /// there are any.
    pub(super) fn follows_the_store(&mut self, graph: &mut Graph) -> GraphResult<bool> {
        let edges = graph.snapshot.edges.clone();
        let decided = graph.data_flow.have_room_now(edges.iter());
        if decided.is_empty() {
            return Ok(false);
        }
        self.publishes(graph, &decided);
        reconcile::clear_resolved_connections(graph)?;
        Ok(true)
    }

    /// The wait of these connections is over: each is made, or the data flow refuses it. Their
    /// readers can start.
    fn publishes(&mut self, graph: &Graph, decided: &[&DesiredRelationship]) {
        for edge in decided {
            let to = &edge.definition.to.component;
            match bind(graph, edge) {
                Ok(false) => {}
                Ok(true) => {
                    #[cfg(feature = "test-support")]
                    crate::test_support::reconciliation::note(&graph.execution_scope, || {
                        crate::test_support::reconciliation::Step::Bound(edge.definition.clone())
                    });
                }
                // It is made after the `stop` (`connects_after_a_stop`).
                Err(_) if reconcile::is_stopping(graph, to) => {}
                // A component that is not built says why itself.
                Err(error) if graph.components[graph.ids[to]].is_constructed() => {
                    let failed = failure(error, FailurePhase::Binding);
                    record_refused_connection(graph, &edge.definition, &failed);
                }
                Err(_) => {}
            }
        }
        for edge in decided {
            let to = &edge.definition.to.component;
            let observed = graph.observed();
            let node = &observed.components[to];
            let waits = matches!(
                node.realization,
                RealizationState::Created | RealizationState::Blocked
            ) && !node.waiting_for.is_empty();
            if !waits || node.failure.is_some() || node.lifecycle != ComponentLifecycle::Stopped {
                continue;
            }
            let waiting = binding_waits(graph, to);
            update(graph, |state| {
                if let Some(node) = state.components.get_mut(to) {
                    if waiting.is_empty() {
                        node.realization = RealizationState::Created;
                    }
                    node.waiting_for = waiting;
                }
            });
        }
        if !decided.is_empty() {
            self.dependencies_changed();
        }
    }

    /// The two objects have changed places, and the component is Stopped: what is on record
    /// from here on is of the new object.
    pub(super) fn complete_exchange(
        &mut self,
        graph: &Graph,
        index: usize,
        exchanged: Exchanged,
    ) -> GraphResult<()> {
        let slot = &graph.components[index];
        let id = &slot.id;
        let Exchanged {
            update: applied,
            generation,
            not_placed,
        } = exchanged;
        let switch = self.switches.get_mut(&index);
        let has_its_place = not_placed.is_none();
        let is_to_move = has_its_place && graph.data_flow.has_switched(id);
        match switch {
            // A newer definition came after the exchange and before this look at it.
            Some(switch) if switch.update.operation_id != applied || is_to_move => {
                switch.stops = None;
                if switch.update.operation_id == applied {
                    switch.build = Build::Due;
                }
            }
            _ => {
                self.switches.remove(&index);
                slot.switches_to(None);
            }
        }
        #[cfg(feature = "test-support")]
        let comes_back = self.comes_back(id, &applied);
        let (kept, damaged) = self.is_exchanged_in_the_change(graph, index, &applied);
        let at_once = kept.is_none() && slot.damage().is_some();
        let is_there = slot.has_the_old_object();
        slot.has_another_object(generation);
        slot.takes(applied);
        for facts in [
            &mut self.exhausted,
            &mut self.paused,
            &mut self.quiescing,
            &mut self.resume_after_quiesce,
            &mut self.failure_stop,
            &mut self.stop_again,
        ] {
            facts.remove(&index);
        }
        self.failed_before_stop.remove(&index);
        for queued in &mut self.handle_requests {
            queued.request.is_of_the_new_object(id, generation);
        }
        self.held_for_a_sender.remove(&index);
        #[cfg(feature = "test-support")]
        crate::test_support::reconciliation::note(&graph.execution_scope, || {
            use crate::test_support::reconciliation::{Exchange, Step};
            Step::Exchanged {
                component: id.clone(),
                exchange: match (comes_back, &kept) {
                    (true, _) => Exchange::ComesBack,
                    (false, Some(_)) => Exchange::KeepsTheOld,
                    (false, None) => Exchange::New,
                },
            }
        });
        let old = OldObject {
            kept,
            at_once,
            answer: None,
            failure: None,
            retries: 0,
            next_try: None,
        };
        if is_there {
            self.old_objects.insert(index, old);
        }
        self.follows_the_exchange(graph, index);
        let waiting = binding_waits(graph, id);
        update(graph, |state| {
            if let Some(node) = state.components.get_mut(id) {
                node.generation = generation;
                // As after a build without an old object.
                node.realization = match waiting.is_empty() {
                    true => RealizationState::Created,
                    false => RealizationState::Blocked,
                };
                node.lifecycle = ComponentLifecycle::Stopped;
                node.health = ComponentHealth::Unknown;
                node.failure = None;
                node.retries = 0;
                node.exhausted = false;
                node.started = false;
                node.skipped_inputs = 0;
                node.waiting_for = waiting;
                node.transition_time = Utc::now();
            }
        });
        if let Some((cause, failed)) = damaged {
            // It was damaged before the change, and the way out is a retry of a person. The
            // component is at rest, and becomes Failed directly, with no hook (P3).
            let failed = failed.unwrap_or_else(|| {
                let cause = cause.clone();
                failure(GraphError::Reported { cause }, FailurePhase::Processing)
            });
            slot.quarantine(GraphError::Reported { cause });
            let failed = ComponentFailure {
                disposition: FailureDisposition::Terminal,
                ..failed
            };
            completion::publish_failed_at_rest(graph, id, failed);
        } else if let Some(error) = not_placed {
            // The start of the new object has failed, before its hook.
            update(graph, |state| {
                if let Some(node) = state.components.get_mut(id) {
                    node.waiting_for.clear();
                    node.lifecycle = ComponentLifecycle::Starting;
                }
            });
            self.fail_operation(graph, index, Operation::Start, error)?;
        } else {
            self.starts_when_it_can(graph, index);
        }
        self.dependencies_changed();
        Ok(())
    }

    /// Whether the old object is disposed now (`switchSettled`): the new one has started,
    /// or the component is at rest and the graph will not start it.
    fn is_settled(&self, graph: &Graph, index: usize) -> bool {
        let id = &graph.components[index].id;
        let observed = graph.observed();
        let node = &observed.components[id];
        let reserved = self
            .reconciliation
            .as_ref()
            .is_some_and(|reservation| reservation.components.contains(id));
        let starts = self.pending_auto_start.contains_key(&index)
            && node.state() != crate::graph::LifecycleState::Blocked
            || self
                .starting
                .iter()
                .any(|group| group.pending.contains(&index))
            || self.handle_requests.iter().any(|queued| {
                // One that waits for the next object waits for this one to go.
                queued.starts(id) && !queued.waits_for_another_object(graph)
            });
        node.lifecycle == ComponentLifecycle::Running
            || rests(node)
                && !reserved
                && !starts
                && !self.active.contains_key(&index)
                && !observed.own_retry_due(node)
    }

    fn advance_old_objects(&mut self, graph: &Graph) {
        let retry_limit = graph.observed().retry_limit;
        for index in self.old_objects.keys().copied().collect::<Vec<_>>() {
            let Some(mut old) = self.old_objects.remove(&index) else {
                continue;
            };
            if old.is_kept() {
                self.old_objects.insert(index, old);
                continue;
            }
            if let Some(answer) = &mut old.answer {
                match answer.try_recv() {
                    Err(oneshot::error::TryRecvError::Empty) => {
                        self.old_objects.insert(index, old);
                        continue;
                    }
                    Ok(Ok(())) => continue,
                    Ok(Err(error)) if !matches!(error.underlying(), GraphError::Cancelled) => {
                        let failed = failure(error, FailurePhase::Removal);
                        let id = &graph.components[index].id;
                        component_log::not_disposed(graph, id, &failed.cause);
                        let again = failed.disposition == FailureDisposition::Retryable
                            && old.retries < retry_limit;
                        old.next_try = again.then(|| {
                            let (initial, max) = (DISPOSE_AGAIN_INITIAL, DISPOSE_AGAIN_MAX);
                            Instant::now()
                                + drasi_contracts::runtime::reconnect::delay(
                                    initial,
                                    max,
                                    old.retries,
                                    None,
                                )
                        });
                        old.failure = Some(failed);
                        old.retries += 1;
                    }
                    Ok(Err(_)) | Err(oneshot::error::TryRecvError::Closed) => {}
                }
                old.answer = None;
            }
            let due = match (&old.failure, old.next_try) {
                (Some(_), again) => again.is_some_and(|again| Instant::now() >= again),
                (None, _) => old.at_once || self.is_settled(graph, index),
            };
            if due {
                old.next_try = None;
                let mut answer = self.discard(graph, index, DisposeReason::Replacement);
                // The place can be empty already.
                if let Ok(Ok(())) = answer.try_recv() {
                    continue;
                }
                old.answer = Some(answer);
            }
            self.old_objects.insert(index, old);
        }
    }

    /// Answers each change whose components have their new objects, or cannot get them.
    fn answer_changes(&mut self, graph: &Graph) {
        for mut answering in std::mem::take(&mut self.answering) {
            let goes_on = answering.components.iter().any(|id| {
                graph.ids.get(id).is_some_and(|index| {
                    self.switch_goes_on(graph, *index) || self.old_object_is_under_way(*index)
                })
            });
            if goes_on {
                self.answering.push(answering);
                continue;
            }
            for id in &answering.components {
                let switch = graph.ids.get(id).and_then(|index| self.switches.get(index));
                let outcome = match switch.map(|switch| &switch.build) {
                    Some(Build::Failed(failure)) => {
                        answering.report.summary = OperationSummary::CompletedWithFailures;
                        CreationOutcome::CreationFailed(failure.clone())
                    }
                    Some(_) => CreationOutcome::NotAttempted,
                    None => CreationOutcome::Created,
                };
                answering.report.creation.insert(id.clone(), outcome);
            }
            let _ = answering.reply.send(Ok(answering.report));
        }
    }

    /// What a host reads of the new and the old objects.
    pub(super) fn new_objects(&self, graph: &Graph) -> im::OrdMap<ComponentId, NewObject> {
        let mut objects: im::OrdMap<ComponentId, NewObject> = im::OrdMap::new();
        for (index, switch) in &self.switches {
            let object = objects.entry(graph.components[*index].id.clone());
            let object = object.or_default();
            object.under_way = self.switch_goes_on(graph, *index);
            if !object.under_way {
                object.waits_for = self.waits_to_build(graph, *index);
            }
            let slot = &graph.components[*index];
            object.active_resources = slot.active_resources().unwrap_or_default();
            object.switches_to = Some(switch.update.operation_id.clone());
            if let Build::Failed(failure) = &switch.build {
                object.not_built = Some(failure.clone());
            }
        }
        for (index, old) in self.old_objects.iter().filter(|(_, old)| !old.is_kept()) {
            let object = objects.entry(graph.components[*index].id.clone());
            let object = object.or_default();
            object.under_way |= self.old_object_is_under_way(*index);
            object.not_disposed.clone_from(&old.failure);
        }
        for (id, waits) in self.preparations_that_wait() {
            // The switch of an earlier change says what it waits for itself.
            let object = objects.entry(id.clone()).or_default();
            if object.switches_to.is_none() {
                object.waits_for.clone_from(waits);
            }
        }
        objects
    }
}
