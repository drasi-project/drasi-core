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

//! The staged object of a component: a new object that is built and initialized beside the
//! active one (rules 35 to 40, 50 and 51 of `spec/rules/drasilib-as-a-unit.md`, the actions
//! `stage` and `discard` of `spec/unit_change.qnt`).
//!
//! [`InstanceSlot::exchange`] puts it in the active place (`switched`), and the object that
//! it replaces waits in the second place, stopped, until it is disposed.
//!
//! A staged object is not started, it has no connection, it opens nothing and reaches no index
//! of the component ([`LaterSide`]), and nothing publishes it: the state of the component is
//! the state of its active object. Its operations go on beside the one in
//! [`Operations::active`], one at a time for each component. An object is
//! dropped only after its `dispose`: a build that is cut leaves its object in its place,
//! and nothing else begins there, and nobody gets an answer, before that object is disposed.

use super::*;
use crate::graph::{engine::ComponentUpdateExecution, DisposeReason, ResourceId};
use drasi_contracts::contract::graph_side::GraphSide;

/// Which of the two objects of a node an operation is on. They are no peers: the graph runs
/// only the active one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::graph::engine) enum Place {
    Active,
    Staged,
}

/// An object that waits for the switch, or for its `dispose` after it. It is no
/// [`Instance`], so nothing can start it.
struct StagedObject {
    object: NodeObject,
    /// The update whose settings it has.
    update: Arc<str>,
    /// `initialize` has returned without an error.
    initialized: bool,
    /// What it gets at the exchange. None: it was the active one, and another object has
    /// replaced it.
    settings: Option<Settings>,
    /// It is ready for a change that was not applied when it got here, so it has no place in
    /// the data flow: [`InstanceSlot::gives_place`] gives it one after the apply.
    no_place: Option<WithoutPlace>,
    /// The place that the component had with it, when the object that replaced it has another
    /// one.
    had: Option<OldPlace>,
}

/// An object that is ready and has no place in the data flow yet.
enum WithoutPlace {
    /// A new one, with the side that it was built with.
    New(Arc<LaterSide>),
    /// The one from before the change, which comes back. It has its side.
    FromBefore,
}

impl StagedObject {
    fn has_settings_of(&self, update: &str) -> bool {
        self.initialized && self.settings.is_some() && &*self.update == update
    }

    fn is_ready_for(&self, update: &str) -> bool {
        self.has_settings_of(update) && self.no_place.is_none()
    }

    fn is_prepared_for(&self, update: &str) -> bool {
        self.has_settings_of(update) && self.no_place.is_some()
    }
}

#[derive(Default)]
enum Held {
    #[default]
    Nothing,
    Object(StagedObject),
    /// An operation has the place, and gives it back when it ends or is cut.
    WithAnOperation,
}

/// The update for which no staged object could be built. The graph does not try it again by
/// itself (`stale` in `spec/unit_change.qnt`).
#[derive(Debug, Clone)]
pub(super) struct FailedBuild {
    pub(super) update: Arc<str>,
    pub(super) failure: ComponentFailure,
}

/// The second place of a slot.
#[derive(Default)]
pub(super) struct StagedPlace {
    held: Mutex<Held>,
    failed: Mutex<Option<FailedBuild>>,
}

impl StagedPlace {
    /// Whether an object, or an operation, is in it.
    pub(super) fn is_taken(&self) -> bool {
        !matches!(*self.held.lock_recover(), Held::Nothing)
    }

    /// Whether the object in it was not made ready.
    fn is_unfinished(&self) -> bool {
        matches!(&*self.held.lock_recover(), Held::Object(staged) if !staged.initialized)
    }

    /// The build that failed last, until [`InstanceSlot::clear_failed_build`].
    pub(super) fn failed_build(&self) -> Option<FailedBuild> {
        self.failed.lock_recover().clone()
    }

    fn fails(&self, update: Arc<str>, cause: Arc<GraphError>) {
        let failure = failure(GraphError::Reported { cause }, FailurePhase::Creation);
        *self.failed.lock_recover() = Some(FailedBuild { update, failure });
    }
}

