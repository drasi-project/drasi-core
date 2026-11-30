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

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ops::{Deref, DerefMut},
    sync::{Arc, Mutex},
    task::Poll,
};

use chrono::Utc;
use futures::{
    future::{AbortHandle, AbortRegistration, Abortable, Aborted, BoxFuture},
    stream::FuturesUnordered,
    FutureExt, StreamExt,
};
use tokio::sync::{mpsc, oneshot, watch};
use tracing::Instrument;

#[path = "reconcile.rs"]
pub(super) mod reconcile;

use super::specification::{ConstructionContext, ResourceOwnership};
use super::{
    cancelled, check_descriptor, component_error, run_node, topology, Component, ComputationGraph,
    EdgeSnapshot, GraphControl, GraphError, GraphResult, GraphSnapshot, GraphState, Incoming,
    NodeSnapshot, Outgoing, PipeGuard,
};
use crate::computation::v1::{
    ActivationCoupling, BindingState, ComponentFailure, ComponentGeneration, ComponentHealth,
    ComponentId, ComponentLifecycle, ComponentName, CreationOutcome, DataAvailability,
    DeploymentReport, FailureDisposition, FailurePhase, GraphRevision, GraphSelection,
    HealthObservation, LifecyclePolicy, ObservedComponent, ObservedGraph, ObservedRelationship,
    ObservedResource, OperationEpoch, OperationSummary, PortId, RealizationState,
    ResourceRealization, StartOutcome, StartReport, StopOutcome, StopReport,
};

pub(super) struct InstanceSlot {
    pub(super) id: ComponentId,
    pub(super) generation: ComponentGeneration,
    /// The constructed instance's declared description, captured when the
    /// instance is installed so edge checks never contend with its lease.
    description: Mutex<Option<drasi_contracts::ComponentDescription>>,
    value: Mutex<Option<Instance>>,
    configuration: Mutex<super::CapturedComponentConfiguration>,
    metadata_changes: super::registry::MetadataChanges,
    construction_reservation: Mutex<Option<OperationEpoch>>,
    query_api: Mutex<Option<Arc<crate::computation::v1::QueryApi>>>,
    source_schema_reader: Mutex<(
        bool,
        Option<Arc<dyn crate::computation::v1::SourceSchemaReader>>,
    )>,
    output_readers: Mutex<crate::computation::v1::OutputReaders>,
    recovery: Mutex<crate::computation::v1::ComponentRecovery>,
    uses_replay_progress: std::sync::atomic::AtomicBool,
    uses_volatile_input_progress: std::sync::atomic::AtomicBool,
    damaged: Mutex<Option<Arc<GraphError>>>,
    handler: Mutex<Option<Arc<dyn crate::computation::v1::ControlHandler>>>,
    observers: Mutex<Option<Arc<dyn crate::computation::v1::ObserverDelivery>>>,
    requires_readiness: std::sync::atomic::AtomicBool,
    pub(super) processing_ready: std::sync::atomic::AtomicBool,
    delivery: Arc<super::sink_delivery::SinkDeliveryStatus>,
}

struct Instance {
    component: Component,
    sequences: BTreeMap<PortId, u64>,
    inputs: Vec<Incoming>,
    sink_batch: Option<Box<super::sink_batching::SinkBatchState>>,
    input_progress: Option<Box<super::input_progress::InputProgress>>,
    outputs: Vec<Outgoing>,
    bootstrap: crate::computation::v1::BootstrapPorts,
    attempted: bool,
    initialization_attempted: bool,
    initialized: bool,
    disposal_started: bool,
    disposed: bool,
    dispose_attempts: u32,
    retirement: Option<Retirement>,
    processing_paused: bool,
    replacement: bool,
    pending_update: Option<super::ComponentUpdateExecution>,
    applied_update: Option<Arc<str>>,
}

impl InstanceSlot {
    pub(super) fn delivery(&self) -> &super::sink_delivery::SinkDeliveryStatus {
        &self.delivery
    }

    /// Ask an idle live object to assess a change. `None` means the object is
    /// busy, unconstructed or defers to its factory planner.
    pub(super) fn assess_update(
        &self,
        current: &crate::computation::v1::ComponentSpecification,
        proposed: &crate::computation::v1::ComponentSpecification,
    ) -> anyhow::Result<Option<crate::computation::v1::Assessment>> {
        let Ok(value) = self.value.try_lock() else {
            return Ok(None);
        };
        match value.as_ref() {
            Some(instance) => instance.component.assess_update(current, proposed),
            None => Ok(None),
        }
    }

    fn awaiting_update_confirmation(self: &Arc<Self>) -> bool {
        self.take().is_ok_and(|lease| {
            lease.pending_update.as_ref().is_some_and(|update| {
                update.require_confirmation
                    && lease.applied_update.as_ref() == Some(&update.operation_id)
            })
        })
    }

    pub(super) fn take_unstarted(&self) -> Component {
        let mut value = self.value.lock().expect("unstarted component ownership");
        let instance = value.take().expect("unstarted component");
        assert!(!instance.attempted && instance.inputs.is_empty() && instance.outputs.is_empty());
        instance.component
    }

    pub(super) fn new(
        component: Component,
        generation: ComponentGeneration,
        metadata_changes: super::registry::MetadataChanges,
    ) -> Arc<Self> {
        let id = component.descriptor().id().clone();
        Self::declared(id, component, generation, metadata_changes)
    }

