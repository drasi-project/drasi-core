// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
};

use super::{specification::WeakResourceHandle, *};
use crate::graph::{ComponentLifecycle, RealizationState, ResourceRealization};

const HELD: u8 = 0;
const RELEASED: u8 = 1;
const RETIRED: u8 = 2;
const ABANDONED: u8 = 3;

pub(super) struct RetirementState {
    state: AtomicU8,
    pub(super) resources: BTreeMap<ResourceId, WeakResourceHandle>,
    pub(super) components: BTreeMap<ComponentId, ComponentGeneration>,
}

impl RetirementState {
    pub(super) fn active(&self) -> bool {
        self.state.load(Ordering::Acquire) != RELEASED
    }

    pub(super) fn retired(&self) -> bool {
        self.state.load(Ordering::Acquire) == RETIRED
    }
}

/// Only the graph controller can capture this lease after awaited component stop.
/// Unresolved destruction requires reconstruction, never an automatic restart.
pub(crate) struct RecoveryFreeze {
    state: Arc<RetirementState>,
    pub(crate) resources: BTreeMap<ResourceId, ResourceHandle>,
    pub(crate) contracts: Vec<super::super::ComponentRecovery>,
    resolved: bool,
}

impl RecoveryFreeze {
    pub(super) fn capture(
        graph: &mut Graph,
        resources: &BTreeSet<ResourceId>,
        components: &BTreeSet<ComponentId>,
        allow_processing_failure: bool,
    ) -> GraphResult<Self> {
        let observed = graph.observed();
        let mut handles = BTreeMap::new();
        for id in resources {
            let state = observed
                .resources
                .get(id)
                .ok_or_else(|| GraphError::internal("recovery resource is unavailable"))?;
            if state.realization != ResourceRealization::Created || state.failure.is_some() {
                return Err(topology(
                    "recovery resource requires successful reconstruction",
                ));
            }
            handles.insert(
                id.clone(),
                graph
                    .resource_handles
                    .get(id)
                    .ok_or_else(|| topology("recovery resource has no owner"))?
                    .clone(),
            );
        }
        let mut contracts = Vec::new();
        let mut generations = BTreeMap::new();
        for id in components {
            let state = observed
                .components
                .get(id)
                .ok_or_else(|| GraphError::internal("recovery component is unavailable"))?;
            if state.realization != RealizationState::Created
                || state.lifecycle != ComponentLifecycle::Stopped
                || state
                    .failure
                    .as_ref()
                    .is_some_and(|failure| match failure.phase {
                        // A rejected control notification on a component that
                        // completed stop does not affect its recovery state.
                        crate::graph::FailurePhase::Control => false,
                        crate::graph::FailurePhase::Processing => !allow_processing_failure,
                        _ => true,
                    })
            {
                return Err(topology(format!(
                    "recovery component {id} must complete stop; only authorized processing failures may remain (realization {:?}, lifecycle {:?}, failure {:?})",
                    state.realization,
                    state.lifecycle,
                    state.failure.as_ref().map(|failure| failure.phase)
                )));
            }
            let slot = &graph.components[graph.ids[id]];
            if !slot.is_constructed()? {
                return Err(topology("recovery component is not constructed"));
            }
            contracts.push(slot.recovery_contract()?);
            generations.insert(id.clone(), state.generation);
        }
        let state = Arc::new(RetirementState {
            state: AtomicU8::new(HELD),
            resources: handles
                .iter()
                .map(|(id, handle)| (id.clone(), handle.downgrade()))
                .collect(),
            components: generations,
        });
        graph.retirement = Some(state.clone());
        Ok(Self {
            state,
            resources: handles,
            contracts,
            resolved: false,
        })
    }

    pub(crate) fn resume(mut self) {
        self.state.state.store(RELEASED, Ordering::Release);
        self.resolved = true;
    }

    pub(crate) fn retire(mut self) {
        self.state.state.store(RETIRED, Ordering::Release);
        self.resolved = true;
    }
}

impl Drop for RecoveryFreeze {
    fn drop(&mut self) {
        if !self.resolved {
            self.state.state.store(ABANDONED, Ordering::Release);
        }
    }
}

impl Graph {
    pub(super) fn resource_retired(&self, id: &ResourceId) -> bool {
        self.retirement.as_ref().is_some_and(|state| {
            state.retired()
                && state.resources.get(id).is_some_and(|old| {
                    self.resource_handles.get(id).is_some_and(|current| {
                        old.upgrade().is_some_and(|old| current.same_instance(&old))
                    })
                })
        })
    }

    pub(super) fn component_retired(&self, id: &ComponentId) -> bool {
        self.retirement.as_ref().is_some_and(|state| {
            state.retired()
                && state.components.get(id).is_some_and(|generation| {
                    self.observed()
                        .components
                        .get(id)
                        .is_some_and(|component| &component.generation == generation)
                })
        })
    }