/// The staged place, while an operation has it. It goes back with what is in it when the
/// operation ends, is cut or panics.
struct StagedLease {
    slot: Arc<InstanceSlot>,
    object: Option<StagedObject>,
}

impl StagedLease {
    fn take(slot: &Arc<InstanceSlot>) -> GraphResult<Self> {
        let mut held = slot.staged.held.lock_recover();
        let object = match std::mem::replace(&mut *held, Held::WithAnOperation) {
            Held::Nothing => None,
            Held::Object(object) => Some(object),
            Held::WithAnOperation => return Err(GraphError::OperationInProgress),
        };
        Ok(Self {
            slot: slot.clone(),
            object,
        })
    }
}

impl Drop for StagedLease {
    fn drop(&mut self) {
        let held = self.object.take().map_or(Held::Nothing, Held::Object);
        *self.slot.staged.held.lock_recover() = held;
    }
}

impl InstanceSlot {
    /// What is left in the second place goes. Its `dispose` was called, and has failed.
    pub(super) fn gives_up_the_staged(&self) {
        let left = std::mem::take(&mut *self.staged.held.lock_recover());
        destroys(&self.id, left);
    }

    /// Whether a staged object with the settings of `update` is ready for the exchange.
    pub(super) fn is_ready_for(&self, update: &str) -> bool {
        let held = self.staged.held.lock_recover();
        matches!(&*held, Held::Object(staged) if staged.is_ready_for(update))
    }

    /// Whether an object with the settings of `update` is ready and waits for its place.
    pub(super) fn is_prepared_for(&self, update: &str) -> bool {
        let held = self.staged.held.lock_recover();
        matches!(&*held, Held::Object(staged) if staged.is_prepared_for(update))
    }

    /// The change is applied, so the prepared object with the settings of `update` gets its
    /// place: `place`, or the one of the component. `side` is the graph's side of it.
    pub(super) fn gives_place(
        &self,
        update: &str,
        place: Option<Arc<NewPlace>>,
        side: Arc<dyn GraphSide>,
    ) {
        if let Held::Object(staged) = &mut *self.staged.held.lock_recover() {
            if staged.is_prepared_for(update) {
                if let Some(WithoutPlace::New(later)) = staged.no_place.take() {
                    later.is(side);
                }
                if let Some(settings) = &mut staged.settings {
                    settings.place = place;
                }
            }
        }
    }

    /// Whether the two objects have changed places, and the operation that did it has not ended.
    /// The second place has the old object then, which the graph does not know of before the end.
    pub(super) fn is_exchanging(&self) -> bool {
        self.exchanged.lock_recover().is_some()
    }

    /// Whether the second place still has the object that another one has replaced, or an
    /// operation has it from there.
    pub(super) fn has_the_old_object(&self) -> bool {
        match &*self.staged.held.lock_recover() {
            Held::Nothing => false,
            Held::Object(staged) => staged.settings.is_none(),
            Held::WithAnOperation => true,
        }
    }

    /// The object that waits for its `dispose` had this place, and the one that replaced it has
    /// another.
    pub(super) fn has_replaced(&self, place: OldPlace) {
        if let Held::Object(old) = &mut *self.staged.held.lock_recover() {
            if old.settings.is_none() {
                old.had = Some(place);
            }
        }
    }

    /// The place that the component had with the object that comes back for `update`, when the
    /// present one is another.
    pub(super) fn place_before(&self, update: &str) -> Option<OldPlace> {
        match &*self.staged.held.lock_recover() {
            Held::Object(staged) if staged.is_prepared_for(update) => staged.had.clone(),
            _ => None,
        }
    }

    /// Whether a prepared object waits for its place.
    pub(super) fn has_an_object_without_a_place(&self) -> bool {
        let held = self.staged.held.lock_recover();
        matches!(&*held, Held::Object(staged) if staged.initialized && staged.no_place.is_some())
    }

    /// The prepared object of a component that waited for its change, for the active place.
    /// The slot has none before it (`release` in `spec/unit_change.qnt`).
    pub(super) fn takes_the_prepared(&self) -> Option<(NodeObject, Arc<LaterSide>)> {
        let mut held = self.staged.held.lock_recover();
        match std::mem::take(&mut *held) {
            Held::Object(StagedObject {
                object,
                initialized: true,
                no_place: Some(WithoutPlace::New(later)),
                ..
            }) => Some((object, later)),
            other => {
                *held = other;
                None
            }
        }
    }