    pub(super) fn declared(
        id: ComponentId,
        component: Component,
        generation: ComponentGeneration,
        metadata_changes: super::registry::MetadataChanges,
    ) -> Arc<Self> {
        let slot = Arc::new(Self {
            delivery: Arc::new(super::sink_delivery::SinkDeliveryStatus::new(
                id.clone(),
                generation,
                metadata_changes.clone(),
            )),
            id,
            generation,
            description: Mutex::new(component.description()),
            metadata_changes,
            construction_reservation: Mutex::new(None),
            configuration: Mutex::new(super::CapturedComponentConfiguration::Unavailable {
                reason: "component metadata has not been captured".into(),
            }),
            query_api: Mutex::new(None),
            source_schema_reader: Mutex::new((false, None)),
            output_readers: Mutex::new(crate::computation::v1::OutputReaders::default()),
            recovery: Mutex::new(crate::computation::v1::ComponentRecovery::default()),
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
                inputs: Vec::new(),
                sink_batch: None,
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
                pending_update: None,
                applied_update: None,
            })),
        });
        let identity = super::execution::Identity {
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

    pub(super) fn configuration(&self) -> super::CapturedComponentConfiguration {
        match self.configuration.lock() {
            Ok(configuration) => configuration.clone(),
            Err(error) => {
                log::error!(
                    "Component configuration publication is poisoned: {}",
                    self.id
                );
                super::CapturedComponentConfiguration::Unavailable {
                    reason: format!(
                        "configuration publication for {} is poisoned: {error}",
                        self.id
                    ),
                }
            }
        }
    }

    pub(super) fn recovery_contract(
        &self,
    ) -> GraphResult<crate::computation::v1::ComponentRecovery> {
        self.recovery
            .lock()
            .map(|contract| contract.clone())
            .map_err(|error| {
                topology(format!(
                    "recovery contract for {} is poisoned: {error}",
                    self.id
                ))
            })
    }

    pub(super) fn has_volatile_input_progress(&self) -> bool {
        self.uses_volatile_input_progress
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(super) fn query_api(&self) -> Option<std::sync::Weak<crate::computation::v1::QueryApi>> {
        self.query_api
            .lock()
            .unwrap_or_else(|error| {
                log::error!("Query API publication is poisoned: {}", self.id);
                error.into_inner()
            })
            .as_ref()
            .map(Arc::downgrade)
    }

    /// The constructed instance's declared description; `None` before
    /// construction.
    pub(super) fn description(&self) -> GraphResult<Option<drasi_contracts::ComponentDescription>> {
        Ok(self
            .description
            .lock()
            .map_err(|_| topology(format!("instance {} description poisoned", self.id)))?
            .clone())
    }

    fn set_description(&self, description: drasi_contracts::ComponentDescription) {
        *self
            .description
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(description);
    }

    pub(super) fn is_constructed(self: &Arc<Self>) -> GraphResult<bool> {
        Ok(!matches!(
            self.take()?.component,
            Component::Deferred { .. } | Component::Unresolved(_)
        ))
    }

    pub(super) fn source_schema_reader(
        &self,
    ) -> Option<std::sync::Weak<dyn crate::computation::v1::SourceSchemaReader>> {
        self.source_schema_admission().2
    }

    pub(super) fn source_schema_admission(
        &self,
    ) -> (
        Option<OperationEpoch>,
        bool,
        Option<std::sync::Weak<dyn crate::computation::v1::SourceSchemaReader>>,
    ) {
        let capture = self.source_schema_reader.lock().unwrap_or_else(|error| {
            log::error!("Source schema publication is poisoned: {}", self.id);
            error.into_inner()
        });
        (
            *self
                .construction_reservation
                .lock()
                .unwrap_or_else(|error| {
                    log::error!(
                        "Construction reservation publication is poisoned: {}",
                        self.id
                    );
                    error.into_inner()
                }),
            capture.0,
            capture.1.as_ref().map(Arc::downgrade),
        )
    }

    /// Weak publication of this generation's registered output providers.
    pub(super) fn output_readers(&self) -> Option<crate::computation::v1::WeakOutputReaders> {
        let readers = self.output_readers.lock().unwrap_or_else(|error| {
            log::error!("Output reader publication is poisoned: {}", self.id);
            error.into_inner()
        });
        (!readers.is_empty()).then(|| readers.downgrade())
    }

    pub(super) fn quarantine(&self, error: GraphError) -> Arc<GraphError> {
        let mut damaged = self
            .damaged
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        damaged.get_or_insert_with(|| Arc::new(error)).clone()
    }

    /// Releases (on a requested stop) or reclaims (on start or a withdrawn
    /// stop) this component's observer-only deliveries.
    fn set_observers_released(&self, released: bool) {
        let observers = self
            .observers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(observers) = observers {
            if released {
                observers.release_observers();
            } else {
                observers.reclaim_observers();
            }
        }
    }

    pub(super) fn damage(&self) -> Option<Arc<GraphError>> {
        self.damaged
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub(super) fn preserve_failure(&self, error: GraphError) -> GraphError {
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

    fn take(self: &Arc<Self>) -> GraphResult<InstanceLease> {
        let value = self
            .value
            .lock()
            .map_err(|error| topology(format!("instance {} ownership poisoned: {error}", self.id)))?
            .take()
            .ok_or(GraphError::OperationInProgress)?;
        Ok(InstanceLease {
            slot: self.clone(),
            value: Some(value),
        })
    }
}

struct InstanceLease {
    slot: Arc<InstanceSlot>,
    value: Option<Instance>,
}

struct MetadataChange<'a>(&'a InstanceSlot);

impl Drop for MetadataChange<'_> {
    fn drop(&mut self) {
        self.0
            .metadata_changes
            .lock()
            .unwrap_or_else(|error| {
                log::error!(
                    "Component metadata change ownership is poisoned: {}",
                    self.0.id
                );
                error.into_inner()
            })
            .insert(self.0.id.clone());
        self.0.metadata_changes.notify();
    }
}

impl InstanceLease {
    fn refresh_recovery(&self) -> GraphResult<crate::computation::v1::ComponentRecovery> {
        let contract = self.component.recovery_contract();
        *self.slot.recovery.lock().map_err(|error| {
            topology(format!(
                "recovery contract for {} is poisoned: {error}",
                self.slot.id
            ))
        })? = contract.clone();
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

    fn refresh_configuration(&self) -> GraphResult<()> {
        let _changed = MetadataChange(&self.slot);
        self.refresh_recovery()?;
        *self.slot.query_api.lock().unwrap_or_else(|error| {
            log::error!("Query API publication is poisoned: {}", self.slot.id);
            error.into_inner()
        }) = self.component.query_api();
        *self
            .slot
            .source_schema_reader
            .lock()
            .unwrap_or_else(|error| {
                log::error!("Source schema publication is poisoned: {}", self.slot.id);
                error.into_inner()
            }) = (
            self.component.is_constructed(),
            self.component.source_schema_reader(),
        );
        let mut readers = self.component.output_readers();
        let descriptor = self.component.descriptor();
        if let Some(description) = self.component.description() {
            for output in descriptor.ports().iter().filter(|p| {
                p.direction() == super::PortDirection::Output && p.kind() == super::PortKind::Data
            }) {
                if !descriptor.state_port_for(output.id()).is_some_and(|state| {
                    description.bootstrap_output(state.id()).completion
                        == drasi_contracts::BootstrapCompletionKind::Relayed
                }) {
                    continue;
                }
                let mut inputs = descriptor.ports().iter().filter(|p| {
                    p.direction() == super::PortDirection::Input
                        && p.kind() == super::PortKind::Bootstrap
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
        *self.slot.output_readers.lock().unwrap_or_else(|error| {
            log::error!("Output reader publication is poisoned: {}", self.slot.id);
            error.into_inner()
        }) = if readers_valid.is_ok() {
            readers
        } else {
            crate::computation::v1::OutputReaders::default()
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
        match self.slot.configuration.lock() {
            Ok(mut configuration) => *configuration = captured,
            Err(error) => {
                log::error!(
                    "Component configuration publication is poisoned: {}",
                    self.slot.id
                );
                *error.into_inner() = super::CapturedComponentConfiguration::Unavailable {
                    reason: format!("configuration publication for {} is poisoned", self.slot.id),
                };
            }
        }
        readers_valid.map_err(|source| GraphError::Component {
            component: self.slot.id.clone(),
            operation: "register output readers",
            source: source.into(),
        })
    }

    fn refresh_control(&self) {
        *self
            .slot
            .handler
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = self.component.control_handler();
        *self
            .slot
            .observers
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = self.component.observer_delivery();
        self.slot.requires_readiness.store(
            self.component.requires_readiness_confirmation(),
            std::sync::atomic::Ordering::Release,
        );
    }
}

impl Deref for InstanceLease {
    type Target = Instance;

    fn deref(&self) -> &Self::Target {
        self.value
            .as_ref()
            .expect("an active instance lease owns its value")
    }
}

impl DerefMut for InstanceLease {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.value
            .as_mut()
            .expect("an active instance lease owns its value")
    }
}

impl Drop for InstanceLease {
    fn drop(&mut self) {
        if self.value.is_none() {
            self.slot
                .query_api
                .lock()
                .unwrap_or_else(|error| {
                    log::error!("Retiring poisoned query API: {}", self.slot.id);
                    error.into_inner()
                })
                .take();
            {
                let _changed = MetadataChange(&self.slot);
                let mut capture = self
                    .slot
                    .source_schema_reader
                    .lock()
                    .unwrap_or_else(|error| {
                        log::error!("Retiring poisoned source schema reader: {}", self.slot.id);
                        error.into_inner()
                    });
                capture.0 = false;
                capture.1.take();
            }
            *self.slot.output_readers.lock().unwrap_or_else(|error| {
                log::error!("Retiring poisoned output readers: {}", self.slot.id);
                error.into_inner()
            }) = crate::computation::v1::OutputReaders::default();
        }
        let mut slot = match self.slot.value.lock() {
            Ok(slot) => slot,
            Err(error) => {
                log::error!("Retaining instance in a poisoned ownership slot: {error}");
                error.into_inner()
            }
        };
        *slot = self.value.take();
    }
}

pub(super) enum Command {
    RetiredResources(oneshot::Sender<BTreeSet<super::ResourceId>>),
    FreezeRecovery {
        resources: BTreeSet<super::ResourceId>,
        components: BTreeSet<ComponentId>,
        allow_processing_failure: bool,
        reply: oneshot::Sender<GraphResult<super::RecoveryFreeze>>,
    },
    #[cfg(test)]
    AutoStart,
    #[cfg(test)]
    SourceSchemaCaptureTestGate {
        component: ComponentId,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    Add {
        addition: super::ComponentAddition,
        created: bool,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<(ComponentId, ComponentGeneration)>>,
    },
    ReconcileComponents {
        previous: super::DesiredTopology,
        desired: super::DesiredTopology,
        bindings: super::TopologyBindings,
        activation: BTreeMap<ComponentId, crate::computation::instance::StartupCancellation>,
        delete_owned_resources: BTreeSet<ComponentId>,
        updates: BTreeMap<ComponentId, super::ComponentUpdateExecution>,
        reply: oneshot::Sender<GraphResult<reconcile::ReconciliationReport>>,
    },
    CompletedUpdates {
        expected: Vec<crate::management::ComponentUpdateCompletion>,
        reply: oneshot::Sender<GraphResult<Vec<crate::management::ComponentUpdateCompletion>>>,
    },
    ConfirmUpdates {
        completed: Vec<crate::management::ComponentUpdateCompletion>,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    ProtectComponents {
        components: BTreeSet<ComponentId>,
        resources: BTreeSet<super::ResourceId>,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    ControlConnections {
        connections: Vec<(ComponentId, ComponentId)>,
        subscriptions: bool,
        consumer: Option<(ComponentId, ComponentGeneration)>,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    ControlHandler {
        component: ComponentId,
        generation: ComponentGeneration,
        handler: Arc<dyn crate::computation::v1::ControlHandler>,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    RegisterFactory {
        factory: Arc<dyn crate::computation::v1::ComponentFactory>,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    HandleStart {
        component: ComponentId,
        generation: ComponentGeneration,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    HandleStop {
        component: ComponentId,
        generation: ComponentGeneration,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    StartMembers {
        members: BTreeMap<ComponentId, ComponentGeneration>,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    PrepareQueryUpdate {
        component: ComponentId,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    StopMembers {
        members: BTreeMap<ComponentId, ComponentGeneration>,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    ReadinessPolicy {
        component: ComponentId,
        generation: ComponentGeneration,
        required: bool,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    Rename {
        component: ComponentId,
        generation: ComponentGeneration,
        name: ComponentName,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    ObserveResources {
        component: ComponentId,
        generation: ComponentGeneration,
        bindings: Vec<(super::ResourceSpecification, super::ResourceHandle)>,
    },
    ObservePlugin {
        component: ComponentId,
        generation: ComponentGeneration,
        plugin: super::PluginIdentity,
    },
    BindStream {
        component: ComponentId,
        generation: ComponentGeneration,
        port: PortId,
        stream: crate::computation::v1::StreamId,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    Preview {
        revision: GraphRevision,
        changes: Vec<reconcile::DesiredMutation>,
        reply: oneshot::Sender<GraphResult<reconcile::ReconciliationPreview>>,
    },
    RecoveryReport {
        requirement: crate::computation::v1::RecoveryRequirement,
        reply: oneshot::Sender<GraphResult<crate::computation::v1::RecoveryPathReport>>,
    },
    Reconcile {
        preview: reconcile::ReconciliationPreview,
        bindings: super::TopologyBindings,
        management_access: bool,
        activation: Option<(
            ComponentId,
            crate::computation::instance::StartupCancellation,
        )>,
        reply: oneshot::Sender<GraphResult<reconcile::ReconciliationReport>>,
    },
    Start {
        revision: GraphRevision,
        selection: GraphSelection,
        force: bool,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    Stop {
        revision: GraphRevision,
        selection: GraphSelection,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    StopForShutdown {
        revision: GraphRevision,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    ForceCancel {
        revision: GraphRevision,
        selection: GraphSelection,
        reply: oneshot::Sender<GraphResult<crate::computation::v1::ForceCancellationReport>>,
    },
    Quiesce {
        revision: GraphRevision,
        selection: GraphSelection,
        reply: oneshot::Sender<GraphResult<Vec<ComponentId>>>,
    },
    Policy {
        revision: GraphRevision,
        component: ComponentId,
        policy: LifecyclePolicy,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<GraphRevision>>,
    },
    Health {
        revision: GraphRevision,
        observation: HealthObservation,
        reply: oneshot::Sender<GraphResult<()>>,
    },
}

impl Command {
    fn rejected_resources(&self) -> Option<Arc<super::addition::RejectedResources>> {
        let (specifications, bindings) = match self {
            Self::ReconcileComponents {
                desired, bindings, ..
            } => (desired.resources.clone(), bindings),
            Self::Reconcile {
                preview, bindings, ..
            } => (preview.desired().resources.clone(), bindings),
            _ => return None,
        };
        super::addition::RejectedResources::new(specifications, &bindings.resources)
    }

    fn reject(self, error: GraphError) {
        match self {
            Self::Add { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::ReconcileComponents { reply, .. } | Self::Reconcile { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::FreezeRecovery { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::HandleStart { reply, .. }
            | Self::StartMembers { reply, .. }
            | Self::PrepareQueryUpdate { reply, .. }
            | Self::Start { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::HandleStop { reply, .. }
            | Self::StopMembers { reply, .. }
            | Self::StopForShutdown { reply, .. }
            | Self::Stop { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::ProtectComponents { reply, .. }
            | Self::ConfirmUpdates { reply, .. }
            | Self::ControlConnections { reply, .. }
            | Self::ControlHandler { reply, .. }
            | Self::RegisterFactory { reply, .. }
            | Self::ReadinessPolicy { reply, .. }
            | Self::Rename { reply, .. }
            | Self::BindStream { reply, .. }
            | Self::Health { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Preview { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::CompletedUpdates { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::RecoveryReport { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Quiesce { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::ForceCancel { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Policy { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::RetiredResources(_)
            | Self::ObserveResources { .. }
            | Self::ObservePlugin { .. } => {
                log::error!("Cannot service graph notification: {error}");
            }
            #[cfg(test)]
            Self::SourceSchemaCaptureTestGate { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            #[cfg(test)]
            Self::AutoStart => {
                log::error!("Cannot service graph notification: {error}");
            }
        }
    }
}

const COMMAND_CAPACITY: usize = 64;

#[derive(Clone)]
pub(super) struct CommandSender {
    regular: mpsc::Sender<ContextualCommand>,
    construction: mpsc::Sender<ContextualCommand>,
}

struct ContextualCommand {
    command: Command,
    context: crate::observability::ExecutionContext,
}

pub(super) struct CommandReceiver {
    regular: mpsc::Receiver<ContextualCommand>,
    construction: mpsc::Receiver<ContextualCommand>,
    construction_first: bool,
    context: crate::observability::ExecutionContext,
}

pub(super) fn command_channel() -> (CommandSender, CommandReceiver) {
    let (regular_tx, regular) = mpsc::channel(COMMAND_CAPACITY);
    let (construction_tx, construction) = mpsc::channel(COMMAND_CAPACITY);
    (
        CommandSender {
            regular: regular_tx,
            construction: construction_tx,
        },
        CommandReceiver {
            regular,
            construction,
            construction_first: false,
            context: Default::default(),
        },
    )
}

impl CommandSender {
    fn channel(&self, command: &Command) -> &mpsc::Sender<ContextualCommand> {
        match command {
            Command::Add { .. } | Command::HandleStop { .. } => &self.construction,
            _ => &self.regular,
        }
    }

    pub(super) async fn send(
        &self,
        command: Command,
    ) -> Result<(), mpsc::error::SendError<Command>> {
        self.channel(&command)
            .send(ContextualCommand {
                command,
                context: crate::observability::ExecutionContext::current(),
            })
            .await
            .map_err(|error| mpsc::error::SendError(error.0.command))
    }

    pub(super) fn try_send(&self, command: Command) -> Result<(), mpsc::error::TrySendError<()>> {
        self.channel(&command)
            .try_send(ContextualCommand {
                command,
                context: crate::observability::ExecutionContext::current(),
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => mpsc::error::TrySendError::Full(()),
                mpsc::error::TrySendError::Closed(_) => mpsc::error::TrySendError::Closed(()),
            })
    }

    pub(super) async fn closed(&self) {
        self.regular.closed().await;
    }
}

impl CommandReceiver {
    fn recv(&mut self) -> impl std::future::Future<Output = Option<Command>> + '_ {
        // Alternate ready queues without allowing a busy lane to starve another.
        futures::future::poll_fn(move |cx| {
            let (first, second) = if self.construction_first {
                (&mut self.construction, &mut self.regular)
            } else {
                (&mut self.regular, &mut self.construction)
            };
            let first_closed = match first.poll_recv(cx) {
                Poll::Ready(Some(command)) => {
                    self.construction_first = !self.construction_first;
                    self.context = command.context;
                    return Poll::Ready(Some(command.command));
                }
                Poll::Ready(None) => true,
                Poll::Pending => false,
            };
            match second.poll_recv(cx) {
                Poll::Ready(Some(command)) => {
                    self.context = command.context;
                    Poll::Ready(Some(command.command))
                }
                Poll::Ready(None) if first_closed => Poll::Ready(None),
                _ => Poll::Pending,
            }
        })
    }

    // Mutations wait in their bounded channel, not an unbounded side queue.
    // Independent additions and generation-fenced stops remain serviceable.
    #[cfg(test)]
    async fn recv_during_construction(&mut self) -> Option<Command> {
        let command = self.construction.recv().await?;
        self.context = command.context;
        Some(command.command)
    }
}

fn configuration_access(graph: &ComputationGraph, management_access: bool) -> GraphResult<()> {
    if graph.retirement_active() {
        return Err(GraphError::OperationInProgress);
    }
    if !management_access
        && graph
            .management_protected
            .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(topology(
            "managed configuration must be changed through DrasiLib::apply_desired_state",
        ));
    }
    Ok(())
}

fn component_configuration_access(
    graph: &ComputationGraph,
    management_access: bool,
    id: &ComponentId,
) -> GraphResult<()> {
    configuration_access(graph, management_access)?;
    if !management_access && graph.protected_components.contains(id) {
        return Err(topology(format!("component {id} is managed by DrasiLib")));
    }
    Ok(())
}

fn addition_id(pending: &Option<super::ComponentAddition>) -> &ComponentId {
    pending
        .as_ref()
        .expect("pending component addition")
        .definition
        .descriptor
        .id()
}

impl GraphControl {
    async fn lifecycle_request<T>(
        &self,
        operation: &'static str,
        timeout: std::time::Duration,
        command: impl FnOnce(oneshot::Sender<GraphResult<T>>) -> Command,
    ) -> GraphResult<T> {
        let deadline = crate::computation::v1::OperationDeadline::new(
            self.desired.borrow().id.clone(),
            operation,
            timeout,
        )?;
        self.lifecycle_request_until(&deadline, command).await
    }

    pub(super) async fn lifecycle_request_until<T>(
        &self,
        deadline: &crate::computation::v1::OperationDeadline,
        command: impl FnOnce(oneshot::Sender<GraphResult<T>>) -> Command,
    ) -> GraphResult<T> {
        self.observe_control(deadline.operation())?
            .run_control(async {
                let (reply, result) = oneshot::channel();
                deadline
                    .wait(
                        "queueing the lifecycle request",
                        false,
                        self.commands.send(command(reply)),
                    )
                    .await?
                    .map_err(|_| GraphError::ControllerClosed)?;
                deadline
                    .wait("awaiting component outcomes", true, result)
                    .await?
                    .map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }

    /// Explicitly interrupt selected work without a drain/rollback promise.
    /// The selection must include every registered user of the same actual
    /// resources. Interrupted generations remain quarantined after cleanup.
    /// This cannot preempt nonyielding synchronous code or a native fault.
    pub async fn force_cancel_components(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
    ) -> GraphResult<crate::computation::v1::ForceCancellationReport> {
        self.lifecycle_request("force cancellation", self.shutdown_timeout, |reply| {
            Command::ForceCancel {
                revision,
                selection,
                reply,
            }
        })
        .await
    }

    pub(crate) async fn retired_resources(&self) -> GraphResult<BTreeSet<super::ResourceId>> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::RetiredResources(reply))
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)
    }

    #[cfg(test)]
    pub(crate) async fn gate_source_schema_initial_creation_for_test(
        &self,
        component: ComponentId,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    ) -> GraphResult<()> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::SourceSchemaCaptureTestGate {
                component,
                entered,
                release,
                reply,
            })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    pub(crate) async fn freeze_recovery(
        &self,
        resources: BTreeSet<super::ResourceId>,
        components: BTreeSet<ComponentId>,
        allow_processing_failure: bool,
    ) -> GraphResult<super::RecoveryFreeze> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::FreezeRecovery {
                resources,
                components,
                allow_processing_failure,
                reply,
            })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    pub async fn recovery_report(
        &self,
        requirement: crate::computation::v1::RecoveryRequirement,
    ) -> GraphResult<crate::computation::v1::RecoveryPathReport> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(Command::RecoveryReport { requirement, reply })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        response.await.map_err(|_| GraphError::ControllerClosed)?
    }

    /// Start exactly the supplied component generations, independently of auto-start.
    ///
    /// Joins pending construction and binding and queues behind overlapping
    /// lifecycle/reconciliation work. A retired or replaced generation is
    /// rejected rather than starting its replacement. The report retains
    /// individual startup outcomes, including partial failures.
    pub async fn start_members(
        &self,
        members: BTreeMap<ComponentId, ComponentGeneration>,
    ) -> GraphResult<StartReport> {
        self.lifecycle_request("start", self.startup_timeout, |reply| {
            Command::StartMembers { members, reply }
        })
        .await
    }

    pub(crate) async fn prepare_query_update(
        &self,
        component: ComponentId,
    ) -> GraphResult<StartReport> {
        self.lifecycle_request("rebuild query", self.startup_timeout, |reply| {
            Command::PrepareQueryUpdate { component, reply }
        })
        .await
    }

    pub(crate) async fn stop_members(
        &self,
        members: BTreeMap<ComponentId, ComponentGeneration>,
    ) -> GraphResult<StopReport> {
        self.lifecycle_request("stop", self.shutdown_timeout, |reply| {
            Command::StopMembers { members, reply }
        })
        .await
    }

    pub(crate) async fn reconcile_components(
        &self,
        previous: super::DesiredTopology,
        desired: super::DesiredTopology,
        bindings: super::TopologyBindings,
        activation: BTreeMap<ComponentId, crate::computation::instance::StartupCancellation>,
        delete_owned_resources: BTreeSet<ComponentId>,
        updates: BTreeMap<ComponentId, super::ComponentUpdateExecution>,
    ) -> GraphResult<reconcile::ReconciliationReport> {
        self.observe_control("reconcile_components")?
            .run_control(async {
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(Command::ReconcileComponents {
                        previous,
                        desired,
                        bindings,
                        activation,
                        delete_owned_resources,
                        updates,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }

    pub(crate) async fn completed_updates(
        &self,
        expected: Vec<crate::management::ComponentUpdateCompletion>,
    ) -> GraphResult<Vec<crate::management::ComponentUpdateCompletion>> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::CompletedUpdates { expected, reply })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    pub(crate) async fn confirm_updates(
        &self,
        completed: Vec<crate::management::ComponentUpdateCompletion>,
    ) -> GraphResult<()> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::ConfirmUpdates { completed, reply })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    pub(crate) async fn protect_components(
        &self,
        components: BTreeSet<ComponentId>,
        resources: BTreeSet<super::ResourceId>,
    ) -> GraphResult<()> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::ProtectComponents {
                components,
                resources,
                reply,
            })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    /// Park selected processing at safe boundaries without stopping instances.
    /// Incoming work from selected producers drains first; other input queues
    /// remain owned by the parked component. No external-effect drain is implied.
    pub async fn quiesce_components(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
    ) -> GraphResult<Vec<ComponentId>> {
        self.lifecycle_request("quiesce", self.shutdown_timeout, |reply| Command::Quiesce {
            revision,
            selection,
            reply,
        })
        .await
    }

    pub fn observed(&self) -> Arc<ObservedGraph> {
        self.observed.borrow().clone()
    }

    pub(crate) fn update_observations(&self) -> watch::Receiver<Arc<ObservedGraph>> {
        self.observed.clone()
    }

    pub(crate) fn assess_component_update(
        &self,
        component: &ComponentId,
        assess: impl FnOnce() -> anyhow::Result<crate::computation::v1::ComponentUpdatePlan>,
    ) -> GraphResult<crate::computation::v1::ComponentUpdatePlan> {
        super::execution::GraphIdentity {
            graph: self.desired.borrow().id.clone(),
            run_epoch: self.observed.borrow().run_epoch,
            phase: FailurePhase::Validation,
        }
        .call(|| {
            assess().map_err(|source| GraphError::Validation {
                component: component.clone(),
                source,
            })
        })
    }

    /// Make a construction implementation available to waiting declarations.
    /// An existing identity may only be registered again with the same factory.
    pub async fn register_factory(
        &self,
        factory: Arc<dyn crate::computation::v1::ComponentFactory>,
    ) -> GraphResult<()> {
        self.observe_control("register_factory")?
            .run_control(async {
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(Command::RegisterFactory { factory, reply })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }

    pub fn subscribe_observed(&self) -> watch::Receiver<Arc<ObservedGraph>> {
        self.observed.clone()
    }

    pub fn desired_snapshot(&self) -> Arc<GraphSnapshot> {
        self.desired.borrow().clone()
    }

    pub async fn deployment_report(&self) -> GraphResult<DeploymentReport> {
        let deadline = crate::computation::v1::OperationDeadline::new(
            self.desired.borrow().id.clone(),
            "deployment",
            self.startup_timeout,
        )?;
        deadline.wait("awaiting deployment outcomes", true, async {
            let mut observed = self.observed.clone();
            let snapshot = tokio::select! {
                biased;
                result = observed.wait_for(|value| value.deployment.is_some()) => result.map_err(|_| GraphError::ControllerClosed)?,
                _ = self.commands.closed() => return Err(GraphError::ControllerClosed),
            };
            snapshot.deployment.as_deref().cloned().ok_or(GraphError::ControllerClosed)
        }).await?
    }

    pub async fn startup_report(&self) -> GraphResult<StartReport> {
        let deadline = crate::computation::v1::OperationDeadline::new(
            self.desired.borrow().id.clone(),
            "startup",
            self.startup_timeout,
        )?;
        deadline.wait("awaiting startup outcomes", true, async {
            let mut observed = self.observed.clone();
            let snapshot = tokio::select! {
                biased;
                result = observed.wait_for(|value| value.startup.is_some()) => result.map_err(|_| GraphError::ControllerClosed)?,
                _ = self.commands.closed() => return Err(GraphError::ControllerClosed),
            };
            snapshot.startup.as_deref().cloned().ok_or(GraphError::ControllerClosed)
        }).await?
    }

    pub async fn start_components(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
    ) -> GraphResult<StartReport> {
        self.request_start(revision, selection, false).await
    }

    /// Start selected components explicitly, independently of auto-start defaults.
    ///
    /// This revision-scoped request rejects overlapping lifecycle/reconciliation
    /// work. Use [`Self::start_members`] to queue a generation-fenced group start.
    pub async fn start_requested(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
    ) -> GraphResult<StartReport> {
        self.request_start(revision, selection, true).await
    }

    async fn request_start(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
        force: bool,
    ) -> GraphResult<StartReport> {
        self.lifecycle_request("start", self.startup_timeout, |reply| Command::Start {
            revision,
            selection,
            force,
            reply,
        })
        .await
    }

    pub async fn stop_components(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
    ) -> GraphResult<StopReport> {
        self.lifecycle_request("stop", self.shutdown_timeout, |reply| Command::Stop {
            revision,
            selection,
            reply,
        })
        .await
    }

    /// The driver, unlike a public waiter, must keep owning an accepted drain
    /// after the caller's shutdown deadline. Callback budgets still apply.
    pub(crate) async fn stop_for_shutdown(
        &self,
        revision: GraphRevision,
    ) -> GraphResult<StopReport> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::StopForShutdown { revision, reply })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    pub async fn set_lifecycle_policy(
        &self,
        revision: GraphRevision,
        component: ComponentId,
        policy: LifecyclePolicy,
    ) -> GraphResult<GraphRevision> {
        self.observe_control("set_lifecycle_policy")?
            .run_control(async {
                self.require_configuration_write()?;
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(Command::Policy {
                        revision,
                        component,
                        policy,
                        management_access: self.management_access,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }

    pub async fn report_health(
        &self,
        revision: GraphRevision,
        observation: HealthObservation,
    ) -> GraphResult<()> {
        self.observe_control("report_health")?
            .run_control(async {
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(Command::Health {
                        revision,
                        observation,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }
}

pub(super) fn initial_observations(snapshot: &GraphSnapshot) -> ObservedGraph {
    let now = Utc::now();
    ObservedGraph {
        revision: snapshot.revision,
        run_epoch: 0,
        components: snapshot
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                (
                    node.descriptor.id().clone(),
                    ObservedComponent {
                        generation: ComponentGeneration(index as u64 + 1),
                        operation: OperationEpoch(0),
                        read_epoch: OperationEpoch(0),
                        revision: snapshot.revision,
                        realization: RealizationState::Pending,
                        lifecycle: ComponentLifecycle::Stopped,
                        health: ComponentHealth::Unknown,
                        failure: None,
                        waiting_for: Vec::new(),
                        exhausted: false,
                        started: false,
                        lifecycle_requested: false,
                        skipped_inputs: 0,
                        transition_time: now,
                    },
                )
            })
            .collect(),
        relationships: snapshot
            .edges
            .iter()
            .map(|edge| &edge.definition)
            .chain(
                snapshot
                    .unbound_relationships
                    .iter()
                    .map(|edge| &edge.definition),
            )
            .map(|edge| {
                (
                    edge.clone(),
                    ObservedRelationship {
                        binding: BindingState::Declared,
                        availability: DataAvailability::Unknown,
                        generation: 0,
                        revision: snapshot.revision,
                        failure: None,
                        transition_time: now,
                    },
                )
            })
            .collect(),
        deployment: None,
        startup: None,
        resources: snapshot
            .resources
            .keys()
            .map(|id| {
                (
                    id.clone(),
                    ObservedResource {
                        realization: ResourceRealization::Pending,
                        revision: snapshot.revision,
                        generation: 1,
                        transition_time: now,
                        failure: None,
                    },
                )
            })
            .collect(),
    }
}

pub(super) fn update(graph: &ComputationGraph, change: impl FnOnce(&mut ObservedGraph)) {
    graph
        .observed
        .send_modify(|snapshot| change(Arc::make_mut(snapshot)));
    super::registry::publish(graph);
    graph
        .inspector
        .publish(graph.desired.borrow().clone(), graph.observed());
}

pub(super) fn mark_cleanup_required(observed: &watch::Sender<Arc<ObservedGraph>>) {
    observed.send_modify(|snapshot| {
        let snapshot = Arc::make_mut(snapshot);
        for id in snapshot.components.keys().cloned().collect::<Vec<_>>() {
            let node = snapshot
                .components
                .get_mut(&id)
                .expect("observed component");
            if matches!(
                node.lifecycle,
                ComponentLifecycle::Starting
                    | ComponentLifecycle::Running
                    | ComponentLifecycle::Quiescing
                    | ComponentLifecycle::Quiesced
            ) {
                node.lifecycle = ComponentLifecycle::Stopping;
                node.transition_time = Utc::now();
            }
        }
        for id in snapshot.relationships.keys().cloned().collect::<Vec<_>>() {
            let edge = snapshot
                .relationships
                .get_mut(&id)
                .expect("observed relationship");
            if edge.binding == BindingState::Bound {
                edge.binding = BindingState::Draining;
                edge.availability = DataAvailability::Unavailable;
                edge.transition_time = Utc::now();
            }
        }
    });
}

pub(super) fn failure(error: GraphError, phase: FailurePhase) -> ComponentFailure {
    let phase = match error.underlying() {
        GraphError::Incompatible { phase, .. } => *phase,
        _ => phase,
    };
    ComponentFailure {
        phase,
        disposition: error.failure_disposition(),
        cause: Arc::new(error),
        timestamp: Utc::now(),
    }
}

fn check_revision(graph: &ComputationGraph, revision: GraphRevision) -> GraphResult<()> {
    if revision == graph.snapshot.revision {
        Ok(())
    } else {
        Err(GraphError::StaleRevision {
            expected: revision,
            actual: graph.snapshot.revision,
        })
    }
}

fn select(graph: &ComputationGraph, selection: &GraphSelection) -> GraphResult<BTreeSet<usize>> {
    super::topology::selected(&graph.snapshot, selection)?
        .into_iter()
        .map(|id| {
            graph
                .ids
                .get(&id)
                .copied()
                .ok_or_else(|| topology(format!("unknown component {id}")))
        })
        .collect()
}

fn binding_dependencies(graph: &ComputationGraph, id: &ComponentId) -> Vec<ComponentId> {
    let state = graph.observed();
    let mut missing = BTreeSet::new();
    // A port describes what can be connected. Only desired relationships
    // impose a binding dependency.
    for edge in graph.snapshot.edges.iter() {
        if edge.policy.required_for_binding
            && state.relationships[&edge.definition].binding != BindingState::Bound
        {
            if &edge.definition.from.component == id {
                missing.insert(edge.definition.to.component.clone());
            }
            if &edge.definition.to.component == id {
                missing.insert(edge.definition.from.component.clone());
            }
        }
    }
    for edge in graph
        .snapshot
        .unbound_relationships
        .iter()
        .filter(|edge| edge.policy.required_for_binding)
    {
        if &edge.definition.from.component == id {
            missing.insert(edge.definition.to.component.clone());
        }
        if &edge.definition.to.component == id {
            missing.insert(edge.definition.from.component.clone());
        }
    }
    missing.into_iter().collect()
}

fn creation_dependencies(
    graph: &ComputationGraph,
    index: usize,
) -> Vec<super::super::DependencyWait> {
    use super::super::DependencyWait;
    let id = graph.nodes[index].descriptor.id();
    let resources: BTreeSet<_> = graph
        .snapshot
        .specifications
        .get(id)
        .into_iter()
        .flat_map(|specification| {
            specification.dependencies.values().flatten().chain(
                specification
                    .configuration
                    .values()
                    .flat_map(super::ConfigurationValue::resources),
            )
        })
        .filter(|resource| !graph.resource_handles.contains_key(*resource))
        .cloned()
        .collect();
    let observed = graph.observed();
    let dependencies: BTreeSet<_> = graph
        .snapshot
        .edges
        .iter()
        .filter(|edge| edge.policy.required_for_creation && &edge.definition.to.component == id)
        .map(|edge| &edge.definition.from.component)
        .chain(
            graph
                .snapshot
                .unbound_relationships
                .iter()
                .filter(|edge| {
                    edge.policy.required_for_creation && &edge.definition.to.component == id
                })
                .map(|edge| &edge.definition.from.component),
        )
        .chain(
            graph
                .snapshot
                .subscriptions
                .iter()
                .filter(|(_, to)| to == id)
                .map(|(from, _)| from),
        )
        .filter(|dependency| {
            !observed.components.get(*dependency).is_some_and(|node| {
                node.realization == RealizationState::Created && node.failure.is_none()
            })
        })
        .cloned()
        .collect();
    let factory = graph
        .snapshot
        .specifications
        .get(id)
        .filter(|specification| !graph.factories.contains_key(&specification.implementation));
    let undeclared_streams: BTreeSet<_> = graph
        .snapshot
        .specifications
        .get(id)
        .and_then(|specification| graph.factories.get(&specification.implementation))
        .filter(|factory| factory.binds_inputs())
        .into_iter()
        .flat_map(|_| {
            let required = graph
                .snapshot
                .unbound_relationships
                .iter()
                .filter(|edge| edge.policy.required_for_binding);
            graph
                .snapshot
                .edges
                .iter()
                .map(|edge| &edge.definition)
                .chain(required.map(|edge| &edge.definition))
                .filter(|definition| &definition.to.component == id)
                .map(|definition| &definition.from)
        })
        .filter(|endpoint| {
            !graph.ids.get(&endpoint.component).is_some_and(|index| {
                let producer = &graph.nodes[*index];
                // A seed provider sends addressed sessions, not a live stream.
                is_bootstrap_port(graph, endpoint)
                    || producer.output_streams.contains_key(&endpoint.port)
            })
        })
        .cloned()
        .collect();
    let declaration_waits = graph
        .snapshot
        .specifications
        .get(id)
        .and_then(|specification| specification.dependencies.get("declaration"))
        .into_iter()
        .flatten()
        .filter_map(|resource| graph.resource_handles.get(resource))
        .filter_map(|resource| resource.get::<super::super::QueryDeclaration>().ok())
        .flat_map(|declaration| declaration.waiting.clone());
    dependencies
        .into_iter()
        .map(|id| DependencyWait::Component { id })
        .chain(
            undeclared_streams
                .into_iter()
                .map(|endpoint| DependencyWait::Stream { endpoint }),
        )
        .chain(
            resources
                .into_iter()
                .map(|id| DependencyWait::Resource { id }),
        )
        .chain(factory.map(|specification| DependencyWait::Factory {
            implementation: specification.implementation.clone(),
        }))
        .chain(declaration_waits)
        .collect()
}

fn binding_waits(graph: &ComputationGraph, id: &ComponentId) -> Vec<super::super::DependencyWait> {
    use super::super::DependencyWait;
    let observed = graph.observed();
    let mut waiting = Vec::new();
    for edge in graph.snapshot.edges.iter().filter(|edge| {
        edge.policy.required_for_binding
            && observed.relationships[&edge.definition].binding != BindingState::Bound
    }) {
        for endpoint in [&edge.definition.from, &edge.definition.to] {
            if &endpoint.component == id {
                let wait = DependencyWait::Connection {
                    endpoint: endpoint.clone(),
                };
                if !waiting.contains(&wait) {
                    waiting.push(wait);
                }
            }
        }
    }
    for edge in graph
        .snapshot
        .unbound_relationships
        .iter()
        .filter(|edge| edge.policy.required_for_binding)
    {
        let pair = if &edge.definition.to.component == id {
            Some((&edge.definition.to, &edge.definition.from.component))
        } else if &edge.definition.from.component == id {
            Some((&edge.definition.from, &edge.definition.to.component))
        } else {
            None
        };
        if let Some((endpoint, dependency)) =
            pair.filter(|(_, peer)| !observed.components.contains_key(*peer))
        {
            let missing = DependencyWait::Component {
                id: dependency.clone(),
            };
            if !waiting.contains(&missing) {
                waiting.push(missing);
            }
            let local = DependencyWait::Connection {
                endpoint: endpoint.clone(),
            };
            if !waiting.contains(&local) {
                waiting.push(local);
            }
        }
    }
    waiting
}

async fn deploy(
    graph: &mut ComputationGraph,
    cancel: &mut watch::Receiver<bool>,
    operations: &mut Operations,
) -> GraphResult<PipeGuard> {
    update(graph, |state| {
        for id in &state.resources.keys().cloned().collect::<Vec<_>>() {
            let resource = state.resources.get_mut(id).expect("observed resource");
            resource.realization = if graph.resource_handles.contains_key(id) {
                ResourceRealization::Created
            } else {
                ResourceRealization::Pending
            };
            resource.transition_time = Utc::now();
        }
    });
    let mut unavailable = BTreeSet::new();
    let mut creation_failures = BTreeMap::new();
    let mut creation_blocks = BTreeMap::new();
    let mut pending: BTreeSet<_> = graph.order.iter().copied().collect();
    let empty_controls = PipeGuard(BTreeMap::new());
    while !pending.is_empty() || !operations.active.is_empty() {
        for &index in &graph.order {
            if !pending.contains(&index) {
                continue;
            }
            let slot = &graph.components[index];
            let required: Vec<_> = graph
                .snapshot
                .edges
                .iter()
                .filter(|edge| {
                    edge.policy.required_for_creation && edge.definition.to.component == slot.id
                })
                .map(|edge| graph.ids[&edge.definition.from.component])
                .collect();
            if required.iter().any(|dependency| {
                pending.contains(dependency) || operations.active.contains_key(dependency)
            }) {
                continue;
            }
            pending.remove(&index);
            if required
                .iter()
                .any(|dependency| unavailable.contains(dependency))
            {
                unavailable.insert(index);
                let waiting = creation_dependencies(graph, index);
                let blocked = operations.defer_creation(graph, index, Operation::Create, waiting);
                creation_blocks.insert(index, blocked);
                continue;
            }
            if let Some(cause) = slot.damage() {
                unavailable.insert(index);
                creation_failures.insert(
                    index,
                    failure(GraphError::Reported { cause }, FailurePhase::Creation),
                );
                continue;
            }
            if let Some(failure) = graph.observed().components[&slot.id]
                .failure
                .as_ref()
                .filter(|failure| {
                    matches!(
                        failure.phase,
                        FailurePhase::Creation | FailurePhase::Validation
                    )
                })
            {
                unavailable.insert(index);
                creation_failures.insert(index, failure.clone());
                continue;
            }
            let waiting = creation_dependencies(graph, index);
            if !waiting.is_empty() {
                unavailable.insert(index);
                let blocked = operations.defer_creation(graph, index, Operation::Create, waiting);
                creation_blocks.insert(index, blocked);
                continue;
            }
            if let Err(error) = operations.launch(graph, index, Operation::Create) {
                unavailable.insert(index);
                creation_failures.insert(index, failure(error, FailurePhase::Creation));
            }
        }
        if operations.futures.is_empty() {
            if pending.is_empty() {
                break;
            }
            return Err(topology(
                "component construction dependencies could not advance",
            ));
        }
        let completion = tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            completion = operations.futures.next() => completion.expect("owned creation task"),
        };
        let index = completion.index;
        operations.complete(graph, completion, &empty_controls)?;
        if let Some(failure) = graph.observed().components[graph.nodes[index].descriptor.id()]
            .failure
            .as_ref()
        {
            unavailable.insert(index);
            creation_failures.insert(index, failure.clone());
        }
    }
    let mut controls = PipeGuard(BTreeMap::new());
    let unconstructed = unavailable.clone();
    let mut binding_failures = BTreeMap::new();
    for (&edge_index, edge) in &graph.edges {
        let from = graph.ids[&edge.definition.from.component];
        let to = graph.ids[&edge.definition.to.component];
        if unconstructed.contains(&from)
            || unconstructed.contains(&to)
            || edge
                .resources
                .keys()
                .any(|id| !graph.resource_handles.contains_key(id))
        {
            update(graph, |state| {
                let observed = state
                    .relationships
                    .get_mut(&edge.definition)
                    .expect("relationship");
                observed.binding = BindingState::Declared;
                observed.availability = DataAvailability::Unavailable;
            });
            if edge.policy.required_for_binding {
                unavailable.insert(to);
                unavailable.insert(from);
            }
            continue;
        }
        if let Err(error) = check_edge_compatibility(graph, edge) {
            if !matches!(error, GraphError::Incompatible { .. }) {
                return Err(error);
            }
            let failed = failure(error, FailurePhase::Binding);
            record_incompatible_edge(graph, &edge.definition, &failed);
            unavailable.insert(to);
            binding_failures.entry(to).or_insert(failed);
            continue;
        }
        let binding_generation = graph.next_binding_generation;
        graph.next_binding_generation = binding_generation
            .checked_add(1)
            .ok_or_else(|| topology("binding generation exhausted"))?;
        update(graph, |state| {
            let observed = state
                .relationships
                .get_mut(&edge.definition)
                .expect("declared relationship");
            observed.binding = BindingState::Binding;
            observed.generation = binding_generation;
            observed.failure = None;
            observed.transition_time = Utc::now();
        });
        let constructed = construct_pipe(graph, edge_index, edge)?;
        let provided = reconcile::drive(graph, operations, &controls, cancel, constructed)
            .await
            .and_then(|provided| install_pipe(graph, &mut controls, edge_index, edge, provided));
        match provided {
            Ok(()) => update(graph, |state| {
                let observed = state
                    .relationships
                    .get_mut(&edge.definition)
                    .expect("relationship");
                observed.binding = BindingState::Bound;
                observed.availability = DataAvailability::Idle;
            }),
            Err(error) => {
                if let Some(control) = controls.0.get(&edge_index) {
                    control.cancel();
                }
                if edge.policy.required_for_binding {
                    unavailable.insert(graph.ids[&edge.definition.from.component]);
                    unavailable.insert(graph.ids[&edge.definition.to.component]);
                }
                let failure = failure(error, FailurePhase::Binding);
                update(graph, |state| {
                    let observed = state
                        .relationships
                        .get_mut(&edge.definition)
                        .expect("relationship");
                    observed.binding = BindingState::Failed;
                    observed.availability = DataAvailability::Unavailable;
                    observed.failure = Some(failure);
                });
            }
        }
    }
    loop {
        let before = unavailable.len();
        for edge in graph.snapshot.edges.iter() {
            if edge.policy.required_for_creation
                && unavailable.contains(&graph.ids[&edge.definition.from.component])
            {
                unavailable.insert(graph.ids[&edge.definition.to.component]);
            }
        }
        if unavailable.len() == before {
            break;
        }
    }
    let mut outcomes = im::OrdMap::new();
    for &index in &graph.order {
        let node = &graph.nodes[index];
        let id = node.descriptor.id();
        let waiting = binding_waits(graph, id);
        let blocked = unavailable.contains(&index) || !waiting.is_empty();
        let creation_failure = creation_failures.get(&index);
        let binding_failure = binding_failures.get(&index);
        update(graph, |state| {
            let observed = state.components.get_mut(id).expect("component");
            observed.realization =
                if creation_failure.is_some_and(|failure| failure.phase != FailurePhase::Binding) {
                    RealizationState::CreationFailed
                } else if blocked {
                    RealizationState::Blocked
                } else {
                    RealizationState::Created
                };
            observed.lifecycle = ComponentLifecycle::Stopped;
            observed.health = ComponentHealth::Unknown;
            observed.failure = creation_failure.or(binding_failure).cloned();
            if !creation_blocks.contains_key(&index) {
                observed.waiting_for = waiting;
            }
            observed.exhausted = false;
            observed.transition_time = Utc::now();
        });
        outcomes.insert(
            id.clone(),
            if let Some(failure) = creation_failure {
                CreationOutcome::CreationFailed(failure.clone())
            } else if let Some(blocked) = creation_blocks.get(&index) {
                blocked.clone()
            } else if blocked {
                CreationOutcome::Blocked {
                    dependencies: graph
                        .snapshot
                        .edges
                        .iter()
                        .filter_map(|edge| {
                            if edge.policy.required_for_creation
                                && edge.definition.to.component == *id
                                && unavailable.contains(&graph.ids[&edge.definition.from.component])
                            {
                                return Some(edge.definition.from.component.clone());
                            }
                            if !edge.policy.required_for_binding
                                || graph.observed().relationships[&edge.definition].binding
                                    == BindingState::Bound
                            {
                                return None;
                            }
                            if edge.definition.from.component == *id {
                                Some(edge.definition.to.component.clone())
                            } else if edge.definition.to.component == *id {
                                Some(edge.definition.from.component.clone())
                            } else {
                                None
                            }
                        })
                        .collect(),
                    resources: Vec::new(),
                }
            } else {
                CreationOutcome::Created
            },
        );
    }
    let report = DeploymentReport {
        revision: graph.snapshot.revision,
        summary: if outcomes
            .values()
            .all(|outcome| matches!(outcome, CreationOutcome::Created))
        {
            OperationSummary::Completed
        } else {
            OperationSummary::CompletedWithFailures
        },
        components: outcomes,
        resources: graph
            .observed()
            .resources
            .iter()
            .map(|(id, state)| (id.clone(), state.realization))
            .collect(),
    };
    update(graph, |state| state.deployment = Some(Arc::new(report)));
    Ok(controls)
}

/// The reason and state intent of a Dispose, fixed by its first attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Retirement {
    pub(super) reason: crate::computation::v1::DisposeReason,
    pub(super) intent: crate::computation::v1::StateIntent,
}

impl Retirement {
    pub(super) fn preserve(reason: crate::computation::v1::DisposeReason) -> Self {
        Self {
            reason,
            intent: crate::computation::v1::StateIntent::Preserve,
        }
    }
}

/// Builds lifecycle hook contexts for one graph operation. The token is
/// cancelled when the operation fails, times out or is aborted.
#[derive(Clone)]
struct HookScopes {
    component: Arc<str>,
    generation: u64,
    epoch: u64,
    token: crate::computation::v1::CancellationToken,
}

impl HookScopes {
    fn scope(
        &self,
        hook: &str,
        deadline: tokio::time::Instant,
    ) -> crate::computation::v1::OperationScope {
        crate::computation::v1::OperationScope::new(
            format!(
                "{}/{}/{}/{hook}",
                self.component, self.generation, self.epoch
            ),
            self.component.clone(),
            self.generation,
            Some(deadline),
            self.token.clone(),
        )
    }

    /// Dispose retries keep one operation ID.
    fn dispose_scope(
        &self,
        deadline: tokio::time::Instant,
    ) -> crate::computation::v1::OperationScope {
        crate::computation::v1::OperationScope::new(
            format!("{}/{}/dispose", self.component, self.generation),
            self.component.clone(),
            self.generation,
            Some(deadline),
            self.token.clone(),
        )
    }

    fn after(timeout: std::time::Duration) -> tokio::time::Instant {
        tokio::time::Instant::now() + timeout
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Create,
    Reconfigure,
    Start,
    Process,
    Stop,
    Dispose,
}

impl Operation {
    fn is_cleanup(self) -> bool {
        matches!(self, Self::Stop | Self::Dispose)
    }

    fn phase(self) -> FailurePhase {
        match self {
            Self::Create | Self::Reconfigure => FailurePhase::Creation,
            Self::Start => FailurePhase::Activation,
            Self::Process => FailurePhase::Processing,
            Self::Stop => FailurePhase::Stop,
            Self::Dispose => FailurePhase::Removal,
        }
    }

    fn action(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Reconfigure => "reconfigure",
            Self::Start => "start",
            Self::Process => "process",
            Self::Stop => "stop",
            Self::Dispose => "dispose",
        }
    }
}

struct Active {
    // Publish a pre-bind failure before revoking its pending activation.
    _admission_activation: Option<crate::computation::v1::qos_pipe::AdmissionActivation>,
    epoch: OperationEpoch,
    operation: Operation,
    abort: AbortHandle,
    quiesce: watch::Sender<bool>,
    pause_component: Arc<std::sync::atomic::AtomicBool>,
    /// Set by a terminal stop to abandon sends that a stopped consumer cannot accept.
    released_sends: Arc<std::sync::atomic::AtomicBool>,
    outputs: Vec<(usize, Arc<super::FlowProgress>)>,
    reply: Option<oneshot::Sender<GraphResult<()>>>,
}

pub(super) struct Completion {
    index: usize,
    generation: ComponentGeneration,
    epoch: OperationEpoch,
    operation: Operation,
    result: Result<GraphResult<()>, Aborted>,
}

async fn apply_component_update(
    lease: &mut InstanceLease,
    node: &NodeSnapshot,
    hooks: &HookScopes,
    deadline: tokio::time::Instant,
    update: super::ComponentUpdateExecution,
    context: ConstructionContext,
) -> GraphResult<()> {
    if lease.applied_update.as_ref() == Some(&update.operation_id) {
        return Ok(());
    }
    let apply = crate::computation::v1::ApplyContext::new(
        crate::computation::v1::OperationScope::new(
            update.operation_id.clone(),
            hooks.component.clone(),
            hooks.generation,
            Some(deadline),
            hooks.token.clone(),
        ),
        update.plan.mode.into(),
    );
    let reassessed = lease
        .component
        .assess_update(&update.current, &update.proposed);
    let result = match reassessed {
        Ok(Some(crate::computation::v1::Assessment::Unsupported { reason })) => {
            Err(crate::computation::v1::ApplyError::Refused {
                now_requires: None,
                reason,
            })
        }
        Ok(Some(crate::computation::v1::Assessment::Supported { boundary, .. }))
            if boundary > crate::computation::v1::UpdateBoundary::from(update.plan.mode) =>
        {
            Err(crate::computation::v1::ApplyError::Refused {
                now_requires: Some(boundary),
                reason: "the accepted assessment is stale".into(),
            })
        }
        Err(source) => Err(crate::computation::v1::ApplyError::Failed(source)),
        Ok(_) => Ok(()),
    };
    let result = match result {
        Err(error) => Err(error),
        Ok(()) => {
            lease
                .component
                .apply_update(
                    &apply,
                    super::ComponentUpdateContext {
                        operation_id: update.operation_id.clone(),
                        plan: update.plan,
                        current: update.current,
                        proposed: context,
                    },
                )
                .await
        }
    };
    if let Err(error) = result {
        let damaged = error.damages_object();
        let failure = component_error(node, "apply update", anyhow::Error::new(error));
        if damaged {
            let cause = lease.slot.quarantine(failure);
            return Err(GraphError::Reported { cause });
        }
        return Err(failure);
    }
    lease.applied_update = Some(update.operation_id);
    if !update.require_confirmation {
        lease.pending_update = None;
    }
    Ok(())
}

struct Starting {
    revision: GraphRevision,
    selected: BTreeSet<usize>,
    pending: BTreeSet<usize>,
    outcomes: BTreeMap<ComponentId, StartOutcome>,
    reply: Option<oneshot::Sender<GraphResult<StartReport>>>,
    force: BTreeSet<usize>,
    cancellation: Option<crate::computation::instance::StartupCancellation>,
    stop_after_rebuild: bool,
    rebuild_query: Option<ComponentId>,
}

#[derive(Clone)]
struct PendingActivation {
    force: bool,
    cancellation: Option<crate::computation::instance::StartupCancellation>,
}

impl From<bool> for PendingActivation {
    fn from(force: bool) -> Self {
        Self {
            force,
            cancellation: None,
        }
    }
}

impl Starting {
    fn intent(&self, index: usize) -> PendingActivation {
        PendingActivation {
            force: self.force.contains(&index),
            cancellation: self.cancellation.clone(),
        }
    }
}

struct Stopping {
    revision: GraphRevision,
    selected: BTreeSet<usize>,
    pending: BTreeSet<usize>,
    outcomes: BTreeMap<ComponentId, StopOutcome>,
    reply: StopReply,
}

enum StopReply {
    Graceful(oneshot::Sender<GraphResult<StopReport>>),
    Forced {
        interrupted: BTreeMap<ComponentId, ComponentFailure>,
        reply: oneshot::Sender<GraphResult<crate::computation::v1::ForceCancellationReport>>,
    },
}

impl StopReply {
    fn send(self, cleanup: StopReport) {
        match self {
            Self::Graceful(reply) => {
                let _ = reply.send(Ok(cleanup));
            }
            Self::Forced { interrupted, reply } => {
                let _ = reply.send(Ok(crate::computation::v1::ForceCancellationReport {
                    revision: cleanup.revision,
                    summary: if interrupted.is_empty() {
                        cleanup.summary
                    } else {
                        OperationSummary::CompletedWithFailures
                    },
                    interrupted,
                    cleanup,
                }));
            }
        }
    }
}

enum DrainReply {
    Stop(oneshot::Sender<GraphResult<StopReport>>),
    Quiesce(oneshot::Sender<GraphResult<Vec<ComponentId>>>),
}

impl DrainReply {
    fn reject(self, error: GraphError) {
        match self {
            Self::Stop(reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Quiesce(reply) => {
                let _ = reply.send(Err(error));
            }
        }
    }
}

struct Draining {
    feedback: Option<FeedbackDrain>,
    id: u64,
    selected: BTreeSet<usize>,
    pending: BTreeSet<usize>,
    waiting: BTreeMap<usize, AbortHandle>,
    deadline: tokio::time::Instant,
    reply: DrainReply,
}

struct FeedbackDrain {
    producers: BTreeSet<usize>,
    waiting: Option<AbortHandle>,
    sealed: bool,
}

impl Drop for FeedbackDrain {
    fn drop(&mut self) {
        if let Some(waiting) = &self.waiting {
            waiting.abort();
        }
    }
}

pub(super) struct DrainCompletion {
    group: u64,
    index: Option<usize>,
    result: GraphResult<()>,
}

/// Generation-fenced lifecycle requests waiting behind conflicting work.
/// Requests for the same component begin in arrival order.
enum HandleRequest {
    Start {
        component: ComponentId,
        generation: ComponentGeneration,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    StartMembers {
        members: BTreeMap<ComponentId, ComponentGeneration>,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    Stop {
        component: ComponentId,
        generation: ComponentGeneration,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    StopMembers {
        members: BTreeMap<ComponentId, ComponentGeneration>,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
}

impl HandleRequest {
    fn components(&self) -> BTreeSet<ComponentId> {
        match self {
            Self::Start { component, .. } | Self::Stop { component, .. } => {
                BTreeSet::from([component.clone()])
            }
            Self::StartMembers { members, .. } | Self::StopMembers { members, .. } => {
                members.keys().cloned().collect()
            }
        }
    }

    fn abandoned(&self) -> bool {
        match self {
            Self::Start { reply, .. } | Self::StartMembers { reply, .. } => reply.is_closed(),
            Self::Stop { reply, .. } | Self::StopMembers { reply, .. } => reply.is_closed(),
        }
    }

    fn start_dependencies_settled(
        graph: &ComputationGraph,
        operations: &Operations,
        selected: &BTreeSet<usize>,
    ) -> bool {
        let observed = graph.observed();
        let mut pending = selected.iter().copied().collect::<Vec<_>>();
        let mut visited = BTreeSet::new();
        let mut resources = Vec::new();
        while let Some(index) = pending.pop() {
            if !visited.insert(index) {
                continue;
            }
            let id = graph.nodes[index].descriptor.id();
            let waiting = creation_dependencies(graph, index);
            if operations.active.get(&index).is_some_and(|active| {
                matches!(active.operation, Operation::Create | Operation::Reconfigure)
            }) || operations.pending_creation.contains_key(&index) && waiting.is_empty()
            {
                return false;
            }
            if observed.components[id].failure.is_some() {
                continue;
            }
            for wait in waiting {
                match wait {
                    super::super::DependencyWait::Component { id } => {
                        pending.extend(graph.ids.get(&id).copied());
                    }
                    super::super::DependencyWait::Resource { id } => resources.push(id),
                    _ => {}
                }
            }
            let edges = graph
                .edges
                .values()
                .map(|edge| (&edge.definition, &edge.pipe))
                .chain(
                    graph
                        .snapshot
                        .unbound_relationships
                        .iter()
                        .filter(|edge| edge.policy.required_for_binding)
                        .map(|edge| (&edge.definition, &edge.pipe)),
                );
            for (edge, pipe) in edges {
                let binding = &observed.relationships[edge];
                if (&edge.from.component != id && &edge.to.component != id)
                    || !matches!(
                        binding.binding,
                        BindingState::Declared | BindingState::Binding
                    )
                    || binding.failure.is_some()
                {
                    continue;
                }
                let (Some(from), Some(to)) = (
                    graph.ids.get(&edge.from.component),
                    graph.ids.get(&edge.to.component),
                ) else {
                    continue;
                };
                let endpoints = [*from, *to];
                if endpoints.iter().any(|endpoint| {
                    observed.components[graph.nodes[*endpoint].descriptor.id()]
                        .failure
                        .is_some()
                }) {
                    continue;
                }
                pending.extend(endpoints);
                let dependencies = pipe.resource_dependencies();
                resources.extend(dependencies.keys().cloned());
                // A start reservation must not obstruct an actionable binding.
                if binding.binding == BindingState::Binding
                    || dependencies
                        .keys()
                        .all(|id| graph.resource_handles.contains_key(id))
                        && endpoints.iter().all(|endpoint| {
                            !operations.pending_creation.contains_key(endpoint)
                                && matches!(
                                    observed.components[graph.nodes[*endpoint].descriptor.id()]
                                        .realization,
                                    RealizationState::Created | RealizationState::Blocked
                                )
                        })
                {
                    return false;
                }
            }
        }
        let mut visited = BTreeSet::new();
        while let Some(id) = resources.pop() {
            if !visited.insert(id.clone())
                || graph.resource_handles.contains_key(&id)
                || observed
                    .resources
                    .get(&id)
                    .is_none_or(|state| state.failure.is_some())
            {
                continue;
            }
            if graph.tasks.resources.contains(&id) {
                return false;
            }
            let dependencies = graph.snapshot.resource_dependencies.get(&id);
            if graph.resource_constructors.contains_key(&id)
                && dependencies
                    .into_iter()
                    .flat_map(|dependencies| dependencies.keys())
                    .all(|dependency| graph.resource_handles.contains_key(dependency))
            {
                return false;
            }
            resources.extend(
                dependencies
                    .into_iter()
                    .flat_map(|dependencies| dependencies.keys())
                    .cloned(),
            );
        }
        true
    }

    /// Member starts join actionable construction and binding before reserving
    /// activation. A stop may interrupt an in-flight start.
    fn ready(&self, graph: &ComputationGraph, operations: &Operations) -> bool {
        let components = self.components();
        let selected = components
            .iter()
            .filter_map(|id| graph.ids.get(id).copied())
            .collect::<BTreeSet<_>>();
        match self {
            Self::Start { .. } => {
                Self::start_dependencies_settled(graph, operations, &selected)
                    && !operations.conflicts(&selected, true)
                    && operations
                        .reconciliation
                        .as_ref()
                        .is_none_or(|reservation| reservation.components.is_disjoint(&components))
            }
            Self::StartMembers { .. } => {
                Self::start_dependencies_settled(graph, operations, &selected)
                    && !operations.conflicts(&selected, false)
                    && operations
                        .reconciliation
                        .as_ref()
                        .is_none_or(|reservation| reservation.components.is_disjoint(&components))
            }
            Self::Stop { .. } | Self::StopMembers { .. } => {
                let observed = graph.observed();
                !operations.conflicts(&selected, false)
                    && operations
                        .reconciliation
                        .as_ref()
                        .is_none_or(|reservation| {
                            components.iter().all(|id| {
                                !reservation.components.contains(id)
                                    || reservation.committed
                                        && observed
                                            .components
                                            .get(id)
                                            .is_some_and(|node| !node.started)
                            })
                        })
            }
        }
    }

    fn validate(&self, graph: &ComputationGraph) -> GraphResult<BTreeSet<usize>> {
        let selected = match self {
            Self::StartMembers { members, .. } | Self::StopMembers { members, .. } => {
                member_indices(graph, members)?
            }
            Self::Start {
                component,
                generation,
                ..
            }
            | Self::Stop {
                component,
                generation,
                ..
            } => {
                let index = graph
                    .ids
                    .get(component)
                    .filter(|index| graph.components[**index].generation == *generation)
                    .copied()
                    .ok_or(GraphError::StaleGeneration)?;
                BTreeSet::from([index])
            }
        };
        if matches!(self, Self::Start { .. } | Self::StartMembers { .. })
            && graph.retirement_active()
        {
            return Err(GraphError::OperationInProgress);
        }
        Ok(selected)
    }

    fn reject(self, error: GraphError) {
        match self {
            Self::Start { reply, .. } | Self::StartMembers { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Stop { reply, .. } | Self::StopMembers { reply, .. } => {
                let _ = reply.send(Err(error));
            }
        }
    }

    async fn begin(
        self,
        graph: &mut ComputationGraph,
        operations: &mut Operations,
        _controls: &PipeGuard,
        _cancel: &mut watch::Receiver<bool>,
    ) -> GraphResult<()> {
        let selected = match self.validate(graph) {
            Ok(selected) => selected,
            Err(error) => {
                self.reject(error);
                return Ok(());
            }
        };
        match self {
            Self::Start {
                component, reply, ..
            } => {
                graph.deferred_activation.remove(&component);
                operations.begin_start(graph, selected, Some(reply), true);
                Ok(())
            }
            Self::StartMembers { members, reply } => {
                for id in members.keys() {
                    graph.deferred_activation.remove(id);
                }
                operations.begin_start(graph, selected, Some(reply), true);
                Ok(())
            }
            Self::Stop {
                component, reply, ..
            } => {
                graph.deferred_activation.insert(component);
                operations.begin_drain(graph, selected, DrainReply::Stop(reply));
                Ok(())
            }
            Self::StopMembers { members, reply } => {
                graph.deferred_activation.extend(members.into_keys());
                operations.begin_drain(graph, selected, DrainReply::Stop(reply));
                Ok(())
            }
        }
    }
}

pub(super) struct ControlCompletion {
    component: ComponentId,
    generation: ComponentGeneration,
    result: Result<anyhow::Result<()>, Aborted>,
    next: Option<PeerDriver>,
}

#[derive(Default)]
pub(super) struct ExecutionTasks {
    nodes: Arc<super::execution::Tasks<Completion>>,
    controls: Arc<super::execution::Tasks<ControlCompletion>>,
    drains: Arc<super::execution::Tasks<DrainCompletion>>,
    pub(super) resources: super::resource_tasks::ResourceTasks,
    preparations: Arc<super::execution::Tasks<GraphResult<reconcile::Prepared>>>,
    pipes: Arc<super::execution::Tasks<GraphResult<ProvidedBinding>>>,
    retirements: Arc<super::execution::Tasks<GraphResult<()>>>,
}

impl ExecutionTasks {
    pub(super) fn cancel(&self) {
        self.nodes.cancel_processing();
        self.controls.cancel();
        self.drains.cancel();
        self.resources.cancel_construction();
        self.preparations.cancel();
        self.pipes.cancel();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.nodes.is_empty()
            && self.controls.is_empty()
            && self.drains.is_empty()
            && self.resources.is_empty()
            && self.preparations.is_empty()
            && self.pipes.is_empty()
            && self.retirements.is_empty()
    }
}

struct ProvidedBinding {
    control: Option<Arc<dyn crate::computation::v1::PipeControl>>,
    outgoing: Option<Outgoing>,
    incoming: Option<Incoming>,
}

impl Drop for ProvidedBinding {
    fn drop(&mut self) {
        if let Some(control) = &self.control {
            control.cancel();
        }
    }
}

/// The factory's declaration for this construction, validated against the
/// node's ports and checked against the declared capabilities of every bound
/// resource. A dependency mismatch is a terminal binding failure of the node.
fn declared_description(
    node: &super::NodeSnapshot,
    factory: &dyn super::ComponentFactory,
    context: &super::ConstructionContext,
) -> GraphResult<drasi_contracts::ComponentDescription> {
    let id = node.descriptor.id();
    let declared = factory
        .describe(context)
        .map_err(|source| GraphError::Creation {
            component: id.clone(),
            disposition: FailureDisposition::Terminal,
            source: source.context("factory could not describe the instance"),
        })?;
    declared
        .validate(&node.descriptor)
        .map_err(|reason| GraphError::Incompatible {
            component: id.clone(),
            phase: FailurePhase::Creation,
            context: "factory declaration".into(),
            source: drasi_contracts::Incompatibility::InvalidDescription(reason),
        })?;
    for (dependency, resources) in context.dependency_capabilities() {
        for resource in resources {
            drasi_contracts::check_dependency(&declared, &dependency, resource).map_err(
                |source| GraphError::Incompatible {
                    component: id.clone(),
                    phase: FailurePhase::Binding,
                    context: format!("resource bound to dependency '{dependency}'"),
                    source,
                },
            )?;
        }
    }
    Ok(declared)
}

/// Compare one edge's declarations: the producer's output, the pipe and the
/// consumer's input. Endpoints that are not constructed yet are not checked
/// (the edge is not bound either).
pub(super) fn check_edge_compatibility(
    graph: &ComputationGraph,
    edge: &EdgeSnapshot,
) -> GraphResult<()> {
    let description = |id: &ComponentId| graph.components[graph.ids[id]].description();
    let (Some(producer), Some(consumer)) = (
        description(&edge.definition.from.component)?,
        description(&edge.definition.to.component)?,
    ) else {
        return Ok(());
    };
    if is_bootstrap_port(graph, &edge.definition.from) {
        return check_bootstrap_edge_compatibility(
            graph,
            edge,
            producer.bootstrap_output(&edge.definition.from.port),
            &consumer,
        );
    }
    if let Some(lane) = super::state_lane::StateLane::resolve(graph, edge, &producer, &consumer)? {
        let offered = if lane.reader.is_some() {
            drasi_contracts::BootstrapOutputDescription::OUTPUT_SNAPSHOT
        } else {
            producer.bootstrap_output(&lane.output.port)
        };
        let state = EdgeSnapshot {
            definition: super::EdgeDefinition::new(lane.output, lane.input),
            ..edge.clone()
        };
        check_bootstrap_edge_compatibility(graph, &state, offered, &consumer)?;
    }
    if let Err(source) = graph.check_catch_up(
        &edge.definition.from.component,
        &edge.definition.to.component,
    )? {
        return Err(GraphError::Incompatible {
            component: edge.definition.to.component.clone(),
            phase: FailurePhase::Binding,
            context: format!(
                "input '{}:{}' cannot catch up with '{}' after it returns",
                edge.definition.to.component,
                edge.definition.to.port,
                edge.definition.from.component,
            ),
            source,
        });
    }
    let output = producer.output(&edge.definition.from.port);
    let input = consumer.input(&edge.definition.to.port);
    drasi_contracts::check_edge(output, &edge.capabilities, input).map_err(|source| {
        GraphError::Incompatible {
            component: edge.definition.to.component.clone(),
            phase: FailurePhase::Binding,
            context: format!(
                "input '{}:{}' ({:?}) cannot be connected to output '{}:{}' ({:?}, replay {:?})",
                edge.definition.to.component,
                edge.definition.to.port,
                input.delivery,
                edge.definition.from.component,
                edge.definition.from.port,
                output.identity,
                output.replay,
            ),
            source,
        }
    })
}

fn is_bootstrap_port(graph: &ComputationGraph, endpoint: &super::Endpoint) -> bool {
    graph
        .ids
        .get(&endpoint.component)
        .and_then(|index| {
            graph.nodes[*index]
                .descriptor
                .ports()
                .iter()
                .find(|port| port.id() == &endpoint.port)
        })
        .is_some_and(|port| port.kind() == crate::computation::v1::PortKind::Bootstrap)
}

/// A neighbour's description for a bootstrap relay lookup. A neighbour that
/// is not constructed yet, or is busy, is unknown: its edge is checked when it
/// binds instead.
fn neighbour_description(
    graph: &ComputationGraph,
    id: &ComponentId,
) -> Option<drasi_contracts::ComponentDescription> {
    let index = *graph.ids.get(id)?;
    graph.components[index].description().ok().flatten()
}

/// The completion a relay's consumers observe: the completion of the
/// providers on the relay's own bootstrap inputs. `None` while one of them is
/// unknown.
fn relayed_completion_of(
    graph: &ComputationGraph,
    relay: &ComponentId,
    visited: &mut BTreeSet<ComponentId>,
) -> Option<drasi_contracts::BootstrapCompletionKind> {
    use drasi_contracts::BootstrapCompletionKind;
    if !visited.insert(relay.clone()) {
        return Some(BootstrapCompletionKind::Undeclared);
    }
    let mut upstream = Vec::new();
    for edge in graph.edges.values() {
        if &edge.definition.to.component != relay
            || !is_bootstrap_port(graph, &edge.definition.from)
        {
            continue;
        }
        let producer = neighbour_description(graph, &edge.definition.from.component)?;
        let mut completion = producer
            .bootstrap_output(&edge.definition.from.port)
            .completion;
        if completion == BootstrapCompletionKind::Relayed {
            completion = relayed_completion_of(graph, &edge.definition.from.component, visited)?;
        }
        upstream.push(completion);
    }
    Some(drasi_contracts::relayed_completion(upstream))
}

/// Check a bootstrap edge: the provider's declared output (a relay resolved
/// through its own providers) against the consumer's bootstrap input and
/// coordination offer. When the consumer is a source relay, the provider's
/// completion must also be acceptable to every consumer the source already
/// serves, so a mismatch is found by whichever edge binds last.
fn check_bootstrap_edge_compatibility(
    graph: &ComputationGraph,
    edge: &EdgeSnapshot,
    mut output: drasi_contracts::BootstrapOutputDescription,
    consumer: &drasi_contracts::ComponentDescription,
) -> GraphResult<()> {
    use drasi_contracts::{BootstrapCompletionKind, Incompatibility};
    let mut unresolved = false;
    if output.completion == BootstrapCompletionKind::Relayed {
        let mut visited = BTreeSet::new();
        match relayed_completion_of(graph, &edge.definition.from.component, &mut visited) {
            Some(completion) => output.completion = completion,
            // An upstream provider is not constructed yet: its own edge to
            // this relay checks the relay's consumers when it binds.
            None => {
                unresolved = true;
                output.completion = BootstrapCompletionKind::Durable;
            }
        }
    }
    let input = consumer.bootstrap_input(&edge.definition.to.port);
    // The source whose namespace the provider serves, by the same rule the
    // Host uses to supply it to each session.
    let consumer_id = &edge.definition.to.component;
    let served_id = crate::computation::v1::served_source(
        consumer_id,
        |id| graph.ids.get(id).map(|index| &graph.nodes[*index]),
        graph.edges.values().map(|edge| &edge.definition),
    )
    .map(|(source, _)| source);
    let served_description = served_id
        .as_ref()
        .filter(|id| *id != consumer_id)
        .and_then(|id| neighbour_description(graph, id));
    let served = match (&served_id, &served_description) {
        (None, _) => drasi_contracts::ServedNamespace::Unavailable,
        (Some(id), _) if id == consumer_id => drasi_contracts::ServedNamespace::Source(consumer),
        (Some(_), Some(description)) => drasi_contracts::ServedNamespace::Source(description),
        (Some(_), None) => drasi_contracts::ServedNamespace::Pending,
    };
    let incompatible = |source: Incompatibility, context: String| GraphError::Incompatible {
        component: edge.definition.to.component.clone(),
        phase: FailurePhase::Binding,
        context,
        source,
    };
    let checked = drasi_contracts::check_bootstrap_edge(&output, consumer, input, served);
    let checked = match (unresolved, checked) {
        (true, Err(Incompatibility::BootstrapCompletion { .. })) => Ok(()),
        (_, checked) => checked,
    };
    checked.map_err(|source| {
        incompatible(
            source,
            format!(
                "bootstrap input '{}:{}' ({input:?}) cannot be connected to bootstrap output \
                 '{}:{}' ({output:?})",
                edge.definition.to.component,
                edge.definition.to.port,
                edge.definition.from.component,
                edge.definition.from.port,
            ),
        )
    })?;
    if !input.is_some_and(|input| input.source_relay) || unresolved {
        return Ok(());
    }
    for downstream in graph.edges.values() {
        if downstream.definition.from.component != edge.definition.to.component
            || graph
                .observed()
                .relationships
                .get(&downstream.definition)
                .is_none_or(|relationship| relationship.binding != BindingState::Bound)
        {
            continue;
        }
        let Some(served) = neighbour_description(graph, &downstream.definition.to.component) else {
            continue;
        };
        if served.local_seed
            || downstream
                .policy
                .initial_state
                .or(served.upstream_initial_state)
                == Some(false)
        {
            continue;
        }
        let Some(lane) = super::state_lane::StateLane::for_edge(&graph.snapshot, downstream) else {
            continue;
        };
        if consumer.bootstrap_output(&lane.output.port).completion
            != BootstrapCompletionKind::Relayed
        {
            continue;
        }
        let Some(input) = served.bootstrap_input(&lane.input.port) else {
            continue;
        };
        if !input.accepts.accepts(output.completion) {
            return Err(incompatible(
                Incompatibility::BootstrapCompletion {
                    accepts: input.accepts,
                    completion: output.completion,
                },
                format!(
                    "source '{}' relays bootstrap output '{}:{}' to {:?} input '{}:{}'",
                    edge.definition.to.component,
                    edge.definition.from.component,
                    edge.definition.from.port,
                    input.accepts,
                    downstream.definition.to.component,
                    downstream.definition.to.port,
                ),
            ));
        }
    }
    Ok(())
}

/// Record an edge whose declarations are incompatible: the edge is failed and
/// unbound, and its consumer node carries the terminal binding failure. Both
/// nodes stay in the graph.
pub(super) fn record_incompatible_edge(
    graph: &ComputationGraph,
    edge: &crate::computation::v1::EdgeDefinition,
    failed: &ComponentFailure,
) {
    update(graph, |state| {
        let observed = state.relationships.get_mut(edge).expect("relationship");
        observed.binding = BindingState::Failed;
        observed.availability = DataAvailability::Unavailable;
        observed.failure = Some(failed.clone());
        observed.transition_time = Utc::now();
        let consumer = state
            .components
            .get_mut(&edge.to.component)
            .expect("component");
        if consumer.failure.is_none() {
            consumer.failure = Some(failed.clone());
        }
        consumer.realization = RealizationState::Blocked;
        consumer.transition_time = Utc::now();
    });
}

/// Whether a failure is a declaration mismatch of an edge (cleared when
/// every edge of the component is compatible again).
pub(super) fn is_edge_incompatibility(failure: &ComponentFailure) -> bool {
    failure.phase == FailurePhase::Binding
        && matches!(
            failure.cause.underlying(),
            GraphError::Incompatible {
                source: drasi_contracts::Incompatibility::ProducerIdentity { .. }
                    | drasi_contracts::Incompatibility::Replay { .. }
                    | drasi_contracts::Incompatibility::InitialStateUnavailable
                    | drasi_contracts::Incompatibility::SharedInputCutUnavailable
                    | drasi_contracts::Incompatibility::StateTransferUnavailable
                    | drasi_contracts::Incompatibility::BootstrapPairing { .. }
                    | drasi_contracts::Incompatibility::BootstrapCoordinationRequired { .. }
                    | drasi_contracts::Incompatibility::BootstrapNamespace
                    | drasi_contracts::Incompatibility::BootstrapCompletion { .. }
                    | drasi_contracts::Incompatibility::BootstrapIdentity { .. },
                ..
            }
        )
}

fn construct_pipe(
    graph: &ComputationGraph,
    index: usize,
    edge: &EdgeSnapshot,
) -> GraphResult<BoxFuture<'static, GraphResult<ProvidedBinding>>> {
    let provider = graph.providers[&index].clone();
    let resources = graph.resource_handles.clone();
    let edge = edge.clone();
    let telemetry = graph.observability.telemetry.clone();
    let producer = super::super::ProducerBoundary::of(
        &graph.nodes[graph.ids[&edge.definition.from.component]],
    );
    let identity = super::execution::GraphIdentity {
        graph: graph.snapshot.id.clone(),
        run_epoch: graph.observed().run_epoch,
        phase: FailurePhase::Binding,
    };
    let (abort, registration) = AbortHandle::new_pair();
    let joined =
        graph
            .tasks
            .pipes
            .spawn(identity.clone(), abort, async move {
                identity
                    .run(async move {
                        Abortable::new(
                            async move {
                                provider.subscribe(&resources).await.map_err(|source| {
                                    GraphError::Pipe {
                                        edge: index,
                                        source,
                                    }
                                })?;
                                let mut provided = provider
                                    .create_with_resources(&resources)
                                    .map_err(|source| GraphError::Pipe {
                                        edge: index,
                                        source,
                                    })?;
                                let mut controls =
                                    PipeGuard(BTreeMap::from([(index, provided.control.clone())]));
                                if provided.pipe.capabilities() != &edge.capabilities {
                                    return Err(topology(
                                        "created pipe differs from preflight capabilities",
                                    ));
                                }
                                let queue_id: Arc<str> = match &edge.pipe {
                                    super::DesiredPipe::Ranked(config) => {
                                        format!("resource:{}", config.queue).into()
                                    }
                                    super::DesiredPipe::Qos(config) => {
                                        format!("resource:{}", config.resource).into()
                                    }
                                    super::DesiredPipe::Retained(config) => {
                                        format!("resource:{}", config.resource).into()
                                    }
                                    _ => format!(
                                        "edge:{}:{}:{}:{}:{}:{}:{}:{}",
                                        edge.definition.from.component.as_str().len(),
                                        edge.definition.from.component,
                                        edge.definition.from.port.as_str().len(),
                                        edge.definition.from.port,
                                        edge.definition.to.component.as_str().len(),
                                        edge.definition.to.component,
                                        edge.definition.to.port.as_str().len(),
                                        edge.definition.to.port
                                    )
                                    .into(),
                                };
                                if let Some(observations) = provided.control.observations() {
                                    let binding = observations
                                        .bind(&telemetry, &queue_id)
                                        .map_err(|error| GraphError::Pipe {
                                            edge: index,
                                            source: crate::computation::v1::PipeError::Backend(
                                                error.into(),
                                            ),
                                        })?;
                                    let edge_info = telemetry.queue_edge_info(
                                        &queue_id,
                                        edge.definition.from.component.as_str(),
                                        edge.definition.to.component.as_str(),
                                    );
                                    provided.control =
                                        crate::computation::v1::bounded_pipe::observed_control(
                                            provided.control,
                                            binding,
                                            edge_info,
                                        );
                                    controls.0.insert(index, provided.control.clone());
                                }
                                let receiver = provided.pipe.take_receiver().map_err(|source| {
                                    GraphError::Pipe {
                                        edge: index,
                                        source,
                                    }
                                })?;
                                let progress = Arc::new(super::FlowProgress::default());
                                // Volatile pipes hold nothing for a stopped
                                // subscriber, so only they are switched.
                                let delivery = matches!(
                                    edge.pipe,
                                    super::DesiredPipe::Bounded { .. }
                                        | super::DesiredPipe::ByteBounded(_)
                                        | super::DesiredPipe::Broadcast { .. }
                                        | super::DesiredPipe::Ranked(_)
                                )
                                .then(|| Arc::new(super::edge_delivery::EdgeDelivery::new()));
                                let outgoing = Outgoing {
                                    journal: None,
                                    delivery: delivery.clone(),
                                    queue_id: queue_id.clone(),
                                    edge: index,
                                    port: edge.definition.from.port.clone(),
                                    sender: provided.pipe.sender(),
                                    progress: progress.clone(),
                                    multicast: provider
                                        .multicast_subscription()
                                        .map(|(group, _)| group),
                                    admission_channel: super::admission_channel(
                                        provider.as_ref(),
                                        &resources,
                                    )?,
                                    destination: super::output_destination(
                                        &edge.definition,
                                        &edge.pipe,
                                        &resources,
                                    )
                                    .map_err(|error| GraphError::Pipe {
                                        edge: index,
                                        source: crate::computation::v1::PipeError::Backend(error),
                                    })?,
                                };
                                let incoming = Incoming {
                    edge: index, queue_id, producer, port: edge.definition.to.port.clone(), receiver,
                    acknowledgement_required: edge.capabilities.supported()
                        .contains(&crate::computation::v1::PipeCapability::ExplicitAcknowledgement),
                    pending: None, exhausted: false, progress, delivery,
                };
                                drop(provided);
                                Ok(ProvidedBinding {
                                    control: controls.0.remove(&index),
                                    outgoing: Some(outgoing),
                                    incoming: Some(incoming),
                                })
                            },
                            registration,
                        )
                        .await
                        .unwrap_or(Err(GraphError::Cancelled))
                    })
                    .await
            })?;
    Ok(async move { joined.await? }.boxed())
}

fn install_pipe(
    graph: &ComputationGraph,
    controls: &mut PipeGuard,
    index: usize,
    edge: &EdgeSnapshot,
    mut provided: ProvidedBinding,
) -> GraphResult<()> {
    let from = &graph.components[graph.ids[&edge.definition.from.component]];
    let to = &graph.components[graph.ids[&edge.definition.to.component]];
    if let Some(cause) = from.damage().or_else(|| to.damage()) {
        return Err(GraphError::Reported { cause });
    }
    let (lane, capture_live) = match (from.description()?, to.description()?) {
        (Some(producer), Some(consumer)) => {
            let lane = super::state_lane::StateLane::resolve(graph, edge, &producer, &consumer)?;
            let id = &edge.definition.to.component;
            let capture = !graph.snapshot.is_bootstrap_relationship(&edge.definition)
                && (lane.is_some()
                    || consumer.local_seed
                    || super::state_lane::StateLane::has_seed(&graph.snapshot, id)
                    || graph
                        .snapshot
                        .specifications
                        .get(id)
                        .is_some_and(|spec| spec.dependencies.contains_key("bootstrap"))
                    || graph.snapshot.edges.iter().any(|other| {
                        &other.definition.to.component == id
                            && other
                                .policy
                                .initial_state
                                .or(consumer.upstream_initial_state)
                                != Some(false)
                            && (other.policy.initial_state == Some(true)
                                || super::state_lane::StateLane::for_edge(&graph.snapshot, other)
                                    .is_some())
                    }));
            (lane, capture)
        }
        _ => return Err(topology("cannot bind an unconstructed endpoint")),
    };
    let mut from = from.take()?;
    let mut to = to.take()?;
    let mut control = provided.control.take().expect("owned pipe control");
    let mut outgoing = provided.outgoing.take().expect("owned pipe output");
    let mut incoming = provided.incoming.take().expect("owned pipe input");
    if capture_live
        && outgoing.destination.is_none()
        && outgoing.multicast.is_none()
        && !incoming.acknowledgement_required
        && (matches!(
            edge.pipe,
            super::DesiredPipe::Bounded { .. } | super::DesiredPipe::ByteBounded(_)
        ) || matches!(&edge.pipe, super::DesiredPipe::Ranked(pipe) if !pipe.drop_when_full))
    {
        let window = to
            .bootstrap
            .window_for(index, edge.policy.bootstrap_window, control);
        (outgoing.sender, incoming.receiver) = window.endpoints(outgoing.sender, incoming.receiver);
        control = window;
    }
    if let Some(lane) = lane {
        control = lane.bind(index, &from.bootstrap, &to.bootstrap, control)?;
    }
    controls.0.insert(index, control);
    if let Some(delivery) = &outgoing.delivery {
        let contract = to.slot.recovery_contract()?;
        delivery.bind_subscriber(
            contract
                .committed_progress
                .or(contract.volatile_input_progress),
        );
    }
    let bootstrap = graph.nodes[graph.ids[&edge.definition.from.component]]
        .descriptor
        .ports()
        .iter()
        .any(|port| {
            port.id() == &edge.definition.from.port
                && port.kind() == crate::computation::v1::PortKind::Bootstrap
        });
    if bootstrap {
        from.bootstrap.bind_session_pipe(
            &to.bootstrap,
            index,
            crate::computation::v1::BootstrapOutputEdge {
                output_port: edge.definition.from.port.clone(),
                consumer: edge.definition.to.component.clone(),
                input_port: edge.definition.to.port.clone(),
            },
            crate::computation::v1::BootstrapInputEdge {
                producer: crate::computation::v1::OutputEndpoint {
                    component: edge.definition.from.component.clone(),
                    port: edge.definition.from.port.clone(),
                },
                input_port: edge.definition.to.port.clone(),
                local: graph.nodes[graph.ids[&edge.definition.from.component]].role
                    == drasi_contracts::ComponentRole::BootstrapProvider,
            },
            (outgoing.sender, incoming.receiver),
            None,
        );
        return Ok(());
    }
    super::position_binding::bind_edge(graph, &edge.definition)?;
    if let Some(delivery) = &outgoing.delivery {
        delivery.bind_route(super::position_binding::relay_route(
            graph,
            &edge.definition,
        )?);
        graph.install_edge_delivery(
            index,
            &edge.definition.to.component,
            &edge.definition.from.component,
            delivery.clone(),
        );
    }
    graph.refresh_port_views()?;
    if matches!(
        edge.pipe,
        super::DesiredPipe::Qos(_) | super::DesiredPipe::Retained(_)
    ) {
        outgoing.journal = graph.port_journal(&edge.definition.from.component, index);
    }
    from.outputs.push(outgoing);
    to.inputs.push(incoming);
    Ok(())
}

struct RetirementCompletion {
    slot: Option<Arc<InstanceSlot>>,
    result: GraphResult<()>,
}

fn retire_callback(
    graph: &ComputationGraph,
    operations: &mut Operations,
    slot: Option<Arc<InstanceSlot>>,
    call: impl FnOnce(&super::execution::TaskIdentity) -> GraphResult<()> + Send + 'static,
) -> GraphResult<()> {
    let identity: super::execution::TaskIdentity = match &slot {
        Some(slot) => super::execution::Identity {
            slot: slot.clone(),
            epoch: graph.observed().components[&slot.id].operation,
            phase: FailurePhase::Removal,
            action: "retire resource metadata",
        }
        .into(),
        None => super::execution::GraphIdentity {
            graph: graph.snapshot.id.clone(),
            run_epoch: graph.observed().run_epoch,
            phase: FailurePhase::Removal,
        }
        .into(),
    };
    let (abort, _registration) = AbortHandle::new_pair();
    let joined = graph
        .tasks
        .retirements
        .spawn(identity.clone(), abort, async move {
            let callback_identity = identity.clone();
            identity.run(async move { call(&callback_identity) }).await
        })?;
    operations.retirements.push(
        async move {
            RetirementCompletion {
                slot,
                result: joined.await.and_then(|result| result),
            }
        }
        .boxed(),
    );
    Ok(())
}

fn drop_resource_handles(
    identity: &super::execution::TaskIdentity,
    handles: impl IntoIterator<Item = super::ResourceHandle>,
) -> GraphResult<()> {
    let errors: Vec<_> = handles
        .into_iter()
        .filter_map(|handle| {
            identity
                .call(|| {
                    drop(handle);
                    Ok(())
                })
                .err()
        })
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(GraphError::Cleanup {
            primary: None,
            errors,
        })
    }
}

fn retire_metadata(
    graph: &ComputationGraph,
    operations: &mut Operations,
    command: Command,
) -> GraphResult<()> {
    let slot = match &command {
        Command::ObserveResources {
            component,
            generation,
            ..
        }
        | Command::ObservePlugin {
            component,
            generation,
            ..
        } => graph
            .ids
            .get(component)
            .map(|index| graph.components[*index].clone())
            .filter(|slot| slot.generation == *generation),
        _ => None,
    };
    retire_callback(graph, operations, slot, move |identity| match command {
        Command::ObserveResources { bindings, .. } => {
            drop_resource_handles(identity, bindings.into_iter().map(|(_, handle)| handle))
        }
        command => identity.call(|| {
            drop(command);
            Ok(())
        }),
    })
}

async fn flush_metadata(
    graph: &mut ComputationGraph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    for (_, command) in std::mem::take(&mut graph.pending_metadata) {
        handle_command(graph, operations, controls, cancel, command, commands).await?;
    }
    Ok(())
}

struct PeerDriver {
    plane: Arc<crate::computation::v1::control::ControlPlane>,
    control: crate::computation::v1::ComponentControl,
    inbox: mpsc::Receiver<crate::computation::v1::PeerMessage>,
    handler: watch::Receiver<Option<Arc<dyn crate::computation::v1::ControlHandler>>>,
    ports: crate::computation::v1::BootstrapPorts,
    catalogue: crate::computation::v1::OutputCatalogue,
    reads: FuturesUnordered<BoxFuture<'static, ()>>,
}

impl PeerDriver {
    async fn handle_next(&mut self) -> anyhow::Result<bool> {
        loop {
            let mut status_changes = self.plane.subscribe();
            let message = loop {
                if let Some(message) = self
                    .plane
                    .take_status(self.control.id(), self.control.generation())?
                {
                    break message;
                }
                tokio::select! {
                    _ = self.reads.next(), if !self.reads.is_empty() => continue,
                    message = self.inbox.recv() => match message {
                        Some(message) => break message,
                        None => return Ok(false),
                    },
                    changed = status_changes.changed() => { changed?; }
                }
            };
            let mut changes = self.plane.subscribe();
            if let Err(error) = self.plane.validate_delivery(&message) {
                log::debug!(
                    "Discarding obsolete peer notification for {}: {error}",
                    self.control.id()
                );
                continue;
            }
            if let Some(read) = crate::computation::v1::graph_bootstrap::materialized_session(
                &self.ports,
                &self.catalogue,
                self.control.id(),
                &message,
            ) {
                let plane = self.plane.clone();
                self.reads.push(
                    async move {
                        tokio::pin!(read);
                        loop {
                            if plane.validate_delivery(&message).is_err() {
                                break;
                            }
                            tokio::select! {
                                biased;
                                changed = changes.changed() => if changed.is_err() { break; },
                                _ = &mut read => break,
                            }
                        }
                    }
                    .boxed(),
                );
                continue;
            }
            let callback = self.handler.borrow().clone();
            if let Some(callback) = callback {
                let pending = callback.on_message(message.clone(), self.control.clone());
                tokio::pin!(pending);
                loop {
                    tokio::select! {
                        biased;
                        changed = changes.changed() => {
                            if changed.is_err() || self.plane.validate_delivery(&message).is_err() {
                                return Ok(true);
                            }
                        }
                        _ = self.reads.next(), if !self.reads.is_empty() => (),
                        result = &mut pending => {
                            result?;
                            return Ok(true);
                        }
                    }
                }
            } else if matches!(
                message.notification,
                crate::computation::v1::ControlNotification::Custom { .. }
                    | crate::computation::v1::ControlNotification::BootstrapRequest(_)
            ) {
                anyhow::bail!(
                    "component {} has no handler for a custom control message",
                    self.control.id()
                );
            }
            return Ok(true);
        }
    }

    async fn advance(
        mut self,
        registration: AbortRegistration,
        identity: super::execution::Identity,
    ) -> ControlCompletion {
        let component = self.control.id().clone();
        let generation = self.control.generation();
        let result = identity
            .run(async {
                Abortable::new(
                    async {
                        while self
                            .handle_next()
                            .await
                            .map_err(|error| identity.error(error))?
                        {}
                        Ok(())
                    },
                    registration,
                )
                .await
                .unwrap_or(Err(GraphError::Cancelled))
            })
            .await;
        let next = result
            .as_ref()
            .is_err_and(|error| !error.damages_generation())
            && identity.slot.damage().is_none();
        ControlCompletion {
            component,
            generation,
            result: Ok(result.map_err(anyhow::Error::new)),
            next: next.then_some(self),
        }
    }
}

#[derive(Default)]
struct Operations {
    #[cfg(test)]
    source_schema_capture_test_gate: Option<(
        ComponentId,
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
    )>,
    lifecycle_contexts: BTreeMap<usize, crate::observability::ExecutionContext>,
    futures: FuturesUnordered<BoxFuture<'static, Completion>>,
    active: BTreeMap<usize, Active>,
    starting: Vec<Starting>,
    suspended_starts: BTreeSet<usize>,
    stopping: Vec<Stopping>,
    draining: Vec<Draining>,
    next_drain: u64,
    drain_futures: FuturesUnordered<BoxFuture<'static, DrainCompletion>>,
    /// Handle starts and stops waiting for a conflicting operation, in arrival order.
    handle_requests: VecDeque<PendingHandleRequest>,
    stop_after_abort: BTreeSet<usize>,
    propagated_stop: BTreeSet<usize>,
    exhausted: BTreeSet<usize>,
    quiescing: BTreeSet<usize>,
    paused: BTreeSet<usize>,
    resume_after_quiesce: BTreeSet<usize>,
    invalidated_bindings: BTreeSet<usize>,
    control_futures: FuturesUnordered<BoxFuture<'static, ControlCompletion>>,
    control_handlers:
        BTreeMap<usize, watch::Sender<Option<Arc<dyn crate::computation::v1::ControlHandler>>>>,
    peer_controls: BTreeMap<usize, crate::computation::v1::ComponentControl>,
    control_aborts: BTreeMap<usize, AbortHandle>,
    control_quiescing: BTreeSet<usize>,
    parked_controls: BTreeMap<usize, PeerDriver>,
    pending_creation: BTreeMap<usize, Operation>,
    creation_revision: Option<GraphRevision>,
    creation_dirty: bool,
    resource_revision: Option<GraphRevision>,
    resources_dirty: bool,
    binding_revision: Option<GraphRevision>,
    bindings_dirty: bool,
    pending_auto_start: BTreeMap<usize, PendingActivation>,
    connection_generations:
        BTreeMap<(ComponentId, ComponentId), BTreeMap<super::EdgeDefinition, u64>>,
    reconciliation: Option<ReconciliationReservation>,
    retirements: FuturesUnordered<BoxFuture<'static, RetirementCompletion>>,
    retiring: BTreeSet<usize>,
    /// The graph is stopping for shutdown and is never restarted.
    terminal_stop: bool,
}

struct ReconciliationReservation {
    components: BTreeSet<ComponentId>,
    resources: BTreeSet<super::ResourceId>,
    resource_instances: Vec<super::specification::ResourceScopeIdentity>,
    committed: bool,
}

impl ReconciliationReservation {
    fn permits(&self, graph: &ComputationGraph, command: &Command) -> bool {
        let disjoint = |selection: &GraphSelection| {
            select(graph, selection).map_or(true, |selected| {
                selected.iter().all(|index| {
                    !self
                        .components
                        .contains(graph.nodes[*index].descriptor.id())
                })
            })
        };
        let observed = graph.observed();
        let stoppable = |id: &ComponentId| {
            !self.components.contains(id)
                || self.committed
                    && observed
                        .components
                        .get(id)
                        .is_some_and(|node| !node.started)
        };
        match command {
            Command::RetiredResources(_)
            | Command::RecoveryReport { .. }
            | Command::Preview { .. }
            | Command::Health { .. }
            | Command::ObserveResources { .. }
            | Command::ObservePlugin { .. }
            | Command::ProtectComponents { .. } => true,
            #[cfg(test)]
            Command::AutoStart => true,
            #[cfg(test)]
            Command::SourceSchemaCaptureTestGate { .. } => true,
            Command::ForceCancel { .. } => true,
            Command::Start { selection, .. } | Command::Quiesce { selection, .. } => {
                disjoint(selection)
            }
            Command::Stop { selection, .. } => select(graph, selection).map_or(true, |selected| {
                selected
                    .iter()
                    .all(|index| stoppable(graph.nodes[*index].descriptor.id()))
            }),
            Command::HandleStart { component, .. } | Command::ControlHandler { component, .. } => {
                !self.components.contains(component)
            }
            Command::HandleStop { component, .. } => stoppable(component),
            Command::ControlConnections {
                consumer: Some((component, generation)),
                connections,
                subscriptions: true,
                ..
            } => {
                observed.components.get(component).is_some_and(|node| {
                    node.generation == *generation && node.realization == RealizationState::Creating
                }) && (self.committed
                    || !self.components.contains(component)
                        && connections
                            .iter()
                            .all(|(from, _)| !self.components.contains(from)))
            }
            Command::StartMembers { members, .. } => {
                members.keys().all(|id| !self.components.contains(id))
            }
            Command::StopMembers { members, .. } => members.keys().all(stoppable),
            Command::Add { addition, .. } => {
                let reserved = |id: &super::ResourceId| {
                    self.resources.contains(id)
                        || graph.resource_handles.get(id).is_some_and(|handle| {
                            self.resource_instances
                                .iter()
                                .any(|identity| identity.matches(handle))
                        })
                };
                let dependencies_clear = match &addition.definition.construction {
                    super::ComponentConstruction::Factory(specification) => {
                        specification
                            .dependencies
                            .values()
                            .flatten()
                            .all(|id| !reserved(id))
                            && specification
                                .configuration
                                .values()
                                .all(|value| !value.resources().into_iter().any(reserved))
                    }
                    super::ComponentConstruction::External { .. } => true,
                };
                self.committed
                    && !self
                        .components
                        .contains(addition.definition.descriptor.id())
                    && addition
                        .resources
                        .iter()
                        .all(|resource| !self.resources.contains(&resource.id))
                    && addition.bindings.resources.keys().all(|id| !reserved(id))
                    && dependencies_clear
                    && (!self
                        .resources
                        .iter()
                        .any(|id| graph.tasks.resources.contains(id))
                        || addition.bindings.resources.is_empty())
                    && addition.bindings.resources.values().all(|handle| {
                        !self
                            .resource_instances
                            .iter()
                            .any(|identity| identity.matches(handle))
                            && !graph.resource_handles.iter().any(|(id, current)| {
                                self.resources.contains(id)
                                    && (current.same_instance(handle)
                                        || super::resources::same_provider(current, handle))
                            })
                    })
            }
            _ => false,
        }
    }
}

impl Operations {
    fn dependencies_changed(&mut self) {
        self.creation_dirty = true;
        self.resources_dirty = true;
        self.bindings_dirty = true;
    }

    fn complete_retirement(
        &mut self,
        graph: &ComputationGraph,
        completion: RetirementCompletion,
    ) -> GraphResult<()> {
        let RetirementCompletion { slot, result } = completion;
        if let Err(error) = &result {
            log::error!("Retained retirement failed: {error}");
            let mut affected = self.retiring.clone();
            if let Some(slot) = slot {
                if let Some(index) = graph
                    .ids
                    .get(&slot.id)
                    .filter(|index| Arc::ptr_eq(&graph.components[**index], &slot))
                {
                    affected.insert(*index);
                }
            }
            for index in &affected {
                if graph.components[*index].damage().is_some() {
                    if let Some(active) = self.active.get(index) {
                        if !active.operation.is_cleanup() {
                            active.abort.abort();
                            self.stop_after_abort.insert(*index);
                        }
                    }
                    if let Some(abort) = self.control_aborts.get(index) {
                        abort.abort();
                    }
                    self.propagated_stop.insert(*index);
                }
            }
            update(graph, |state| {
                for index in &affected {
                    let slot = &graph.components[*index];
                    if let Some(cause) = slot.damage() {
                        if let Some(node) = state.components.get_mut(&slot.id) {
                            node.failure = Some(failure(
                                GraphError::Reported { cause },
                                FailurePhase::Removal,
                            ));
                            node.lifecycle = ComponentLifecycle::Failed;
                            node.health = ComponentHealth::Unavailable;
                        }
                    }
                }
            });
            for index in affected {
                if graph.components[index].damage().is_some() {
                    if let Err(error) = self.propagate(graph, index) {
                        log::error!("Cannot propagate retirement quarantine: {error}");
                    }
                }
            }
        }
        result
    }

    /// Whether a lifecycle group or retirement reserves any of `selected`.
    ///
    /// A start group reserves only members it has yet to settle or whose
    /// `Start` is still running. Settled members (blocked, not created, already
    /// running) wait for their own later activation, so an unfinished sibling's
    /// Start, possibly waiting on those members, must not keep them reserved.
    fn conflicts(&self, selected: &BTreeSet<usize>, starts: bool) -> bool {
        !selected.is_disjoint(&self.retiring)
            || (starts
                && self.starting.iter().any(|group| {
                    selected.iter().any(|index| {
                        group.pending.contains(index)
                            || group.selected.contains(index)
                                && self
                                    .active
                                    .get(index)
                                    .is_some_and(|active| active.operation == Operation::Start)
                    })
                }))
            || self
                .stopping
                .iter()
                .any(|group| !group.selected.is_disjoint(selected))
            || self
                .draining
                .iter()
                .any(|group| group.feedback.is_some() || !group.selected.is_disjoint(selected))
    }

    fn begin_drain(
        &mut self,
        graph: &ComputationGraph,
        selected: BTreeSet<usize>,
        reply: DrainReply,
    ) {
        if self.conflicts(&selected, false) {
            reply.reject(GraphError::OperationInProgress);
            return;
        }
        let Some(next) = self.next_drain.checked_add(1) else {
            reply.reject(topology("drain operation identity exhausted"));
            return;
        };
        let Some(deadline) = tokio::time::Instant::now().checked_add(graph.cleanup_timeout) else {
            reply.reject(topology("drain deadline is no longer representable"));
            return;
        };
        self.next_drain = next;
        let feedback =
            if let Some(activity) = graph.feedback.as_ref().filter(|_| {
                selected.len() == graph.ids.len() && matches!(reply, DrainReply::Stop(_))
            }) {
                let mut producers = BTreeSet::new();
                // Validate all bindings before fencing anything.
                let admissions = match selected
                    .iter()
                    .map(|&index| {
                        let contract = graph.components[index].recovery_contract()?;
                        if contract.source_admission.is_none()
                            && matches!(
                                graph.nodes[index].role,
                                super::super::ComponentRole::Source
                                    | super::super::ComponentRole::Service
                            )
                        {
                            producers.insert(index);
                        }
                        Ok((index, contract.source_admission))
                    })
                    .collect::<GraphResult<Vec<_>>>()
                {
                    Ok(admissions) => admissions,
                    Err(error) => {
                        reply.reject(error);
                        return;
                    }
                };
                activity.begin();
                for (index, admission) in admissions {
                    if let Some(admission) = admission {
                        admission.wake_feedback();
                        update(graph, |state| {
                            let node = state
                                .components
                                .get_mut(graph.nodes[index].descriptor.id())
                                .expect("component");
                            node.lifecycle = ComponentLifecycle::Quiescing;
                            node.transition_time = Utc::now();
                        });
                    }
                }
                for &index in &producers {
                    self.pause_for_drain(graph, index, false);
                }
                Some(FeedbackDrain {
                    producers,
                    waiting: None,
                    sealed: false,
                })
            } else {
                None
            };
        self.suspended_starts.extend(&selected);
        if matches!(reply, DrainReply::Stop(_)) {
            for index in &selected {
                // Observers are not delivery obligations: the drain must not
                // wait for one that is not reading.
                graph.components[*index].set_observers_released(true);
                self.pending_auto_start.remove(index);
                self.supersede_queued_starts(graph.nodes[*index].descriptor.id());
            }
        }
        self.draining.push(Draining {
            feedback,
            id: next,
            pending: selected.clone(),
            selected,
            waiting: BTreeMap::new(),
            deadline,
            reply,
        });
    }

    fn next_drain_deadline(&self) -> Option<tokio::time::Instant> {
        self.draining.iter().map(|group| group.deadline).min()
    }

    fn pause_for_drain(&mut self, graph: &ComputationGraph, index: usize, temporary: bool) {
        if let Some(active) = self
            .active
            .get(&index)
            .filter(|active| active.operation == Operation::Process)
        {
            self.quiescing.insert(index);
            // A new drain supersedes the previous drain's withdrawn pause request.
            self.resume_after_quiesce.remove(&index);
            active
                .pause_component
                .store(temporary, std::sync::atomic::Ordering::Release);
            active.quiesce.send_replace(true);
            update(graph, |state| {
                state
                    .components
                    .get_mut(graph.nodes[index].descriptor.id())
                    .expect("component")
                    .lifecycle = ComponentLifecycle::Quiescing;
            });
        }
    }

    /// A quiescing producer can stay blocked on a consumer that no longer
    /// processes, such as a query stopped before shutdown. Nothing restarts
    /// behind a terminal stop, so such a producer abandons its blocked send.
    fn release_blocked_sends(&self, graph: &ComputationGraph, index: usize) {
        let Some(active) = self.active.get(&index) else {
            return;
        };
        let stalled = graph.edges.values().any(|edge| {
            graph.ids[&edge.definition.from.component] == index
                && !self
                    .active
                    .get(&graph.ids[&edge.definition.to.component])
                    .is_some_and(|consumer| consumer.operation == Operation::Process)
        });
        if stalled
            && !active
                .released_sends
                .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            active.quiesce.send_replace(true);
        }
    }

    fn resume_quiescing(&mut self, graph: &ComputationGraph, selected: &BTreeSet<usize>) {
        for index in selected {
            if self.quiescing.contains(index) {
                if let Some(active) = self.active.get(index) {
                    active.quiesce.send_replace(false);
                    self.resume_after_quiesce.insert(*index);
                    update(graph, |state| {
                        let node = state
                            .components
                            .get_mut(graph.nodes[*index].descriptor.id())
                            .expect("component");
                        if node.failure.is_none() {
                            node.lifecycle = ComponentLifecycle::Running;
                        }
                    });
                }
            }
        }
    }

    fn fail_drain(&mut self, graph: &ComputationGraph, group: Draining, error: GraphError) {
        if let Some(abort) = group
            .feedback
            .as_ref()
            .and_then(|feedback| feedback.waiting.as_ref())
        {
            abort.abort();
        }
        for abort in group.waiting.values() {
            abort.abort();
        }
        for index in &group.selected {
            self.suspended_starts.remove(index);
            if matches!(group.reply, DrainReply::Stop(_)) {
                graph.components[*index].set_observers_released(false);
            }
        }
        self.resume_quiescing(graph, &group.selected);
        let ids = group
            .selected
            .iter()
            .map(|index| graph.nodes[*index].descriptor.id().clone())
            .collect();
        let error = match reconcile::resume(graph, self, &ids) {
            Ok(()) => error,
            Err(cleanup) => GraphError::Cleanup {
                primary: Some(Box::new(error)),
                errors: vec![cleanup],
            },
        };
        group.reply.reject(error);
    }

    fn complete_drain(&mut self, graph: &ComputationGraph, completion: DrainCompletion) {
        let Some(position) = self
            .draining
            .iter()
            .position(|group| group.id == completion.group)
        else {
            return;
        };
        let Some(index) = completion.index else {
            let feedback = self.draining[position]
                .feedback
                .as_mut()
                .expect("feedback drain");
            feedback.waiting = None;
            match completion.result {
                Ok(()) => {
                    feedback.sealed = true;
                    for index in self.draining[position].selected.clone() {
                        self.pause_for_drain(graph, index, false);
                    }
                }
                Err(error) => {
                    let group = self.draining.remove(position);
                    self.fail_drain(graph, group, error);
                }
            }
            return;
        };
        self.draining[position].waiting.remove(&index);
        match completion.result {
            Ok(()) => self.pause_for_drain(
                graph,
                index,
                matches!(self.draining[position].reply, DrainReply::Quiesce(_)),
            ),
            Err(error) => {
                let group = self.draining.remove(position);
                self.fail_drain(graph, group, error);
            }
        }
    }

    fn advance_drains(
        &mut self,
        graph: &ComputationGraph,
        controls: &PipeGuard,
    ) -> GraphResult<()> {
        for mut group in std::mem::take(&mut self.draining) {
            // A failed consumer cannot satisfy an already installed handled
            // drain. Retain its actual cause instead of waiting for the deadline.
            // A rejected control notification that did not damage the
            // generation only degrades the component; it does not prevent the
            // drain. Any other recorded failure does.
            if let Some(cause) = group.selected.iter().find_map(|index| {
                if group.feedback.is_none() && !group.waiting.contains_key(index) {
                    return None;
                }
                let observed = graph.observed();
                let node = &observed.components[graph.nodes[*index].descriptor.id()];
                node.failure
                    .as_ref()
                    .filter(|failure| {
                        node.lifecycle == ComponentLifecycle::Failed
                            || failure.phase != FailurePhase::Control
                    })
                    .map(|failure| failure.cause.clone())
            }) {
                self.fail_drain(graph, group, GraphError::Reported { cause });
                continue;
            }
            if tokio::time::Instant::now() >= group.deadline {
                self.fail_drain(graph, group, GraphError::ReconciliationTimeout);
                continue;
            }
            let result = (|| {
                if let Some(feedback) = &mut group.feedback {
                    if feedback.sealed {
                        group.pending.retain(|index| {
                            self.active
                                .get(index)
                                .is_some_and(|active| active.operation == Operation::Process)
                        });
                    } else if feedback.waiting.is_none()
                        && !feedback.producers.iter().any(|index| {
                            self.active
                                .get(index)
                                .is_some_and(|active| active.operation == Operation::Process)
                        })
                    {
                        let activity = graph.feedback.as_ref().expect("feedback enabled").clone();
                        let pipes = controls
                            .0
                            .iter()
                            .map(|(edge, control)| (*edge, control.clone()))
                            .collect::<Vec<_>>();
                        let deadline = group.deadline;
                        let id = group.id;
                        let identity = super::execution::GraphIdentity {
                            graph: graph.snapshot.id.clone(),
                            run_epoch: graph.observed().run_epoch,
                            phase: FailurePhase::Stop,
                        };
                        let (abort, registration) = AbortHandle::new_pair();
                        let joined = graph.tasks.drains.spawn(
                            identity.clone(),
                            abort.clone(),
                            async move {
                                let result = identity
                                    .run(async {
                                        Abortable::new(
                                            tokio::time::timeout_at(deadline, async {
                                                loop {
                                                    let changed = activity.changed.notified();
                                                    tokio::pin!(changed);
                                                    changed.as_mut().enable();
                                                    if let Some(epoch) = activity.idle_epoch() {
                                                        let mut idle = true;
                                                        for (edge, pipe) in &pipes {
                                                            if !pipe.is_idle().await.map_err(
                                                                |source| GraphError::Pipe {
                                                                    edge: *edge,
                                                                    source,
                                                                },
                                                            )? {
                                                                idle = false;
                                                                break;
                                                            }
                                                        }
                                                        if idle && activity.seal(epoch) {
                                                            return Ok(());
                                                        }
                                                    }
                                                    changed.await;
                                                }
                                            }),
                                            registration,
                                        )
                                        .await
                                        .map_err(|_| GraphError::Cancelled)?
                                        .map_err(|_| GraphError::ReconciliationTimeout)?
                                    })
                                    .await;
                                DrainCompletion {
                                    group: id,
                                    index: None,
                                    result,
                                }
                            },
                        )?;
                        feedback.waiting = Some(abort);
                        self.drain_futures.push(
                            async move {
                                joined.await.unwrap_or_else(|error| DrainCompletion {
                                    group: id,
                                    index: None,
                                    result: Err(error),
                                })
                            }
                            .boxed(),
                        );
                    }
                    return Ok(());
                }
                // Stable registration indices need not follow dependencies.
                // Removing an upstream must unblock its consumers in this pass.
                for index in graph.order.iter().copied() {
                    if !group.pending.contains(&index) {
                        continue;
                    }
                    if group.waiting.contains_key(&index) {
                        continue;
                    }
                    let processing = self
                        .active
                        .get(&index)
                        .is_some_and(|active| active.operation == Operation::Process);
                    if !processing {
                        group.pending.remove(&index);
                        continue;
                    }
                    if self.quiescing.contains(&index)
                        && !self.resume_after_quiesce.contains(&index)
                    {
                        if self.terminal_stop && matches!(group.reply, DrainReply::Stop(_)) {
                            self.release_blocked_sends(graph, index);
                        }
                        continue;
                    }
                    let incoming: Vec<_> = graph
                        .edges
                        .iter()
                        .filter(|(edge_index, edge)| {
                            graph.ids[&edge.definition.to.component] == index
                                && group
                                    .selected
                                    .contains(&graph.ids[&edge.definition.from.component])
                                && !self.invalidated_bindings.contains(edge_index)
                        })
                        .collect();
                    if incoming.iter().any(|(_, edge)| {
                        group
                            .pending
                            .contains(&graph.ids[&edge.definition.from.component])
                    }) {
                        continue;
                    }
                    let mut drains = Vec::new();
                    for (&edge_index, edge) in incoming {
                        let from = graph.ids[&edge.definition.from.component];
                        let progress = if let Some(active) = self.active.get(&from) {
                            active
                                .outputs
                                .iter()
                                .find(|(edge, _)| *edge == edge_index)
                                .map(|(_, progress)| progress.clone())
                        } else {
                            graph.components[from]
                                .take()?
                                .outputs
                                .iter()
                                .find(|output| output.edge == edge_index)
                                .map(|output| output.progress.clone())
                        };
                        if let Some(progress) = progress {
                            let control = controls
                                .0
                                .get(&edge_index)
                                .cloned()
                                .ok_or_else(|| topology("bound edge has no drain control"))?;
                            drains.push((progress, control));
                        }
                    }
                    if drains.is_empty() {
                        self.pause_for_drain(
                            graph,
                            index,
                            matches!(group.reply, DrainReply::Quiesce(_)),
                        );
                        if self.terminal_stop && matches!(group.reply, DrainReply::Stop(_)) {
                            self.release_blocked_sends(graph, index);
                        }
                        continue;
                    }
                    let id = group.id;
                    let deadline = group.deadline;
                    let slot = graph.components[index].clone();
                    let identity = super::execution::Identity {
                        epoch: graph.observed().components[&slot.id].operation,
                        slot,
                        phase: FailurePhase::Stop,
                        action: "drain inputs",
                    };
                    let (abort, registration) = AbortHandle::new_pair();
                    let joined =
                        graph
                            .tasks
                            .drains
                            .spawn(identity.clone(), abort.clone(), async move {
                                let result = identity
                                    .run(async {
                                        Abortable::new(
                                            async {
                                                tokio::time::timeout_at(deadline, async {
                                                    for (progress, control) in drains {
                                                        progress.drained(control.as_ref()).await?;
                                                    }
                                                    Ok(())
                                                })
                                                .await
                                                .map_err(|_| GraphError::ReconciliationTimeout)?
                                            },
                                            registration,
                                        )
                                        .await
                                        .unwrap_or(Err(GraphError::Cancelled))
                                    })
                                    .await;
                                DrainCompletion {
                                    group: id,
                                    index: Some(index),
                                    result,
                                }
                            })?;
                    group.waiting.insert(index, abort);
                    self.drain_futures.push(
                        async move {
                            joined.await.unwrap_or_else(|error| DrainCompletion {
                                group: id,
                                index: Some(index),
                                result: Err(error),
                            })
                        }
                        .boxed(),
                    );
                }
                Ok(())
            })();
            if let Err(error) = result {
                self.fail_drain(graph, group, error);
            } else if group.pending.is_empty() {
                for index in &group.selected {
                    self.suspended_starts.remove(index);
                }
                match group.reply {
                    DrainReply::Stop(reply) => self.begin_stop(graph, group.selected, reply)?,
                    DrainReply::Quiesce(reply) => {
                        let _ = reply.send(Ok(group
                            .selected
                            .iter()
                            .map(|index| graph.nodes[*index].descriptor.id().clone())
                            .collect()));
                    }
                }
            } else {
                self.draining.push(group);
            }
        }
        Ok(())
    }

    fn attach_control(&mut self, graph: &ComputationGraph, index: usize) -> GraphResult<()> {
        let slot = &graph.components[index];
        if slot.damage().is_some() {
            return Ok(());
        }
        let handler = slot
            .handler
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(control) = self.peer_controls.get(&index) {
            if control.generation() == slot.generation {
                if let Some(handler) = handler {
                    if let Some(handlers) = self.control_handlers.get(&index) {
                        handlers.send_replace(Some(handler));
                    }
                }
                return Ok(());
            }
        }
        let ports = slot.take()?.bootstrap.clone();
        let (control, inbox) = graph.peers.attach(slot.id.clone(), slot.generation)?;
        if let Some(previous) = self.control_aborts.remove(&index) {
            previous.abort();
        }
        let (handlers, handler) = watch::channel(handler);
        self.control_handlers.insert(index, handlers);
        self.peer_controls.insert(index, control.clone());
        self.launch_control(
            graph,
            index,
            PeerDriver {
                plane: graph.peers.clone(),
                control,
                inbox,
                handler,
                ports,
                catalogue: crate::computation::v1::OutputCatalogue::from_publications(
                    graph.registry.subscribe(),
                    graph.state.subscribe(),
                ),
                reads: FuturesUnordered::new(),
            },
        )?;
        Ok(())
    }

    fn launch_control(
        &mut self,
        graph: &ComputationGraph,
        index: usize,
        driver: PeerDriver,
    ) -> GraphResult<()> {
        let slot = graph.components[index].clone();
        let component = slot.id.clone();
        let generation = slot.generation;
        let identity = super::execution::Identity {
            slot,
            epoch: graph.observed().components[&component].operation,
            phase: FailurePhase::Control,
            action: "control notification",
        };
        let (abort, registration) = AbortHandle::new_pair();
        self.control_aborts.insert(index, abort.clone());
        let joined = graph.tasks.controls.spawn(
            identity.clone(),
            abort,
            driver.advance(registration, identity),
        )?;
        self.control_futures.push(
            async move {
                joined.await.unwrap_or_else(|error| ControlCompletion {
                    component,
                    generation,
                    result: Ok(Err(error.into())),
                    next: None,
                })
            }
            .boxed(),
        );
        Ok(())
    }

    fn complete_control(&mut self, graph: &ComputationGraph, completed: ControlCompletion) {
        let Some(&index) = graph.ids.get(&completed.component) else {
            return;
        };
        if graph.components[index].generation != completed.generation {
            return;
        }
        self.control_aborts.remove(&index);
        if let Some(next) = completed.next {
            if self.control_quiescing.contains(&index) {
                self.parked_controls.insert(index, next);
            } else if graph.components[index].damage().is_none() {
                if let Err(error) = self.launch_control(graph, index, next) {
                    log::error!("Cannot resume component control: {error}");
                }
            }
        }
        if let Ok(Err(source)) = completed.result {
            let error = match source.downcast::<GraphError>() {
                Ok(error) => error,
                Err(source) => GraphError::Component {
                    component: completed.component.clone(),
                    operation: "control notification",
                    source,
                },
            };
            if matches!(error.underlying(), GraphError::Cancelled) {
                return;
            }
            let damaged = error.damages_generation();
            let error = if damaged {
                graph.components[index].preserve_failure(error)
            } else {
                error
            };
            if damaged {
                if let Some(active) = self.active.get(&index) {
                    if !active.operation.is_cleanup() {
                        active.abort.abort();
                        self.stop_after_abort.insert(index);
                    }
                    self.propagated_stop.insert(index);
                }
                if let Some(abort) = self.control_aborts.get(&index) {
                    abort.abort();
                }
            }
            let failure = failure(error, FailurePhase::Control);
            update(graph, |state| {
                let node = state
                    .components
                    .get_mut(&completed.component)
                    .expect("component");
                node.health = if damaged {
                    node.lifecycle = ComponentLifecycle::Failed;
                    ComponentHealth::Unavailable
                } else {
                    ComponentHealth::Degraded
                };
                node.failure = Some(failure);
                node.transition_time = Utc::now();
            });
            if damaged {
                if let Err(error) = self.propagate(graph, index) {
                    log::error!("Cannot propagate quarantined control failure: {error}");
                }
            }
        }
    }

    fn forget_control(&mut self, index: usize) {
        if let Some(abort) = self.control_aborts.remove(&index) {
            abort.abort();
        }
        self.peer_controls.remove(&index);
        self.control_handlers.remove(&index);
        self.control_quiescing.remove(&index);
        self.parked_controls.remove(&index);
        self.pending_creation.remove(&index);
        self.pending_auto_start.remove(&index);
    }

    fn refresh_connections(&mut self, graph: &ComputationGraph) -> GraphResult<()> {
        self.refresh_connections_for(graph, &graph.snapshot)
    }

    fn refresh_connections_for(
        &mut self,
        graph: &ComputationGraph,
        snapshot: &GraphSnapshot,
    ) -> GraphResult<()> {
        let observed = graph.observed();
        let mut current: BTreeMap<_, BTreeMap<_, _>> = BTreeMap::new();
        for edge in snapshot.edges.iter() {
            current
                .entry((
                    edge.definition.from.component.clone(),
                    edge.definition.to.component.clone(),
                ))
                .or_default()
                .insert(
                    edge.definition.clone(),
                    observed
                        .relationships
                        .get(&edge.definition)
                        .map_or(0, |state| state.generation),
                );
        }
        for pair in snapshot
            .control_connections
            .iter()
            .chain(snapshot.subscriptions.iter())
        {
            current.entry(pair.clone()).or_default();
        }
        let rebound: Vec<_> = current
            .iter()
            .filter(|(pair, bindings)| {
                self.connection_generations
                    .get(*pair)
                    .is_some_and(|previous| previous != *bindings)
            })
            .map(|(pair, _)| pair.clone())
            .collect();
        graph
            .peers
            .sync_connections(current.keys().cloned(), rebound)?;
        self.connection_generations = current;
        Ok(())
    }

    fn defer_creation(
        &mut self,
        graph: &ComputationGraph,
        index: usize,
        operation: Operation,
        waiting: Vec<super::super::DependencyWait>,
    ) -> CreationOutcome {
        self.pending_creation.insert(index, operation);
        let id = graph.nodes[index].descriptor.id();
        let current = graph.observed();
        let unchanged = current.components[id].realization == RealizationState::Blocked
            && current.components[id].waiting_for == waiting;
        let outcome = CreationOutcome::Blocked {
            dependencies: waiting
                .iter()
                .filter_map(|dependency| match dependency {
                    super::super::DependencyWait::Component { id } => Some(id.clone()),
                    _ => None,
                })
                .collect(),
            resources: waiting
                .iter()
                .filter_map(|dependency| match dependency {
                    super::super::DependencyWait::Resource { id } => Some(id.clone()),
                    _ => None,
                })
                .collect(),
        };
        if !unchanged {
            update(graph, |state| {
                let node = state.components.get_mut(id).expect("declared component");
                node.realization = RealizationState::Blocked;
                node.waiting_for = waiting;
                node.transition_time = Utc::now();
                if let Some(report) = &mut state.deployment {
                    let report = Arc::make_mut(report);
                    report.components.insert(id.clone(), outcome.clone());
                    report.summary = OperationSummary::CompletedWithFailures;
                }
            });
        }
        outcome
    }

    fn advance_additions(&mut self, graph: &ComputationGraph) -> GraphResult<()> {
        for (index, driver) in std::mem::take(&mut self.parked_controls) {
            self.control_quiescing.remove(&index);
            if graph.ids.get(driver.control.id()) == Some(&index)
                && graph.components[index].generation == driver.control.generation()
                && graph.components[index].damage().is_none()
            {
                if let Err(error) = self.launch_control(graph, index, driver) {
                    self.complete_control(
                        graph,
                        ControlCompletion {
                            component: graph.components[index].id.clone(),
                            generation: graph.components[index].generation,
                            result: Ok(Err(error.into())),
                            next: None,
                        },
                    );
                }
            }
        }
        if graph.retirement_active() {
            return Ok(());
        }
        let pending =
            if self.creation_dirty || self.creation_revision != Some(graph.snapshot.revision) {
                self.creation_dirty = false;
                self.creation_revision = Some(graph.snapshot.revision);
                std::mem::take(&mut self.pending_creation)
            } else {
                BTreeMap::new()
            };
        for (index, operation) in pending {
            let id = graph.nodes[index].descriptor.id();
            if graph.ids.get(id) != Some(&index)
                || graph.observed().components[id].failure.is_some()
            {
                continue;
            }
            if self.active.contains_key(&index)
                || self.conflicts(&BTreeSet::from([index]), true)
                || self
                    .reconciliation
                    .as_ref()
                    .is_some_and(|reservation| reservation.components.contains(id))
            {
                self.pending_creation.insert(index, operation);
                continue;
            }
            let waiting = creation_dependencies(graph, index);
            if !waiting.is_empty() {
                self.defer_creation(graph, index, operation, waiting);
                continue;
            }
            if let Err(error) = self
                .attach_control(graph, index)
                .and_then(|_| self.launch(graph, index, operation))
            {
                let failure = failure(error, FailurePhase::Creation);
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("declared component");
                    node.realization = RealizationState::CreationFailed;
                    node.failure = Some(failure);
                });
            }
        }
        let newly_ready: Vec<_> = graph
            .observed()
            .components
            .iter()
            .filter(|(id, node)| {
                !node.started
                    && node.failure.is_none()
                    && matches!(
                        node.lifecycle,
                        ComponentLifecycle::Starting | ComponentLifecycle::Running
                    )
                    && graph.ids.get(*id).is_some_and(|index| {
                        self.active
                            .get(index)
                            .is_some_and(|active| active.operation == Operation::Process)
                    })
                    && graph.components[graph.ids[*id]]
                        .processing_ready
                        .load(std::sync::atomic::Ordering::Acquire)
                    && (!graph.components[graph.ids[*id]]
                        .requires_readiness
                        .load(std::sync::atomic::Ordering::Acquire)
                        || graph.peers.is_ready(id, node.generation))
            })
            .map(|(id, _)| id.clone())
            .collect();
        if !newly_ready.is_empty() {
            update(graph, |state| {
                for id in &newly_ready {
                    let node = state.components.get_mut(id).expect("ready component");
                    node.started = true;
                    node.lifecycle = ComponentLifecycle::Running;
                }
            });
            for id in newly_ready {
                self.notify_availability(
                    graph.ids[&id],
                    crate::computation::v1::ControlNotification::Available,
                );
            }
        }
        let eligible = |index: &usize| {
            let id = graph.nodes[*index].descriptor.id();
            let observed = graph.observed();
            graph.ids.get(id) == Some(index)
                && observed.components[id].realization == RealizationState::Created
                && observed.components[id].failure.is_none()
                && !graph.deferred_activation.contains(id)
                && !self.conflicts(&BTreeSet::from([*index]), true)
                && binding_dependencies(graph, id).is_empty()
                && !graph.snapshot.edges.iter().any(|edge| {
                    edge.definition.to.component == *id
                        && edge.policy.activation == ActivationCoupling::RequiresRunning
                        && observed.components[&edge.definition.from.component].lifecycle
                            != ComponentLifecycle::Running
                })
                && self.readiness_satisfied(graph, id)
        };
        let guarded: Vec<_> = self
            .pending_auto_start
            .iter()
            .filter(|(index, intent)| {
                intent
                    .cancellation
                    .as_ref()
                    .is_some_and(|guard| guard.is_cancelled() || eligible(index))
            })
            .map(|(index, intent)| (*index, intent.clone()))
            .collect();
        let guarded_indices: BTreeSet<_> = guarded.iter().map(|(index, _)| *index).collect();
        let force = self.pending_auto_start.iter().any(|(index, intent)| {
            intent.cancellation.is_none() && intent.force && eligible(index)
        });
        let ready: BTreeSet<_> = self
            .pending_auto_start
            .iter()
            .filter(|(index, intent)| {
                intent.cancellation.is_none() && intent.force == force && eligible(index)
            })
            .map(|(index, _)| *index)
            .collect();
        self.pending_auto_start.retain(|index, _| {
            let id = graph.nodes[*index].descriptor.id();
            graph.ids.get(id) == Some(index)
                && !ready.contains(index)
                && !guarded_indices.contains(index)
        });
        for (index, intent) in guarded {
            if !intent
                .cancellation
                .as_ref()
                .is_some_and(|guard| guard.is_cancelled())
            {
                self.begin_start_with_cancellation(
                    graph,
                    BTreeSet::from([index]),
                    None,
                    intent.force,
                    intent.cancellation,
                );
            }
        }
        if !ready.is_empty() {
            self.begin_start(graph, ready, None, force);
        }
        Ok(())
    }

    fn readiness_satisfied(&self, graph: &ComputationGraph, id: &ComponentId) -> bool {
        !graph.snapshot.readiness_required.contains(id)
            || ((graph
                .snapshot
                .edges
                .iter()
                .any(|edge| edge.definition.from.component == *id)
                || graph
                    .snapshot
                    .control_connections
                    .iter()
                    .chain(graph.snapshot.subscriptions.iter())
                    .any(|(from, _)| from == id))
                && graph.peers.downstream_ready(id))
    }

    fn notify_availability(
        &self,
        index: usize,
        notification: crate::computation::v1::ControlNotification,
    ) {
        if let Some(control) = self.peer_controls.get(&index) {
            if let Err(error) = control.publish_status(
                crate::computation::v1::ControlDirection::Upstream,
                notification.clone(),
            ) {
                log::warn!(
                    "Upstream availability notification failed for {}: {error}",
                    control.id()
                );
            }
            if let Err(error) = control.publish_status(
                crate::computation::v1::ControlDirection::Downstream,
                notification,
            ) {
                log::warn!(
                    "Peer availability notification failed for {}: {error}",
                    control.id()
                );
            }
        }
    }

    fn launch(
        &mut self,
        graph: &ComputationGraph,
        index: usize,
        operation: Operation,
    ) -> GraphResult<()> {
        if matches!(operation, Operation::Create | Operation::Reconfigure) {
            self.pending_creation.remove(&index);
        }
        self.launch_cleanup(graph, index, operation, None)
    }

    fn launch_cleanup(
        &mut self,
        graph: &ComputationGraph,
        index: usize,
        operation: Operation,
        retirement: Option<Retirement>,
    ) -> GraphResult<()> {
        self.launch_guarded(graph, index, operation, retirement, None)
    }

    fn launch_guarded(
        &mut self,
        graph: &ComputationGraph,
        index: usize,
        operation: Operation,
        retirement: Option<Retirement>,
        start_guard: Option<crate::computation::instance::StartupCancellation>,
    ) -> GraphResult<()> {
        if operation == Operation::Create {
            self.attach_control(graph, index)?;
        }
        let slot = &graph.components[index];
        if !operation.is_cleanup() {
            if let Some(cause) = slot.damage() {
                return Err(GraphError::Reported { cause });
            }
        }
        let recovery = if matches!(operation, Operation::Start | Operation::Process) {
            graph.validate_recovery_activation(&slot.id)
        } else {
            Ok(None)
        };
        if operation == Operation::Start {
            graph.peers.reset_ready(&slot.id, slot.generation)?;
        }
        if operation == Operation::Start {
            let contract = slot.recovery_contract()?;
            graph.start_subscriber(
                &slot.id,
                contract
                    .committed_progress
                    .or(contract.volatile_input_progress),
            )?;
        }
        let port_view = if matches!(operation, Operation::Start | Operation::Process) {
            graph.port_view(&slot.id)
        } else {
            None
        };
        let mut lease = slot.take()?;
        let outputs = lease
            .outputs
            .iter()
            .map(|output| (output.edge, output.progress.clone()))
            .collect();
        let node = graph.nodes[index].clone();
        let generation = slot.generation;
        let observations = graph
            .observability
            .telemetry
            .observations(
                node.descriptor.id().clone(),
                node.role,
                drasi_contracts::ComponentSemanticKind::for_component(node.role, &node.descriptor),
                generation.0,
            )
            .map_err(|error| component_error(&node, "bind operation telemetry", error.into()))?;
        if let Some(specification) = graph.snapshot.specifications.get(&slot.id) {
            observations
                .bind_implementation(&specification.implementation)
                .map_err(|error| {
                    component_error(&node, "bind implementation telemetry", error.into())
                })?;
        }
        #[cfg(feature = "test-support")]
        if operation == Operation::Start {
            lease
                .component
                .bind_query_test_support(&graph.inspector(), generation);
        }
        let epoch = OperationEpoch(
            graph.observed().components[&slot.id]
                .operation
                .0
                .checked_add(1)
                .ok_or_else(|| topology("component operation epoch exhausted"))?,
        );
        if operation == Operation::Create {
            let _changed = MetadataChange(slot);
            *slot
                .construction_reservation
                .lock()
                .unwrap_or_else(|error| {
                    log::error!(
                        "Construction reservation publication is poisoned: {}",
                        slot.id
                    );
                    error.into_inner()
                }) = Some(epoch);
        }
        let timeout = graph.cleanup_timeout;
        let construction_timeout = graph.construction_timeout;
        let activation_timeout = graph.activation_timeout;
        let declarations = graph.snapshot.resources.clone();
        let resources = graph.resource_handles.clone();
        let scope = graph.execution_scope.clone();
        let graph_id = graph.snapshot.id.clone();
        // Keep construction/update context out of processing/continuation futures.
        let observability = (matches!(operation, Operation::Create | Operation::Reconfigure)
            || (operation == Operation::Start && lease.pending_update.is_some()))
        .then(|| {
            Box::new(crate::observability::RuntimeObservability {
                logging: graph.observability.logging.clone(),
                telemetry: graph.observability.telemetry.component(
                    node.descriptor.id().clone(),
                    node.role,
                    drasi_contracts::ComponentSemanticKind::for_component(
                        node.role,
                        &node.descriptor,
                    ),
                ),
            })
        });
        let output_catalogue = crate::computation::v1::OutputCatalogue::from_publications(
            graph.registry.subscribe(),
            graph.state.subscribe(),
        );
        let peer_control = self.peer_controls.get(&index).cloned();
        let admission_snapshot = graph.snapshot.clone();
        let reconfiguration = if operation == Operation::Reconfigure {
            let specification = graph
                .snapshot
                .specifications
                .get(&slot.id)
                .cloned()
                .ok_or_else(|| topology("reconfiguration requires a factory specification"))?;
            let factory = graph
                .factories
                .get(&specification.implementation)
                .cloned()
                .ok_or_else(|| topology("reconfiguration factory is not registered"))?;
            Some((Arc::new(specification), factory))
        } else {
            None
        };
        let resolved_factory = graph
            .snapshot
            .specifications
            .get(&slot.id)
            .and_then(|specification| graph.factories.get(&specification.implementation))
            .cloned();
        let (quiesce, mut quiescence) = watch::channel(false);
        let feedback = graph.feedback.clone();
        let startup_work = if operation == Operation::Process {
            feedback
                .as_ref()
                .map(|activity| activity.enter(false).ok_or(GraphError::OperationInProgress))
                .transpose()?
        } else {
            None
        };
        let pause_component = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let perform_pause = pause_component.clone();
        let released_sends = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let node_released_sends = released_sends.clone();
        let identity = super::execution::Identity {
            slot: slot.clone(),
            epoch,
            phase: operation.phase(),
            action: operation.action(),
        };
        let work_identity = identity.clone();
        let hooks = HookScopes {
            component: Arc::from(node.descriptor.id().to_string()),
            generation: generation.0,
            epoch: epoch.0,
            token: crate::computation::v1::CancellationToken::new(),
        };
        let operation_token = hooks.token.clone();
        let span = tracing::info_span!("computation_component",
            instance_id = %graph.execution_scope,
            component_id = %node.descriptor.id(),
            component_type = crate::observability::ComponentLogType::for_component(
                node.role, node.descriptor.semantic_kind()).as_str(),
            generation = generation.0);
        let execution_scope = crate::observability::ExecutionScope::new(
            self.lifecycle_contexts
                .get(&index)
                .cloned()
                .unwrap_or_else(crate::observability::ExecutionContext::current),
        )
        .with_component(
            crate::observability::TelemetryScope::graph(
                graph.execution_scope.clone(),
                graph.snapshot.id.clone(),
            )
            .map_err(|error| component_error(&node, "bind execution scope", error.into()))?
            .component(
                node.descriptor.id().clone(),
                node.role,
                drasi_contracts::ComponentSemanticKind::for_component(node.role, &node.descriptor),
            ),
            generation.0,
        )
        .with_adapter(graph.observability.telemetry.context_adapter().cloned())
        .with_required_transport(
            graph
                .observability
                .telemetry
                .policy()
                .distributed_tracing_required(),
        )
        .with_plugin_telemetry(Some(
            graph
                .observability
                .telemetry
                .plugin_binding(
                    crate::observability::TelemetryScope::graph(
                        graph.execution_scope.clone(),
                        graph.snapshot.id.clone(),
                    )
                    .map_err(|error| component_error(&node, "bind plugin scope", error.into()))?
                    .component(
                        node.descriptor.id().clone(),
                        node.role,
                        drasi_contracts::ComponentSemanticKind::for_component(
                            node.role,
                            &node.descriptor,
                        ),
                    ),
                    generation.0,
                    "component",
                    graph.observability.logging.clone(),
                )
                .map_err(|error| component_error(&node, "bind plugin telemetry", error.into()))?,
        ));
        let lifecycle_parent = execution_scope.context().clone();
        let admission_activation = if operation == Operation::Process
            && matches!(&lease.component, Component::Source(_))
        {
            lease
                .slot
                .recovery_contract()?
                .source_admission
                .map(|admission| {
                    admission
                        .bind_activity(graph.feedback.clone())
                        .map_err(|error| {
                            component_error(&node, "bind feedback admission", error.into())
                        })?;
                    admission
                        .begin_activation()
                        .map_err(|error| component_error(&node, "activate admission", error.into()))
                })
                .transpose()?
        } else {
            None
        };
        update(graph, |state| {
            let observed = state.components.get_mut(&slot.id).expect("component");
            let cleanup_only = operation.is_cleanup()
                && operation == Operation::Dispose
                && observed.lifecycle == ComponentLifecycle::Stopped;
            observed.operation = epoch;
            if operation != Operation::Process {
                observed.read_epoch = epoch;
            }
            observed.revision = state.revision;
            observed.transition_time = Utc::now();
            if matches!(operation, Operation::Create | Operation::Reconfigure) {
                observed.realization = RealizationState::Creating;
                observed.waiting_for.clear();
            } else if operation != Operation::Process && !cleanup_only {
                observed.lifecycle = if operation == Operation::Start {
                    ComponentLifecycle::Starting
                } else {
                    ComponentLifecycle::Stopping
                };
            }
        });
        let future = async move {
            if !operation.is_cleanup() {
                if let Some(cause) = lease.slot.damage() {
                    return Err(GraphError::Reported { cause });
                }
            }
            match operation {
                Operation::Create | Operation::Reconfigure => {
                    let construction_deadline = tokio::time::Instant::now() + construction_timeout;
                    super::validate_role(&node.descriptor, node.role, node.completion).map_err(
                        |error| super::addition::validation_failure(node.descriptor.id(), error),
                    )?;
                    let definition = if let Some(definition) = reconfiguration {
                        Some(definition)
                    } else if let Component::Deferred {
                        specification,
                        factory,
                    } = &lease.component
                    {
                        Some((specification.clone(), factory.clone()))
                    } else if let Component::Unresolved(definition) = &lease.component {
                        match &definition.construction {
                            super::ComponentConstruction::Factory(specification) => {
                                resolved_factory.clone()
                                    .map(|factory| (Arc::new(specification.clone()), factory))
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some((specification, factory)) = definition {
                        super::specification::validate_specification(
                            &graph_id,
                            &specification,
                            factory.as_ref(),
                            &declarations,
                            &resources,
                        )
                        .map_err(|error| {
                            super::addition::validation_failure(node.descriptor.id(), error)
                        })?;
                        let input_bindings = if factory.binds_inputs() {
                            super::specification::snapshot_input_bindings(
                                &admission_snapshot,
                                node.descriptor.id(),
                            )
                            .map_err(|endpoint| {
                                GraphError::Creation {
                                    component: node.descriptor.id().clone(),
                                    disposition: FailureDisposition::Retryable,
                                    source: anyhow::anyhow!(
                                        "input '{}:{}' has no declared output stream",
                                        endpoint.component,
                                        endpoint.port
                                    ),
                                }
                            })?
                        } else {
                            Vec::new()
                        };
                        let construction_observability = observability.as_deref().cloned().ok_or_else(|| {
                            component_error(&node, "construct", anyhow::anyhow!("missing construction observability owner"))
                        })?;
                        let context = tokio::time::timeout_at(construction_deadline, ConstructionContext::resolve(
                            scope.clone(),
                            graph_id.clone(),
                            generation,
                            specification,
                            resources.clone(),
                            &factory.descriptor().configuration,
                            output_catalogue.clone(),
                            super::ConstructionBindings {
                                inputs: input_bindings,
                                bootstrap_producers: super::specification::snapshot_bootstrap_producers(
                                    &admission_snapshot,
                                    node.descriptor.id(),
                                ),
                                data_inputs: super::specification::snapshot_has_data_inputs(
                                    &admission_snapshot,
                                    node.descriptor.id(),
                                ),
                                replacement: lease.replacement,
                                update: lease.pending_update.as_ref()
                                    .filter(|update| update.plan.mode == crate::computation::v1::ComponentUpdateMode::Recreate)
                                    .map(|update| crate::computation::v1::ComponentUpdateDirective {
                                        operation_id: update.operation_id.clone(),
                                        plan: update.plan,
                                    }),
                            },
                            construction_observability,
                        ))
                        .await
                        .map_err(|_| work_identity.interrupted("configuration resolution timeout"))?
                        .map_err(|error| GraphError::Creation {
                            component: node.descriptor.id().clone(),
                            disposition: error.disposition,
                            source: error.source,
                        })?;
                        let declared = declared_description(&node, factory.as_ref(), &context)?;
                        if operation == Operation::Reconfigure {
                            let observation = super::observe(&node, crate::observability::ObservedOperation::Reconfigure,
                                &lifecycle_parent, Default::default())?;
                            let update = lease.pending_update.clone()
                                .ok_or_else(|| topology("component update has no accepted factory plan"))?;
                            if !lease.initialized || lease.disposal_started {
                                return Err(topology("component update requires an initialized, retained object"));
                            }
                            // The quiescing cut pauses running processing. An active
                            // component whose processing already ended was never paused,
                            // so pause it to establish the in-place boundary.
                            if update.plan.mode == crate::computation::v1::ComponentUpdateMode::InPlace
                                && lease.attempted
                                && !lease.processing_paused
                            {
                                lease.processing_paused = true;
                                lease.slot.processing_ready.store(false, std::sync::atomic::Ordering::Release);
                                let pause = crate::computation::v1::PauseContext::new(
                                    hooks.scope("pause", HookScopes::after(activation_timeout)),
                                );
                                tokio::time::timeout_at(construction_deadline, lease.component.pause(&pause))
                                    .await
                                    .map_err(|_| work_identity.interrupted("pause for update timeout"))?
                                    .map_err(|source| component_error(&node, "pause for update", source))?;
                            }
                            tokio::time::timeout_at(construction_deadline, observation.run(apply_component_update(&mut lease, &node, &hooks, construction_deadline, update, context)))
                                .await
                                .map_err(|_| work_identity.interrupted("update timeout"))??;
                        } else {
                            let constructed =
                                tokio::time::timeout_at(construction_deadline, factory.create(context))
                                    .await
                                    .map_err(|error| GraphError::Creation {
                                        component: node.descriptor.id().clone(),
                                        disposition: FailureDisposition::Retryable,
                                        source: anyhow::Error::new(error).context(format!(
                                            "component construction exceeded {construction_timeout:?}"
                                        )),
                                    })?
                                    .map_err(|error| GraphError::Creation {
                                        component: node.descriptor.id().clone(),
                                        disposition: error.disposition,
                                        source: error.source,
                                    })?;
                            lease.component = constructed.0;
                        }
                        if lease.component.description().as_ref() != Some(&declared) {
                            return Err(GraphError::Incompatible {
                                component: node.descriptor.id().clone(),
                                phase: FailurePhase::Creation,
                                context: "the constructed instance's description differs from \
                                          its factory's declaration"
                                    .into(),
                                source: drasi_contracts::Incompatibility::InstanceDescription,
                            });
                        }
                        lease.slot.set_description(declared);
                        lease.refresh_configuration()?;
                    } else if let Component::Unresolved(definition) = &lease.component {
                        if matches!(
                            definition.construction,
                            super::ComponentConstruction::Factory(_)
                        ) {
                            return Err(GraphError::Creation {
                                component: node.descriptor.id().clone(),
                                disposition: FailureDisposition::Retryable,
                                source: anyhow::anyhow!("component factory is not registered"),
                            });
                        }
                        return Err(super::addition::validation_failure(
                            node.descriptor.id(),
                            topology("component instance binding is missing"),
                        ));
                    }
                    if lease.component.role() != node.role {
                        return Err(super::addition::validation_failure(
                            node.descriptor.id(),
                            topology("constructed role differs from its declaration"),
                        ));
                    }
                    if let Some(control) = peer_control {
                        lease.component.bind_control(control);
                    }
                    let bootstrap = lease.bootstrap.clone();
                    lease.component.bind_bootstrap(bootstrap);
                    if operation == Operation::Create && !lease.initialized {
                        if lease.initialization_attempted || lease.disposal_started {
                            return Err(topology("failed initialization requires a newly constructed object"));
                        }
                        tokio::time::timeout_at(construction_deadline,
                            super::bind_inputs(&mut lease.component, &node, &admission_snapshot))
                            .await.map_err(|_| work_identity.interrupted("input binding timeout"))??;
                        lease.initialization_attempted = true;
                        let context = crate::computation::v1::InitializeContext::new(
                            hooks.scope("initialize", construction_deadline),
                        );
                        tokio::time::timeout_at(construction_deadline, lease.component.initialize(&context))
                            .await
                            .map_err(|_| work_identity.interrupted("initialization timeout"))?
                            .map_err(|source| component_error(&node, "initialize", source))?;
                        lease.initialized = true;
                    }
                    if operation == Operation::Create {
                        if let Some(update) = lease.pending_update.clone() {
                            match update.plan.mode {
                                crate::computation::v1::ComponentUpdateMode::Recreate => {
                                    if update.plan.data == crate::computation::v1::ComponentUpdateData::Preserve {
                                        lease.applied_update = Some(update.operation_id.clone());
                                        if !update.require_confirmation {
                                            lease.pending_update = None;
                                        }
                                    }
                                }
                                crate::computation::v1::ComponentUpdateMode::Restart => {
                                    let factory = resolved_factory.as_ref().ok_or_else(||
                                        topology("restored update factory is not registered"))?;
                                    let bindings = if factory.binds_inputs() {
                                        super::specification::snapshot_input_bindings(&admission_snapshot, node.descriptor.id())
                                            .map_err(|_| topology("restored update input binding is unavailable"))?
                                    } else { Vec::new() };
                                    tokio::time::timeout_at(construction_deadline, async {
                                        let context = ConstructionContext::resolve(
                                            scope.clone(), graph_id.clone(), generation, update.proposed.clone(),
                                            resources.clone(), &factory.descriptor().configuration,
                                            output_catalogue.clone(), super::ConstructionBindings {
                                                inputs: bindings,
                                                bootstrap_producers: super::specification::snapshot_bootstrap_producers(&admission_snapshot, node.descriptor.id()),
                                                data_inputs: super::specification::snapshot_has_data_inputs(&admission_snapshot, node.descriptor.id()),
                                                replacement: false,
                                                update: None,
                                            },
                                            observability.as_deref().cloned().ok_or_else(|| topology("restored update has no observability owner"))?,
                                        ).await.map_err(|error| component_error(&node, "resolve update", error.source))?;
                                        apply_component_update(&mut lease, &node, &hooks, construction_deadline, update, context).await
                                    }).await.map_err(|_| work_identity.interrupted("restored update timeout"))??;
                                }
                                crate::computation::v1::ComponentUpdateMode::InPlace => {}
                            }
                        }
                    }
                    if operation == Operation::Create {
                        lease.replacement = false;
                    }
                    lease.refresh_configuration()?;
                    lease.refresh_control();
                    check_descriptor(&lease.component, &node).map_err(|error| {
                        super::addition::validation_failure(node.descriptor.id(), error)
                    })
                }
                Operation::Start => tokio::time::timeout(activation_timeout, async {
                    if !lease.initialized || lease.disposal_started {
                        return Err(topology("component is not initialized for activation"));
                    }
                    if lease.pending_update.as_ref().is_some_and(|update|
                        update.require_confirmation && lease.applied_update.as_ref() == Some(&update.operation_id))
                    {
                        return Err(topology("accepted update is awaiting durable completion"));
                    }
                    if lease.pending_update.as_ref().is_some_and(|update|
                        update.plan.mode != crate::computation::v1::ComponentUpdateMode::InPlace
                            && !(update.plan.mode == crate::computation::v1::ComponentUpdateMode::Recreate
                                && update.plan.data != crate::computation::v1::ComponentUpdateData::Preserve))
                    {
                        return Err(topology("accepted update must complete before activation"));
                    }
                    if start_guard.as_ref().is_some_and(|guard| guard.is_cancelled()) {
                        return Err(GraphError::StartSuperseded { component: node.descriptor.id().clone() });
                    }
                    let requirement = recovery?;
                    let admission_before = lease.component.recovery_contract();
                    let captured = lease.slot.recovery_contract()?;
                    if (admission_before.source_admission.is_some()
                        || captured.source_admission.is_some()
                        || admission_before.volatile_input_progress.is_some()
                        || captured.volatile_input_progress.is_some())
                        && admission_before != captured
                    {
                        return Err(component_error(
                            &node,
                            "validate progress binding",
                            anyhow::anyhow!("bound progress changed before activation"),
                        ));
                    }
                    super::input_progress::validate(&admission_before, &node, &graph_id).map_err(
                        |source| component_error(&node, "validate input progress", source),
                    )?;
                    let expected = if requirement.is_some() {
                        Some(lease.slot.recovery_contract()?)
                    } else {
                        None
                    };
                    check_descriptor(&lease.component, &node)?;
                    super::validate_source_progress(&lease.component, &graph_id)?;
                    if let Component::Source(source) = &lease.component {
                        if let Some(admission) = source.admission() {
                            super::validate_admission(
                                &admission,
                                &node,
                                &admission_snapshot,
                                &resources,
                                Some(&scope),
                            )
                            .map_err(|error| {
                                component_error(&node, "validate admission", error.into())
                            })?;
                            if lease.outputs.iter().any(|output| {
                                    output.port != *admission.port()
                                        || !output.admission_channel.as_ref().is_some_and(
                                            |channel| Arc::ptr_eq(channel, admission.channel()),
                                        )
                                })
                            {
                                return Err(component_error(
                                    &node,
                                    "validate recovery binding",
                                    super::emission_error(
                                        &node,
                                        "source admission output is not bound",
                                    )
                                    .into(),
                                ));
                            }
                        }
                    }
                    super::input_progress::InputProgress::configure(
                        &mut lease.input_progress,
                        admission_before.volatile_input_progress.as_ref(),
                    )
                    .map_err(|source| component_error(&node, "configure input progress", source))?;
                    let progress_fence = if let Some(progress) = &mut lease.input_progress {
                        progress.start().map_err(|source| {
                            component_error(&node, "start input progress", source)
                        })?;
                        Some(progress.fence())
                    } else {
                        None
                    };
                    let already_activated = lease.attempted;
                    if already_activated && !(lease.processing_paused
                        && lease.pending_update.as_ref().is_some_and(|update|
                            update.plan.mode == crate::computation::v1::ComponentUpdateMode::InPlace))
                    {
                        return Err(topology("unfinished activation must be stopped before reactivation"));
                    }
                    lease.attempted = true;
                    lease.slot.set_observers_released(false);
                    if let Some(control) = peer_control {
                        lease.component.bind_control(control);
                    }
                    let bootstrap = lease.bootstrap.clone();
                    lease.component.bind_bootstrap(bootstrap);
                    super::bind_inputs(&mut lease.component, &node, &admission_snapshot).await?;
                    if !already_activated {
                        lease.bootstrap.arm_windows();
                        lease.bootstrap.check_windows().map_err(|source| component_error(&node, "bootstrap live suffix", source))?;
                        let mut context = crate::computation::v1::StartContext::new(
                            hooks.scope("start", HookScopes::after(activation_timeout)),
                        ).with_unconnected_inputs(!admission_snapshot.has_input_definition(node.descriptor.id()))
                        .with_state_subscribers(!lease.bootstrap.outputs().is_empty())
                        .with_retained_inputs(crate::computation::v1::RetainedInputs::new(
                            lease.inputs.iter().filter_map(|input| input.receiver.retained_input()).collect(),
                        ))
                        .with_output_sequence_floors(lease.sequences.clone());
                        if !lease.bootstrap.outputs().is_empty() && lease.component.recovery_contract().output_bindings.is_some() {
                            context = context.with_rebuild_destinations(super::bound_output_destinations(
                                &node, &lease.outputs, &admission_snapshot, &resources,
                            )?);
                        }
                        // The producer's port view is loaded before it
                        // starts; nothing waits for a subscriber.
                        if let Some(view) = &port_view {
                            view.restart();
                            Box::pin(view.activate()).await.map_err(|source| {
                                component_error(&node, "load port progress", source)
                            })?;
                            view.record_start();
                        }
                        super::observe(&node, crate::observability::ObservedOperation::Start,
                            &lifecycle_parent, Default::default())?
                            .run(lease.component.start(&context))
                            .await
                            .map_err(|source| component_error(&node, "start", source))?;
                        lease.bootstrap.check_windows().map_err(|source| component_error(&node, "bootstrap live suffix", source))?;
                    }
                    if let Some(update) = lease.pending_update.clone() {
                        if update.plan.mode != crate::computation::v1::ComponentUpdateMode::Recreate
                            && !lease.processing_paused {
                            lease.processing_paused = true;
                            lease.slot.processing_ready.store(false, std::sync::atomic::Ordering::Release);
                            let context = crate::computation::v1::PauseContext::new(
                                hooks.scope("pause", HookScopes::after(activation_timeout)),
                            );
                            lease.component.pause(&context).await
                                .map_err(|source| component_error(&node, "pause update recovery", source))?;
                        }
                        if update.plan.mode != crate::computation::v1::ComponentUpdateMode::Recreate {
                            let factory = resolved_factory.as_ref().ok_or_else(||
                                topology("restored update factory is not registered"))?;
                            let bindings = if factory.binds_inputs() {
                                super::specification::snapshot_input_bindings(&admission_snapshot, node.descriptor.id())
                                    .map_err(|_| topology("restored update input binding is unavailable"))?
                            } else { Vec::new() };
                            let context = ConstructionContext::resolve(
                                scope.clone(), graph_id.clone(), generation, update.proposed.clone(),
                                resources.clone(), &factory.descriptor().configuration,
                                output_catalogue.clone(), super::ConstructionBindings {
                                    inputs: bindings,
                                    bootstrap_producers: super::specification::snapshot_bootstrap_producers(&admission_snapshot, node.descriptor.id()),
                                    data_inputs: super::specification::snapshot_has_data_inputs(&admission_snapshot, node.descriptor.id()),
                                    replacement: false,
                                    update: None,
                                },
                                *observability.ok_or_else(|| topology("restored update has no observability owner"))?,
                            ).await.map_err(|error| component_error(&node, "resolve update", error.source))?;
                            apply_component_update(&mut lease, &node, &hooks, HookScopes::after(activation_timeout), update, context).await?;
                        }
                    }
                    {
                        let Instance {
                            component, outputs, ..
                        } = &mut *lease;
                        super::bind_output_destinations(
                            component,
                            &node,
                            outputs,
                            &admission_snapshot,
                            &resources,
                        )
                        .await?;
                    }
                    if lease.pending_update.as_ref().is_some_and(|update|
                        update.plan.mode == crate::computation::v1::ComponentUpdateMode::Recreate)
                        && !lease.processing_paused
                    {
                        lease.processing_paused = true;
                        lease.slot.processing_ready.store(false, std::sync::atomic::Ordering::Release);
                        let context = crate::computation::v1::PauseContext::new(
                            hooks.scope("pause", HookScopes::after(activation_timeout)),
                        );
                        lease.component.pause(&context).await
                            .map_err(|source| component_error(&node, "pause update recovery", source))?;
                    }
                    let actual = lease.refresh_recovery()?;
                    if (admission_before.source_admission.is_some()
                        || actual.source_admission.is_some()
                        || admission_before.volatile_input_progress.is_some()
                        || actual.volatile_input_progress.is_some())
                        && admission_before != actual
                    {
                        return Err(component_error(
                            &node,
                            "validate admission",
                            super::emission_error(
                                &node,
                                "admission or input progress changed during activation",
                            )
                            .into(),
                        ));
                    }
                    if let Some(admission) = &actual.source_admission {
                        super::validate_admission(
                            admission,
                            &node,
                            &admission_snapshot,
                            &resources,
                            Some(&scope),
                        )
                        .map_err(|error| {
                            component_error(&node, "validate admission", error.into())
                        })?;
                    }
                    if let Some(requirement) = requirement {
                        if expected.as_ref() != Some(&actual) {
                            return Err(GraphError::Recovery(crate::computation::v1::RecoveryValidationError {
                                consumer: requirement.consumer,
                                issues: vec![crate::computation::v1::RecoveryIssue {
                                    participant: crate::computation::v1::RecoveryParticipant::Component(
                                        node.descriptor.id().clone(),
                                    ),
                                    guarantee: *requirement.guarantees.iter().next().expect("validated requirement"),
                                    reason: crate::computation::v1::RecoveryIncompatibility::ContractChangedDuringActivation,
                                }],
                            }));
                        }
                    }
                    lease.refresh_control();
                    check_descriptor(&lease.component, &node)?;
                    if let Some(progress) = &lease.input_progress {
                        progress.ready();
                    }
                    if let Some(fence) = progress_fence {
                        fence.completed();
                    }
                    if let Some(update) = lease.pending_update.clone().filter(|update|
                        update.plan.mode == crate::computation::v1::ComponentUpdateMode::Recreate)
                    {
                        lease.applied_update = Some(update.operation_id.clone());
                        if !update.require_confirmation {
                            lease.pending_update = None;
                        }
                    }
                    Ok(())
                }).await.map_err(|_| work_identity.interrupted("activation timeout"))?,
                Operation::Process => {
                    if lease.pending_update.as_ref().is_some_and(|update| update.require_confirmation) {
                        return Err(topology("accepted update is awaiting durable completion"));
                    }
                    if lease.processing_paused {
                        let context = crate::computation::v1::ResumeContext::new(
                            hooks.scope("resume", HookScopes::after(activation_timeout)),
                        );
                        tokio::time::timeout(activation_timeout, lease.component.resume(&context))
                            .await
                            .map_err(|_| work_identity.interrupted("resume processing timeout"))?
                            .map_err(|source| component_error(&node, "resume processing", source))?;
                        lease.processing_paused = false;
                        let _changed = MetadataChange(&lease.slot);
                        lease.slot.processing_ready.store(true, std::sync::atomic::Ordering::Release);
                    }
                    recovery?;
                    super::bind_inputs(&mut lease.component, &node, &admission_snapshot).await?;
                    let delivery = lease.slot.delivery.clone();
                    let positions = lease.slot.recovery_contract()?.consumer_positions;
                    let port_view = port_view.clone();
                    let Instance {
                        component,
                        sequences,
                        inputs,
                        outputs,
                        sink_batch,
                        input_progress,
                        ..
                    } = &mut *lease;
                    let progress_fence = input_progress.as_ref().map(|progress| progress.fence());
                    super::bind_output_destinations(
                        component,
                        &node,
                        outputs,
                        &admission_snapshot,
                        &resources,
                    )
                    .await?;
                    let worker_failures = component.worker_failures();
                    let budget = super::NodeWorkBudget::default();
                    let processing = budget
                        .run(run_node(
                            component,
                            &node,
                            sequences,
                            inputs,
                            outputs,
                            &mut quiescence,
                            super::SourceRouting {
                                graph_id: &graph_id,
                                positions: positions.as_ref(),
                                view: port_view.as_deref(),
                            },
                            &budget,
                            sink_batch,
                            input_progress,
                            &delivery,
                            startup_work,
                            &node_released_sends,
                        ));
                    let processing = async {
                        if let Some(feedback) = &feedback {
                            feedback.scope(processing).await
                        } else {
                            processing.await
                        }
                    };
                    // A failed owned worker fails the node even while no
                    // operation of the component is in flight (an idle sink).
                    let result = match &worker_failures {
                        Some(failures) => tokio::select! {
                            biased;
                            result = processing => result,
                            failure = failures.wait() => Err(component_error(
                                &node,
                                "owned worker",
                                crate::computation::v1::LifecycleError::retryable(failure).into(),
                            )),
                        },
                        None => processing.await,
                    };
                    if result.is_ok() {
                        if let Some(fence) = progress_fence {
                            fence.completed();
                        }
                    }
                    result?;
                    if *quiescence.borrow() && perform_pause.load(std::sync::atomic::Ordering::Acquire) {
                        lease.processing_paused = true;
                        lease.slot.processing_ready.store(false, std::sync::atomic::Ordering::Release);
                        let context = crate::computation::v1::PauseContext::new(
                            hooks.scope("pause", HookScopes::after(timeout)),
                        );
                        tokio::time::timeout(timeout, lease.component.pause(&context))
                            .await
                            .map_err(|_| work_identity.interrupted("pause processing timeout"))?
                            .map_err(|source| component_error(&node, "pause processing", source))?;
                    }
                    Ok(())
                }
                Operation::Stop | Operation::Dispose => tokio::time::timeout(timeout, async {
                    let progress_fence = lease
                        .input_progress
                        .as_ref()
                        .map(|progress| progress.fence());
                    if lease.attempted {
                        let mode = if lease.slot.damage().is_some() {
                            crate::computation::v1::StopMode::Abort
                        } else {
                            crate::computation::v1::StopMode::Drain
                        };
                        let context = crate::computation::v1::StopContext::new(
                            hooks.scope("stop", HookScopes::after(timeout)),
                            mode,
                        );
                        super::observe(&node, crate::observability::ObservedOperation::Stop,
                            &lifecycle_parent, Default::default())?
                            .run(lease.component.stop(&context))
                            .await
                            .map_err(|source| component_error(&node, "stop", source))?;
                        lease.bootstrap.arm_windows();
                        lease.attempted = false;
                        lease.processing_paused = false;
                        lease.slot.processing_ready.store(true, std::sync::atomic::Ordering::Release);
                    }
                    let erase = retirement.is_some_and(|retirement| {
                        retirement.intent == crate::computation::v1::StateIntent::Erase
                    });
                    // An unresolved/deferred declaration has no component-owned
                    // state. Its declared resource owners are still retired by
                    // reconciliation, including acquisitions retained after failure.
                    if erase && !lease.component.is_constructed()
                        && (lease.initialization_attempted || lease.attempted || lease.disposal_started)
                    {
                        return Err(topology("unconstructed declaration has unfinished component lifecycle work"));
                    }
                    if erase && lease.disposed && lease.component.is_constructed() {
                        return Err(topology("disposed component cannot erase owned state"));
                    }
                    if operation == Operation::Dispose && !lease.disposed && lease.component.is_constructed() {
                        let requested = retirement.unwrap_or_else(|| {
                            Retirement::preserve(if lease.initialized {
                                crate::computation::v1::DisposeReason::Shutdown
                            } else {
                                crate::computation::v1::DisposeReason::InitializationFailure
                            })
                        });
                        let retirement = *lease.retirement.get_or_insert(requested);
                        if retirement.intent != requested.intent {
                            return Err(topology("dispose retry changed its state intent"));
                        }
                        lease.disposal_started = true;
                        lease.dispose_attempts = lease.dispose_attempts.saturating_add(1);
                        let context = crate::computation::v1::DisposeContext::new(
                            hooks.dispose_scope(HookScopes::after(timeout)),
                            retirement.reason,
                            retirement.intent,
                            lease.dispose_attempts,
                        )
                        .map_err(|source| component_error(&node, "dispose", source.into()))?;
                        lease.component.dispose(&context).await
                            .map_err(|source| component_error(&node, "dispose", source))?;
                        // The component may read admission-backed state while
                        // erasing; its graph-owned journal goes after, and a
                        // failed erase retries the (idempotent) disposal.
                        if retirement.intent == crate::computation::v1::StateIntent::Erase {
                            super::erase_owned_admission(&lease.component, &resources).await
                                .map_err(|source| component_error(&node, "erase admission journal", source.into()))?;
                        }
                        lease.disposed = true;
                        lease.initialized = false;
                    }
                    if let Some(progress) = &mut lease.input_progress {
                        progress.stopped().map_err(|source| {
                            component_error(&node, "stop input progress", source)
                        })?;
                    }
                    if let Some(fence) = progress_fence {
                        fence.completed();
                    }
                    Ok(())
                })
                .await
                .map_err(|_| GraphError::StopTimeout {
                    component: node.descriptor.id().clone(),
                })?,
            }
        };
        // The observation, execution-scope, tracing and abort wrappers below
        // move their inner future by value; boxing keeps those moves to one
        // pointer so unoptimized builds do not overflow 2 MiB worker stacks.
        let future = Box::pin(future);
        let (abort, registration) = AbortHandle::new_pair();
        let joined = graph
            .tasks
            .nodes
            .spawn(identity.clone(), abort.clone(), async move {
                let result = identity
                    .run(async {
                        Abortable::new(
                            observations.scope(
                                execution_scope.scope(
                                    async move {
                                        let guard = operation_token.drop_guard();
                                        let result = future.await;
                                        if result.is_ok() {
                                            guard.disarm();
                                        }
                                        result
                                    }
                                    .instrument(span),
                                ),
                            ),
                            registration,
                        )
                        .await
                        .unwrap_or_else(|_| {
                            Err(if operation == Operation::Reconfigure {
                                identity.interrupted("reconfiguration cancellation")
                            } else {
                                GraphError::Cancelled
                            })
                        })
                    })
                    .await;
                Completion {
                    index,
                    generation,
                    epoch,
                    operation,
                    result: Ok(result),
                }
            })?;
        self.futures.push(
            async move {
                joined.await.unwrap_or_else(|error| Completion {
                    index,
                    generation,
                    epoch,
                    operation,
                    result: Ok(Err(error)),
                })
            }
            .boxed(),
        );
        self.active.insert(
            index,
            Active {
                _admission_activation: admission_activation,
                epoch,
                operation,
                abort,
                quiesce,
                pause_component,
                released_sends,
                outputs,
                reply: None,
            },
        );
        Ok(())
    }

    fn begin_start(
        &mut self,
        graph: &ComputationGraph,
        selected: BTreeSet<usize>,
        reply: Option<oneshot::Sender<GraphResult<StartReport>>>,
        force: bool,
    ) {
        self.begin_start_with_cancellation(graph, selected, reply, force, None);
    }

    fn begin_start_with_cancellation(
        &mut self,
        graph: &ComputationGraph,
        selected: BTreeSet<usize>,
        reply: Option<oneshot::Sender<GraphResult<StartReport>>>,
        force: bool,
        cancellation: Option<crate::computation::instance::StartupCancellation>,
    ) {
        let force = if force {
            selected.clone()
        } else {
            BTreeSet::new()
        };
        self.begin_selected_start(graph, selected, reply, force, cancellation);
    }

    fn begin_selected_start(
        &mut self,
        graph: &ComputationGraph,
        selected: BTreeSet<usize>,
        reply: Option<oneshot::Sender<GraphResult<StartReport>>>,
        force: BTreeSet<usize>,
        cancellation: Option<crate::computation::instance::StartupCancellation>,
    ) {
        if self.draining.is_empty()
            && self.stopping.is_empty()
            && !self
                .active
                .values()
                .any(|active| active.operation == Operation::Process)
        {
            if let Some(activity) = &graph.feedback {
                activity.resume();
            }
        }
        for index in &selected {
            self.lifecycle_contexts
                .insert(*index, crate::observability::ExecutionContext::current());
        }
        update(graph, |state| {
            for index in &selected {
                let id = graph.nodes[*index].descriptor.id();
                let node = state.components.get_mut(id).expect("selected component");
                if (force.contains(index)
                    || graph.snapshot.lifecycle_policies[id].auto_start
                        && !graph.deferred_activation.contains(id))
                    && node.realization == RealizationState::Created
                    && node.lifecycle == ComponentLifecycle::Stopped
                {
                    node.started = false;
                    node.failure = None;
                    node.waiting_for.clear();
                    node.lifecycle_requested = true;
                }
            }
        });
        self.starting.push(Starting {
            revision: graph.snapshot.revision,
            selected: selected.clone(),
            pending: selected,
            outcomes: BTreeMap::new(),
            reply,
            force,
            cancellation,
            stop_after_rebuild: false,
            rebuild_query: None,
        });
    }

    fn advance_start(&mut self, graph: &ComputationGraph) -> GraphResult<bool> {
        if graph
            .retirement
            .as_ref()
            .is_some_and(|state| state.active() && !state.retired())
        {
            return Ok(false);
        }
        let mut released = false;
        for mut group in std::mem::take(&mut self.starting) {
            match self.advance_start_group(graph, &mut group) {
                Ok(true) => released = true,
                Ok(false) | Err(GraphError::OperationInProgress) => self.starting.push(group),
                Err(error) => {
                    released = true;
                    let failed = failure(error, FailurePhase::Activation);
                    for index in &group.selected {
                        group
                            .outcomes
                            .entry(graph.nodes[*index].descriptor.id().clone())
                            .or_insert_with(|| StartOutcome::StartFailed(failed.clone()));
                    }
                    let report = StartReport {
                        revision: group.revision,
                        summary: OperationSummary::CompletedWithFailures,
                        components: group.outcomes,
                    };
                    update(graph, |state| {
                        state.startup = Some(Arc::new(report.clone()))
                    });
                    if let Some(reply) = group.reply {
                        let _ = reply.send(Ok(report));
                    }
                }
            }
        }
        if released {
            self.dependencies_changed();
        }
        Ok(released)
    }

    fn advance_start_group(
        &mut self,
        graph: &ComputationGraph,
        group: &mut Starting,
    ) -> GraphResult<bool> {
        for index in graph.order.iter().rev().copied() {
            if !group.pending.contains(&index)
                || self.suspended_starts.contains(&index)
                || self.retiring.contains(&index)
            {
                continue;
            }
            let node = &graph.nodes[index];
            let id = node.descriptor.id();
            let observed = graph.observed();
            let current = &observed.components[id];
            let force = group.force.contains(&index);
            if group.rebuild_query.is_some()
                && current.realization != RealizationState::Created
                && current.failure.is_none()
            {
                continue;
            }
            if graph.components[index].awaiting_update_confirmation()
                && (force
                    || graph.snapshot.lifecycle_policies[id].auto_start
                        && !graph.deferred_activation.contains(id))
            {
                if group.rebuild_query.as_ref() == Some(id) {
                    group.pending.remove(&index);
                    group.outcomes.insert(id.clone(), StartOutcome::Started);
                }
                continue;
            }
            let outcome = if group
                .cancellation
                .as_ref()
                .is_some_and(|guard| guard.is_cancelled())
                || graph.component_retired(id)
            {
                Some(StartOutcome::NotRequested)
            } else if let Some(cause) = graph.components[index].damage() {
                Some(StartOutcome::StartFailed(failure(
                    GraphError::Reported { cause },
                    FailurePhase::Activation,
                )))
            } else if current.realization != RealizationState::Created {
                if current.failure.is_none()
                    && !current.waiting_for.is_empty()
                    && (force || graph.snapshot.lifecycle_policies[id].auto_start)
                    && !graph.deferred_activation.contains(id)
                {
                    self.pending_auto_start.insert(index, group.intent(index));
                }
                Some(StartOutcome::NotCreated)
            } else if !force
                && (graph.deferred_activation.contains(id)
                    || !graph.snapshot.lifecycle_policies[id].auto_start)
            {
                Some(StartOutcome::NotRequested)
            } else if !binding_dependencies(graph, id).is_empty() {
                self.pending_auto_start.insert(index, group.intent(index));
                Some(StartOutcome::Blocked {
                    dependencies: binding_dependencies(graph, id),
                })
            } else if !self.readiness_satisfied(graph, id) {
                self.pending_auto_start.insert(index, group.intent(index));
                Some(StartOutcome::Blocked {
                    dependencies: graph
                        .snapshot
                        .edges
                        .iter()
                        .filter(|edge| edge.definition.from.component == *id)
                        .map(|edge| edge.definition.to.component.clone())
                        .chain(
                            graph
                                .snapshot
                                .control_connections
                                .iter()
                                .chain(graph.snapshot.subscriptions.iter())
                                .filter(|(from, _)| from == id)
                                .map(|(_, to)| to.clone()),
                        )
                        .collect(),
                })
            } else if current.lifecycle == ComponentLifecycle::Running {
                Some(StartOutcome::AlreadyRunning)
            } else if current.lifecycle == ComponentLifecycle::Quiesced {
                self.paused.remove(&index);
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
                    if !graph.components[index]
                        .processing_ready
                        .load(std::sync::atomic::Ordering::Acquire)
                    {
                        node.started = false;
                    }
                    node.lifecycle = if node.started {
                        ComponentLifecycle::Running
                    } else {
                        ComponentLifecycle::Starting
                    };
                });
                match self.launch(graph, index, Operation::Process) {
                    Ok(()) => Some(StartOutcome::AlreadyRunning),
                    Err(error) => Some(StartOutcome::StartFailed(self.fail_operation(
                        graph,
                        index,
                        Operation::Start,
                        error,
                    )?)),
                }
            } else if self.active.get(&index).is_some_and(|active| {
                active.operation == Operation::Start
                    || (active.operation == Operation::Process
                        && current.lifecycle == ComponentLifecycle::Starting)
            }) {
                // Join an existing activation rather than treating it as a blocker.
                // The report still waits for Start to finish; readiness is separate.
                Some(StartOutcome::Started)
            } else if self.active.contains_key(&index)
                || self.exhausted.contains(&index)
                || (current.lifecycle == ComponentLifecycle::Failed
                    && graph.components[index].take()?.attempted)
            {
                Some(StartOutcome::Blocked {
                    dependencies: vec![id.clone()],
                })
            } else {
                let dependencies: Vec<_> = graph
                    .snapshot
                    .edges
                    .iter()
                    .filter(|edge| {
                        edge.definition.to.component == *id
                            && edge.policy.activation == ActivationCoupling::RequiresRunning
                            && observed.components[&edge.definition.from.component].lifecycle
                                != ComponentLifecycle::Running
                    })
                    .map(|edge| edge.definition.from.component.clone())
                    .collect();
                if dependencies.iter().any(|dependency| {
                    let index = graph.ids[dependency];
                    group.pending.contains(&index)
                        || self.active.get(&index).is_some_and(|active| {
                            active.operation == Operation::Start
                                || observed.components[dependency].lifecycle
                                    == ComponentLifecycle::Starting
                        })
                }) {
                    continue;
                }
                if dependencies.is_empty() {
                    None
                } else {
                    self.pending_auto_start.insert(index, group.intent(index));
                    Some(StartOutcome::Blocked { dependencies })
                }
            };
            group.pending.remove(&index);
            if let Some(outcome) = outcome {
                if let StartOutcome::Blocked { dependencies } = &outcome {
                    if current.failure.is_none() {
                        let mut waiting = binding_waits(graph, id);
                        if waiting.is_empty() {
                            waiting.extend(
                                dependencies
                                    .iter()
                                    .filter(|dependency| *dependency != id)
                                    .map(|dependency| super::super::DependencyWait::Component {
                                        id: dependency.clone(),
                                    }),
                            );
                        }
                        if current.waiting_for != waiting {
                            update(graph, |state| {
                                state.components.get_mut(id).expect("component").waiting_for =
                                    waiting;
                            });
                        }
                    }
                }
                group.outcomes.insert(id.clone(), outcome);
            } else if let Err(error) = self.launch_guarded(
                graph,
                index,
                Operation::Start,
                None,
                group.cancellation.clone(),
            ) {
                let failure = self.fail_operation(graph, index, Operation::Start, error)?;
                group
                    .outcomes
                    .insert(id.clone(), StartOutcome::StartFailed(failure));
            }
        }
        if group.pending.is_empty()
            && !self.active.iter().any(|(index, active)| {
                group.selected.contains(index) && active.operation == Operation::Start
            })
        {
            let failed = group.outcomes.values().any(|outcome| {
                matches!(
                    outcome,
                    StartOutcome::StartFailed(_)
                        | StartOutcome::NotCreated
                        | StartOutcome::Blocked { .. }
                )
            });
            let report = StartReport {
                revision: group.revision,
                summary: if failed {
                    OperationSummary::CompletedWithFailures
                } else {
                    OperationSummary::Completed
                },
                components: std::mem::take(&mut group.outcomes),
            };
            update(graph, |state| {
                state.startup = Some(Arc::new(report.clone()))
            });
            graph.state.send_replace(GraphState::Running);
            if group.stop_after_rebuild {
                let (reply, _) = oneshot::channel();
                self.begin_stop(graph, group.selected.clone(), reply)?;
            }
            if let Some(reply) = group.reply.take() {
                let _ = reply.send(Ok(report));
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Rejects queued handle starts for `component`, which a later stop
    /// supersedes; otherwise they would restart the component afterwards.
    fn supersede_queued_starts(&mut self, component: &ComponentId) {
        let is_superseded = |queued: &PendingHandleRequest| match &queued.request {
            HandleRequest::Start { component: id, .. } => id == component,
            HandleRequest::StartMembers { members, .. } => members.contains_key(component),
            _ => false,
        };
        if !self.handle_requests.iter().any(is_superseded) {
            return;
        }
        let (superseded, retained): (VecDeque<_>, VecDeque<_>) =
            std::mem::take(&mut self.handle_requests)
                .into_iter()
                .partition(is_superseded);
        self.handle_requests = retained;
        for start in superseded {
            start.request.reject(GraphError::StartSuperseded {
                component: component.clone(),
            });
        }
    }

    fn begin_stop(
        &mut self,
        graph: &ComputationGraph,
        selected: BTreeSet<usize>,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    ) -> GraphResult<()> {
        self.begin_stop_reply(graph, selected, StopReply::Graceful(reply))
    }

    fn force_scope(graph: &ComputationGraph, selected: &BTreeSet<usize>) -> GraphResult<()> {
        let desired = graph.snapshot.select(GraphSelection::All)?;
        let requested: BTreeSet<_> = selected
            .iter()
            .map(|index| graph.nodes[*index].descriptor.id().clone())
            .collect();
        let mut required = requested.clone();
        for id in desired.resources.iter().map(|resource| &resource.id) {
            let users = desired.component_resource_users(id);
            if !users.is_disjoint(&requested)
                && (graph.tasks.resources.contains(id)
                    || graph.pending_resource_cleanup.contains_key(id)
                    || graph.observed().resources.get(id).is_some_and(|resource| {
                        resource.realization
                            == crate::computation::v1::ResourceRealization::CleanupRequired
                    }))
            {
                return Err(GraphError::Validation {
                    component: requested
                        .iter()
                        .next()
                        .cloned()
                        .expect("selected resource user"),
                    source: crate::computation::v1::ForceCancellationResourceUnavailable {
                        resource: id.clone(),
                    }
                    .into(),
                });
            }
        }
        loop {
            let before = required.len();
            for (id, handle) in &graph.resource_handles {
                let mut users = desired.component_resource_users(id);
                let mut resources = BTreeSet::from([id.clone()]);
                for (other, candidate) in &graph.resource_handles {
                    if handle.same_instance(candidate)
                        || super::resources::same_provider(handle, candidate)
                    {
                        users.extend(desired.component_resource_users(other));
                        resources.insert(other.clone());
                    }
                }
                for edge in graph.snapshot.edges.iter() {
                    if edge.resources.keys().any(|id| resources.contains(id)) {
                        users.insert(edge.definition.from.component.clone());
                        users.insert(edge.definition.to.component.clone());
                    }
                }
                if !users.is_disjoint(&required) {
                    required.extend(users);
                }
            }
            for edge in graph.snapshot.edges.iter() {
                if edge.policy.propagate_failure
                    && required.contains(&edge.definition.from.component)
                {
                    required.insert(edge.definition.to.component.clone());
                }
                if edge.policy.fence_producer_on_failure
                    && required.contains(&edge.definition.to.component)
                {
                    required.insert(edge.definition.from.component.clone());
                }
            }
            if required.len() == before {
                break;
            }
        }
        if required != requested {
            return Err(GraphError::Validation {
                component: requested
                    .iter()
                    .next()
                    .cloned()
                    .expect("nonempty conflicting scope"),
                source: crate::computation::v1::ForceCancellationScopeError {
                    requested,
                    required,
                }
                .into(),
            });
        }
        Ok(())
    }

    fn begin_force_cancel(
        &mut self,
        graph: &mut ComputationGraph,
        selected: BTreeSet<usize>,
        reply: oneshot::Sender<GraphResult<crate::computation::v1::ForceCancellationReport>>,
    ) -> GraphResult<()> {
        let mut interrupted = BTreeMap::new();
        for index in &selected {
            let slot = &graph.components[*index];
            graph.deferred_activation.insert(slot.id.clone());
            let phase = self
                .active
                .get(index)
                .filter(|active| !active.operation.is_cleanup())
                .map(|active| active.operation.phase());
            let control_active = self.control_aborts.contains_key(index)
                && self
                    .control_handlers
                    .get(index)
                    .is_some_and(|handler| handler.borrow().is_some());
            if let Some(phase) = phase.or(control_active.then_some(FailurePhase::Control)) {
                let identity = super::execution::Identity {
                    slot: slot.clone(),
                    epoch: graph.observed().components[&slot.id].operation,
                    phase,
                    action: "force cancellation",
                };
                let cause = identity.interrupted("explicit scoped force cancellation");
                let failure = failure(cause, phase);
                interrupted.insert(slot.id.clone(), failure.clone());
                update(graph, |state| {
                    let node = state
                        .components
                        .get_mut(&slot.id)
                        .expect("selected generation");
                    node.failure = Some(failure);
                    node.health = ComponentHealth::Unavailable;
                });
            } else if let Some(cause) = slot.damage() {
                interrupted.insert(
                    slot.id.clone(),
                    failure(GraphError::Reported { cause }, FailurePhase::Processing),
                );
            }
            if interrupted.contains_key(&slot.id) {
                if let Some(abort) = self.control_aborts.get(index) {
                    abort.abort();
                }
                if self.peer_controls.remove(index).is_some() {
                    graph.peers.remove(&slot.id, slot.generation)?;
                }
            }
        }
        let (superseded, retained): (Vec<_>, Vec<_>) = std::mem::take(&mut self.draining)
            .into_iter()
            .partition(|drain| !drain.selected.is_disjoint(&selected));
        self.draining = retained;
        for drain in superseded {
            for abort in drain.waiting.values() {
                abort.abort();
            }
            for index in &drain.selected {
                self.suspended_starts.remove(index);
            }
            self.resume_quiescing(
                graph,
                &drain.selected.difference(&selected).copied().collect(),
            );
            let cause = interrupted
                .values()
                .next()
                .map(|failure| GraphError::Reported {
                    cause: failure.cause.clone(),
                })
                .unwrap_or(GraphError::Cancelled);
            drain.reply.reject(cause);
        }
        self.begin_stop_reply(graph, selected, StopReply::Forced { interrupted, reply })
    }

    fn begin_stop_reply(
        &mut self,
        graph: &ComputationGraph,
        selected: BTreeSet<usize>,
        reply: StopReply,
    ) -> GraphResult<()> {
        for index in &selected {
            self.lifecycle_contexts
                .insert(*index, crate::observability::ExecutionContext::current());
        }
        let mut group = Stopping {
            revision: graph.snapshot.revision,
            selected: selected.clone(),
            pending: BTreeSet::new(),
            outcomes: BTreeMap::new(),
            reply,
        };
        for index in selected {
            self.pending_auto_start.remove(&index);
            update(graph, |state| {
                state
                    .components
                    .get_mut(graph.nodes[index].descriptor.id())
                    .expect("selected component")
                    .lifecycle_requested = true;
            });
            if let Some(control) = self.peer_controls.get(&index) {
                if let Err(error) = control.publish_not_ready() {
                    log::warn!("Cannot revoke readiness for {}: {error}", control.id());
                }
            }
            graph.switch_subscriber(graph.nodes[index].descriptor.id(), false);
            self.propagated_stop.remove(&index);
            let id = graph.nodes[index].descriptor.id();
            self.supersede_queued_starts(id);
            for starting in &mut self.starting {
                if starting.pending.remove(&index) {
                    starting
                        .outcomes
                        .insert(id.clone(), StartOutcome::NotRequested);
                }
            }
            if let Some(active) = self.active.get(&index) {
                if active.operation == Operation::Start {
                    for starting in self
                        .starting
                        .iter_mut()
                        .filter(|group| group.selected.contains(&index))
                    {
                        starting.outcomes.insert(
                            id.clone(),
                            StartOutcome::StartFailed(failure(
                                GraphError::Cancelled,
                                FailurePhase::Activation,
                            )),
                        );
                    }
                }
                if !active.operation.is_cleanup() {
                    active.abort.abort();
                    self.stop_after_abort.insert(index);
                }
                group.pending.insert(index);
            } else {
                let attempted = match graph.components[index].take() {
                    Ok(lease) => lease.attempted,
                    Err(GraphError::OperationInProgress) => {
                        group.pending.insert(index);
                        continue;
                    }
                    Err(error) => {
                        group.outcomes.insert(
                            id.clone(),
                            StopOutcome::StopFailed(failure(error, FailurePhase::Stop)),
                        );
                        continue;
                    }
                };
                if attempted {
                    group.pending.insert(index);
                    continue;
                }
                let mut acknowledged = false;
                update(graph, |state| {
                    acknowledged = state
                        .components
                        .get_mut(id)
                        .expect("selected component")
                        .acknowledge_stopped();
                });
                let outcome = if acknowledged {
                    StopOutcome::Stopped
                } else if graph.observed().components[id].realization != RealizationState::Created {
                    StopOutcome::NotCreated
                } else {
                    StopOutcome::AlreadyStopped
                };
                group.outcomes.insert(id.clone(), outcome);
            }
        }
        self.stopping.push(group);
        self.finish_stop(graph);
        Ok(())
    }

    fn advance_stop(&mut self, graph: &ComputationGraph) -> GraphResult<()> {
        let failed: BTreeMap<_, _> = self
            .stopping
            .iter()
            .flat_map(|group| group.outcomes.iter())
            .filter_map(|(id, outcome)| match outcome {
                StopOutcome::StopFailed(failure) => Some((graph.ids[id], failure.clone())),
                _ => None,
            })
            .collect();
        let blocked = cleanup_blockers(graph, &failed.keys().copied().collect())?;
        for group in &mut self.stopping {
            for (&index, &producer) in &blocked {
                if group.pending.remove(&index) {
                    let id = graph.nodes[index].descriptor.id().clone();
                    group
                        .outcomes
                        .insert(id, StopOutcome::StopFailed(failed[&producer].clone()));
                }
            }
        }
        let pending: BTreeSet<_> = self
            .stopping
            .iter()
            .flat_map(|group| group.pending.iter().copied())
            .chain(self.propagated_stop.iter().copied())
            .collect();
        for index in graph.order.iter().copied() {
            if !pending.contains(&index) {
                continue;
            }
            if !self.active.contains_key(&index) && !self.stop_after_abort.contains(&index) {
                if graph.snapshot.edges.iter().any(|edge| {
                    graph.ids[&edge.definition.to.component] == index
                        && pending.contains(&graph.ids[&edge.definition.from.component])
                }) {
                    continue;
                }
                match self.launch(graph, index, Operation::Stop) {
                    Ok(()) | Err(GraphError::OperationInProgress) => {}
                    Err(error) => {
                        self.fail_operation(graph, index, Operation::Stop, error)?;
                    }
                }
            }
        }
        self.finish_stop(graph);
        Ok(())
    }

    fn propagate(&mut self, graph: &ComputationGraph, origin: usize) -> GraphResult<()> {
        let mut affected = BTreeSet::from([origin]);
        loop {
            let before = affected.len();
            for edge in graph.snapshot.edges.iter() {
                if edge.policy.propagate_failure
                    && affected.contains(&graph.ids[&edge.definition.from.component])
                {
                    affected.insert(graph.ids[&edge.definition.to.component]);
                }
                if edge.policy.fence_producer_on_failure
                    && affected.contains(&graph.ids[&edge.definition.to.component])
                {
                    affected.insert(graph.ids[&edge.definition.from.component]);
                }
            }
            if affected.len() == before {
                break;
            }
        }
        affected.remove(&origin);
        for index in affected {
            let id = graph.nodes[index].descriptor.id().clone();
            let failure = failure(
                GraphError::DependencyUnavailable {
                    component: id.clone(),
                    dependency: graph.nodes[origin].descriptor.id().clone(),
                },
                FailurePhase::Processing,
            );
            for starting in &mut self.starting {
                if starting.pending.remove(&index)
                    || self
                        .active
                        .get(&index)
                        .is_some_and(|active| active.operation == Operation::Start)
                {
                    starting.outcomes.insert(
                        id.clone(),
                        StartOutcome::Blocked {
                            dependencies: vec![graph.nodes[origin].descriptor.id().clone()],
                        },
                    );
                }
            }
            let attempted = if let Some(active) = self.active.get(&index) {
                if !active.operation.is_cleanup() {
                    active.abort.abort();
                    self.stop_after_abort.insert(index);
                }
                true
            } else {
                match graph.components[index].take() {
                    Ok(lease) => lease.attempted,
                    Err(GraphError::OperationInProgress) => true,
                    Err(error) => return Err(error),
                }
            };
            if attempted {
                self.propagated_stop.insert(index);
            }
            update(graph, |state| {
                let node = state.components.get_mut(&id).expect("dependent");
                node.lifecycle = if attempted {
                    ComponentLifecycle::Stopping
                } else {
                    ComponentLifecycle::Failed
                };
                node.health = ComponentHealth::Unavailable;
                node.failure = Some(failure);
                node.transition_time = Utc::now();
            });
        }
        Ok(())
    }

    fn finish_stop(&mut self, graph: &ComputationGraph) {
        for mut group in std::mem::take(&mut self.stopping) {
            let waiting_for_controls = match &group.reply {
                StopReply::Forced { interrupted, .. } => interrupted
                    .keys()
                    .any(|id| self.control_aborts.contains_key(&graph.ids[id])),
                StopReply::Graceful(_) => false,
            };
            if !group.pending.is_empty() || waiting_for_controls {
                self.stopping.push(group);
                continue;
            }
            let failed = group
                .outcomes
                .values()
                .any(|outcome| matches!(outcome, StopOutcome::StopFailed(_)));
            if let StopReply::Forced { interrupted, .. } = &mut group.reply {
                let observed = graph.observed();
                for (id, cause) in interrupted {
                    if let Some(current) = observed.components[id].failure.as_ref() {
                        *cause = current.clone();
                    }
                }
            }
            group.reply.send(StopReport {
                revision: group.revision,
                summary: if failed {
                    OperationSummary::CompletedWithFailures
                } else {
                    OperationSummary::Completed
                },
                components: group.outcomes,
            });
            graph.state.send_replace(GraphState::Running);
        }
    }

    fn complete(
        &mut self,
        graph: &ComputationGraph,
        completion: Completion,
        controls: &PipeGuard,
    ) -> GraphResult<()> {
        let Some(active) = self.active.get(&completion.index) else {
            log::debug!("Ignoring completion for an operation that is no longer active");
            return Ok(());
        };
        let slot = &graph.components[completion.index];
        if active.epoch != completion.epoch || slot.generation != completion.generation {
            log::debug!("Ignoring completion for an obsolete component generation or operation");
            return Ok(());
        }
        let active = self
            .active
            .remove(&completion.index)
            .expect("validated active operation");
        if self.stop_after_abort.remove(&completion.index) {
            let result = completion
                .result
                .map_err(|_| GraphError::Cancelled)
                .and_then(|result| result);
            let interrupted_failure = result
                .err()
                .filter(|error| !matches!(error.underlying(), GraphError::Cancelled))
                .map(|error| failure(slot.preserve_failure(error), completion.operation.phase()));
            if let Some(reply) = active.reply {
                let _ = reply.send(Err(GraphError::Cancelled));
            }
            self.quiescing.remove(&completion.index);
            if let Some(failure) = interrupted_failure {
                update(graph, |state| {
                    state
                        .components
                        .get_mut(&slot.id)
                        .expect("component")
                        .failure = Some(failure)
                });
            }
            if let Some(cause) = slot.damage() {
                update(graph, |state| {
                    let node = state.components.get_mut(&slot.id).expect("component");
                    if !node
                        .failure
                        .as_ref()
                        .is_some_and(|failure| failure.cause.damages_generation())
                    {
                        node.failure = Some(failure(
                            GraphError::Reported { cause },
                            completion.operation.phase(),
                        ));
                    }
                    node.lifecycle = ComponentLifecycle::Failed;
                    node.health = ComponentHealth::Unavailable;
                });
            }
            if matches!(
                completion.operation,
                Operation::Create | Operation::Reconfigure
            ) {
                update(graph, |state| {
                    let node = state.components.get_mut(&slot.id).expect("component");
                    node.realization = RealizationState::CreationFailed;
                    if slot.damage().is_none() {
                        node.failure = Some(failure(GraphError::Cancelled, FailurePhase::Creation));
                        node.lifecycle = ComponentLifecycle::Stopped;
                    }
                });
            }
            return Ok(());
        }
        let mut result = completion.result.map_err(|_| GraphError::Cancelled)?;
        if completion.operation != Operation::Process {
            self.dependencies_changed();
        }
        if !completion.operation.is_cleanup() && result.is_ok() {
            if let Some(cause) = slot.damage() {
                result = Err(GraphError::Reported { cause });
            }
        }
        let id = &slot.id;
        if matches!(
            completion.operation,
            Operation::Create | Operation::Reconfigure
        ) && result.is_ok()
        {
            if let Some(failure) = &graph.observed().components[id].failure {
                result = Err(GraphError::Reported {
                    cause: failure.cause.clone(),
                });
            }
        }
        if completion.operation == Operation::Process
            && graph.observed().components[id].lifecycle == ComponentLifecycle::Starting
        {
            if graph.peers.is_ready(id, slot.generation) {
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
                    node.started = true;
                    node.lifecycle = ComponentLifecycle::Running;
                });
            } else if result.is_ok() {
                result = Err(GraphError::StartupIncomplete);
            }
        }
        if matches!(
            completion.operation,
            Operation::Create | Operation::Reconfigure
        ) {
            let retire_failed_creation = completion.operation == Operation::Create
                && result.is_err()
                && slot
                    .take()
                    .is_ok_and(|lease| lease.component.is_constructed() && !lease.disposed);
            let outcome = match result {
                Ok(()) => {
                    if let Err(error) = self.attach_control(graph, completion.index) {
                        let failed = self.fail_operation(
                            graph,
                            completion.index,
                            completion.operation,
                            error,
                        )?;
                        update(graph, |state| {
                            let node = state.components.get_mut(id).expect("component");
                            node.realization = RealizationState::CreationFailed;
                            node.failure = Some(failed);
                        });
                        if completion.operation == Operation::Create {
                            self.launch_cleanup(
                                graph,
                                completion.index,
                                Operation::Dispose,
                                Some(Retirement::preserve(
                                    crate::computation::v1::DisposeReason::InitializationFailure,
                                )),
                            )?;
                        }
                        return Ok(());
                    }
                    let waiting = binding_waits(graph, id);
                    let connected = waiting.is_empty();
                    update(graph, |state| {
                        let node = state.components.get_mut(id).expect("added component");
                        node.realization = if connected {
                            RealizationState::Created
                        } else {
                            RealizationState::Blocked
                        };
                        node.failure = None;
                        node.waiting_for = waiting;
                        node.transition_time = Utc::now();
                    });
                    if connected {
                        CreationOutcome::Created
                    } else {
                        CreationOutcome::Blocked {
                            dependencies: Vec::new(),
                            resources: Vec::new(),
                        }
                    }
                }
                Err(error) => {
                    let phase = super::addition::creation_phase(&error);
                    let failure = failure(error, phase);
                    self.notify_availability(
                        completion.index,
                        crate::computation::v1::ControlNotification::Unavailable {
                            reason: failure.cause.to_string(),
                        },
                    );
                    update(graph, |state| {
                        let node = state.components.get_mut(id).expect("added component");
                        // A declaration mismatch with a bound resource blocks
                        // the node until either side changes.
                        node.realization = if failure.phase == FailurePhase::Binding {
                            RealizationState::Blocked
                        } else {
                            RealizationState::CreationFailed
                        };
                        if completion.operation == Operation::Reconfigure {
                            node.lifecycle = ComponentLifecycle::Failed;
                        }
                        node.health = ComponentHealth::Unavailable;
                        node.failure = Some(failure.clone());
                        node.transition_time = Utc::now();
                    });
                    CreationOutcome::CreationFailed(failure)
                }
            };
            update(graph, |state| {
                if let Some(report) = &mut state.deployment {
                    let report = Arc::make_mut(report);
                    report.components.insert(id.clone(), outcome);
                    report.summary = if report
                        .components
                        .values()
                        .all(|outcome| matches!(outcome, CreationOutcome::Created))
                    {
                        OperationSummary::Completed
                    } else {
                        OperationSummary::CompletedWithFailures
                    };
                }
            });
            if retire_failed_creation {
                self.launch_cleanup(
                    graph,
                    completion.index,
                    Operation::Dispose,
                    Some(Retirement::preserve(
                        crate::computation::v1::DisposeReason::InitializationFailure,
                    )),
                )?;
            }
            return Ok(());
        }
        let mut succeeded = result.is_ok();
        match (completion.operation, result) {
            (Operation::Start, Ok(())) => {
                let awaiting_confirmation = slot.awaiting_update_confirmation();
                let automatically_ready = !slot
                    .requires_readiness
                    .load(std::sync::atomic::Ordering::Acquire)
                    && slot
                        .processing_ready
                        .load(std::sync::atomic::Ordering::Acquire);
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
                    node.lifecycle_requested = true;
                    node.lifecycle = if awaiting_confirmation {
                        ComponentLifecycle::Quiesced
                    } else if automatically_ready {
                        ComponentLifecycle::Running
                    } else {
                        ComponentLifecycle::Starting
                    };
                    node.health = ComponentHealth::Unknown;
                    node.failure = None;
                    node.started = automatically_ready;
                    node.transition_time = Utc::now();
                });
                for group in self
                    .starting
                    .iter_mut()
                    .filter(|group| group.selected.contains(&completion.index))
                {
                    group.outcomes.insert(id.clone(), StartOutcome::Started);
                }
                if automatically_ready && !awaiting_confirmation {
                    if let Some(control) = self.peer_controls.get(&completion.index) {
                        if let Err(error) = control.ready() {
                            log::warn!("Readiness notification failed for {id}: {error}");
                        }
                    }
                    self.notify_availability(
                        completion.index,
                        crate::computation::v1::ControlNotification::Available,
                    );
                }
                if awaiting_confirmation
                    || self
                        .draining
                        .iter()
                        .any(|group| group.selected.contains(&completion.index))
                {
                    self.paused.insert(completion.index);
                    update(graph, |state| {
                        state.components.get_mut(id).expect("component").lifecycle =
                            ComponentLifecycle::Quiesced;
                    });
                } else {
                    if let Err(error) = self.launch(graph, completion.index, Operation::Process) {
                        succeeded = false;
                        self.fail_operation(graph, completion.index, Operation::Start, error)?;
                    }
                }
            }
            (Operation::Process, Ok(())) => {
                if self.quiescing.remove(&completion.index) {
                    self.paused.insert(completion.index);
                    update(graph, |state| {
                        let observed = state.components.get_mut(id).expect("component");
                        observed.lifecycle = ComponentLifecycle::Quiesced;
                        observed.transition_time = Utc::now();
                    });
                    if self.resume_after_quiesce.remove(&completion.index) {
                        self.paused.remove(&completion.index);
                        update(graph, |state| {
                            let node = state.components.get_mut(id).expect("component");
                            node.started &= slot
                                .processing_ready
                                .load(std::sync::atomic::Ordering::Acquire);
                            node.lifecycle = if node.started {
                                ComponentLifecycle::Running
                            } else {
                                ComponentLifecycle::Starting
                            };
                        });
                        if let Err(error) = self.launch(graph, completion.index, Operation::Process)
                        {
                            self.fail_operation(
                                graph,
                                completion.index,
                                Operation::Process,
                                error,
                            )?;
                        }
                    }
                    return Ok(());
                }
                self.exhausted.insert(completion.index);
                update(graph, |state| {
                    state.components.get_mut(id).expect("component").exhausted = true
                });
                for (edge, _) in &active.outputs {
                    if let Some(control) = controls.0.get(edge) {
                        control.close();
                    }
                }
                update(graph, |state| {
                    let edges = state
                        .outgoing_relationships(id)
                        .filter(|(_, observed)| observed.binding == BindingState::Bound)
                        .map(|(edge, _)| edge.clone())
                        .collect::<Vec<_>>();
                    for edge in edges {
                        state
                            .relationships
                            .get_mut(&edge)
                            .expect("outgoing relationship")
                            .availability = DataAvailability::Exhausted;
                    }
                });
            }
            (Operation::Stop | Operation::Dispose, Ok(())) => {
                if let Some(control) = self.peer_controls.get(&completion.index) {
                    if let Err(error) = control.publish_not_ready() {
                        log::warn!("Readiness notification failed for {id}: {error}");
                    }
                }
                graph.switch_subscriber(id, false);
                let propagated = self.propagated_stop.remove(&completion.index);
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
                    if completion.operation == Operation::Dispose
                        && node.realization != RealizationState::CreationFailed
                        && node.failure.as_ref().is_some_and(|failure| {
                            failure.phase == FailurePhase::Removal
                                && !failure.cause.damages_generation()
                        })
                    {
                        node.failure = None;
                    }
                    let creation_failure = (completion.operation == Operation::Dispose
                        && node.realization == RealizationState::CreationFailed)
                        .then(|| node.failure.clone())
                        .flatten();
                    node.record_stopped(if propagated {
                        ComponentLifecycle::Failed
                    } else {
                        ComponentLifecycle::Stopped
                    });
                    if creation_failure.is_some() {
                        node.failure = creation_failure;
                    }
                    node.health = if propagated || slot.damage().is_some() {
                        ComponentHealth::Unavailable
                    } else {
                        ComponentHealth::Unknown
                    };
                    let edges = state
                        .outgoing_relationships(id)
                        .filter(|(_, observed)| {
                            observed.binding == BindingState::Bound
                                && observed.availability != DataAvailability::Exhausted
                        })
                        .map(|(edge, _)| edge.clone())
                        .collect::<Vec<_>>();
                    for edge in edges {
                        state
                            .relationships
                            .get_mut(&edge)
                            .expect("outgoing relationship")
                            .availability = DataAvailability::Idle;
                    }
                });
                for group in self
                    .stopping
                    .iter_mut()
                    .filter(|group| group.selected.contains(&completion.index))
                {
                    group.pending.remove(&completion.index);
                    group.outcomes.insert(id.clone(), StopOutcome::Stopped);
                }
            }
            (operation, Err(error)) => {
                self.fail_operation(graph, completion.index, operation, error)?;
            }
            (Operation::Create | Operation::Reconfigure, Ok(())) => {
                unreachable!("creation handled above")
            }
        }
        self.finish_stop(graph);
        if let Some(reply) = active.reply {
            let result = if succeeded {
                Ok(())
            } else if let Some(failure) = &graph.observed().components[id].failure {
                Err(GraphError::Reported {
                    cause: failure.cause.clone(),
                })
            } else {
                Err(GraphError::Cancelled)
            };
            let _ = reply.send(result);
        }
        Ok(())
    }

    fn fail_operation(
        &mut self,
        graph: &ComputationGraph,
        index: usize,
        operation: Operation,
        error: GraphError,
    ) -> GraphResult<ComponentFailure> {
        self.quiescing.remove(&index);
        self.pending_auto_start.remove(&index);
        let slot = &graph.components[index];
        let id = &slot.id;
        let error = if operation == Operation::Dispose
            && graph.observed().components[id].realization == RealizationState::CreationFailed
        {
            GraphError::Cleanup {
                primary: graph.observed().components[id]
                    .failure
                    .as_ref()
                    .map(|prior| {
                        Box::new(GraphError::Reported {
                            cause: prior.cause.clone(),
                        })
                    }),
                errors: vec![error],
            }
        } else {
            error
        };
        let failure = failure(slot.preserve_failure(error), operation.phase());
        if let Some(admission) = slot.recovery_contract()?.source_admission {
            admission.activation_failed(failure.cause.clone());
        }
        if failure.cause.damages_generation() {
            if let Some(abort) = self.control_aborts.get(&index) {
                abort.abort();
            }
        }
        self.notify_availability(
            index,
            crate::computation::v1::ControlNotification::Unavailable {
                reason: failure.cause.to_string(),
            },
        );
        if let Some(control) = self.peer_controls.get(&index) {
            if let Err(error) = control.publish_not_ready() {
                log::warn!("Readiness notification failed for {id}: {error}");
            }
        }
        graph.switch_subscriber(id, false);
        update(graph, |state| {
            let node = state.components.get_mut(id).expect("component");
            node.lifecycle = ComponentLifecycle::Failed;
            node.health = ComponentHealth::Unavailable;
            node.failure = Some(failure.clone());
            node.transition_time = Utc::now();
            let edges = state
                .outgoing_relationships(id)
                .map(|(edge, _)| edge.clone())
                .collect::<Vec<_>>();
            for edge in edges {
                state
                    .relationships
                    .get_mut(&edge)
                    .expect("outgoing relationship")
                    .availability = DataAvailability::Unavailable;
            }
        });
        if operation == Operation::Start {
            for group in self
                .starting
                .iter_mut()
                .filter(|group| group.selected.contains(&index))
            {
                group
                    .outcomes
                    .insert(id.clone(), StartOutcome::StartFailed(failure.clone()));
            }
        }
        if operation.is_cleanup() {
            self.propagated_stop.remove(&index);
            for group in self
                .stopping
                .iter_mut()
                .filter(|group| group.selected.contains(&index))
            {
                group.pending.remove(&index);
                group
                    .outcomes
                    .insert(id.clone(), StopOutcome::StopFailed(failure.clone()));
            }
        } else {
            self.propagate(graph, index)?;
        }
        Ok(failure)
    }
}

fn accept_addition(
    graph: &mut ComputationGraph,
    operations: &mut Operations,
    addition: super::ComponentAddition,
    created: bool,
    management_access: bool,
    reply: oneshot::Sender<GraphResult<(ComponentId, ComponentGeneration)>>,
) {
    let validation_error = addition.bindings.validation_error.clone();
    let deferred = addition.bindings.defer_activation;
    let activate = addition.definition.lifecycle.auto_start && !deferred;
    let mut pending = Some(addition);
    let permission = configuration_access(graph, management_access).and_then(|_| {
        let definition = &pending.as_ref().expect("pending addition").definition;
        graph.check_component_identity(definition.descriptor.id(), &definition.name)?;
        graph.check_identity_admission(definition.descriptor.id(), created)?;
        if !management_access
            && (graph.protected_components.contains(addition_id(&pending))
                || pending
                    .as_ref()
                    .expect("pending addition")
                    .resources
                    .iter()
                    .any(|resource| graph.protected_resources.contains(&resource.id))
                || pending
                    .as_ref()
                    .expect("pending addition")
                    .bindings
                    .resources
                    .keys()
                    .any(|id| graph.protected_resources.contains(id)))
        {
            Err(topology("component configuration is managed by DrasiLib"))
        } else {
            Ok(())
        }
    });
    match permission.and_then(|_| super::addition::insert(graph, &mut pending)) {
        Ok((index, id, generation)) => {
            if deferred {
                graph.deferred_activation.insert(id.clone());
            }
            if activate {
                operations.pending_auto_start.insert(index, false.into());
            }
            let setup = operations
                .attach_control(graph, index)
                .and_then(|_| operations.refresh_connections(graph))
                .and_then(|_| match validation_error {
                    Some(cause) => Err(GraphError::Reported { cause }),
                    None => {
                        let waiting = creation_dependencies(graph, index);
                        if waiting.is_empty() {
                            operations.launch(graph, index, Operation::Create)
                        } else {
                            operations.defer_creation(graph, index, Operation::Create, waiting);
                            Ok(())
                        }
                    }
                });
            if let Err(error) = setup {
                let phase = super::addition::creation_phase(&error);
                let failure = failure(error, phase);
                update(graph, |state| {
                    let node = state.components.get_mut(&id).expect("added component");
                    node.realization = RealizationState::CreationFailed;
                    node.failure = Some(failure);
                });
            }
            let _ = reply.send(Ok((id, generation)));
        }
        Err(error) => {
            let addition = super::addition::RejectedAddition::new(
                pending.take().expect("rejected addition retains ownership"),
            );
            let mut rejected = graph.rejected_additions.lock().unwrap_or_else(|error| {
                log::error!("Retaining rejected resources through poisoned registry: {error}");
                error.into_inner()
            });
            rejected.retain(|addition| !addition.complete());
            rejected.push(addition.clone());
            let _ = reply.send(Err(GraphError::AdditionRejected {
                cause: Box::new(error),
                addition,
            }));
        }
    }
}

struct PendingHandleRequest {
    request: HandleRequest,
    context: crate::observability::ExecutionContext,
}

impl std::ops::Deref for PendingHandleRequest {
    type Target = HandleRequest;
    fn deref(&self) -> &Self::Target {
        &self.request
    }
}

/// Accepts a single-component start or stop. A request that conflicts only
/// with the operation in flight, or follows a queued request for the same
/// component, is queued for the controller loop instead of failing. A stop
/// supersedes the same component's queued starts.
async fn submit_handle_request(
    graph: &mut ComputationGraph,
    operations: &mut Operations,
    controls: &PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    request: HandleRequest,
) -> GraphResult<()> {
    if matches!(
        &request,
        HandleRequest::Start { .. } | HandleRequest::StartMembers { .. }
    ) && request.abandoned()
    {
        return Ok(());
    }
    if let Err(error) = request.validate(graph) {
        request.reject(error);
        return Ok(());
    }
    if !matches!(
        &request,
        HandleRequest::Start { .. } | HandleRequest::StartMembers { .. }
    ) {
        for component in request.components() {
            operations.supersede_queued_starts(&component);
        }
    }
    let components = request.components();
    let follows_queued = operations
        .handle_requests
        .iter()
        .any(|queued| !queued.components().is_disjoint(&components));
    if follows_queued || !request.ready(graph, operations) {
        if operations.handle_requests.len() >= COMMAND_CAPACITY {
            request.reject(GraphError::OperationInProgress);
        } else {
            operations.handle_requests.push_back(PendingHandleRequest {
                request,
                context: crate::observability::ExecutionContext::current(),
            });
        }
        Ok(())
    } else {
        request.begin(graph, operations, controls, cancel).await
    }
}

/// Begins every queued handle request that no longer conflicts, keeping each
/// component's requests in arrival order. Requests are revalidated when they
/// begin, and those whose caller has gone are dropped. Returns whether any
/// request began.
async fn begin_handle_requests(
    graph: &mut ComputationGraph,
    operations: &mut Operations,
    controls: &PipeGuard,
    cancel: &mut watch::Receiver<bool>,
) -> GraphResult<bool> {
    let mut began = false;
    let mut blocked = BTreeSet::new();
    let mut position = 0;
    while let Some(request) = operations.handle_requests.get(position) {
        if request.abandoned() {
            operations.handle_requests.remove(position);
        } else if !blocked.is_disjoint(&request.components()) || !request.ready(graph, operations) {
            blocked.extend(request.components());
            position += 1;
        } else if let Some(request) = operations.handle_requests.remove(position) {
            let scope =
                crate::observability::ExecutionScope::capture().with_context(request.context);
            scope
                .scope(request.request.begin(graph, operations, controls, cancel))
                .await?;
            began = true;
        }
    }
    Ok(began)
}

#[cfg(test)]
async fn quiesce_before_stop(
    graph: &ComputationGraph,
    operations: &mut Operations,
    controls: &PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    selected: &BTreeSet<usize>,
) -> GraphResult<()> {
    // An incomplete start/constructor has no processing boundary to drain.
    // Already-running members still quiesce even while other members start.
    let processing: BTreeSet<_> = selected
        .iter()
        .copied()
        .filter(|index| {
            operations
                .active
                .get(index)
                .is_none_or(|active| active.operation == Operation::Process)
        })
        .collect();
    // Keep the group's pending members so a drain cannot finish its start report early.
    let previous = std::mem::replace(&mut operations.suspended_starts, selected.clone());
    let result = reconcile::quiesce(graph, operations, controls, cancel, processing).await;
    operations.suspended_starts = previous;
    result.map(|_| ())
}

async fn drain_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// Binds the declared edges whose endpoints became ready, when dependencies or
/// the desired revision changed since the last pass.
async fn bind_dirty_dependencies(
    graph: &mut ComputationGraph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    if operations.bindings_dirty || operations.binding_revision != Some(graph.snapshot.revision) {
        operations.bindings_dirty = false;
        operations.binding_revision = Some(graph.snapshot.revision);
        bind_ready_dependencies(graph, operations, controls, cancel, commands).await?;
    }
    Ok(())
}

async fn bind_ready_dependencies(
    graph: &mut ComputationGraph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    if graph.retirement_active() || operations.reconciliation.is_some() {
        return Ok(());
    }
    let observed = graph.observed();
    let mut changes = Vec::new();
    let mut bindings = super::TopologyBindings {
        deferred_management_validation: graph
            .management_protected
            .load(std::sync::atomic::Ordering::Acquire),
        ..Default::default()
    };
    let mut selected_edges = Vec::new();
    let edges = graph
        .edges
        .iter()
        .map(|(index, edge)| (Some(*index), &edge.definition, &edge.policy, &edge.pipe))
        .chain(
            graph
                .snapshot
                .unbound_relationships
                .iter()
                .filter(|edge| edge.policy.required_for_binding)
                .map(|edge| (None, &edge.definition, &edge.policy, &edge.pipe)),
        );
    for (index, definition, policy, pipe) in edges {
        let state = &observed.relationships[definition];
        if state.binding != BindingState::Declared
            || state.failure.is_some()
            || pipe
                .resource_dependencies()
                .keys()
                .any(|id| !graph.resource_handles.contains_key(id))
        {
            continue;
        }
        let (Some(from), Some(to)) = (
            graph.ids.get(&definition.from.component),
            graph.ids.get(&definition.to.component),
        ) else {
            continue;
        };
        let endpoints = [*from, *to];
        if endpoints.iter().any(|endpoint| {
            observed.components[graph.nodes[*endpoint].descriptor.id()]
                .failure
                .is_some()
                || index.is_some() && operations.pending_creation.contains_key(endpoint)
                || operations
                    .active
                    .get(endpoint)
                    .is_some_and(|active| active.operation != Operation::Process)
        }) || operations.conflicts(&endpoints.into_iter().collect(), true)
        {
            continue;
        }
        let mut constructed = true;
        for endpoint in endpoints {
            if index.is_some() && !operations.active.contains_key(&endpoint) {
                match graph.components[endpoint].is_constructed() {
                    Ok(ready) => constructed &= ready,
                    Err(GraphError::OperationInProgress) => {
                        operations.bindings_dirty = true;
                        constructed = false;
                    }
                    Err(error) => {
                        let failed = failure(error, FailurePhase::Binding);
                        update(graph, |state| {
                            let binding = state
                                .relationships
                                .get_mut(definition)
                                .expect("declared relationship");
                            binding.binding = BindingState::Failed;
                            binding.availability = DataAvailability::Unavailable;
                            binding.failure = Some(failed);
                        });
                        constructed = false;
                    }
                }
            }
        }
        if !constructed {
            continue;
        }
        if let (Some(index), super::DesiredPipe::External { binding, .. }) = (index, pipe) {
            bindings
                .pipes
                .insert(binding.clone(), Box::new(graph.providers[&index].clone()));
        }
        selected_edges.push(definition.clone());
        changes.push(reconcile::DesiredMutation::Bind(
            super::DesiredRelationship {
                definition: definition.clone(),
                policy: policy.clone(),
                pipe: pipe.clone(),
            },
        ));
    }
    if changes.is_empty() {
        return Ok(());
    }
    let outcome = match reconcile::preview(graph, changes) {
        Ok(preview) => {
            // Recovery cuts can include unfinished siblings,
            // not just the endpoints considered when selecting each edge.
            let affected: BTreeSet<_> = preview
                .paused()
                .iter()
                .filter_map(|id| graph.ids.get(id).copied())
                .collect();
            let retained_creations = preview.retained_initial_creations(graph, operations);
            if operations.conflicts(&affected, true)
                || !operations.propagated_stop.is_disjoint(&affected)
                || affected.iter().any(|index| {
                    // Initial wiring retains dormant endpoint creation; other
                    // pending members and every active lifecycle still exclude it.
                    (operations.pending_creation.contains_key(index)
                        && !retained_creations.contains(graph.nodes[*index].descriptor.id()))
                        || operations
                            .active
                            .get(index)
                            .is_some_and(|active| active.operation != Operation::Process)
                })
            {
                operations.bindings_dirty = true;
                return Ok(());
            }
            reconcile::execute(
                graph, operations, controls, cancel, preview, bindings, commands,
            )
            .await
        }
        Err(error) => Err(error),
    };
    let outcome = outcome.and_then(|report| {
        if report.committed {
            Ok(())
        } else {
            Err(GraphError::Component {
                component: selected_edges[0].from.component.clone(),
                operation: "bind deferred connections",
                source: super::super::LifecycleReportError::Reconciliation(report).into(),
            })
        }
    });
    match outcome {
        Ok(()) => Ok(()),
        Err(GraphError::Cancelled) => Err(GraphError::Cancelled),
        Err(error) => {
            let failed = failure(error, FailurePhase::Binding);
            log::error!("Deferred connection failed: {}", failed.cause);
            update(graph, |state| {
                for edge in selected_edges {
                    if let Some(binding) = state.relationships.get_mut(&edge) {
                        binding.binding = BindingState::Failed;
                        binding.failure = Some(failed.clone());
                        binding.availability = DataAvailability::Unavailable;
                    }
                }
            });
            Ok(())
        }
    }
}

fn member_indices(
    graph: &ComputationGraph,
    members: &BTreeMap<ComponentId, ComponentGeneration>,
) -> GraphResult<BTreeSet<usize>> {
    members
        .iter()
        .map(|(id, generation)| {
            graph
                .ids
                .get(id)
                .filter(|index| graph.components[**index].generation == *generation)
                .copied()
                .ok_or(GraphError::StaleGeneration)
        })
        .collect()
}

pub(super) async fn run(
    graph: &mut ComputationGraph,
    cancel: &mut watch::Receiver<bool>,
    mut commands: CommandReceiver,
    auto_start: bool,
) -> GraphResult<()> {
    if *cancel.borrow() {
        return Err(GraphError::Cancelled);
    }
    let mut operations = Operations::default();
    let mut controls = deploy(graph, cancel, &mut operations).await?;
    for index in graph.order.clone() {
        operations.attach_control(graph, index)?;
    }
    operations.refresh_connections(graph)?;
    let mut peer_changes = graph.peers.subscribe();
    let metadata_changes = graph.metadata_changes.clone();
    if auto_start {
        operations.begin_start(graph, select(graph, &GraphSelection::All)?, None, false);
    } else {
        graph.state.send_replace(GraphState::Ready);
    }
    'controller: loop {
        tokio::task::consume_budget().await;
        if *cancel.borrow() {
            return Err(GraphError::Cancelled);
        }
        if let Some(command) = graph.pending_exclusive_commands.pop_front() {
            handle_command(
                graph,
                &mut operations,
                &mut controls,
                cancel,
                command,
                &mut commands,
            )
            .await?;
            continue;
        }
        if operations.resources_dirty
            || operations.resource_revision != Some(graph.snapshot.revision)
        {
            operations.resources_dirty = false;
            operations.resource_revision = Some(graph.snapshot.revision);
            super::resource_tasks::advance_construction(graph)?;
        }
        operations.advance_additions(graph)?;
        bind_dirty_dependencies(graph, &mut operations, &mut controls, cancel, &mut commands)
            .await?;
        if !graph.pending_exclusive_commands.is_empty() {
            continue;
        }
        // Finished groups free the controller for queued requests, and a
        // request that begins may finish at once, so repeat until none begins.
        loop {
            operations.advance_drains(graph, &controls)?;
            let released_start = operations.advance_start(graph)?;
            operations.advance_stop(graph)?;
            if released_start {
                // The completed group may have blocked deferred connection binding.
                continue 'controller;
            }
            if !begin_handle_requests(graph, &mut operations, &controls, cancel).await? {
                break;
            }
        }
        if auto_start
            && operations.active.is_empty()
            && operations.starting.is_empty()
            && operations.stopping.is_empty()
            && operations.draining.is_empty()
            && operations.retirements.is_empty()
            && graph.tasks.resources.is_empty()
            && operations.pending_creation.is_empty()
            && operations.pending_auto_start.is_empty()
            && operations.propagated_stop.is_empty()
        {
            let observed = graph.observed();
            let failed = observed
                .components
                .values()
                .any(|node| node.failure.is_some())
                || observed
                    .relationships
                    .values()
                    .any(|edge| edge.failure.is_some())
                || observed
                    .resources
                    .values()
                    .any(|resource| resource.failure.is_some())
                || observed.startup.as_ref().is_some_and(|report| {
                    report.summary == OperationSummary::CompletedWithFailures
                });
            if !failed {
                return Ok(());
            }
        }
        let deadline = operations.next_drain_deadline();
        tokio::select! {
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            _ = metadata_changes.notified() => super::sink_delivery::publish(graph),
            job = graph.tasks.resources.next(), if !graph.tasks.resources.is_empty() => {
                if let Err(error) = super::resource_tasks::complete(graph, &job) {
                    log::debug!("Resource callback completed with a retained failure: {error}");
                }
                operations.dependencies_changed();
            }
            _ = drain_deadline(deadline) => {},
            completion = operations.drain_futures.next(), if !operations.drain_futures.is_empty() => {
                if let Some(completion) = completion { operations.complete_drain(graph, completion); }
            }
            completion = operations.control_futures.next(), if !operations.control_futures.is_empty() && !graph.retirement_active() => {
                if let Some(completion) = completion {
                    operations.complete_control(graph, completion);
                }
            }
            changed = peer_changes.changed() => {
                changed.map_err(|_| GraphError::ControllerClosed)?;
            }
            completion = operations.futures.next(), if !operations.futures.is_empty() => {
                if let Some(completion) = completion {
                    operations.complete(graph, completion, &controls)?;
                }
            }
            result = operations.retirements.next(), if !operations.retirements.is_empty() => {
                if let Some(result) = result {
                    let _ = operations.complete_retirement(graph, result);
                }
                if operations.retirements.is_empty() { operations.retiring.clear(); }
            }
            command = commands.recv() => {
                let command = command.ok_or(GraphError::ControllerClosed)?;
                handle_command(graph, &mut operations, &mut controls, cancel, command, &mut commands).await?;
            }
        }
    }
}

fn handle_command<'a>(
    graph: &'a mut ComputationGraph,
    operations: &'a mut Operations,
    controls: &'a mut PipeGuard,
    cancel: &'a mut watch::Receiver<bool>,
    command: Command,
    commands: &'a mut CommandReceiver,
) -> BoxFuture<'a, GraphResult<()>> {
    let scope =
        crate::observability::ExecutionScope::capture().with_context(commands.context.clone());
    scope.scope(async move {
        if operations.reconciliation.as_ref().is_some_and(|reservation| !reservation.committed) {
            let key = match &command {
                Command::ObserveResources { component, generation, .. } =>
                    Some((component.clone(), *generation, false)),
                Command::ObservePlugin { component, generation, .. } =>
                    Some((component.clone(), *generation, true)),
                _ => None,
            };
            if let Some((component, generation, plugin)) = key {
                if graph.observed().components.get(&component).is_some_and(|node| node.generation == generation) {
                    if let Some(previous) = graph.pending_metadata.insert((component, plugin), command) {
                        retire_metadata(graph, operations, previous)?;
                    }
                } else {
                    retire_metadata(graph, operations, command)?;
                }
                return Ok(());
            }
        }
        if operations
            .reconciliation
            .as_ref()
            .is_some_and(|reservation| !reservation.permits(graph, &command))
        {
            if matches!(command, Command::ReconcileComponents { .. } | Command::StopForShutdown { .. })
                && graph.pending_exclusive_commands.len() < COMMAND_CAPACITY
            {
                graph.pending_exclusive_commands.push_back(command);
            } else if let Command::StartMembers { members, reply } = command {
                submit_handle_request(graph, operations, controls, cancel, HandleRequest::StartMembers { members, reply }).await?;
            } else if let Command::HandleStart { component, generation, reply } = command {
                submit_handle_request(graph, operations, controls, cancel, HandleRequest::Start { component, generation, reply }).await?;
            } else if let Command::StopMembers { members, reply } = command {
                submit_handle_request(graph, operations, controls, cancel, HandleRequest::StopMembers { members, reply }).await?;
            } else if let Command::HandleStop { component, generation, reply } = command {
                submit_handle_request(graph, operations, controls, cancel, HandleRequest::Stop { component, generation, reply }).await?;
            } else if let Command::Add { addition, reply, .. } = command {
                let rejected = super::addition::RejectedAddition::new(addition);
                graph.rejected_additions.lock().unwrap_or_else(|error| error.into_inner())
                    .push(rejected.clone());
                let _ = reply.send(Err(GraphError::AdditionRejected {
                    cause: Box::new(GraphError::OperationInProgress),
                    addition: rejected,
                }));
            } else {
                if let Some(resources) = command.rejected_resources() {
                    graph.rejected_resources.push(resources);
                }
                retire_callback(graph, operations, None, move |_| {
                    command.reject(GraphError::OperationInProgress); Ok(())
                })?;
            }
            return Ok(());
        }
        match Some(command) {
                #[cfg(test)]
                Some(Command::SourceSchemaCaptureTestGate { component, entered, release, reply }) => {
                    operations.source_schema_capture_test_gate = Some((component, entered, release));
                    let _ = reply.send(Ok(()));
                }
                Some(Command::RetiredResources(reply)) => {
                    let resources = graph.retirement.as_ref().filter(|state| state.retired())
                        .map(|state| state.resources.keys().filter(|id| graph.resource_retired(id)).cloned().collect()).unwrap_or_default();
                    let _ = reply.send(resources);
                }
                Some(Command::FreezeRecovery { resources, components, allow_processing_failure, reply }) => {
                    let result = if graph.retirement_active()
                        || !operations.active.is_empty()
                        || !operations.futures.is_empty()
                        || !operations.starting.is_empty()
                        || !operations.stopping.is_empty()
                        || !operations.draining.is_empty()
                        || !operations.propagated_stop.is_empty()
                        || !operations.pending_auto_start.is_empty()
                        || !graph.tasks.resources.is_empty()
                        || !graph.tasks.preparations.is_empty()
                        || !graph.tasks.pipes.is_empty()
                        || !graph.tasks.retirements.is_empty()
                    {
                        Err(GraphError::OperationInProgress)
                    } else {
                        super::RecoveryFreeze::capture(graph, &resources, &components, allow_processing_failure)
                    };
                    let _ = reply.send(result);
                }
                Some(Command::ReadinessPolicy { component, generation, required, management_access, reply }) => {
                    let result = (|| {
                        component_configuration_access(graph, management_access, &component)?;
                        let state = graph.observed();
                        let node = state.components.get(&component)
                            .filter(|node| node.generation == generation)
                            .ok_or(GraphError::StaleGeneration)?;
                        if matches!(node.lifecycle, ComponentLifecycle::Starting | ComponentLifecycle::Running) {
                            return Err(GraphError::OperationInProgress);
                        }
                        if graph.snapshot.readiness_required.contains(&component) != required {
                            let revision = graph.snapshot.revision.0.checked_add(1)
                                .ok_or_else(|| topology("graph revision exhausted"))?;
                            if required {
                                graph.snapshot.readiness_required.insert(component.clone());
                            } else {
                                graph.snapshot.readiness_required.remove(&component);
                            }
                            graph.snapshot.revision = GraphRevision(revision);
                            graph.publish_desired();
                            update(graph, |state| state.revision = GraphRevision(revision));
                        }
                        Ok(())
                    })();
                    let _ = reply.send(result);
                }
                Some(Command::Rename { component, generation, name, management_access, reply }) => {
                    let result = component_configuration_access(graph, management_access, &component)
                        .and_then(|()| graph.rename_component(&component, generation, name));
                    if result.is_ok() { operations.dependencies_changed(); }
                    let _ = reply.send(result);
                }
                #[cfg(test)]
                Some(Command::AutoStart) => {
                    for &index in graph.ids.values() {
                        if operations.reconciliation.as_ref().is_some_and(|reservation| {
                            reservation.components.contains(graph.nodes[index].descriptor.id())
                        }) {
                            continue;
                        }
                        if graph.snapshot.lifecycle_policies[graph.nodes[index].descriptor.id()].auto_start {
                            graph.deferred_activation.remove(graph.nodes[index].descriptor.id());
                            operations.pending_auto_start.insert(index, false.into());
                        }
                    }
                }
                Some(Command::BindStream { component, generation, port, stream, management_access, reply }) => {
                    let result = (|| {
                        component_configuration_access(graph, management_access, &component)?;
                        let index = *graph.ids.get(&component).ok_or(GraphError::StaleGeneration)?;
                        let state = graph.observed();
                        if state.components[&component].generation != generation {
                            return Err(GraphError::StaleGeneration);
                        }
                        if !graph.nodes[index].descriptor.ports().iter().any(|candidate| {
                            candidate.id() == &port
                                && candidate.direction() == crate::computation::v1::PortDirection::Output
                                && candidate.kind() == crate::computation::v1::PortKind::Data
                        }) {
                            return Err(topology("stream binding does not name a data output port"));
                        }
                        // An unused output can gain its first stream while its owner
                        // is running. This must not rename an established stream.
                        if let Some(bound) = graph.nodes[index].output_streams.get(&port) {
                            if bound == &stream { return Ok(()); }
                            return Err(topology("use topology reconciliation to change an assigned output stream"));
                        }
                        if graph.snapshot.nodes.iter().any(|node| {
                            node.output_streams.iter().any(|(other, value)| {
                                value == &stream && (node.descriptor.id() != &component || other != &port)
                            })
                        }) {
                            return Err(topology("duplicate output stream identity"));
                        }
                        let revision = GraphRevision(graph.snapshot.revision.0.checked_add(1)
                            .ok_or_else(|| topology("graph revision exhausted"))?);
                        graph.nodes[index].output_streams.insert(port.clone(), stream.clone());
                        let mut nodes = graph.snapshot.nodes.to_vec();
                        nodes.iter_mut().find(|node| node.descriptor.id() == &component)
                            .expect("component").output_streams.insert(port, stream);
                        graph.snapshot.nodes = nodes.into();
                        graph.snapshot.revision = revision;
                        graph.publish_desired();
                        update(graph, |state| state.revision = revision);
                        Ok(())
                    })();
                    let _ = reply.send(result);
                }
                Some(Command::ObserveResources { component, generation, bindings }) => {
                    let slot = graph.ids.get(&component).map(|index| graph.components[*index].clone())
                        .filter(|slot| slot.generation == generation);
                    let mut retired: Vec<_> = bindings.iter().map(|(_, handle)| handle.clone()).collect();
                    let result = super::resources::observe(graph, component.clone(), generation, bindings, &mut retired);
                    retire_callback(graph, operations, slot, move |identity|
                        drop_resource_handles(identity, retired)
                    )?;
                    if let Err(error) = result {
                        if matches!(error, GraphError::StaleGeneration) {
                            log::debug!("Ignoring retired provider observation for {component}");
                        } else {
                            log::error!("Provider observation failed for {component}: {error}");
                            let failure = failure(error, FailurePhase::Control);
                            update(graph, |state| {
                                if let Some(node) = state.components.get_mut(&component) {
                                    node.failure = Some(failure);
                                    node.health = ComponentHealth::Degraded;
                                }
                            });
                        }
                    }
                }
                Some(Command::ObservePlugin { component, generation, plugin }) => {
                    if let Err(error) = super::resources::observe_plugin(graph, &component, generation, plugin) {
                        if matches!(error, GraphError::StaleGeneration) {
                            log::debug!("Ignoring plugin observation from retired component {component}");
                        } else {
                            log::error!("Plugin observation failed for {component}: {error}");
                            let failure = failure(error, FailurePhase::Validation);
                            update(graph, |state| {
                                if let Some(node) = state.components.get_mut(&component) {
                                    node.failure = Some(failure);
                                    node.health = ComponentHealth::Degraded;
                                }
                            });
                        }
                    }
                }
                Some(Command::ReconcileComponents { previous, desired, bindings, activation, delete_owned_resources, updates, reply }) => {
                    let active_generations: BTreeMap<_, _> = graph.observed().components.iter()
                        .filter(|(id, node)| activation.contains_key(*id)
                            && matches!(node.lifecycle, ComponentLifecycle::Running | ComponentLifecycle::Starting))
                        .map(|(id, node)| (id.clone(), node.generation)).collect();
                    let prepared = async {
                        let affected = previous.components.iter().chain(&desired.components)
                            .filter_map(|node| graph.ids.get(node.descriptor.id()).copied()).collect();
                        reconcile::settle_propagated_stops(graph, operations, controls, cancel, commands, &affected).await?;
                        if graph.retirement.as_ref().is_some_and(|state| state.active() && !state.retired()) {
                            return Err(GraphError::OperationInProgress);
                        }
                        let current = graph.snapshot.select(GraphSelection::All)?;
                        let target = crate::management::compose_definition(current.clone(), &previous, &desired, &graph.observation_resources)
                            .map_err(|error| topology(format!("{error:#}")))?;
                        let mut changes = Vec::new();
                        if !crate::management::equivalent(&current, &target).map_err(|error| topology(error.to_string()))?
                            || !bindings.resource_constructors.is_empty()
                            || bindings.factories.factories.iter().any(|(id, factory)| {
                                graph.factories.get(id).is_none_or(|current| !Arc::ptr_eq(current, factory))
                            })
                        {
                            changes.push(reconcile::DesiredMutation::SetTopology(target));
                        }
                        for (id, supplied) in &bindings.resources {
                            if graph.resource_handles.get(id).is_some_and(|current| !current.same_shared_instance(supplied)) {
                                if desired.resource_configurations.contains_key(id) {
                                    return Err(topology("reconstructible resources require recipe-based replacement"));
                                }
                                changes.push(reconcile::DesiredMutation::RebindResource(id.clone()));
                            }
                        }
                        for id in bindings.resource_constructors.keys() {
                            if graph.snapshot.resources.contains_key(id) && !desired.resource_configurations.contains_key(id) {
                                changes.push(reconcile::DesiredMutation::RebindResource(id.clone()));
                            }
                        }
                        if graph.retirement.as_ref().is_some_and(|state| state.retired()) {
                            for node in &desired.components {
                                if graph.component_retired(node.descriptor.id()) {
                                    changes.push(reconcile::DesiredMutation::ReplaceComponent(node.clone()));
                                }
                            }
                        }
                        let observed = graph.observed();
                        for node in &desired.components {
                            if observed.components.get(node.descriptor.id()).is_some_and(|node| {
                                // A running sink retrying a delivery in place recovers by itself.
                                node.failure.as_ref().is_some_and(|failure| failure.disposition == FailureDisposition::Retryable
                                    && !(failure.phase == FailurePhase::Processing && node.lifecycle == ComponentLifecycle::Running))
                                    || node.realization == RealizationState::CreationFailed && node.failure.is_none()
                            }) {
                                changes.push(reconcile::DesiredMutation::Retry(GraphSelection::Exact(vec![node.descriptor.id().clone()])));
                            }
                        }
                        if changes.is_empty() { Ok(None) }
                        else {
                            let mut preview = reconcile::preview_with_updates(graph, changes, updates)?;
                            if !delete_owned_resources.is_subset(preview.removed()) {
                                return Err(topology("state removal requires an explicitly removed member"));
                            }
                            preview.delete_owned_resources = delete_owned_resources;
                            Ok(Some(preview))
                        }
                    }.await;
                    let result = match prepared {
                        Ok(Some(preview)) => reconcile::execute(graph, operations, controls, cancel, preview, bindings, commands).await,
                        Ok(None) => Ok(reconcile::ReconciliationReport {
                            revision: graph.snapshot.revision,
                            summary: OperationSummary::Completed,
                            committed: true,
                            creation: BTreeMap::new(),
                            startup: None,
                            removed: BTreeSet::new(),
                            failures: Vec::new(),
                        }),
                        Err(error) => Err(error),
                    };
                    if result.as_ref().is_ok_and(|report| report.committed) {
                        graph.complete_retirement();
                        for (id, guard) in activation {
                            if !guard.is_cancelled() && graph.observed().components.get(&id).is_some_and(|node| {
                                node.failure.is_none()
                                    && !matches!(node.lifecycle, ComponentLifecycle::Running | ComponentLifecycle::Starting)
                                    && !(node.lifecycle_requested && node.lifecycle == ComponentLifecycle::Stopped
                                        && active_generations.get(&id) != Some(&node.generation))
                            }) {
                                if let Some(index) = graph.ids.get(&id) {
                                    graph.deferred_activation.remove(&id);
                                    operations.pending_auto_start.insert(*index, PendingActivation {
                                        force: true, cancellation: Some(guard),
                                    });
                                }
                            }
                        }
                    }
                    // Bind the edges of the members this reconciliation
                    // created before reporting, so its caller never sees them
                    // still binding.
                    if result.as_ref().is_ok_and(|report| report.committed) {
                        if let Err(error) = bind_dirty_dependencies(graph, operations, controls, cancel, commands).await {
                            let _ = reply.send(result);
                            return Err(error);
                        }
                    }
                    let cancelled = matches!(&result, Err(GraphError::Cancelled));
                    let _ = reply.send(result);
                    if cancelled { return Err(GraphError::Cancelled); }
                }
                Some(Command::CompletedUpdates { expected, reply }) => {
                    let result = (|| {
                        let mut completed = Vec::new();
                        for expected in expected {
                            let Some(&index) = graph.ids.get(&expected.component_id) else {
                                completed.push(expected);
                                continue;
                            };
                            let lease = match graph.components[index].take() {
                                Ok(lease) => lease,
                                Err(GraphError::OperationInProgress) => continue,
                                Err(error) => return Err(error),
                            };
                            if lease.applied_update.as_deref() == Some(expected.operation_id.as_str())
                                && !operations.active.contains_key(&index)
                                && graph.observed().components[&expected.component_id].failure.is_none()
                                && !operations.stopping.iter().any(|group| group.selected.contains(&index))
                                && (!graph.deferred_activation.contains(&expected.component_id)
                                    || lease.pending_update.as_ref().is_none_or(|update|
                                        update.plan.data == crate::computation::v1::ComponentUpdateData::Preserve)
                                    || graph.observed().components[&expected.component_id].lifecycle == ComponentLifecycle::Stopped)
                                && lease.pending_update.as_ref().is_some_and(|update|
                                    update.operation_id.as_ref() == expected.operation_id && update.require_confirmation)
                            {
                                completed.push(expected);
                            }
                        }
                        Ok(completed)
                    })();
                    let _ = reply.send(result);
                }
                Some(Command::ConfirmUpdates { completed, reply }) => {
                    let result = (|| {
                        let mut resume = BTreeSet::new();
                        for completed in completed {
                            let Some(&index) = graph.ids.get(&completed.component_id) else { continue };
                            let mut lease = graph.components[index].take()?;
                            if let Some(update) = &lease.pending_update {
                                if update.operation_id.as_ref() != completed.operation_id
                                    || lease.applied_update.as_deref() != Some(completed.operation_id.as_str())
                                {
                                    return Err(topology("update completion does not match the retained execution"));
                                }
                                lease.pending_update = None;
                                if lease.attempted && lease.processing_paused {
                                    resume.insert(completed.component_id);
                                }
                            }
                        }
                        reconcile::resume(graph, operations, &resume)?;
                        operations.dependencies_changed();
                        Ok(())
                    })();
                    let _ = reply.send(result);
                }
                Some(Command::ProtectComponents { components, resources, reply }) => {
                    graph.protected_components = components;
                    graph.protected_resources = resources;
                    let _ = reply.send(Ok(()));
                }
                Some(Command::Add { addition, created, management_access, reply }) => {
                    accept_addition(graph, operations, addition, created, management_access, reply);
                }
                Some(Command::RegisterFactory { factory, reply }) => {
                    let identity = factory.descriptor().implementation.clone();
                    let result = if let Some(current) = graph.factories.get(&identity) {
                        if Arc::ptr_eq(current, &factory) {
                            Ok(())
                        } else {
                            Err(topology("an implementation identity cannot be rebound to a different factory"))
                        }
                    } else {
                        graph.factories.insert(identity, factory);
                        operations.dependencies_changed();
                        Ok(())
                    };
                    let _ = reply.send(result);
                }
                Some(Command::ControlConnections { mut connections, subscriptions, consumer, management_access, reply }) => {
                    let generation_valid = consumer.as_ref().is_none_or(|(consumer, generation)| {
                        graph.ids.get(consumer).is_some_and(|index| graph.components[*index].generation == *generation)
                    });
                    if let Some((consumer, _)) = consumer {
                        connections.extend(graph.snapshot.subscriptions.iter().filter(|(_, to)| to != &consumer).cloned());
                    }
                    let protected = |connections: &[(ComponentId, ComponentId)]| {
                        connections.iter().filter(|(from, to)| {
                            graph.protected_components.contains(from) || graph.protected_components.contains(to)
                        }).cloned().collect::<BTreeSet<_>>()
                    };
                    let old = if subscriptions { graph.snapshot.subscriptions.as_ref() } else { graph.snapshot.control_connections.as_ref() };
                    let permission = configuration_access(graph, management_access).and_then(|_| {
                        if !generation_valid { return Err(GraphError::StaleGeneration); }
                        if !management_access && protected(old) != protected(&connections) {
                            Err(topology("connection configuration is managed by DrasiLib"))
                        } else { Ok(()) }
                    }).and_then(|_| {
                        if subscriptions {
                            for (from, _) in &connections {
                                if let Some(index) = graph.ids.get(from) {
                                    if graph.components[*index].recovery_contract()?.source_admission.is_some() {
                                        return Err(topology("source admission cannot publish through an untracked subscription"));
                                    }
                                }
                            }
                        }
                        if subscriptions && !graph.snapshot.recovery_requirements.is_empty() {
                            let old: BTreeSet<_> = old.iter().cloned().collect();
                            let new: BTreeSet<_> = connections.iter().cloned().collect();
                            let changed: Vec<_> = old.symmetric_difference(&new).collect();
                            if !changed.is_empty() {
                                let mut candidate = graph.snapshot.clone();
                                candidate.subscriptions = connections.clone().into();
                                for requirement in &candidate.recovery_requirements {
                                    let report = graph.recovery_report_in(&candidate, requirement)?;
                                    if changed.iter().any(|(_, to)| report.participants.contains(to)) {
                                        report.validate()?;
                                    }
                                }
                            }
                        }
                        Ok(())
                    });
                    let result = if let Err(error) = permission {
                        Err(error)
                    } else if connections.iter().any(|(from, to)| {
                        from == to || !graph.ids.contains_key(to)
                            || (!subscriptions && !graph.ids.contains_key(from))
                    }) {
                        Err(topology("control connection requires distinct existing components"))
                    } else {
                        match graph.snapshot.revision.0.checked_add(1) {
                            Some(revision) => {
                                let mut candidate = graph.snapshot.clone();
                                if subscriptions {
                                    candidate.subscriptions = connections.into();
                                } else {
                                    candidate.control_connections = connections.into();
                                }
                                let validated = super::dependency_order(
                                    &graph.ids, &candidate.edges, &candidate.subscriptions,
                                );
                                validated.and_then(|order| {
                                    operations.refresh_connections_for(graph, &candidate)?;
                                    candidate.revision = GraphRevision(revision);
                                    graph.snapshot = candidate;
                                    graph.order = order;
                                    graph.publish_desired();
                                    update(graph, |state| state.revision = GraphRevision(revision));
                                    Ok(())
                                })
                            }
                            None => Err(topology("graph revision exhausted")),
                        }
                    };
                    let _ = reply.send(result);
                }
                Some(Command::ControlHandler { component, generation, handler, management_access, reply }) => {
                    let result = component_configuration_access(graph, management_access, &component).and_then(|_| graph.ids.get(&component)
                        .filter(|index| graph.components[**index].generation == generation)
                        .and_then(|index| operations.control_handlers.get(index))
                        .ok_or(GraphError::StaleGeneration)
                        .map(|handlers| { handlers.send_replace(Some(handler)); }));
                    let _ = reply.send(result);
                }
                Some(Command::HandleStart { component, generation, reply }) => {
                    submit_handle_request(graph, operations, controls, cancel, HandleRequest::Start { component, generation, reply }).await?;
                }
                Some(Command::StartMembers { members, reply }) => {
                    submit_handle_request(graph, operations, controls, cancel, HandleRequest::StartMembers { members, reply }).await?;
                }
                Some(Command::PrepareQueryUpdate { component, reply }) => {
                    let result = (|| {
                        let index = *graph.ids.get(&component).ok_or(GraphError::StaleGeneration)?;
                        let selected = crate::computation::runtime::graph_query::query_members(
                            &graph.registry.borrow(), &component)
                            .keys().map(|id| graph.ids[id]).collect::<BTreeSet<_>>();
                        let lease = match graph.components[index].take() {
                            Ok(lease) => lease,
                            Err(GraphError::OperationInProgress) if operations.active.get(&index)
                                .is_some_and(|active| active.operation == Operation::Start) => {
                                return Ok(Some((selected, graph.deferred_activation.contains(&component))));
                            }
                            Err(error) => return Err(error),
                        };
                        let Some(pending) = &lease.pending_update else {
                            return Err(topology("query rebuilding has no accepted operation"));
                        };
                        if lease.applied_update.as_ref() == Some(&pending.operation_id)
                            && (!lease.attempted || !graph.deferred_activation.contains(&component))
                        {
                            return Ok(None);
                        }
                        if pending.plan.mode != crate::computation::v1::ComponentUpdateMode::Recreate
                            || pending.plan.data == crate::computation::v1::ComponentUpdateData::Preserve
                        {
                            return Err(topology("query rebuilding requires an accepted data reconstruction"));
                        }
                        let stopped = graph.deferred_activation.contains(&component);
                        drop(lease);
                        Ok(Some((selected, stopped)))
                    })();
                    match result {
                        Ok(Some((selected, stopped))) => operations.starting.push(Starting {
                            revision: graph.snapshot.revision,
                            force: selected.clone(),
                            pending: selected.clone(), selected,
                            outcomes: BTreeMap::new(), reply: Some(reply),
                            cancellation: None,
                            stop_after_rebuild: stopped, rebuild_query: Some(component),
                        }),
                        Ok(None) => { let _ = reply.send(Ok(StartReport {
                            revision: graph.snapshot.revision, summary: OperationSummary::Completed,
                            components: BTreeMap::new(),
                        })); }
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                Some(Command::StopMembers { members, reply }) => {
                    submit_handle_request(graph, operations, controls, cancel, HandleRequest::StopMembers { members, reply }).await?;
                }
                Some(Command::HandleStop { component, generation, reply }) => {
                    submit_handle_request(graph, operations, controls, cancel, HandleRequest::Stop { component, generation, reply }).await?;
                }
                Some(Command::Preview { revision, changes, reply }) => {
                    let result = check_revision(graph, revision).and_then(|_| reconcile::preview(graph, changes));
                    let _ = reply.send(result);
                }
                Some(Command::RecoveryReport { requirement, reply }) => {
                    let _ = reply.send(graph.recovery_report(&requirement));
                }
                Some(Command::Reconcile { preview, bindings, management_access, activation, reply }) => {
                    let permission = configuration_access(graph, management_access).and_then(|_| {
                        for id in preview.created() {
                            graph.check_identity_admission(id, false)?;
                        }
                        if !management_access {
                            reconcile::check_protected(graph, &preview)?;
                        }
                        Ok(())
                    });
                    let result = match permission {
                        Ok(()) => reconcile::execute(graph, operations, controls, cancel, preview, bindings, commands).await,
                        Err(error) => Err(error),
                    };
                    if result.as_ref().is_ok_and(|report| report.committed) {
                        // Accepted replacement owns its continuation even if the caller
                        // disappears. Carry the stop epoch all the way to activation.
                        if let Some((id, guard)) = activation.filter(|(_, guard)| !guard.is_cancelled()) {
                            if graph.observed().components.get(&id).is_some_and(|node| {
                                node.failure.is_none()
                                    && !(node.lifecycle_requested && node.lifecycle == ComponentLifecycle::Stopped)
                            }) {
                                if let Some(index) = graph.ids.get(&id) {
                                    graph.deferred_activation.remove(&id);
                                    operations.pending_auto_start.insert(*index, PendingActivation {
                                        force: true, cancellation: Some(guard),
                                    });
                                }
                            }
                        }
                    }
                    // Bind the edges of the members this reconciliation
                    // created before reporting, so its caller never sees them
                    // still binding.
                    if result.as_ref().is_ok_and(|report| report.committed) {
                        if let Err(error) = bind_dirty_dependencies(graph, operations, controls, cancel, commands).await {
                            let _ = reply.send(result);
                            return Err(error);
                        }
                    }
                    let cancelled = matches!(&result, Err(GraphError::Cancelled));
                    let _ = reply.send(result);
                    if cancelled { return Err(GraphError::Cancelled); }
                }
                Some(Command::Start { revision, selection, force, reply }) => {
                    if reply.is_closed() { return Ok(()); }
                    let valid = check_revision(graph, revision).and_then(|_| {
                        let selected = select(graph, &selection)?;
                        if graph.retirement_active() || operations.conflicts(&selected, true) {
                            Err(GraphError::OperationInProgress)
                        } else { Ok(selected) }
                    });
                    match valid {
                        Ok(selected) => {
                            for index in &selected {
                                graph.deferred_activation.remove(graph.nodes[*index].descriptor.id());
                            }
                            operations.begin_start(graph, selected, Some(reply), force);
                        }
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                Some(Command::StopForShutdown { revision, reply }) => {
                    if let Err(error) = check_revision(graph, revision) {
                        let _ = reply.send(Err(error));
                    } else {
                        operations.terminal_stop = true;
                        let members = graph.observed().components.iter()
                            .map(|(id, node)| (id.clone(), node.generation)).collect();
                        submit_handle_request(graph, operations, controls, cancel,
                            HandleRequest::StopMembers { members, reply }).await?;
                    }
                }
                Some(Command::Stop { revision, selection, reply }) => {
                    let valid = check_revision(graph, revision).and_then(|_| {
                        let selected = select(graph, &selection)?;
                        if operations.conflicts(&selected, false) { Err(GraphError::OperationInProgress) }
                        else { Ok(selected) }
                    });
                    match valid {
                        Ok(selected) => {
                            graph.deferred_activation.extend(selected.iter().map(|index| graph.nodes[*index].descriptor.id().clone()));
                            operations.begin_drain(graph, selected, DrainReply::Stop(reply));
                        }
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                Some(Command::ForceCancel { revision, selection, reply }) => {
                    let selected = check_revision(graph, revision).and_then(|_| {
                        if graph.retirement_active() { return Err(GraphError::OperationInProgress); }
                        if graph.pending_metadata.keys().any(|(_, plugin)| !plugin) {
                            return Err(GraphError::OperationInProgress);
                        }
                        let selected = select(graph, &selection)?;
                        if !selected.is_disjoint(&operations.retiring) { return Err(GraphError::OperationInProgress); }
                        Operations::force_scope(graph, &selected)?;
                        Ok(selected)
                    });
                    match selected {
                        Ok(selected) => operations.begin_force_cancel(graph, selected, reply)?,
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                Some(Command::Quiesce { revision, selection, reply }) => {
                    match check_revision(graph, revision).and_then(|_| select(graph, &selection)) {
                        Ok(selected) if selected.iter().any(|index| operations.active.get(index)
                            .is_some_and(|active| active.operation != Operation::Process)) => {
                            let _ = reply.send(Err(GraphError::OperationInProgress));
                        }
                        Ok(selected) => operations.begin_drain(graph, selected, DrainReply::Quiesce(reply)),
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                Some(Command::Policy { revision, component, policy, management_access, reply }) => {
                    let result = check_revision(graph, revision).and_then(|_| {
                        component_configuration_access(graph, management_access, &component)?;
                        let index = graph.ids.get(&component)
                            .ok_or_else(|| topology(format!("unknown component {component}")))?;
                        if operations.conflicts(&BTreeSet::from([*index]), true) {
                            return Err(GraphError::OperationInProgress);
                        }
                        if graph.snapshot.lifecycle_policies.get(&component) != Some(&policy) {
                            graph.snapshot.revision = GraphRevision(graph.snapshot.revision.0.checked_add(1)
                                .ok_or_else(|| topology("graph revision exhausted"))?);
                            graph.snapshot.lifecycle_policies.insert(component, policy);
                            graph.publish_desired();
                            update(graph, |state| state.revision = graph.snapshot.revision);
                        }
                        Ok(graph.snapshot.revision)
                    });
                    let _ = reply.send(result);
                }
                Some(Command::Health { revision, observation, reply }) => {
                    let result = check_revision(graph, revision).and_then(|_| {
                        let state = graph.observed();
                        let node = state.components.get(&observation.component).ok_or(GraphError::StaleGeneration)?;
                        if node.generation != observation.generation || node.operation != observation.operation {
                            return Err(GraphError::StaleGeneration);
                        }
                        update(graph, |state| {
                            let node = state.components.get_mut(&observation.component).expect("validated component");
                            node.health = observation.health;
                            node.revision = state.revision;
                            node.transition_time = Utc::now();
                            let edges = state.outgoing_relationships(&observation.component)
                                .filter(|(_, observed)| observed.binding == BindingState::Bound
                                    && observed.availability != DataAvailability::Exhausted
                                )
                                .map(|(edge, _)| edge.clone()).collect::<Vec<_>>();
                            for edge in edges {
                                    state.relationships.get_mut(&edge).expect("outgoing relationship").availability = match observation.health {
                                        ComponentHealth::Unknown => DataAvailability::Unknown,
                                        ComponentHealth::Healthy => DataAvailability::Available,
                                        ComponentHealth::Degraded | ComponentHealth::Unavailable => DataAvailability::Unavailable,
                                    };
                            }
                        });
                        Ok(())
                    });
                    if result.is_ok() {
                        let notification = match observation.health {
                            ComponentHealth::Healthy => Some(crate::computation::v1::ControlNotification::Available),
                            ComponentHealth::Degraded | ComponentHealth::Unavailable =>
                                Some(crate::computation::v1::ControlNotification::Unavailable {
                                    reason: format!("component health is {:?}", observation.health),
                                }),
                            ComponentHealth::Unknown => None,
                        };
                        if let Some(notification) = notification {
                            operations.notify_availability(graph.ids[&observation.component], notification);
                        }
                    }
                    let _ = reply.send(result);
                }
                None => unreachable!("a received command is present"),
        }
        Ok(())
    })
    .boxed()
}

fn cleanup_blockers(
    graph: &ComputationGraph,
    unfinished: &BTreeSet<usize>,
) -> GraphResult<BTreeMap<usize, usize>> {
    let mut blocked = BTreeMap::new();
    let mut visited = BTreeSet::new();
    let mut pending: VecDeque<_> = unfinished.iter().map(|&index| (index, index)).collect();
    while let Some((index, producer)) = pending.pop_front() {
        if !visited.insert(index) {
            continue;
        }
        let slot = &graph.components[index];
        if !slot
            .uses_replay_progress
            .load(std::sync::atomic::Ordering::Acquire)
        {
            continue;
        }
        let contract = slot.recovery_contract()?;
        for owner in contract.replay_progress.iter() {
            if owner.graph_id() != graph.snapshot.id.as_ref() {
                continue;
            }
            // A port view keeps every subscriber's saved progress until the
            // producer's cleanup completes.
            let owners = if owner.is_port_view() {
                owner.subscriber_ids()
            } else {
                vec![owner.component_id().clone()]
            };
            for id in owners {
                if let Some(&owner_index) = graph.ids.get(&id) {
                    if owner_index != index && blocked.insert(owner_index, producer).is_none() {
                        pending.push_back((owner_index, producer));
                    }
                }
            }
        }
    }
    Ok(blocked)
}

pub(super) async fn cleanup(graph: &mut ComputationGraph, dispose: bool) -> Vec<GraphError> {
    mark_cleanup_required(&graph.observed);
    graph.tasks.cancel();
    let mut errors = Vec::new();
    let mut joined_stops = BTreeSet::new();
    let mut disposal = Operations::default();
    for command in std::mem::take(&mut graph.pending_exclusive_commands) {
        if let Some(resources) = command.rejected_resources() {
            graph.rejected_resources.push(resources);
        }
        if let Err(error) = retire_callback(graph, &mut disposal, None, move |_| {
            command.reject(GraphError::Cancelled);
            Ok(())
        }) {
            errors.push(error);
        }
    }
    for (_, command) in std::mem::take(&mut graph.pending_metadata) {
        if let Err(error) = retire_metadata(graph, &mut disposal, command) {
            errors.push(error);
        }
    }
    for result in graph.tasks.preparations.settle(graph.cleanup_timeout).await {
        match result {
            Ok(Ok(prepared)) => {
                if let Err(error) = retire_callback(graph, &mut disposal, None, move |_| {
                    drop(prepared);
                    Ok(())
                }) {
                    errors.push(error);
                }
            }
            Ok(Err(error)) | Err(error)
                if !matches!(error.underlying(), GraphError::Cancelled)
                    || error.damages_generation() =>
            {
                errors.push(error)
            }
            Ok(Err(_)) | Err(_) => {}
        }
    }
    for result in graph.tasks.pipes.settle(graph.cleanup_timeout).await {
        match result {
            Ok(Ok(provided)) => {
                if let Err(error) = retire_callback(graph, &mut disposal, None, move |_| {
                    drop(provided);
                    Ok(())
                }) {
                    errors.push(error);
                }
            }
            Ok(Err(error)) | Err(error)
                if !matches!(error.underlying(), GraphError::Cancelled)
                    || error.damages_generation() =>
            {
                errors.push(error)
            }
            Ok(Err(_)) | Err(_) => {}
        }
    }
    for result in graph.tasks.retirements.settle(graph.cleanup_timeout).await {
        if let Err(error) = result.and_then(|result| result) {
            errors.push(error);
        }
    }
    for result in graph.tasks.nodes.settle(graph.cleanup_timeout).await {
        match result {
            Ok(completion) => {
                if completion.operation == Operation::Dispose
                    || completion.operation == Operation::Stop
                        && !matches!(&completion.result, Ok(Ok(())))
                {
                    joined_stops.insert(completion.index);
                }
                if let Ok(Err(error)) = completion.result {
                    if !matches!(error, GraphError::Cancelled) {
                        let error = graph.components[completion.index].preserve_failure(error);
                        let failure = failure(error, completion.operation.phase());
                        update(graph, |state| {
                            if let Some(node) = state
                                .components
                                .get_mut(graph.nodes[completion.index].descriptor.id())
                            {
                                if node.generation == completion.generation {
                                    node.lifecycle = ComponentLifecycle::Failed;
                                    node.failure = Some(failure.clone());
                                }
                            }
                        });
                        if completion.operation.is_cleanup() || failure.cause.damages_generation() {
                            errors.push(GraphError::Reported {
                                cause: failure.cause,
                            });
                        }
                    }
                }
            }
            Err(error) => errors.push(error),
        }
    }
    for result in graph.tasks.controls.settle(graph.cleanup_timeout).await {
        if let Err(error) = result {
            errors.push(error);
        }
    }
    for result in graph.tasks.drains.settle(graph.cleanup_timeout).await {
        if let Err(error) = result {
            errors.push(error);
        }
    }
    let callbacks = graph.tasks.resources.settle(graph.cleanup_timeout).await;
    for (job, result) in callbacks {
        let result = if job.joined() {
            super::resource_tasks::complete(graph, &job)
        } else {
            result
        };
        if let Err(error) = result {
            if !matches!(error.underlying(), GraphError::Cancelled) {
                errors.push(error);
            }
        }
    }

    let mut operations = Operations::default();
    let controls = PipeGuard(BTreeMap::new());
    let mut pending = BTreeSet::new();
    let mut unfinished = BTreeSet::new();
    for index in graph.order.iter().copied() {
        let slot = &graph.components[index];
        if let Some(cause) = slot.damage() {
            update(graph, |state| {
                let node = state.components.get_mut(&slot.id).expect("component");
                if !node
                    .failure
                    .as_ref()
                    .is_some_and(|failure| failure.cause.damages_generation())
                {
                    node.failure = Some(failure(
                        GraphError::Reported { cause },
                        FailurePhase::Processing,
                    ));
                }
                node.lifecycle = ComponentLifecycle::Failed;
                node.health = ComponentHealth::Unavailable;
            });
        }
        let lease = match slot.take() {
            Ok(lease) => lease,
            Err(error) => {
                unfinished.insert(index);
                errors.push(error);
                continue;
            }
        };
        if lease.attempted || lease.component.is_constructed() && !lease.disposed {
            unfinished.insert(index);
            if !joined_stops.contains(&index) {
                pending.insert(index);
            }
        }
    }
    // Producers can still drain accepted work in stop(). Keep their downstream
    // progress owners alive until that cleanup succeeds, including across retry.
    let join_budget = graph
        .cleanup_timeout
        .saturating_add(std::time::Duration::from_millis(10));
    let deadline = tokio::time::Instant::now() + join_budget;
    loop {
        let blocked = match cleanup_blockers(graph, &unfinished) {
            Ok(blocked) => blocked,
            Err(error) => {
                errors.push(error);
                break;
            }
        };
        for &index in &graph.order {
            if pending.contains(&index) && !blocked.contains_key(&index) {
                pending.remove(&index);
                let operation = if dispose {
                    Operation::Dispose
                } else {
                    Operation::Stop
                };
                let retirement = dispose
                    .then(|| Retirement::preserve(crate::computation::v1::DisposeReason::Shutdown));
                if let Err(error) = operations.launch_cleanup(graph, index, operation, retirement) {
                    errors.push(error);
                }
            }
        }
        if operations.futures.is_empty() {
            break;
        }
        let completion = match tokio::time::timeout_at(deadline, operations.futures.next()).await {
            Ok(completion) => completion,
            Err(_) => {
                graph.tasks.cancel();
                errors.extend(
                    operations
                        .active
                        .keys()
                        .map(|index| GraphError::StopTimeout {
                            component: graph.nodes[*index].descriptor.id().clone(),
                        }),
                );
                break;
            }
        };
        let Some(completion) = completion else {
            break;
        };
        let index = completion.index;
        let stopped = matches!(&completion.result, Ok(Ok(())));
        if let Err(error) = operations.complete(graph, completion, &controls) {
            errors.push(error);
        } else if stopped {
            unfinished.remove(&index);
        }
        if let Some(failure) = graph.observed().components[graph.nodes[index].descriptor.id()]
            .failure
            .as_ref()
            .filter(|failure| matches!(failure.phase, FailurePhase::Stop | FailurePhase::Removal))
        {
            errors.push(GraphError::Reported {
                cause: failure.cause.clone(),
            });
        }
    }
    for &index in &graph.order {
        let slot = &graph.components[index];
        let Ok(mut lease) = slot.take() else {
            continue;
        };
        if !lease.attempted && (!dispose || !lease.component.is_constructed() || lease.disposed) {
            let identity = super::execution::Identity {
                slot: slot.clone(),
                epoch: graph.observed().components[&slot.id].operation,
                phase: FailurePhase::Stop,
                action: "release pipe endpoints",
            };
            if let Err(error) = identity.call(|| {
                lease.inputs.clear();
                lease.sink_batch = None;
                lease.outputs.clear();
                lease.bootstrap.clear();
                Ok(())
            }) {
                errors.push(error);
            }
            update(graph, |state| {
                if let Some(observed) = state.components.get_mut(&slot.id) {
                    observed.record_stopped(ComponentLifecycle::Stopped);
                }
            });
        }
    }
    update(graph, |state| {
        for id in state.relationships.keys().cloned().collect::<Vec<_>>() {
            let edge = state
                .relationships
                .get_mut(&id)
                .expect("observed relationship");
            if matches!(edge.binding, BindingState::Bound | BindingState::Draining) {
                edge.binding = BindingState::Declared;
                edge.availability = DataAvailability::Unavailable;
                edge.transition_time = Utc::now();
            }
        }
        for id in state.components.keys().cloned().collect::<Vec<_>>() {
            let node = state.components.get_mut(&id).expect("observed component");
            if matches!(
                node.realization,
                RealizationState::Created | RealizationState::Creating
            ) {
                node.realization = RealizationState::Pending;
            }
        }
    });
    if errors.is_empty() && !graph.tasks.is_empty() {
        errors.push(GraphError::OperationInProgress);
    }
    errors
}

pub(super) fn needs_cleanup(graph: &ComputationGraph) -> GraphResult<bool> {
    if !graph.tasks.is_empty()
        || !graph.pending_exclusive_commands.is_empty()
        || !graph.pending_metadata.is_empty()
    {
        return Ok(true);
    }
    for &index in graph.ids.values() {
        let slot = &graph.components[index];
        let lease = slot.take()?;
        if lease.attempted
            || lease.component.is_constructed() && !lease.disposed
            || !lease.inputs.is_empty()
            || !lease.outputs.is_empty()
            || lease
                .sink_batch
                .as_ref()
                .is_some_and(|batch| !batch.is_empty())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) async fn dispose_resources(graph: &mut ComputationGraph) -> GraphResult<()> {
    let mut failures = Vec::new();
    let order = super::resources::cleanup_order(
        graph.snapshot.resources.values(),
        &graph.snapshot.resource_dependencies,
    )?;
    for id in &order {
        let specification = &graph.snapshot.resources[id];
        if specification.ownership == ResourceOwnership::Borrowed {
            continue;
        }
        if !graph.resource_handles.contains_key(id)
            && !graph.pending_resource_cleanup.contains_key(id)
            && !graph.tasks.resources.contains(id)
        {
            continue;
        }
        update(graph, |state| {
            state.resources.get_mut(id).expect("resource").realization =
                ResourceRealization::CleanupRequired;
        });
        let result = match super::resources::ensure_released_dependents(graph, id) {
            Ok(()) => match super::resource_tasks::shutdown(graph, id) {
                Ok(job) => {
                    let result = tokio::time::timeout(
                        graph
                            .cleanup_timeout
                            .saturating_add(std::time::Duration::from_millis(10)),
                        job.wait(),
                    )
                    .await
                    .map_err(|error| GraphError::ResourceCleanup {
                        resource: id.clone(),
                        source: error.into(),
                    })
                    .and_then(|result| result);
                    if job.joined() {
                        super::resource_tasks::complete(graph, &job)
                    } else {
                        result
                    }
                }
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => {}
            Err(error) => {
                let failure = failure(error, FailurePhase::Removal);
                update(graph, |state| {
                    state.resources.get_mut(id).expect("resource").failure = Some(failure.clone());
                });
                failures.push(GraphError::Reported {
                    cause: failure.cause,
                });
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(GraphError::Cleanup {
            primary: None,
            errors: failures,
        })
    }
}

#[cfg(test)]
#[path = "execution_regression_tests.rs"]
mod execution_regression_tests;

#[cfg(test)]
mod command_tests {
    use super::*;
    use crate::computation::v1::{
        ComponentCreationError, ComponentDescriptor, ComponentFactory, ComponentRecovery,
        ComponentRole, ComponentSpecification, ComponentUpdateData, ComponentUpdateMode,
        ComponentUpdatePlan, ComputationComponent, ComputationService, ConfigurationSchema,
        ConstructedComponent, ConstructionContext, EnvelopeSource, FactoryDescriptor,
        GraphChangeCodec, ImplementationIdentity, OutputEnvelope, PipeRequirements, PortDescriptor,
        PortDirection, RecoveryGuarantee, RecoveryRequirement, RecoveryScope, TopologyBindings,
    };

    #[tokio::test]
    async fn ready_command_queues_alternate_without_starvation() {
        let (sender, mut receiver) = command_channel();
        for _ in 0..COMMAND_CAPACITY {
            sender.try_send(Command::AutoStart).unwrap();
            let (reply, _response) = oneshot::channel();
            sender
                .send(Command::HandleStop {
                    component: crate::test_helpers::component_id(753),
                    generation: ComponentGeneration(1),
                    reply,
                })
                .await
                .unwrap();
        }
        for _ in 0..COMMAND_CAPACITY {
            assert!(matches!(receiver.recv().await, Some(Command::AutoStart)));
            assert!(matches!(
                receiver.recv().await,
                Some(Command::HandleStop { .. })
            ));
        }
        assert!(receiver.recv().now_or_never().is_none());
    }

    #[tokio::test]
    async fn closing_one_command_queue_keeps_the_other_receivable() {
        for close_regular in [false, true] {
            let (sender, mut receiver) = command_channel();
            let (remaining, closed) = if close_regular {
                (sender.construction, sender.regular)
            } else {
                (sender.regular, sender.construction)
            };
            drop(closed);
            assert!(receiver.recv().now_or_never().is_none());
            remaining
                .send(ContextualCommand {
                    command: Command::AutoStart,
                    context: Default::default(),
                })
                .await
                .unwrap();
            assert!(matches!(receiver.recv().await, Some(Command::AutoStart)));
            drop(remaining);
            assert!(receiver.recv().await.is_none());
        }
    }

    #[test]
    fn captured_metadata_is_published_without_a_topology_or_status_change() {
        let id = ComponentId::generate();
        let graph = ComputationGraph::builder("metadata-publication")
            .source(
                ComponentName::try_new("metadata-source").unwrap(),
                Box::new(AdmittedSource(
                    ComponentDescriptor::try_new(
                        id.clone(),
                        vec![PortDescriptor::new(
                            PortId::try_new("out").unwrap(),
                            PortDirection::Output,
                            GraphChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )
                    .unwrap(),
                )),
            )
            .build()
            .unwrap();
        let before = graph.registry.borrow().clone();
        let slot = &graph.components[graph.ids[&id]];
        let value = super::super::CapturedComponentConfiguration::Available {
            values: serde_json::json!({"updated": true}),
        };
        {
            let _changed = MetadataChange(slot);
            *slot.configuration.lock().unwrap() = value.clone();
        }
        update(&graph, |_| {});
        let after = graph.registry.borrow().clone();
        assert!(Arc::ptr_eq(&before.desired, &after.desired));
        assert!(before
            .observed
            .components
            .ptr_eq(&after.observed.components));
        assert_eq!(after.component_configuration(&id), Some(&value));
        assert!(!before.same_configuration_as(&after));
        assert!(graph.metadata_changes.lock().unwrap().is_empty());

        slot.take().unwrap().refresh_configuration().unwrap();
        assert!(graph.metadata_changes.lock().unwrap().contains(&id));
    }

    struct AdmittedSource(ComponentDescriptor);

    #[async_trait::async_trait]
    impl ComputationComponent for AdmittedSource {
        fn description(&self) -> crate::computation::v1::ComponentDescription {
            crate::computation::v1::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.0
        }
        fn recovery_contract(&self) -> ComponentRecovery {
            ComponentRecovery::admitted(drasi_core::interface::StorageDurability::VOLATILE)
        }
        crate::passive_component_lifecycle!();
    }

    #[async_trait::async_trait]
    impl EnvelopeSource for AdmittedSource {
        async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
            std::future::pending().await
        }
    }

    #[test]
    fn recovery_inspection_and_activation_ignore_unrelated_poisoned_contracts() {
        let source = |id| {
            Box::new(AdmittedSource(
                ComponentDescriptor::try_new(
                    id,
                    vec![PortDescriptor::new(
                        crate::computation::v1::PortId::try_new("out").unwrap(),
                        PortDirection::Output,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )
                .unwrap(),
            ))
        };
        let selected = ComponentId::generate();
        let unrelated = ComponentId::generate();
        let request = |consumer| RecoveryRequirement {
            consumer,
            scope: RecoveryScope::MemoryLifetime,
            guarantees: [RecoveryGuarantee::Acceptance].into(),
        };
        let mut graph = ComputationGraph::builder("inspection-isolation")
            .source(
                ComponentName::try_new("selected").unwrap(),
                source(selected.clone()),
            )
            .source(
                ComponentName::try_new("unrelated").unwrap(),
                source(unrelated.clone()),
            )
            .require_recovery(request(selected.clone()))
            .build()
            .unwrap();
        let slot = graph.components[graph.ids[&unrelated]].clone();
        assert!(std::thread::spawn(move || {
            let _guard = slot.recovery.lock().unwrap();
            panic!("injected unrelated metadata poison");
        })
        .join()
        .is_err());
        assert!(graph
            .recovery_report(&request(selected.clone()))
            .unwrap()
            .satisfied());
        assert!(graph.recovery_report(&request(unrelated.clone())).is_err());
        graph.snapshot.recovery_requirements = vec![request(unrelated)];
        assert!(graph
            .validate_recovery_activation(&selected)
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn construction_does_not_remove_backpressure_or_block_handle_stop() {
        let (sender, mut receiver) = command_channel();
        for _ in 0..COMMAND_CAPACITY {
            sender.try_send(Command::AutoStart).unwrap();
        }
        assert!(matches!(
            sender.try_send(Command::AutoStart),
            Err(mpsc::error::TrySendError::Full(_))
        ));
        let send = sender.send(Command::AutoStart);
        tokio::pin!(send);
        assert!(futures::poll!(&mut send).is_pending());
        assert!(receiver.recv_during_construction().now_or_never().is_none());
        let (reply, _response) = oneshot::channel();
        sender
            .send(Command::HandleStop {
                component: crate::test_helpers::component_id(753),
                generation: ComponentGeneration(1),
                reply,
            })
            .await
            .unwrap();
        assert!(matches!(
            receiver.recv_during_construction().await,
            Some(Command::HandleStop { .. })
        ));
        assert!(futures::poll!(&mut send).is_pending());
        assert!(matches!(receiver.recv().await, Some(Command::AutoStart)));
        send.await.unwrap();
        for _ in 0..COMMAND_CAPACITY {
            assert!(matches!(receiver.recv().await, Some(Command::AutoStart)));
        }
        assert!(receiver.recv().now_or_never().is_none());
    }

    #[derive(Default)]
    struct ProtectionLifecycle {
        armed: std::sync::atomic::AtomicBool,
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
        initialized: std::sync::atomic::AtomicUsize,
        started: std::sync::atomic::AtomicUsize,
        stopped: std::sync::atomic::AtomicUsize,
        disposed: std::sync::atomic::AtomicUsize,
    }

    impl ProtectionLifecycle {
        fn counts(&self) -> [usize; 4] {
            use std::sync::atomic::Ordering::SeqCst;
            [
                self.initialized.load(SeqCst),
                self.started.load(SeqCst),
                self.stopped.load(SeqCst),
                self.disposed.load(SeqCst),
            ]
        }
    }

    struct ProtectionService {
        descriptor: ComponentDescriptor,
        lifecycle: Arc<ProtectionLifecycle>,
    }

    #[async_trait::async_trait]
    impl ComputationComponent for ProtectionService {
        fn description(&self) -> crate::computation::v1::ComponentDescription {
            crate::computation::v1::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }

        async fn initialize(
            &mut self,
            _context: &crate::computation::v1::InitializeContext,
        ) -> anyhow::Result<()> {
            use std::sync::atomic::Ordering::SeqCst;
            self.lifecycle.initialized.fetch_add(1, SeqCst);
            if self.lifecycle.armed.load(SeqCst) {
                self.lifecycle.entered.notify_one();
                self.lifecycle.release.notified().await;
            }
            Ok(())
        }

        async fn start(
            &mut self,
            _context: &crate::computation::v1::StartContext,
        ) -> anyhow::Result<()> {
            self.lifecycle
                .started
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        async fn stop(
            &mut self,
            _context: &crate::computation::v1::StopContext,
        ) -> anyhow::Result<()> {
            self.lifecycle
                .stopped
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        async fn dispose(
            &mut self,
            context: &crate::computation::v1::DisposeContext,
        ) -> anyhow::Result<()> {
            if context.erases_owned_state() {
                anyhow::bail!("this component does not support permanent state removal");
            }
            self.lifecycle
                .disposed
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        crate::passive_component_lifecycle!(@hook pause, PauseContext);
        crate::passive_component_lifecycle!(@hook resume, ResumeContext);
    }

    #[async_trait::async_trait]
    impl ComputationService for ProtectionService {
        async fn run(&mut self) -> anyhow::Result<()> {
            std::future::pending().await
        }
    }

    struct ProtectionFactory {
        descriptor: FactoryDescriptor,
        lifecycle: Arc<ProtectionLifecycle>,
    }

    #[async_trait::async_trait]
    impl ComponentFactory for ProtectionFactory {
        fn describe(
            &self,
            _context: &crate::computation::v1::ConstructionContext,
        ) -> anyhow::Result<crate::computation::v1::ComponentDescription> {
            Ok(crate::computation::v1::ComponentDescription::undeclared())
        }
        fn descriptor(&self) -> &FactoryDescriptor {
            &self.descriptor
        }

        fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
            Ok(())
        }

        fn plan_update(
            &self,
            _: &ComponentSpecification,
            _: &ComponentSpecification,
        ) -> anyhow::Result<ComponentUpdatePlan> {
            Ok(ComponentUpdatePlan {
                mode: ComponentUpdateMode::Recreate,
                data: ComponentUpdateData::Preserve,
            })
        }

        async fn create(
            &self,
            context: ConstructionContext,
        ) -> Result<ConstructedComponent, ComponentCreationError> {
            Ok(ConstructedComponent::service(Box::new(ProtectionService {
                descriptor: context.specification.descriptor.clone(),
                lifecycle: self.lifecycle.clone(),
            })))
        }
    }

    struct ProtectionObservation {
        reply: GraphResult<()>,
        conflicting_start: GraphResult<StartReport>,
        before: ObservedComponent,
        after: ObservedComponent,
        hooks_before: [usize; 4],
        hooks_after: [usize; 4],
        flag_after: bool,
    }

    async fn protection_during_held_reconciliation(initialized: bool) {
        use std::sync::atomic::Ordering::SeqCst;
        let lifecycle = Arc::new(ProtectionLifecycle::default());
        let factory = Arc::new(ProtectionFactory {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new("test/protection-service", "1")
                    .unwrap(),
                role: ComponentRole::Service,
                configuration_version: 1,
                configuration: ConfigurationSchema::default(),
                dependencies: BTreeMap::new(),
            },
            lifecycle: lifecycle.clone(),
        });
        let id = ComponentId::generate();
        let specification = ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id.clone(), vec![]).unwrap(),
            role: ComponentRole::Service,
            completion: None,
            implementation: factory.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
            dependencies: BTreeMap::new(),
        };
        let mut graph = ComputationGraph::builder("protection-admission")
            .component(
                ComponentName::try_new("service").unwrap(),
                specification,
                factory,
            )
            .build()
            .unwrap();
        let run = graph.run().unwrap();
        let control = run.control();
        let owner = control.management_control();
        let protected = BTreeSet::from([id.clone()]);
        let scenario = async {
            let deployment = control.deployment_report().await?;
            anyhow::ensure!(
                deployment.summary == OperationSummary::Completed,
                "initial deployment failed: {deployment:?}"
            );
            if initialized {
                control.protect_configuration();
            }
            anyhow::ensure!(
                control.management_protected.load(SeqCst) == initialized,
                "wrong initial management-protection flag"
            );
            let snapshot = control.desired_snapshot();
            let node = snapshot
                .select(GraphSelection::All)?
                .components
                .into_iter()
                .find(|node| node.descriptor.id() == &id)
                .ok_or(GraphError::StaleGeneration)?;
            let preview = owner
                .preview(
                    snapshot.revision,
                    vec![reconcile::DesiredMutation::ReplaceComponent(node)],
                )
                .await?;
            lifecycle.armed.store(true, SeqCst);
            let exchange = async {
                let result = async {
                    lifecycle.entered.notified().await;
                    let before = control.observed().components[&id].clone();
                    let hooks_before = lifecycle.counts();
                    let reply = owner
                        .protect_components(protected.clone(), BTreeSet::new())
                        .await;
                    let conflicting_start = control
                        .start_components(
                            control.desired_snapshot().revision,
                            GraphSelection::Exact(vec![id.clone()]),
                        )
                        .await;
                    anyhow::Ok(ProtectionObservation {
                        reply,
                        conflicting_start,
                        before,
                        after: control.observed().components[&id].clone(),
                        hooks_before,
                        hooks_after: lifecycle.counts(),
                        flag_after: control.management_protected.load(SeqCst),
                    })
                }
                .await;
                lifecycle.release.notify_one();
                result
            };
            let (reconciliation, exchange) = tokio::join!(
                owner.reconcile(
                    preview,
                    TopologyBindings {
                        defer_activation: true,
                        ..Default::default()
                    },
                ),
                exchange
            );
            anyhow::Ok((reconciliation, exchange?))
        };
        let bounded = async {
            let result = tokio::time::timeout(std::time::Duration::from_secs(3), scenario).await;
            lifecycle.release.notify_one();
            control.cancel();
            result
        };
        let (run_result, result) = tokio::join!(run, bounded);
        let cleanup = graph.dispose().await;
        assert!(cleanup.is_ok(), "{cleanup:?}");
        assert!(
            matches!(run_result, Err(GraphError::Cancelled)),
            "{run_result:?}"
        );
        let (reconciliation, observed) = result
            .expect("held protection exchange exceeded the neighboring 3s witness bound")
            .expect("held protection exchange failed before its intended admission phase");
        let report = reconciliation.expect("replacement reconciliation failed");
        assert!(report.committed && report.failures.is_empty(), "{report:?}");
        assert!(matches!(
            report.creation.get(&id),
            Some(CreationOutcome::Created)
        ));
        assert_eq!(observed.before.realization, RealizationState::Creating);
        assert_eq!(observed.after.realization, RealizationState::Creating);
        assert_eq!(observed.before.generation, observed.after.generation);
        assert_eq!(observed.before.operation, observed.after.operation);
        assert!(observed.before.failure.is_none() && observed.after.failure.is_none());
        assert_eq!(observed.hooks_before, observed.hooks_after);
        assert_eq!(observed.hooks_before[0], 2);
        assert_eq!(observed.hooks_before[1], 0);
        assert_eq!(observed.flag_after, initialized);
        assert!(matches!(
            observed.conflicting_start,
            Err(GraphError::OperationInProgress)
        ));
        let counts = lifecycle.counts();
        assert_eq!((counts[0], counts[1], counts[3]), (2, 0, 2));
        assert!(
            observed.reply.is_ok(),
            "protection rejected during a real held reservation; initialized={initialized}: {:?}",
            observed.reply
        );
        assert_eq!(graph.protected_components, protected);
        assert!(graph.protected_resources.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn protection_command_during_held_reconciliation_current_thread() {
        protection_during_held_reconciliation(false).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn protection_command_during_held_reconciliation_multi_thread() {
        protection_during_held_reconciliation(false).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn initialized_protection_command_during_held_reconciliation_current_thread() {
        protection_during_held_reconciliation(true).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn initialized_protection_command_during_held_reconciliation_multi_thread() {
        protection_during_held_reconciliation(true).await;
    }
}
