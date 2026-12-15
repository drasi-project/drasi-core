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

use super::*;
use crate::{
    component_events::{ComponentEvent, ComponentEventBroadcastSender},
    observability::ComponentEventHistory,
};
use drasi_contracts::sync::MutexExt;
use std::sync::Mutex as SyncMutex;

/// An event journal, not a component registry. Membership and statuses are
/// derived from each pair of authoritative controller publications.
pub(super) struct Events {
    pub(super) broadcast: ComponentEventBroadcastSender,
    history: SyncMutex<ComponentEventHistory>,
    kinds: SyncMutex<Option<Arc<ComponentKinds>>>,
}

struct ComponentKinds {
    desired: Arc<GraphSnapshot>,
    values: BTreeMap<ComponentId, PublicComponent>,
}

/// What an event reports about a component.
struct PublicComponent {
    role: ComponentRole,
    kind: Option<Arc<str>>,
    /// The word event messages use for the component.
    label: &'static str,
}

impl PublicComponent {
    fn of(desired: &GraphSnapshot, node: &NodeSnapshot) -> Option<Self> {
        let role = Runtime::public_role(desired, node)?;
        Some(Self {
            role,
            kind: Runtime::kind_of(desired, node),
            label: if node.descriptor.is_continuous_query() {
                "ContinuousQuery"
            } else {
                match role {
                    ComponentRole::Source => "Source",
                    ComponentRole::ContinuousModel => "ContinuousModel",
                    ComponentRole::Reaction => "Reaction",
                    ComponentRole::Service => "Service",
                    ComponentRole::BootstrapProvider => "BootstrapProvider",
                }
            },
        })
    }
}

impl ComponentKinds {
    fn new(desired: Arc<GraphSnapshot>) -> Self {
        let values = desired
            .nodes
            .iter()
            .filter_map(|node| {
                PublicComponent::of(&desired, node)
                    .map(|component| (node.descriptor.id().clone(), component))
            })
            .collect();
        Self { desired, values }
    }
}

impl Events {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            broadcast: tokio::sync::broadcast::channel(1000).0,
            history: SyncMutex::new(ComponentEventHistory::new()),
            kinds: SyncMutex::new(None),
        })
    }

    pub(super) fn component(&self, id: &ComponentId) -> Vec<ComponentEvent> {
        self.history.lock_recover().get_events(id)
    }

    pub(super) fn all(&self) -> Vec<ComponentEvent> {
        self.history.lock_recover().all_events()
    }

    pub(super) fn subscribe(
        &self,
        id: &ComponentId,
    ) -> (
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    ) {
        self.history.lock_recover().subscribe(id)
    }

    fn record(&self, event: ComponentEvent) {
        self.history.lock_recover().record_event(event.clone());
        let _ = self.broadcast.send(event);
    }

    fn publication_kinds(
        &self,
        previous: &GraphInspection,
        current: &GraphInspection,
    ) -> (Arc<ComponentKinds>, Arc<ComponentKinds>) {
        let mut cached = self.kinds.lock_recover();
        let previous = cached
            .as_ref()
            .filter(|cached| Arc::ptr_eq(&cached.desired, &previous.desired))
            .cloned()
            .unwrap_or_else(|| Arc::new(ComponentKinds::new(previous.desired.clone())));
        let current = if Arc::ptr_eq(&previous.desired, &current.desired) {
            previous.clone()
        } else {
            Arc::new(ComponentKinds::new(current.desired.clone()))
        };
        *cached = Some(current.clone());
        (previous, current)
    }
}