    /// The object from before the change comes back: it is ready with the settings of
    /// `update`, which are its own. Returns whether it is there still.
    pub(super) fn comes_back(
        &self,
        update: Arc<str>,
        specification: Arc<super::super::ComponentSpecification>,
    ) -> bool {
        let mut held = self.staged.held.lock_recover();
        match std::mem::take(&mut *held) {
            Held::Object(StagedObject {
                mut object,
                initialized,
                settings: None,
                had,
                ..
            }) => {
                if let Some(object) = object.held() {
                    object.goes_back();
                }
                *held = Held::Object(StagedObject {
                    object,
                    update,
                    initialized,
                    settings: Some(Settings {
                        specification,
                        place: None,
                    }),
                    no_place: Some(WithoutPlace::FromBefore),
                    had,
                });
                true
            }
            other => {
                *held = other;
                false
            }
        }
    }

    /// The change is put back before the exchange: no stop that goes on exchanges the objects
    /// any more. Returns false when the exchange has happened.
    pub(super) fn gives_up_the_switch(&self) -> bool {
        let mut switching = self.switching.lock_recover();
        if self.exchanged.lock_recover().is_some() {
            return false;
        }
        *switching = None;
        true
    }

    /// The settings of the staged object that is ready with the settings of `update`.
    pub(super) fn ready_settings(&self, update: &str) -> Option<Settings> {
        match &*self.staged.held.lock_recover() {
            Held::Object(staged) if staged.is_ready_for(update) => staged.settings.clone(),
            _ => None,
        }
    }

    /// Exchanges the active object, which is at rest, with the staged one that is ready with
    /// the settings of `update`, and says whether there is one. The new object goes on with
    /// the data of the component if `keeps_data`; it gets the data and the store later
    /// ([`super::launch::take_place`]), so a failure of that is its own. The old object is
    /// only disposed from here on, and nothing of its instance passes over.
    ///
    /// # Errors
    ///
    /// Returns an error while an operation has the staged place.
    pub(super) fn exchange(
        self: &Arc<Self>,
        active: &mut Instance,
        update: &str,
        keeps_data: bool,
        telemetry: &crate::observability::GraphTelemetry,
    ) -> GraphResult<bool> {
        // A newer definition cannot come between this look and the exchange.
        let switching = self.switching.lock_recover();
        let Some((_, generation)) = switching.as_ref().filter(|(to, _)| &**to == update) else {
            return Ok(false);
        };
        let mut place = StagedLease::take(self)?;
        let Some(new) = place.object.take_if(|staged| staged.is_ready_for(update)) else {
            return Ok(false);
        };
        // The data of an earlier exchange that was not finished is still to be emptied.
        let keeps_data = keeps_data && !active.is_to_begin_again();
        let unplaced = new.settings.map(|settings| Unplaced {
            keeps_data,
            settings,
        });
        let known = active.component.held().and_then(|held| held.number());
        let kept = known.or(active.kept);
        let old = std::mem::replace(
            active,
            Instance {
                initialization_attempted: true,
                initialized: true,
                unplaced,
                kept,
                ..Instance::new(new.object)
            },
        );
        place.object = Some(StagedObject {
            object: old.component,
            update: new.update.clone(),
            initialized: old.initialized,
            settings: None,
            no_place: None,
            had: None,
        });
        self.exchanges_resources();
        *self.exchanged.lock_recover() = Some(Exchanged {
            update: new.update,
            generation: *generation,
            not_placed: None,
        });
        drop(place);
        // `switching` is still locked: a newer definition disposes of the old object at once,
        // and that ends the metrics of the object beside the active one.
        telemetry.exchanges(&self.id, generation.0);
        Ok(true)
    }

    /// The graph may build a staged object for the same update again: a person asked for a
    /// retry, or there is a newer definition.
    pub(super) fn clear_failed_build(&self) {
        *self.staged.failed.lock_recover() = None;
    }
}

type Reply = oneshot::Sender<GraphResult<()>>;