    pub(super) fn retirement_active(&self) -> bool {
        self.retirement.as_ref().is_some_and(|state| state.active())
    }

    pub(super) fn complete_retirement(&mut self) {
        let Some(retirement) = &self.retirement else {
            return;
        };
        let observed = self.observed();
        if retirement.retired()
            && retirement.components.iter().all(|(id, old)| {
                observed
                    .components
                    .get(id)
                    .is_none_or(|component| component.generation != *old)
            })
            && retirement.resources.iter().all(|(id, old)| {
                self.resource_handles.get(id).is_none_or(|current| {
                    old.upgrade().is_none_or(|old| !current.same_instance(&old))
                })
            })
        {
            self.retirement = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{
        Component, ComponentDescriptor, ComponentFailure, FailureDisposition, FailurePhase,
        GraphSelection, Service,
    };

    struct TestService(ComponentDescriptor);

    #[async_trait::async_trait]
    impl Component for TestService {
        fn description(&self) -> crate::graph::ComponentDescription {
            crate::graph::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.0
        }
        crate::passive_component_lifecycle!();
    }

    #[async_trait::async_trait]
    impl Service for TestService {
        async fn run(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn retirement_after_completed_stop_allows_only_authorized_processing_or_control_failure()
    {
        let id = ComponentId::generate();
        let mut graph = Graph::builder("freeze")
            .service(
                crate::config::ComponentName::try_new("service").unwrap(),
                Box::new(TestService(
                    ComponentDescriptor::try_new(id.clone(), vec![]).unwrap(),
                )),
            )
            .build()
            .unwrap();
        for phase in [
            FailurePhase::Validation,
            FailurePhase::Creation,
            FailurePhase::Binding,
            FailurePhase::Activation,
            FailurePhase::Processing,
            FailurePhase::Stop,
            FailurePhase::Removal,
            FailurePhase::Control,
        ] {
            for lifecycle in [ComponentLifecycle::Stopped, ComponentLifecycle::Failed] {
                // The state is reached on a path that the model has.
                controller::publish_state(
                    &graph,
                    &id,
                    crate::graph::LifecycleState::published(RealizationState::Created, lifecycle),
                );
                controller::update(&graph, |observed| {
                    let node = observed.components.get_mut(&id).unwrap();
                    node.failure = Some(ComponentFailure {
                        phase,
                        disposition: FailureDisposition::Terminal,
                        cause: Arc::new(topology("injected failure")),
                        timestamp: chrono::Utc::now(),
                    });
                });
                for authorized in [false, true] {
                    let result = RecoveryFreeze::capture(
                        &mut graph,
                        &BTreeSet::new(),
                        &BTreeSet::from([id.clone()]),
                        authorized,
                    );
                    // A rejected control notification never blocks a
                    // component that completed stop.
                    assert_eq!(
                        result.is_ok(),
                        lifecycle == ComponentLifecycle::Stopped
                            && (phase == FailurePhase::Control
                                || authorized && phase == FailurePhase::Processing),
                        "{phase:?}/{lifecycle:?}: {:?}",
                        result.as_ref().err()
                    );
                    if let Ok(frozen) = result {
                        frozen.resume();
                    }
                }
            }
        }
        graph.dispose().await.unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn recovery_freeze_requires_resolution_and_abandonment_cannot_authorize_replacement() {
        for resolution in 0..3 {
            let mut graph = Graph::empty("freeze").unwrap();
            let run = graph.run().unwrap();
            let control = run.control();
            let (result, ()) = tokio::join!(run, async {
                let frozen = control
                    .freeze_recovery(BTreeSet::new(), BTreeSet::new(), false)
                    .await
                    .unwrap();
                assert!(matches!(
                    control
                        .start_components(control.desired_snapshot().revision, GraphSelection::All)
                        .await,
                    Err(GraphError::OperationInProgress)
                ));
                match resolution {
                    0 => frozen.resume(),
                    1 => frozen.retire(),
                    _ => drop(frozen),
                }
                let desired = control
                    .desired_snapshot()
                    .select(GraphSelection::All)
                    .unwrap();
                let result = control
                    .management_control()
                    .reconcile_components(
                        desired.clone(),
                        desired,
                        TopologyBindings::default(),
                        BTreeMap::new(),
                        BTreeSet::new(),
                        BTreeMap::new(),
                    )
                    .await;
                assert_eq!(result.is_ok(), resolution != 2);
                let started = control
                    .start_components(control.desired_snapshot().revision, GraphSelection::All)
                    .await;
                assert_eq!(started.is_ok(), resolution != 2);
                control.cancel();
            });
            assert!(matches!(result, Err(GraphError::Cancelled)));
            graph.dispose().await.unwrap();
        }
    }
}
