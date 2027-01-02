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

//! Component instance slots and the exclusive lease that lifecycle operations take on them.

use super::*;
use crate::graph::{ComponentUpdateExecution, ResourceId};
use drasi_contracts::sync::MutexExt;

pub(in crate::graph::engine) struct InstanceSlot {
    pub(in crate::graph::engine) id: ComponentId,
    /// The number of the active object. It gets another one with each new object.
    generation: std::sync::atomic::AtomicU64,
    /// The number of the first object that this component had.
    first: ComponentGeneration,
    /// The active object, or what the graph builds it from.
    pub(super) value: Mutex<Option<Instance>>,
    /// The object that is built beside the active one (rule 35).
    pub(super) staged: StagedPlace,
    /// The update whose object did not take the place of the active one yet.
    pub(super) switching: Mutex<Option<(Arc<str>, ComponentGeneration)>>,
    /// What the two objects were built with, which the accepted settings do not say while
    /// they are not the ones of the active object.
    built_with: Mutex<BuiltWith>,
    /// The two objects have changed places in the operation that goes on, and why the new
    /// one did not get the store and the data. The completion of the operation takes it.
    pub(super) exchanged: Mutex<Option<Exchanged>>,
    pub(super) metadata_changes: super::super::registry::MetadataChanges,
    /// Whether the captured configuration is of an object that is built.
    built: std::sync::atomic::AtomicBool,
    /// Whether the component can have data outside the graph: a creation of it has succeeded
    /// (`saved` in `spec/component_state.qnt`), or an earlier program can have built it.
    can_have_data: std::sync::atomic::AtomicBool,
    pub(super) damaged: Mutex<Option<Arc<GraphError>>>,
    /// The next hook `stop` is told `Abort`: the start, the work or an update has failed
    /// (`stopMode` in `spec/component_state.qnt`), or [`Self::stops_at_once`].
    pub(super) stop_aborts: std::sync::atomic::AtomicBool,
    /// The update that the object refused, with the failure that this is for the component. The
    /// object is not used again (U4).
    refused_update: Mutex<Option<(Arc<str>, ComponentFailure)>>,
    /// The update that the object took while it worked, when nobody can take the lease.
    pub(super) taken_update: Mutex<Option<Arc<str>>>,
    /// The update that the active object has still to get in place. The graph has its settings
    /// already, and the store can have ended it: a removal does that, and the component can stay
    /// after all.
    owed_update: Mutex<Option<ComponentUpdateExecution>>,
    /// The last update that the store has as complete. It is a fact of the component and not of
    /// an object, so it stays when there is another one.
    confirmed_update: Mutex<Option<Arc<str>>>,
    pub(in crate::graph::engine) processing_ready: std::sync::atomic::AtomicBool,
}

/// The resources of the two objects of a component.
#[derive(Default)]
struct BuiltWith {
    /// Of the active object. None while the accepted settings are its own.
    active: Option<BTreeSet<ResourceId>>,
    /// Of the last object that got the second place.
    staged: BTreeSet<ResourceId>,
}

/// What an exchange of the two objects of a component came to.
pub(super) struct Exchanged {
    /// The update whose settings the new object has, and the number of that object.
    pub(super) update: Arc<str>,
    pub(super) generation: ComponentGeneration,
    pub(super) not_placed: Option<GraphError>,
}

/// What a staged object gets at the exchange. It stays with the object, so a second try has
/// the same result as a first one.
#[derive(Clone)]
pub(super) struct Settings {
    /// The settings that it was built with, which name its store.
    pub(super) specification: Arc<super::super::ComponentSpecification>,
    /// Its place in the data flow, when that is not the one of the object before it.
    pub(super) place: Option<Arc<NewPlace>>,
}

/// An object that came by an exchange, and does not have the store and the data of the
/// component yet.
#[derive(Clone)]
pub(super) struct Unplaced {
    /// Whether it goes on with the data (G6).
    pub(super) keeps_data: bool,
    pub(super) settings: Settings,
}

