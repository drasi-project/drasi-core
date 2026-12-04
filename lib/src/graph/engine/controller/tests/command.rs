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

use super::super::*;
use crate::graph::{
    Component, ComponentCreationError, ComponentDescriptor, ComponentFactory, ComponentRecovery,
    ComponentRole, ComponentSpecification, ComponentUpdateData, ComponentUpdateMode,
    ComponentUpdatePlan, ConfigurationSchema, ConstructedComponent, ConstructionContext,
    EnvelopeSource, FactoryDescriptor, GraphChangeCodec, ImplementationIdentity, OutputEnvelope,
    PipeRequirements, PortDescriptor, PortDirection, RecoveryGuarantee, RecoveryRequirement,
    RecoveryScope, Service, TopologyBindings,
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
    let graph = Graph::builder("metadata-publication")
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
    let value = super::super::super::super::CapturedComponentConfiguration::Available {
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
    assert!(graph.metadata_changes.lock_recover().is_empty());

    slot.take().unwrap().refresh_configuration().unwrap();
    assert!(graph.metadata_changes.lock_recover().contains(&id));
}

struct AdmittedSource(ComponentDescriptor);

#[async_trait::async_trait]
impl Component for AdmittedSource {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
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
                    crate::graph::PortId::try_new("out").unwrap(),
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
    let mut graph = Graph::builder("inspection-isolation")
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
impl Component for ProtectionService {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    async fn initialize(
        &mut self,
        _context: &crate::graph::InitializeContext,
    ) -> anyhow::Result<()> {
        use std::sync::atomic::Ordering::SeqCst;
        self.lifecycle.initialized.fetch_add(1, SeqCst);
        if self.lifecycle.armed.load(SeqCst) {
            self.lifecycle.entered.notify_one();
            self.lifecycle.release.notified().await;
        }
        Ok(())
    }

    async fn start(&mut self, _context: &crate::graph::StartContext) -> anyhow::Result<()> {
        self.lifecycle
            .started
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    async fn stop(&mut self, _context: &crate::graph::StopContext) -> anyhow::Result<()> {
        self.lifecycle
            .stopped
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    async fn dispose(&mut self, context: &crate::graph::DisposeContext) -> anyhow::Result<()> {
        context.refuse_erase()?;
        self.lifecycle
            .disposed
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    crate::passive_component_lifecycle!(pause, resume);
}

#[async_trait::async_trait]
impl Service for ProtectionService {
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
        _context: &crate::graph::ConstructionContext,
    ) -> anyhow::Result<crate::graph::ComponentDescription> {
        Ok(crate::graph::ComponentDescription::undeclared())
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
    let mut graph = Graph::builder("protection-admission")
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
