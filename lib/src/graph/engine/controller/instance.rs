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
use drasi_contracts::sync::MutexExt;

pub(in crate::graph::engine) struct InstanceSlot {
    pub(in crate::graph::engine) id: ComponentId,
    pub(in crate::graph::engine) generation: ComponentGeneration,
    /// The constructed instance's declared description, captured when the
    /// instance is installed so edge checks never contend with its lease.
    pub(super) description: Mutex<Option<drasi_contracts::InstanceDeclaration>>,
    pub(super) value: Mutex<Option<Instance>>,
    pub(super) configuration: Mutex<super::super::CapturedComponentConfiguration>,
    pub(super) metadata_changes: super::super::registry::MetadataChanges,
    pub(super) construction_reservation: Mutex<Option<OperationEpoch>>,
    pub(super) query_api: Mutex<Option<Arc<crate::graph::QueryApi>>>,
    pub(super) source_schema_reader:
        Mutex<(bool, Option<Arc<dyn crate::graph::SourceSchemaReader>>)>,
    pub(super) output_readers: Mutex<crate::graph::OutputReaders>,
    pub(super) recovery: Mutex<crate::graph::ComponentRecovery>,
    pub(super) uses_replay_progress: std::sync::atomic::AtomicBool,
    pub(super) uses_volatile_input_progress: std::sync::atomic::AtomicBool,
    pub(super) damaged: Mutex<Option<Arc<GraphError>>>,
    pub(super) handler: Mutex<Option<Arc<dyn crate::graph::ControlHandler>>>,
    pub(super) observers: Mutex<Option<Arc<dyn crate::graph::ObserverDelivery>>>,
    pub(super) requires_readiness: std::sync::atomic::AtomicBool,
    pub(in crate::graph::engine) processing_ready: std::sync::atomic::AtomicBool,
    pub(super) delivery: Arc<super::super::reaction_delivery::ReactionDeliveryStatus>,
    /// The live object's assessor, taken when the slot last got it back.
    pub(super) assessor: Mutex<Option<Arc<dyn crate::graph::LiveAssessor>>>,
}

pub(super) struct Instance {
    pub(super) component: NodeObject,
    pub(super) sequences: BTreeMap<PortId, u64>,
    /// The incarnation the graph assigned each output port of this object.
    pub(super) incarnations: BTreeMap<PortId, u64>,
    pub(super) inputs: Vec<Incoming>,
    pub(super) reaction_batch: Option<Box<super::super::reaction_batching::ReactionBatchState>>,
    pub(super) input_progress: Option<Box<super::super::input_progress::InputProgress>>,
    pub(super) outputs: Vec<Outgoing>,
    pub(super) bootstrap: crate::graph::BootstrapPorts,
    pub(super) attempted: bool,
    pub(super) initialization_attempted: bool,
    pub(super) initialized: bool,
    pub(super) disposal_started: bool,
    pub(super) disposed: bool,
    pub(super) dispose_attempts: u32,
    pub(super) retirement: Option<Retirement>,
    pub(super) processing_paused: bool,
    pub(super) replacement: bool,
    /// Built again over a recovery domain a verified drain retired: its
    /// first activation reads its input journals from their retained start,
    /// as a new subscriber does, so a store that started empty is not read
    /// on from the replaced object's positions.
    pub(super) rejoins_inputs: bool,
    pub(super) pending_update: Option<super::super::ComponentUpdateExecution>,
    pub(super) applied_update: Option<Arc<str>>,
}

impl InstanceSlot {
    pub(in crate::graph::engine) fn delivery(
        &self,
    ) -> &super::super::reaction_delivery::ReactionDeliveryStatus {
        &self.delivery
    }

    /// Ask the live object to assess a change: an idle one directly, a
    /// running one through its assessor (7.3).
    pub(in crate::graph::engine) fn assess_update(
        &self,
        current: &crate::graph::ComponentSpecification,
        proposed: &crate::graph::ComponentSpecification,
    ) -> anyhow::Result<crate::graph::LiveAnswer> {
        if let Ok(value) = self.value.try_lock() {
            if let Some(instance) = value.as_ref() {
                return instance.component.assess_update(current, proposed);
            }
        }
        let assessor = self.assessor.lock_recover().clone();
        match assessor {
            Some(assessor) => assessor.assess(current, proposed),
            None => Ok(crate::graph::LiveAnswer::Unavailable),
        }
    }

    pub(super) fn awaiting_update_confirmation(self: &Arc<Self>) -> bool {
        self.take().is_ok_and(|lease| {
            lease.pending_update.as_ref().is_some_and(|update| {
                update.require_confirmation
                    && lease.applied_update.as_ref() == Some(&update.operation_id)
            })
        })
    }