pub(super) struct Instance {
    pub(super) component: NodeObject,
    pub(super) attempted: bool,
    pub(super) initialization_attempted: bool,
    pub(super) initialized: bool,
    pub(super) disposal_started: bool,
    pub(super) disposed: bool,
    pub(super) retirement: Option<Retirement>,
    pub(super) processing_paused: bool,
    /// Who asked for the start whose work begins next.
    pub(super) started_by: StartedBy,
    /// The failure of the work that came back only with the stop. The completion of the
    /// stop puts it on record.
    pub(super) late_failure: Option<GraphError>,
    pub(super) pending_update: Option<super::super::ComponentUpdateExecution>,
    pub(super) applied_update: Option<Arc<str>>,
    pub(super) unplaced: Option<Unplaced>,
    /// The object before this one, by which the runner knows the data that it keeps for
    /// the next object.
    pub(super) kept: Option<drasi_graph_runner::ObjectNumber>,
}

impl Instance {
    /// Whether the data of the component is still to be emptied for this object.
    pub(super) fn is_to_begin_again(&self) -> bool {
        self.unplaced.as_ref().is_some_and(|it| !it.keeps_data)
    }

    /// Whether nothing is left to do for this update: the object has the settings, or there is
    /// none and the next one is built with them.
    fn has_got(&self, update: &str) -> bool {
        let has_object = self.initialized && !self.disposed;
        !has_object || self.applied_update.as_deref() == Some(update)
    }

    pub(super) fn new(component: NodeObject) -> Self {
        Self {
            component,
            attempted: false,
            initialization_attempted: false,
            initialized: false,
            disposal_started: false,
            disposed: false,
            retirement: None,
            processing_paused: false,
            started_by: StartedBy::Person,
            late_failure: None,
            pending_update: None,
            applied_update: None,
            unplaced: None,
            kept: None,
        }
    }
}

/// Runs the destructor of an object, which is code of the component: a panic of it stays
/// here (T3).
pub(super) fn destroys<T>(id: &ComponentId, object: T) {
    let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(object)));
    if let Err(payload) = dropped {
        let message = crate::graph::bounded_panic_message(payload);
        log::error!("The destructor of component {id} panicked: {message}");
    }
}

impl Drop for InstanceSlot {
    /// The program that ends the graph does not get a panic of an object.
    fn drop(&mut self) {
        let instance = self.value.get_mut().ok().and_then(Option::take);
        let staged = std::mem::take(&mut self.staged);
        destroys(&self.id, instance);
        destroys(&self.id, staged);
    }
}

impl InstanceSlot {
    pub(in crate::graph::engine) fn generation(&self) -> ComponentGeneration {
        ComponentGeneration(self.generation.load(std::sync::atomic::Ordering::Acquire))
    }

    /// The component has another object: every fence that exists treats the one before it
    /// as replaced, and none of its facts pass over.
    pub(super) fn has_another_object(&self, generation: ComponentGeneration) {
        use std::sync::atomic::Ordering::Release;
        self.generation.store(generation.0, Release);
        *self.damaged.lock_recover() = None;
        self.stop_aborts.store(false, Release);
        self.processing_ready.store(true, Release);
        *self.refused_update.lock_recover() = None;
        *self.taken_update.lock_recover() = None;
        *self.owed_update.lock_recover() = None;
        let _changed = MetadataChange(self);
    }