/// The operation that has the staged place of a component.
pub(super) struct Staging {
    work: Work,
    abort: AbortHandle,
    /// None when nobody asked for this operation itself.
    reply: Option<Reply>,
    /// What begins when this has ended and the place is empty.
    next: Option<Next>,
}

enum Work {
    /// Builds an object for this update.
    Build(Arc<str>),
    /// Disposes the object. With an error, that is how the build of the object ended, and
    /// who asked for that build hears it now.
    Discard(Option<Arc<GraphError>>),
}

enum Next {
    Build(ToStage, Reply),
    Discard(DisposeReason, Reply),
}

/// The object to build in the second place.
pub(super) struct ToStage {
    pub(super) update: ComponentUpdateExecution,
    /// The node as an open change has it. None: the one of the graph.
    pub(super) of_the_change: Option<NodeOfChange>,
}

impl From<ComponentUpdateExecution> for ToStage {
    fn from(update: ComponentUpdateExecution) -> Self {
        Self {
            update,
            of_the_change: None,
        }
    }
}

/// A component as a change has it that is not applied. The graph does not have this yet.
pub(super) struct NodeOfChange {
    pub(super) node: NodeSnapshot,
    pub(super) resources: BTreeSet<ResourceId>,
}

fn reported(cause: &Arc<GraphError>) -> GraphError {
    GraphError::Reported {
        cause: cause.clone(),
    }
}

fn answer(reply: Option<Reply>, id: &ComponentId, result: GraphResult<()>) {
    let unheard = match reply {
        Some(reply) => reply.send(result).err(),
        None => Some(result),
    };
    if let Some(Err(error)) = unheard {
        log::debug!("Nobody waits for the staged object of component {id}: {error}");
    }
}

/// `next` cannot begin.
fn refuse(slot: &InstanceSlot, next: Next, cause: &Arc<GraphError>) {
    let reply = match next {
        Next::Build(to_stage, reply) => {
            // One that only has to wait is no build that failed.
            if !matches!(cause.underlying(), GraphError::OperationInProgress) {
                let update = to_stage.update.operation_id;
                slot.staged.fails(update, cause.clone());
            }
            reply
        }
        Next::Discard(_, reply) => reply,
    };
    answer(Some(reply), &slot.id, Err(reported(cause)));
}

impl Operations {
    /// Builds and initializes a staged object with the settings of its update, whatever the
    /// state of the active object is. It publishes nothing and opens nothing. A build that
    /// goes on for the component is cut, and the object that is there is disposed first.
    ///
    /// The answer comes when the object is ready, or when the build has failed and its
    /// object is disposed; then the failure is at the slot ([`StagedPlace::failed_build`]).
    /// It is [`GraphError::Cancelled`] when a later request cut the build.
    ///
    /// # Errors
    ///
    /// Returns the failure of an earlier build for the same update, which is not tried again
    /// before [`InstanceSlot::clear_failed_build`], and an error while the staged object is
    /// asked to go.
    pub(super) fn stage(
        &mut self,
        graph: &Graph,
        index: usize,
        to_stage: ToStage,
    ) -> GraphResult<oneshot::Receiver<GraphResult<()>>> {
        let update = &to_stage.update.operation_id;
        let failed = graph.components[index].staged.failed_build();
        if let Some(failed) = failed.filter(|failed| failed.update == *update) {
            return Err(reported(&failed.failure.cause));
        }
        let staging = self.staging.get(&index);
        if staging.is_some_and(|staging| matches!(staging.next, Some(Next::Discard(..)))) {
            return Err(GraphError::OperationInProgress);
        }
        let (reply, answered) = oneshot::channel();
        self.request_staged(graph, index, Next::Build(to_stage, reply));
        Ok(answered)
    }

    /// Disposes the staged object of a component, if it has one, and keeps the data, which
    /// belongs to the active object. A build that goes on is cut first. The answer comes
    /// when the place is empty. An object whose `dispose` failed stays in it, and the next
    /// request, for a build too, disposes it again.
    pub(super) fn discard(
        &mut self,
        graph: &Graph,
        index: usize,
        reason: DisposeReason,
    ) -> oneshot::Receiver<GraphResult<()>> {
        let (reply, answered) = oneshot::channel();
        self.request_staged(graph, index, Next::Discard(reason, reply));
        answered
    }