    // INVARIANT: the builder takes each unstarted component exactly once.
    #[allow(clippy::expect_used)]
    pub(in crate::graph::engine) fn take_unstarted(&self) -> NodeObject {
        let mut value = self.value.lock_recover();
        let instance = value.take().expect("unstarted component");
        assert!(!instance.attempted && instance.inputs.is_empty() && instance.outputs.is_empty());
        instance.component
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
            assessor: Mutex::new(component.live_assessor()),
            delivery: Arc::new(
                super::super::reaction_delivery::ReactionDeliveryStatus::new(
                    id.clone(),
                    generation,
                    metadata_changes.clone(),
                ),
            ),
            id,
            generation,
            description: Mutex::new(component.description()),
            metadata_changes,
            construction_reservation: Mutex::new(None),
            configuration: Mutex::new(super::super::CapturedComponentConfiguration::Unavailable {
                reason: "component metadata has not been captured".into(),
            }),
            query_api: Mutex::new(None),
            source_schema_reader: Mutex::new((false, None)),
            output_readers: Mutex::new(crate::graph::OutputReaders::default()),
            recovery: Mutex::new(crate::graph::ComponentRecovery::default()),
            uses_replay_progress: std::sync::atomic::AtomicBool::new(false),
            uses_volatile_input_progress: std::sync::atomic::AtomicBool::new(false),
            damaged: Mutex::new(None),
            handler: Mutex::new(None),
            observers: Mutex::new(None),
            requires_readiness: std::sync::atomic::AtomicBool::new(false),
            processing_ready: std::sync::atomic::AtomicBool::new(true),
            value: Mutex::new(Some(Instance {
                component,
                sequences: BTreeMap::new(),
                incarnations: BTreeMap::new(),
                inputs: Vec::new(),
                reaction_batch: None,
                input_progress: None,
                outputs: Vec::new(),
                bootstrap: Default::default(),
                attempted: false,
                initialization_attempted: false,
                initialized: false,
                disposal_started: false,
                disposed: false,
                dispose_attempts: 0,
                retirement: None,
                processing_paused: false,
                replacement: false,
                rejoins_inputs: false,
                pending_update: None,
                applied_update: None,
            })),
        });
        let identity = super::super::execution::Identity {
            slot: slot.clone(),
            epoch: OperationEpoch(0),
            phase: FailurePhase::Creation,
            action: "capture component metadata",
        };
        // Callers validate registrations before declaring a slot; a component
        // whose registration changed since then damages its generation, so the
        // error is reported by every later operation instead of being dropped.
        if let Err(error) = identity.call(|| slot.take()?.refresh_configuration()) {
            if matches!(
                error.underlying(),
                GraphError::Component {
                    operation: "register output readers",
                    ..
                }
            ) {
                slot.quarantine(error);
            }
        }
        slot
    }

    pub(in crate::graph::engine) fn configuration(
        &self,
    ) -> super::super::CapturedComponentConfiguration {
        match self
            .configuration
            .lock_checked("component configuration publication")
        {
            Ok(configuration) => configuration.clone(),
            Err(poisoned) => super::super::CapturedComponentConfiguration::Unavailable {
                reason: format!("{poisoned} for {}", self.id),
            },
        }
    }

    pub(in crate::graph::engine) fn recovery_contract(
        &self,
    ) -> GraphResult<crate::graph::ComponentRecovery> {
        Ok(self.recovery.lock_checked("recovery contract")?.clone())
    }

    pub(in crate::graph::engine) fn has_volatile_input_progress(&self) -> bool {
        self.uses_volatile_input_progress
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(in crate::graph::engine) fn query_api(
        &self,
    ) -> Option<std::sync::Weak<crate::graph::QueryApi>> {
        self.query_api.lock_recover().as_ref().map(Arc::downgrade)
    }

    /// The constructed instance's declaration (its claims and relational
    /// facts); `None` before construction.
    pub(in crate::graph::engine) fn declaration(
        &self,
    ) -> GraphResult<Option<drasi_contracts::InstanceDeclaration>> {
        Ok(self
            .description
            .lock_checked("instance description")?
            .clone())
    }

    /// The constructed instance's relational facts; `None` before
    /// construction.
    pub(in crate::graph::engine) fn description(
        &self,
    ) -> GraphResult<Option<drasi_contracts::ComponentDescription>> {
        Ok(self
            .description
            .lock_checked("instance description")?
            .as_ref()
            .map(|declaration| declaration.relations.clone()))
    }

    pub(super) fn set_description(&self, description: drasi_contracts::InstanceDeclaration) {
        *self.description.lock_recover() = Some(description);
    }

    pub(in crate::graph::engine) fn is_constructed(self: &Arc<Self>) -> GraphResult<bool> {
        Ok(!matches!(
            self.take()?.component,
            NodeObject::Deferred { .. } | NodeObject::Unresolved(_)
        ))
    }

    pub(in crate::graph::engine) fn source_schema_reader(
        &self,
    ) -> Option<std::sync::Weak<dyn crate::graph::SourceSchemaReader>> {
        self.source_schema_admission().2
    }

    pub(in crate::graph::engine) fn source_schema_admission(
        &self,
    ) -> (
        Option<OperationEpoch>,
        bool,
        Option<std::sync::Weak<dyn crate::graph::SourceSchemaReader>>,
    ) {
        let capture = self.source_schema_reader.lock_recover();
        (
            *self.construction_reservation.lock_recover(),
            capture.0,
            capture.1.as_ref().map(Arc::downgrade),
        )
    }

    /// Weak publication of this generation's registered output providers.
    pub(in crate::graph::engine) fn output_readers(
        &self,
    ) -> Option<crate::graph::WeakOutputReaders> {
        let readers = self.output_readers.lock_recover();
        (!readers.is_empty()).then(|| readers.downgrade())
    }

    pub(in crate::graph::engine) fn quarantine(&self, error: GraphError) -> Arc<GraphError> {
        let mut damaged = self.damaged.lock_recover();
        damaged.get_or_insert_with(|| Arc::new(error)).clone()
    }

    /// Releases (on a requested stop) or reclaims (on start or a withdrawn
    /// stop) this component's observer-only deliveries.
    pub(super) fn set_observers_released(&self, released: bool) {
        let observers = self.observers.lock_recover().clone();
        if let Some(observers) = observers {
            if released {
                observers.release_observers();
            } else {
                observers.reclaim_observers();
            }
        }
    }

    /// Whether this component waits on an observer that is not reading
    /// ([`crate::graph::ObserverDelivery::stalled`]).
    pub(super) fn observers_stalled(&self) -> bool {
        self.observers
            .lock_recover()
            .as_ref()
            .is_some_and(|observers| observers.stalled())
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
    pub(super) fn refresh_recovery(&self) -> GraphResult<crate::graph::ComponentRecovery> {
        let contract = self.component.recovery_contract();
        *self.slot.recovery.lock_checked("recovery contract")? = contract.clone();
        self.slot.uses_replay_progress.store(
            contract.replay_progress.is_some(),
            std::sync::atomic::Ordering::Release,
        );
        self.slot.uses_volatile_input_progress.store(
            contract.volatile_input_progress.is_some(),
            std::sync::atomic::Ordering::Release,
        );
        Ok(contract)
    }

    pub(super) fn refresh_configuration(&self) -> GraphResult<()> {
        let _changed = MetadataChange(&self.slot);
        self.refresh_recovery()?;
        *self.slot.query_api.lock_recover() = self.component.query_api();
        *self.slot.source_schema_reader.lock_recover() = (
            self.component.is_constructed(),
            self.component.source_schema_reader(),
        );
        let mut readers = self.component.output_readers();
        let descriptor = self.component.descriptor();
        if let Some(description) = self
            .component
            .description()
            .map(|declared| declared.relations)
        {
            for output in descriptor.ports().iter().filter(|p| {
                p.direction() == super::super::PortDirection::Output
                    && p.kind() == super::super::PortKind::Data
            }) {
                if !descriptor.state_port_for(output.id()).is_some_and(|state| {
                    description.bootstrap_output(state.id()).completion
                        == drasi_contracts::BootstrapCompletionKind::Relayed
                }) {
                    continue;
                }
                let mut inputs = descriptor.ports().iter().filter(|p| {
                    p.direction() == super::super::PortDirection::Input
                        && p.kind() == super::super::PortKind::Bootstrap
                        && p.schema() == output.schema()
                        && description
                            .bootstrap_input(p.id())
                            .is_some_and(|input| input.source_relay)
                });
                if let (Some(input), None) = (inputs.next(), inputs.next()) {
                    readers = readers.with_provider_input(output.id().clone(), input.id().clone());
                }
            }
        }
        let readers_valid = readers.validate(descriptor);
        *self.slot.output_readers.lock_recover() = if readers_valid.is_ok() {
            readers
        } else {
            crate::graph::OutputReaders::default()
        };
        let captured =
            self.component
                .capture_configuration()
                .map_err(|source| GraphError::Component {
                    component: self.slot.id.clone(),
                    operation: "capture component configuration",
                    source,
                })?;
        self.refresh_control();
        // A poisoned publication stays poisoned and keeps reading as
        // unavailable.
        *self.slot.configuration.lock_recover() = captured;
        readers_valid.map_err(|source| GraphError::Component {
            component: self.slot.id.clone(),
            operation: "register output readers",
            source: source.into(),
        })
    }

    pub(super) fn refresh_control(&self) {
        *self.slot.handler.lock_recover() = self.component.control_handler();
        let observers = self.component.observer_delivery();
        if let Some(observers) = &observers {
            let changes = self.slot.metadata_changes.clone();
            observers.bind_wake(Arc::new(move || changes.notify()));
        }
        *self.slot.observers.lock_recover() = observers;
        self.slot.requires_readiness.store(
            self.component.requires_readiness_confirmation(),
            std::sync::atomic::Ordering::Release,
        );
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
            self.slot.query_api.lock_recover().take();
            {
                let _changed = MetadataChange(&self.slot);
                let mut capture = self.slot.source_schema_reader.lock_recover();
                capture.0 = false;
                capture.1.take();
            }
            *self.slot.output_readers.lock_recover() = crate::graph::OutputReaders::default();
        }
        *self.slot.assessor.lock_recover() = self
            .value
            .as_ref()
            .and_then(|instance| instance.component.live_assessor());
        let mut slot = self.slot.value.lock_recover();
        *slot = self.value.take();
    }
}