    /// The change that stops the component says that this is at once (P5), and the component has
    /// no work yet.
    pub(super) fn stops_at_once(&self) {
        self.stop_aborts
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// The graph has the settings of this update from now on. When it gives the update again, the
    /// store does not wait for it any more.
    pub(super) fn owes(&self, update: &ComponentUpdateExecution) {
        *self.owed_update.lock_recover() = Some(ComponentUpdateExecution {
            require_confirmation: false,
            ..update.clone()
        });
    }

    pub(super) fn owed_update(&self) -> Option<ComponentUpdateExecution> {
        self.owed_update.lock_recover().clone()
    }

    /// The object has got the settings of this update or has refused them, or another object gets
    /// them.
    pub(super) fn owes_no_more(&self, update: &str) {
        let mut owed = self.owed_update.lock_recover();
        owed.take_if(|it| &*it.operation_id == update);
    }

    /// The component is to get an object with the settings of this update, or of none.
    pub(super) fn switches_to(&self, update: Option<(Arc<str>, ComponentGeneration)>) {
        match &update {
            Some((update, _)) => self.owes_no_more(update),
            None => self.built_with.lock_recover().active = None,
        }
        *self.switching.lock_recover() = update;
    }

    /// The active object goes on while the accepted settings are other ones. These are the
    /// resources of the settings before them, which are its own if no switch is under way.
    pub(super) fn goes_on_with(&self, resources: BTreeSet<ResourceId>) {
        let mut built_with = self.built_with.lock_recover();
        built_with.active.get_or_insert(resources);
    }

    /// An object is built in the second place with these resources.
    pub(super) fn stages_with(&self, resources: BTreeSet<ResourceId>) {
        self.built_with.lock_recover().staged = resources;
    }

    /// The staged object is the active one now.
    pub(super) fn exchanges_resources(&self) {
        let mut built_with = self.built_with.lock_recover();
        let new = std::mem::take(&mut built_with.staged);
        built_with.staged = built_with.active.replace(new).unwrap_or_default();
    }

    /// The resources of the active object, while the accepted settings are not its own.
    pub(super) fn active_resources(&self) -> Option<BTreeSet<ResourceId>> {
        self.built_with.lock_recover().active.clone()
    }

    /// The resources of the object in the second place, if there is one.
    pub(super) fn staged_resources(&self) -> Option<BTreeSet<ResourceId>> {
        let is_taken = self.staged.is_taken();
        is_taken.then(|| self.built_with.lock_recover().staged.clone())
    }

    /// Whether the object in the second place, if there is one, has one of `resources`.
    pub(super) fn stages_one_of(&self, resources: &BTreeSet<ResourceId>) -> bool {
        self.staged.is_taken() && !self.built_with.lock_recover().staged.is_disjoint(resources)
    }

    /// Whether the object for this update did not take the place of the active one yet.
    pub(super) fn is_switching_to(&self, update: &str) -> bool {
        let switching = self.switching.lock_recover();
        switching.as_ref().is_some_and(|(to, _)| &**to == update)
    }

    /// The number of the object that is built beside the active one.
    pub(super) fn next_generation(&self) -> ComponentGeneration {
        let switching = self.switching.lock_recover();
        let next = switching.as_ref().map(|(_, generation)| *generation);
        next.unwrap_or_else(|| self.generation())
    }

    pub(super) fn is_switching(&self) -> bool {
        self.switching.lock_recover().is_some()
    }

    /// The object did not take the settings of this update, so the update has ended (U4). A stop
    /// can cut the end of the work before `failure` is on record.
    pub(super) fn refuses(&self, update: Arc<str>, failure: ComponentFailure) {
        self.owes_no_more(&update);
        *self.refused_update.lock_recover() = Some((update, failure));
    }

    /// Whether this is the update that the object refused. The failure on record does not say
    /// it: a `stop` that failed after the refusal takes its place there.
    pub(super) fn has_refused(&self, update: &str) -> bool {
        let refused = self.refused_update.lock_recover();
        refused.as_ref().is_some_and(|(it, _)| &**it == update)
    }

    /// The failure of the component when its object has refused an update, whichever it was.
    pub(super) fn refusal(&self) -> Option<ComponentFailure> {
        let refused = self.refused_update.lock_recover();
        refused.as_ref().map(|(_, failure)| failure.clone())
    }

    /// The object took the settings of this update while it worked.
    pub(super) fn takes(&self, update: Arc<str>) {
        self.owes_no_more(&update);
        *self.taken_update.lock_recover() = Some(update);
    }

    pub(super) fn has_taken(&self, update: &str) -> bool {
        self.taken_update.lock_recover().as_deref() == Some(update)
    }

    /// The store has this update as complete, so the object does not wait for that any more. One
    /// that an operation has hears of it when the operation gives it back.
    ///
    /// Returns whether the object was paused until now.
    pub(super) fn confirms(self: &Arc<Self>, update: &str) -> bool {
        self.owes_no_more(update);
        *self.confirmed_update.lock_recover() = Some(update.into());
        let Ok(lease) = self.take() else {
            return false;
        };
        let waits = lease.pending_update.as_ref();
        if waits.is_none_or(|it| &*it.operation_id != update) {
            return false;
        }
        if !lease.has_got(update) {
            log::error!(
                "{} did not get an update that the store has as complete",
                self.id
            );
            return false;
        }
        lease.attempted && lease.processing_paused
    }

    /// The object does not wait for an update that the store has as complete.
    fn forgets_what_is_confirmed(&self, instance: &mut Instance) {
        let confirmed = self.confirmed_update.lock_recover();
        let waits = instance.pending_update.as_ref().map(|it| &it.operation_id);
        let is_confirmed = waits.is_some() && waits == confirmed.as_ref();
        if is_confirmed && waits.is_some_and(|update| instance.has_got(update)) {
            instance.pending_update = None;
        }
    }

    /// Whether the object is still to get the settings of an accepted update, or gets them
    /// now.
    pub(super) fn is_to_take_an_update(self: &Arc<Self>) -> bool {
        self.take().is_ok_and(|lease| {
            let update = lease.pending_update.as_ref();
            lease.initialized
                && update.is_some_and(|update| {
                    lease.applied_update.as_ref() != Some(&update.operation_id)
                })
        })
    }

    /// Whether a handle with `generation` names this component. It does with each object that
    /// the component has or had: a request is for the component (`requestStart` and
    /// `requestStop` in `spec/component_state.qnt`). One of an earlier component, which was
    /// removed, does not.
    pub(super) fn is_named_by(&self, generation: ComponentGeneration) -> bool {
        self.first <= generation
    }

    pub(super) fn awaiting_update_confirmation(self: &Arc<Self>) -> bool {
        self.take().is_ok_and(|lease| {
            lease.pending_update.as_ref().is_some_and(|update| {
                update.require_confirmation
                    && lease.applied_update.as_ref() == Some(&update.operation_id)
            })
        })
    }

    pub(in crate::graph::engine) fn new(
        component: NodeObject,
        generation: ComponentGeneration,
        metadata_changes: super::super::registry::MetadataChanges,
    ) -> Arc<Self> {
        let id = component.descriptor().id().clone();
        Self::declared(id, component, generation, metadata_changes)
    }

    pub(in crate::graph::engine) fn declared(
        id: ComponentId,
        component: NodeObject,
        generation: ComponentGeneration,
        metadata_changes: super::super::registry::MetadataChanges,
    ) -> Arc<Self> {
        let slot = Arc::new(Self {
            id,
            generation: std::sync::atomic::AtomicU64::new(generation.0),
            first: generation,
            staged: StagedPlace::default(),
            switching: Mutex::new(None),
            built_with: Mutex::default(),
            exchanged: Mutex::new(None),
            metadata_changes,
            built: std::sync::atomic::AtomicBool::new(false),
            can_have_data: std::sync::atomic::AtomicBool::new(false),
            damaged: Mutex::new(None),
            stop_aborts: std::sync::atomic::AtomicBool::new(false),
            refused_update: Mutex::new(None),
            taken_update: Mutex::new(None),
            owed_update: Mutex::new(None),
            confirmed_update: Mutex::new(None),
            processing_ready: std::sync::atomic::AtomicBool::new(true),
            value: Mutex::new(Some(Instance::new(component))),
        });
        if let Ok(lease) = slot.take() {
            lease.publish_built();
        }
        slot
    }

    pub(super) fn has_data_from_before(&self) {
        use std::sync::atomic::Ordering::Release;
        self.can_have_data.store(true, Release);
    }

    /// Whether data of the component can be left when it goes with `last`, its last object or
    /// what is there without one.
    pub(super) fn leaves_data(&self, last: &Instance) -> bool {
        use crate::graph::StateIntent::Erase;
        let told = last.retirement.filter(|it| it.intent == Erase);
        let is_erased = last.disposed && told.is_some();
        !is_erased
            && self
                .can_have_data
                .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether the component has an object.
    pub(in crate::graph::engine) fn is_constructed(&self) -> bool {
        self.built.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(in crate::graph::engine) fn quarantine(&self, error: GraphError) -> Arc<GraphError> {
        let mut damaged = self.damaged.lock_recover();
        damaged.get_or_insert_with(|| Arc::new(error)).clone()
    }

    pub(in crate::graph::engine) fn damage(&self) -> Option<Arc<GraphError>> {
        self.damaged.lock_recover().clone()
    }

    pub(in crate::graph::engine) fn preserve_failure(&self, error: GraphError) -> GraphError {
        if let Some(cause) = self.damage() {
            let retained = |error: &GraphError| matches!(error, GraphError::Reported { cause: current } if Arc::ptr_eq(current, &cause));
            if retained(&error)
                || matches!(&error, GraphError::Cleanup { primary: Some(primary), .. } if retained(primary))
            {
                error
            } else {
                GraphError::Cleanup {
                    primary: Some(Box::new(GraphError::Reported { cause })),
                    errors: vec![error],
                }
            }
        } else if error.damages_generation() {
            GraphError::Reported {
                cause: self.quarantine(error),
            }
        } else {
            error
        }
    }

    pub(super) fn take(self: &Arc<Self>) -> GraphResult<InstanceLease> {
        let value = self
            .value
            .lock_checked("component instance ownership")?
            .take()
            .ok_or(GraphError::OperationInProgress)?;
        Ok(InstanceLease {
            slot: self.clone(),
            value: Some(value),
        })
    }
}

pub(super) struct InstanceLease {
    pub(super) slot: Arc<InstanceSlot>,
    pub(super) value: Option<Instance>,
}

pub(super) struct MetadataChange<'a>(pub(super) &'a InstanceSlot);

impl Drop for MetadataChange<'_> {
    fn drop(&mut self) {
        self.0
            .metadata_changes
            .lock_recover()
            .insert(self.0.id.clone());
        self.0.metadata_changes.notify();
    }
}

impl InstanceLease {
    pub(super) fn publish_built(&self) {
        let _changed = MetadataChange(&self.slot);
        let is_built = self.component.is_constructed();
        if is_built && self.initialized {
            self.slot.has_data_from_before();
        }
        let order = std::sync::atomic::Ordering::Release;
        self.slot.built.store(is_built, order);
    }
}

impl Deref for InstanceLease {
    type Target = Instance;

    // INVARIANT: an active instance lease owns its value
    #[allow(clippy::expect_used)]
    fn deref(&self) -> &Self::Target {
        self.value
            .as_ref()
            .expect("an active instance lease owns its value")
    }
}

impl DerefMut for InstanceLease {
    // INVARIANT: an active instance lease owns its value
    #[allow(clippy::expect_used)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.value
            .as_mut()
            .expect("an active instance lease owns its value")
    }
}

impl Drop for InstanceLease {
    fn drop(&mut self) {
        if self.value.is_none() {
            let _changed = MetadataChange(&self.slot);
            self.slot
                .built
                .store(false, std::sync::atomic::Ordering::Release);
        }
        // Who confirms an update says so before it looks here, so this look does not miss it.
        let mut slot = self.slot.value.lock_recover();
        if let Some(instance) = &mut self.value {
            self.slot.forgets_what_is_confirmed(instance);
        }
        *slot = self.value.take();
    }
}