    fn request_staged(&mut self, graph: &Graph, index: usize, next: Next) {
        let Some(staging) = self.staging.get_mut(&index) else {
            return self.begin_staged(graph, index, next);
        };
        // No request cuts a `dispose`.
        if matches!(staging.work, Work::Build(_)) {
            staging.abort.abort();
        }
        if let Some(Next::Build(_, reply) | Next::Discard(_, reply)) = staging.next.replace(next) {
            let id = &graph.components[index].id;
            answer(Some(reply), id, Err(GraphError::Cancelled));
        }
    }

    /// Begins `next`. No operation has the place.
    fn begin_staged(&mut self, graph: &Graph, index: usize, next: Next) {
        let slot = &graph.components[index];
        let taken = slot.staged.is_taken();
        match next {
            Next::Discard(_, reply) if !taken => answer(Some(reply), &slot.id, Ok(())),
            Next::Discard(reason, reply) => {
                self.begin_discard(graph, index, reason, None, Some(reply), None);
            }
            Next::Build(..) if taken => {
                let reason = DisposeReason::Replacement;
                self.begin_discard(graph, index, reason, None, None, Some(next));
            }
            Next::Build(to_stage, reply) => match self.launch_stage(graph, index, &to_stage) {
                Ok(abort) => {
                    let staging = Staging {
                        work: Work::Build(to_stage.update.operation_id),
                        abort,
                        reply: Some(reply),
                        next: None,
                    };
                    self.staging.insert(index, staging);
                }
                Err(error) => refuse(slot, Next::Build(to_stage, reply), &Arc::new(error)),
            },
        }
    }

    fn begin_discard(
        &mut self,
        graph: &Graph,
        index: usize,
        reason: DisposeReason,
        built: Option<Arc<GraphError>>,
        reply: Option<Reply>,
        next: Option<Next>,
    ) {
        match self.launch_discard(graph, index, reason) {
            Ok(abort) => {
                let staging = Staging {
                    work: Work::Discard(built),
                    abort,
                    reply,
                    next,
                };
                self.staging.insert(index, staging);
            }
            Err(error) => not_disposed(&graph.components[index], error, built, reply, next),
        }
    }

    /// What the end of an operation on the staged object leads to. The active object and the
    /// state of the component have no part in it.
    pub(super) fn complete_staged(&mut self, graph: &Graph, completion: Completion) {
        let index = completion.index;
        let slot = &graph.components[index];
        let Some(Staging {
            work, reply, next, ..
        }) = self.staging.remove(&index)
        else {
            log::debug!("Ignoring the end of an operation on a staged object that is gone");
            return;
        };
        let result = completion.result.map_err(|_| GraphError::Cancelled);
        let mut result = result.and_then(|result| result);
        let built = match work {
            Work::Build(update) => {
                // A later request does not want the object, ready or not.
                if next.is_some() {
                    result = Err(GraphError::Cancelled);
                }
                let error = match result {
                    Ok(()) => return answer(reply, &slot.id, Ok(())),
                    Err(error) => Arc::new(error),
                };
                if !matches!(error.underlying(), GraphError::Cancelled) {
                    slot.staged.fails(update, error.clone());
                }
                if slot.staged.is_taken() {
                    let reason = match &next {
                        Some(Next::Discard(reason, _)) => *reason,
                        _ => DisposeReason::Replacement,
                    };
                    return self.begin_discard(graph, index, reason, Some(error), reply, next);
                }
                Some(error)
            }
            Work::Discard(built) => {
                if let Err(error) = result {
                    return not_disposed(slot, error, built, reply, next);
                }
                built
            }
        };
        graph.observability.telemetry.ends_beside(&slot.id);
        let result = built.map_or(Ok(()), |error| Err(reported(&error)));
        answer(reply, &slot.id, result);
        if let Some(next) = next {
            self.begin_staged(graph, index, next);
        }
    }

    /// Whether an object is being built in a second place.
    pub(super) fn stages_an_object(&self) -> bool {
        let staging = self.staging.values();
        staging
            .into_iter()
            .any(|staging| matches!(staging.work, Work::Build(_)) || staging.next.is_some())
    }