fn changed_components<'a>(
    previous: &'a GraphInspection,
    current: &'a GraphInspection,
) -> (Vec<&'a ComponentId>, Vec<&'a ComponentId>) {
    // A topology edit may change kind or record identity without changing status.
    let topology_changed = !Arc::ptr_eq(&previous.desired, &current.desired);
    let mut changed = if topology_changed {
        current.observed.components.keys().collect()
    } else {
        Vec::new()
    };
    let mut removed = Vec::new();
    for change in previous
        .observed
        .components
        .diff(&current.observed.components)
    {
        match change {
            im::ordmap::DiffItem::Add(id, _)
            | im::ordmap::DiffItem::Update { new: (id, _), .. } => {
                if !topology_changed {
                    changed.push(id);
                }
            }
            im::ordmap::DiffItem::Remove(id, _) => removed.push(id),
        }
    }
    (changed, removed)
}

pub(super) fn observed_status(
    observed: &ObservedComponent,
    initial: ComponentStatus,
) -> ComponentStatus {
    // A component retrying its processing in place (a reaction retrying a
    // delivery) has not failed: its health is Degraded and the failure holds
    // the last error.
    let retrying = observed.failure.as_ref().is_some_and(|failure| {
        failure.phase == FailurePhase::Processing
            && failure.disposition == FailureDisposition::Retryable
            && matches!(
                observed.lifecycle,
                ComponentLifecycle::Running
                    | ComponentLifecycle::Quiescing
                    | ComponentLifecycle::Quiesced
            )
    });
    if observed.failure.is_some() && !retrying || observed.lifecycle == ComponentLifecycle::Failed {
        ComponentStatus::Error
    } else if observed.lifecycle == ComponentLifecycle::Starting {
        ComponentStatus::Starting
    } else if observed.lifecycle == ComponentLifecycle::Stopping {
        ComponentStatus::Stopping
    } else if !observed.lifecycle_requested {
        initial
    } else if observed.realization == RealizationState::CreationFailed {
        // An explicit stop acknowledged the creation failure.
        ComponentStatus::Stopped
    } else if observed.realization != RealizationState::Created {
        initial
    } else if observed.exhausted || observed.lifecycle == ComponentLifecycle::Stopped {
        ComponentStatus::Stopped
    } else {
        match observed.lifecycle {
            ComponentLifecycle::Stopped => ComponentStatus::Stopped,
            ComponentLifecycle::Starting => ComponentStatus::Starting,
            ComponentLifecycle::Running => ComponentStatus::Running,
            ComponentLifecycle::Quiescing | ComponentLifecycle::Quiesced => {
                ComponentStatus::Reconfiguring
            }
            ComponentLifecycle::Stopping => ComponentStatus::Stopping,
            ComponentLifecycle::Failed => ComponentStatus::Error,
        }
    }
}

impl PublicationObserver for Events {
    fn publish(&self, previous: &GraphInspection, current: &GraphInspection) {
        let (previous_kinds, current_kinds) = self.publication_kinds(previous, current);
        let (changed, removed) = changed_components(previous, current);
        for id in changed {
            let observed = &current.observed.components[id];
            let Some(component) = current_kinds.values.get(id) else {
                continue;
            };
            let kind = component.label;
            let old = previous.observed.components.get(id);
            let replaced = old.is_some_and(|old| old.generation != observed.generation);
            let status = observed_status(observed, ComponentStatus::Added);
            let emit = |status, message| {
                self.record(ComponentEvent {
                    component_id: id.clone(),
                    role: component.role,
                    kind: component.kind.clone(),
                    status,
                    timestamp: current.timestamp,
                    message,
                });
            };
            if old.is_none() {
                emit(ComponentStatus::Added, Some(format!("{kind} added")));
            } else if replaced {
                emit(
                    ComponentStatus::Reconfiguring,
                    Some(format!("Reconfiguring {kind}")),
                );
            }
            if let Some(node) = current.desired.component_by_id(id) {
                if previous
                    .desired
                    .component_by_id(id)
                    .is_some_and(|previous| previous.name != node.name)
                {
                    emit(status, Some(format!("Renamed {kind} to '{}'", node.name)));
                }
            }
            let old_status = old.map(|old| observed_status(old, ComponentStatus::Added));
            // Requesting a first start changes intent before the lifecycle
            // transitions. It is not a stop of a previously running component.
            if !replaced
                && status == ComponentStatus::Stopped
                && !observed.started
                && old
                    .is_some_and(|old| !old.started && old.lifecycle == ComponentLifecycle::Stopped)
            {
                continue;
            }
            if replaced || old_status != Some(status) && status != ComponentStatus::Added {
                emit(
                    if replaced && status == ComponentStatus::Added {
                        ComponentStatus::Stopped
                    } else {
                        status
                    },
                    observed
                        .failure
                        .as_ref()
                        .map(|failure| format!("{:#}", failure.cause)),
                );
            }
        }

        for id in removed {
            if let Some(component) = previous_kinds.values.get(id) {
                self.record(ComponentEvent {
                    component_id: id.clone(),
                    role: component.role,
                    kind: component.kind.clone(),
                    status: ComponentStatus::Removed,
                    timestamp: current.timestamp,
                    message: Some("Component removed".into()),
                });
                self.history.lock_recover().remove_component(id);
            }
        }
    }
}