    /// Whether the second place of a component has an object, or a build waits for it. Before that
    /// build begins, the place is free for a moment.
    pub(super) fn uses_the_second_place(&self, graph: &Graph, index: usize) -> bool {
        self.staging.contains_key(&index) || graph.components[index].staged.is_taken()
    }

    /// Launches the build of an object with the settings of its update.
    fn launch_stage(
        &mut self,
        graph: &Graph,
        index: usize,
        ToStage {
            update,
            of_the_change,
        }: &ToStage,
    ) -> GraphResult<AbortHandle> {
        let slot = &graph.components[index];
        let node = match of_the_change {
            Some(of_the_change) => of_the_change.node.clone(),
            None => graph.nodes[index].clone(),
        };
        let specification = update.proposed.clone();
        if specification.descriptor.id() != &slot.id || specification.role != node.role {
            return Err(topology("a staged object is of another component"));
        }
        let component_type = graph.component_types.get(&specification.implementation);
        let component_type = component_type
            .cloned()
            .ok_or_else(|| topology("the component type of a staged object is not registered"))?;
        if component_type.descriptor().role != node.role {
            return Err(topology("constructed role differs from its declaration"));
        }
        let flow = &graph.data_flow;
        let later_side = || {
            // The build says what is wrong with settings that give no ports.
            let ports = component_type.ports(&specification).unwrap_or_default();
            flow.later_side(&slot.id, node.role.into(), ports)
        };
        let (mut place, mut no_place, mut later) = (None, None, None);
        match of_the_change {
            Some(_) => {
                let side = later.insert(later_side());
                no_place = Some(WithoutPlace::New(side.clone()));
            }
            None => {
                place = flow.new_place(&slot.id, None)?;
                // It takes the place of the active object, which has the index until then.
                if let Some(link) = flow.link(&slot.id).filter(|_| place.is_none()) {
                    later.insert(later_side()).is(link.graph_side()?);
                }
            }
        }
        let later_index = later.as_ref().map(|side| side.later_index());
        let graph_side = match &place {
            Some(place) => Some(place.graph_side()),
            None => later.map(|side| side as Arc<dyn GraphSide>),
        };
        let mut context = BuildContext::new(graph, index);
        if of_the_change.is_some() {
            context = context.prepares_the_change();
        }
        let limit = graph.construction_timeout;
        let mut lease = StagedLease::take(slot)?;
        let update = update.operation_id.clone();
        slot.stages_with(match of_the_change {
            Some(of_the_change) => of_the_change.resources.clone(),
            None => resources_of(graph, &slot.id),
        });
        #[cfg(feature = "test-support")]
        note_staged(graph, index, StagedOperation::Stage);
        self.launch_staged(graph, index, Operation::Stage, move |identity| {
            async move {
                let deadline = tokio::time::Instant::now() + limit;
                super::super::validate_role(
                    &specification.descriptor,
                    specification.role,
                    specification.completion,
                )
                .map_err(|error| {
                    super::super::addition::validation_failure(node.descriptor.id(), error)
                })?;
                let settings = context
                    .settings(&specification, component_type.as_ref(), deadline, &identity)
                    .await?;
                let (object, _) = context
                    .build(
                        component_type.as_ref(),
                        &specification,
                        settings,
                        graph_side,
                        // The active object has the store of the component (rule 40).
                        None,
                        (deadline, limit),
                    )
                    .await?;
                // In its place before the next await, so that it is not lost there.
                let staged = lease.object.insert(StagedObject {
                    object: NodeObject::Component {
                        descriptor: specification.descriptor.clone(),
                        role: specification.role,
                        object: HeldObject::New(object, later_index),
                    },
                    update,
                    initialized: false,
                    settings: Some(Settings {
                        specification: specification.clone(),
                        place,
                    }),
                    no_place,
                    had: None,
                });
                tokio::time::timeout_at(deadline, staged.object.initialize())
                    .await
                    .map_err(|_| identity.interrupted("initialization timeout"))?
                    .map_err(|source| component_error(&node, "initialize", source))?;
                check_descriptor(&staged.object, &node).map_err(|error| {
                    super::super::addition::validation_failure(node.descriptor.id(), error)
                })?;
                staged.initialized = true;
                Ok(())
            }
            .boxed()
        })
    }

    /// Launches the `dispose` of the object in the place.
    fn launch_discard(
        &mut self,
        graph: &Graph,
        index: usize,
        reason: DisposeReason,
    ) -> GraphResult<AbortHandle> {
        let slot = &graph.components[index];
        let node = graph.nodes[index].clone();
        let limit = graph.cleanup_timeout;
        let reason = if slot.staged.is_unfinished() {
            DisposeReason::InitializationFailure
        } else {
            reason
        };
        let mut lease = StagedLease::take(slot)?;
        #[cfg(feature = "test-support")]
        {
            let replaced = lease
                .object
                .as_ref()
                .is_some_and(|staged| staged.settings.is_none());
            note_staged(graph, index, StagedOperation::Discard { replaced });
        }
        self.launch_staged(graph, index, Operation::Discard, move |_| {
            async move {
                let Some(staged) = lease.object.as_mut() else {
                    return Ok(());
                };
                log::debug!("A staged object is disposed: {reason:?}");
                // The data is the one of the component, and the active object has it.
                tokio::time::timeout(limit, staged.object.dispose(Data::Keep))
                    .await
                    .map_err(|_| GraphError::StopTimeout {
                        component: node.descriptor.id().clone(),
                    })?
                    .map_err(|source| component_error(&node, "dispose", source))?;
                if let Some(gone) = lease.object.take() {
                    destroys(node.descriptor.id(), gone);
                }
                Ok(())
            }
            .boxed()
        })
    }

    fn launch_staged(
        &mut self,
        graph: &Graph,
        index: usize,
        operation: Operation,
        work: impl FnOnce(super::super::execution::Identity) -> BoxFuture<'static, GraphResult<()>>,
    ) -> GraphResult<AbortHandle> {
        let slot = &graph.components[index];
        let generation = slot.generation();
        let of_object = match operation {
            Operation::Stage => slot.next_generation(),
            _ => generation,
        };
        let scope = self.scope(graph, index, of_object, operation)?;
        let observed = graph.observed();
        // Nobody builds an object for a component that has left.
        let node = observed.components.get(&slot.id);
        // It has no epoch of its own: that would be a publication.
        let epoch = node.ok_or(GraphError::StaleGeneration)?.operation;
        let identity = super::super::execution::Identity {
            slot: slot.clone(),
            place: Place::Staged,
            epoch,
            phase: operation.phase(),
            action: operation.action(),
        };
        let work = work(identity.clone());
        let (abort, registration) = AbortHandle::new_pair();
        let ended = move |result| Completion {
            index,
            generation,
            epoch,
            operation,
            result,
        };
        let nodes = &graph.tasks.nodes;
        let joined = nodes.spawn(identity.clone(), abort.clone(), async move {
            let run = async {
                let run = scope.run(work, registration).await;
                run.unwrap_or(Err(GraphError::Cancelled))
            };
            ended(Ok(identity.run(run).await))
        })?;
        self.futures.push(
            async move { joined.await.unwrap_or_else(|error| ended(Ok(Err(error)))) }.boxed(),
        );
        Ok(abort)
    }
}

#[cfg(feature = "test-support")]
use crate::test_support::reconciliation::ComponentOperation as StagedOperation;

#[cfg(feature = "test-support")]
fn note_staged(graph: &Graph, index: usize, operation: StagedOperation) {
    crate::test_support::reconciliation::note(&graph.execution_scope, || {
        crate::test_support::reconciliation::Step::Launched {
            component: graph.components[index].id.clone(),
            operation,
        }
    });
}

/// The object in the place was not disposed, so it stays there and `next` cannot begin.
fn not_disposed(
    slot: &InstanceSlot,
    error: GraphError,
    built: Option<Arc<GraphError>>,
    reply: Option<Reply>,
    next: Option<Next>,
) {
    let error = Arc::new(match built {
        Some(built) => GraphError::Cleanup {
            primary: Some(Box::new(reported(&built))),
            errors: vec![error],
        },
        None => error,
    });
    answer(reply, &slot.id, Err(reported(&error)));
    if let Some(next) = next {
        refuse(slot, next, &error);
    }
}