#[cfg(test)]
mod publication_tests {
    use super::*;

    struct TestSource(ComponentDescriptor);
    #[async_trait::async_trait]
    impl Component for TestSource {
        fn description(&self) -> crate::graph::ComponentDescription {
            crate::graph::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.0
        }
        crate::passive_component_lifecycle!();
    }
    #[async_trait::async_trait]
    impl Source for TestSource {
        async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
            std::future::pending().await
        }
    }

    fn id(index: usize) -> ComponentId {
        crate::test_fixtures::component_id(index as u128 + 1)
    }

    /// A source's descriptor: one output port, as the role requires.
    fn descriptor(index: usize) -> ComponentDescriptor {
        ComponentDescriptor::try_new(
            id(index),
            vec![crate::graph::PortDescriptor::new(
                crate::graph::PortId::try_new("out").unwrap(),
                crate::graph::PortDirection::Output,
                crate::graph::GraphChangeCodec::schema()
                    .descriptor()
                    .clone(),
                crate::graph::PipeRequirements::default(),
            )],
        )
        .unwrap()
    }

    fn graph(count: usize) -> Graph {
        let mut builder = Graph::builder("event-publication");
        for index in 0..count {
            builder = builder.source(
                crate::config::ComponentName::try_new(format!("source-{index}")).unwrap(),
                Box::new(TestSource(descriptor(index))),
            );
        }
        // Every node's stop is launched at once with its own deadline; give
        // thousands of nodes in unoptimized builds room to drain on cancel.
        builder
            .cleanup_timeout(std::time::Duration::from_secs(60))
            .build()
            .unwrap()
    }

    fn publication(count: usize) -> GraphInspection {
        let graph = graph(count);
        let mut snapshot = (*graph.inspector().snapshot()).clone();
        let observed = Arc::make_mut(&mut snapshot.observed);
        for index in 0..count {
            let node = observed.components.get_mut(&id(index)).unwrap();
            node.realization = RealizationState::Created;
            node.lifecycle_requested = true;
            node.started = true;
            node.lifecycle = ComponentLifecycle::Running;
        }
        snapshot
    }

    #[allow(clippy::print_stdout)]
    async fn control_latency() {
        for count in [16, 1024, 4096] {
            let mut graph = graph(count);
            let events = Events::new();
            let observer: Arc<dyn PublicationObserver> = events;
            graph.inspector().observe(&observer);
            {
                let mut run = Box::pin(graph.start().unwrap());
                let control = run.control();
                tokio::select! {
                    result = run.as_mut() => panic!("graph ended before startup: {result:?}"),
                    result = control.startup_report() => {
                        assert_eq!(result.unwrap().summary, OperationSummary::Completed);
                    }
                }
                let mut notifications = control.inspector().subscribe();
                let component = id(count / 2);
                let mut samples = Vec::new();
                for index in 0..128 {
                    notifications.borrow_and_update();
                    let state = control.observed().components[&component].clone();
                    let health = if index % 2 == 0 {
                        ComponentHealth::Healthy
                    } else {
                        ComponentHealth::Degraded
                    };
                    let began = std::time::Instant::now();
                    let request = control.report_health(
                        control.desired_snapshot().revision,
                        HealthObservation {
                            component: component.clone(),
                            generation: state.generation,
                            operation: state.operation,
                            health,
                        },
                    );
                    tokio::select! {
                        result = run.as_mut() => panic!("graph ended during observation: {result:?}"),
                        result = request => result.unwrap(),
                    }
                    notifications.changed().await.unwrap();
                    assert_eq!(
                        notifications.borrow().observed.components[&component].health,
                        health
                    );
                    samples.push(began.elapsed().as_nanos());
                }
                samples.sort_unstable();
                println!(
                            "publication control flavor={:?}, nodes={count}, samples=128, median_ns={}, p95_ns={}, max_ns={}",
                            tokio::runtime::Handle::current().runtime_flavor(),
                            samples[64], samples[121], samples[127],
                        );
                control.cancel();
                let result = run.await;
                assert!(
                    matches!(result, Ok(()) | Err(GraphError::Cancelled)),
                    "{result:?}"
                );
            }
            graph.dispose().await.unwrap();
        }
    }

    #[tokio::test]
    #[ignore = "manual control and notification latency measurement"]
    async fn publication_control_latency_current_thread() {
        control_latency().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "manual control and notification latency measurement"]
    async fn publication_control_latency_multi_thread() {
        control_latency().await;
    }

    #[test]
    fn one_changed_component_reuses_kind_metadata_and_visits_one_candidate() {
        let previous = publication(4096);
        let mut current = previous.clone();
        Arc::make_mut(&mut current.observed)
            .components
            .get_mut(&id(2048))
            .unwrap()
            .lifecycle = ComponentLifecycle::Stopped;
        let (changed, removed) = changed_components(&previous, &current);
        assert_eq!(changed, vec![&id(2048)]);
        assert!(removed.is_empty());
        let events = Events::new();
        events.publish(&previous, &current);
        let (old_kinds, next_kinds) = events.publication_kinds(&previous, &current);
        assert!(Arc::ptr_eq(&old_kinds, &next_kinds));
        assert_eq!(events.component(&id(2048)).len(), 1);
        assert!(events.component(&id(0)).is_empty());
        assert!(changed_components(&current, &current).0.is_empty());

        let mut edited = current.clone();
        Arc::make_mut(&mut edited.desired).revision.0 += 1;
        assert_eq!(changed_components(&current, &edited).0.len(), 4096);
    }

    #[test]
    fn changed_and_added_events_precede_removal_and_removed_history_is_cleared() {
        let previous = publication(3);
        let mut current = previous.clone();
        let mut nodes = previous.desired.nodes.to_vec();
        nodes.remove(0);
        let mut addition = nodes[0].clone();
        addition.descriptor = descriptor(3);
        nodes.push(addition);
        Arc::make_mut(&mut current.desired).nodes = nodes.into();
        let observed = Arc::make_mut(&mut current.observed);
        let addition = observed.components.remove(&id(0)).unwrap();
        observed.components.insert(id(3), addition);
        observed.components.get_mut(&id(1)).unwrap().lifecycle = ComponentLifecycle::Stopped;
        let events = Events::new();
        let mut stream = events.broadcast.subscribe();
        events.publish(&previous, &current);
        let expected = [
            (id(1), ComponentStatus::Stopped),
            (id(3), ComponentStatus::Added),
            (id(3), ComponentStatus::Running),
            (id(0), ComponentStatus::Removed),
        ];
        for (id, status) in expected {
            let event = stream.try_recv().unwrap();
            assert_eq!(event.component_id, id.clone());
            assert_eq!(event.status, status);
        }
        assert!(stream.try_recv().is_err());
        assert!(events.component(&id(0)).is_empty());
    }
}
