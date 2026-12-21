// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::super::*;
use crate::graph::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

fn id(value: u128) -> ComponentId {
    ComponentId::from_uuid(uuid::Uuid::from_u128(value))
}

struct DrainingProgressProducer {
    descriptor: ComponentDescriptor,
    /// The producer's own port view.
    progress: Arc<QuerySourceProgress>,
    /// Its subscribers' actual progress owners.
    owners: Vec<Arc<QuerySourceProgress>>,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Semaphore>,
    stops: Arc<AtomicUsize>,
    fail_once: bool,
}

#[async_trait::async_trait]
impl Component for DrainingProgressProducer {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    crate::passive_component_lifecycle!(start);
    async fn stop(&mut self, _context: &crate::graph::StopContext) -> anyhow::Result<()> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        if self.fail_once {
            self.fail_once = false;
            anyhow::bail!("producer cleanup remains pending");
        }
        let permit = self.release.acquire().await?;
        permit.forget();
        for owner in &self.owners {
            let owner = owner.snapshot();
            anyhow::ensure!(
                owner.ready && owner.admitting,
                "actual progress owner retired before producer cleanup"
            );
        }
        Ok(())
    }
    crate::passive_component_lifecycle!(initialize, pause, resume, dispose);
}

#[async_trait::async_trait]
impl Source for DrainingProgressProducer {
    fn recovery_progress(&self) -> Option<Arc<QuerySourceProgress>> {
        Some(self.progress.clone())
    }
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

struct ProgressResultsReaction(ComponentDescriptor);
#[async_trait::async_trait]
impl Component for ProgressResultsReaction {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0
    }
    crate::passive_component_lifecycle!();
}
#[async_trait::async_trait]
impl Reaction for ProgressResultsReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

async fn cleanup_preserves_actual_progress_owners() -> anyhow::Result<()> {
    use anyhow::Context;
    use drasi_core::graph::InMemoryStateStore;

    for mode in ["cancelled", "failed", "timed-out", "normal-failed"] {
        let graph_id = "cleanup-progress-owners";
        // Two subscribers of one producer: its port view keeps both.
        let owners = [
            Arc::new(QuerySourceProgress::new(graph_id, id(1)).unwrap()),
            Arc::new(QuerySourceProgress::new(graph_id, id(2)).unwrap()),
        ];
        let progress = Arc::new(QuerySourceProgress::port_view(graph_id, id(3), None).unwrap());
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let mut builder = Graph::builder(graph_id).cleanup_timeout(if mode == "timed-out" {
            Duration::from_millis(50)
        } else {
            Duration::from_secs(2)
        });
        for (index, owner) in owners.iter().enumerate() {
            let query = ContinuousQueryModel::new(
                ContinuousQueryDefinition {
                    graph_id: graph_id.into(),
                    id: owner.component_id().clone(),
                    query: "MATCH (n:Item) RETURN n.value AS value".into(),
                    language: GraphQueryLanguage::Cypher,
                    output_stream: StreamId::try_new(format!("{}/out", owner.component_id()))?,
                    outbox_capacity: std::num::NonZeroUsize::new(8).unwrap(),
                },
                Arc::new(InMemoryStateStore),
            )
            .await?
            .with_source_progress(owner.clone())?;
            builder = builder
                .continuous_model(
                    ComponentName::try_new(format!("query-{index}"))?,
                    Box::new(query),
                )
                .bind_stream(
                    Endpoint::new(owner.component_id().clone(), PortId::try_new("out")?),
                    StreamId::try_new(format!("{}/out", owner.component_id()))?,
                )
                .connect(
                    EdgeDefinition::new(
                        Endpoint::new(id(3), PortId::try_new("out")?),
                        Endpoint::new(owner.component_id().clone(), PortId::try_new("in")?),
                    ),
                    Box::new(BoundedPipeConfig { capacity: 4 }),
                )
                .connect(
                    EdgeDefinition::new(
                        Endpoint::new(owner.component_id().clone(), PortId::try_new("out")?),
                        Endpoint::new(id(4), PortId::try_new("in")?),
                    ),
                    Box::new(BoundedPipeConfig { capacity: 4 }),
                );
        }
        let mut graph = builder
            .reaction(
                ComponentName::try_new("results")?,
                Box::new(ProgressResultsReaction(ComponentDescriptor::try_new(
                    id(4),
                    vec![PortDescriptor::new(
                        PortId::try_new("in")?,
                        PortDirection::Input,
                        QueryChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?)),
            )
            .source(
                ComponentName::try_new("producer")?,
                Box::new(DrainingProgressProducer {
                    descriptor: ComponentDescriptor::try_new(
                        id(3),
                        vec![PortDescriptor::new(
                            PortId::try_new("out")?,
                            PortDirection::Output,
                            GraphChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )?,
                    progress,
                    owners: owners.to_vec(),
                    entered: entered.clone(),
                    release: release.clone(),
                    stops: stops.clone(),
                    fail_once: mode.ends_with("failed"),
                }),
            )
            .bind_stream(
                Endpoint::new(id(3), PortId::try_new("out")?),
                StreamId::try_new("input")?,
            )
            .build()?;
        let mut run = Box::pin(graph.start()?);
        let control = run.control();
        let ready = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if control
                    .observed()
                    .components
                    .values()
                    .all(|node| node.lifecycle == ComponentLifecycle::Running)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        tokio::select! {
            result = &mut run => anyhow::bail!("graph ended before ready: {result:?}"),
            result = ready => { result.with_context(|| format!("{mode}: startup {:?}",control.observed()))?; }
        }
        if mode == "normal-failed" {
            let stop = control.stop_components(GraphRevision(1), GraphSelection::All);
            tokio::pin!(stop);
            let report = tokio::select! {
                result = &mut run => anyhow::bail!("graph ended during stop: {result:?}"),
                result = tokio::time::timeout(Duration::from_secs(2), &mut stop) => result??,
            };
            assert_eq!(report.summary, OperationSummary::CompletedWithFailures);
            assert_eq!(stops.load(Ordering::SeqCst), 1);
            entered.notified().await;
            for owner in &owners {
                assert!(owner.snapshot().ready && owner.snapshot().admitting);
                assert!(matches!(
                    report.components[owner.component_id()],
                    StopOutcome::StopFailed(_)
                ));
            }
            let retry = control.stop_components(GraphRevision(1), GraphSelection::All);
            tokio::pin!(retry);
            tokio::select! {
                result = &mut run => anyhow::bail!("graph ended during stop retry: {result:?}"),
                result = &mut retry => anyhow::bail!("stop retry completed before drain: {result:?}"),
                result = tokio::time::timeout(Duration::from_secs(1), entered.notified()) => result?,
            }
            for owner in &owners {
                assert!(owner.snapshot().ready && owner.snapshot().admitting);
            }
            release.add_permits(1);
            let mut completed_run = false;
            let report = tokio::select! {
                result = &mut run => {
                    result?;
                    completed_run = true;
                    tokio::time::timeout(Duration::from_secs(2), &mut retry).await??
                },
                result = tokio::time::timeout(Duration::from_secs(2), &mut retry) => result??,
            };
            assert_eq!(report.summary, OperationSummary::Completed);
            assert_eq!(stops.load(Ordering::SeqCst), 2);
            for owner in &owners {
                assert!(!owner.snapshot().ready && !owner.snapshot().admitting);
            }
            if !completed_run {
                control.cancel();
                let stopped = tokio::time::timeout(Duration::from_secs(2), &mut run).await?;
                assert!(matches!(stopped, Ok(()) | Err(GraphError::Cancelled)));
            }
            drop(run);
            graph
                .shutdown()
                .await
                .with_context(|| format!("{mode}: final shutdown"))?;
            continue;
        }
        control.cancel();
        if mode == "cancelled" {
            tokio::select! {
                result = &mut run => anyhow::bail!("cleanup completed before its gate: {result:?}"),
                result = tokio::time::timeout(Duration::from_secs(1),entered.notified()) => { result.context("producer entered cancelled cleanup")?; }
            }
        } else {
            anyhow::ensure!(
                tokio::time::timeout(Duration::from_secs(3), &mut run)
                    .await?
                    .is_err(),
                "failed/timed-out cleanup must be reported"
            );
            entered.notified().await;
        }
        drop(run);
        for owner in &owners {
            anyhow::ensure!(
                owner.snapshot().ready && owner.snapshot().admitting,
                "{mode}: required owner was retired while producer cleanup was pending"
            );
        }
        let mut retry = Box::pin(graph.shutdown());
        assert!(futures::poll!(retry.as_mut()).is_pending());
        if mode != "cancelled" {
            tokio::select! {
                result = &mut retry => anyhow::bail!("retry completed before its gate: {result:?}"),
                result = tokio::time::timeout(Duration::from_secs(1),entered.notified()) => { result.context("producer entered cleanup retry")?; }
            }
        }
        for owner in &owners {
            assert!(owner.snapshot().ready && owner.snapshot().admitting);
        }
        release.add_permits(1);
        tokio::time::timeout(Duration::from_secs(2), retry)
            .await
            .with_context(|| format!("{mode}: producer cleanup timeout"))?
            .with_context(|| format!("{mode}: producer cleanup result"))?;
        assert_eq!(
            stops.load(Ordering::SeqCst),
            if mode == "cancelled" { 1 } else { 2 }
        );
        for owner in &owners {
            assert!(!owner.snapshot().ready && !owner.snapshot().admitting);
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cleanup_preserves_actual_progress_owners_current_thread() -> anyhow::Result<()> {
    cleanup_preserves_actual_progress_owners().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cleanup_preserves_actual_progress_owners_multi_thread() -> anyhow::Result<()> {
    cleanup_preserves_actual_progress_owners().await
}

struct RetiredMetadata {
    dropped: Arc<AtomicBool>,
    panic: bool,
}

impl Drop for RetiredMetadata {
    fn drop(&mut self) {
        assert!(tokio::task::try_id().is_some());
        self.dropped.store(true, Ordering::SeqCst);
        if self.panic {
            panic!("metadata destructor during final cleanup");
        }
    }
}

async fn cleanup_independent_retirement_and_pipe_tasks() {
    for panic in [false, true] {
        let mut graph = Graph::builder("independent-cleanup")
            .service(
                ComponentName::try_new("service").unwrap(),
                Box::new(TestService {
                    descriptor: ComponentDescriptor::try_new(id(5), vec![]).unwrap(),
                    calls: Arc::new(AtomicUsize::new(0)),
                    handler: None,
                }),
            )
            .build()
            .unwrap();
        let dropped = Arc::new(AtomicBool::new(false));
        let metadata = RetiredMetadata {
            dropped: dropped.clone(),
            panic,
        };
        let mut operations = Operations::default();
        retire_callback(
            &graph,
            &mut operations,
            Some(graph.components[0].clone()),
            move |_| {
                drop(metadata);
                Ok(())
            },
        )
        .unwrap();
        let identity = super::super::super::execution::GraphIdentity {
            graph: graph.snapshot.id.clone(),
            run_epoch: graph.observed().run_epoch,
            phase: FailurePhase::Creation,
        };
        let (abort, _registration) = AbortHandle::new_pair();
        let pipe = graph
            .tasks
            .pipes
            .spawn(identity, abort, async {
                Ok(ProvidedBinding {
                    control: None,
                    outgoing: None,
                    incoming: None,
                })
            })
            .unwrap();
        drop(pipe);
        drop(operations);
        assert!(graph.tasks.preparations.is_empty());
        assert!(!graph.tasks.pipes.is_empty());
        assert!(!graph.tasks.retirements.is_empty());
        let errors = cleanup(&mut graph, true).await;
        assert!(dropped.load(Ordering::SeqCst));
        assert!(graph.tasks.is_empty());
        if panic {
            assert!(errors.iter().any(GraphError::damages_generation));
            assert_eq!(
                graph.observed().components[&id(5)].lifecycle,
                ComponentLifecycle::Failed
            );
        } else {
            assert!(errors.is_empty(), "{errors:?}");
        }
        graph.shutdown().await.unwrap();
    }
}

#[tokio::test(flavor = "current_thread")]
async fn cleanup_independent_retirement_and_pipe_tasks_current_thread() {
    cleanup_independent_retirement_and_pipe_tasks().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cleanup_independent_retirement_and_pipe_tasks_multi_thread() {
    cleanup_independent_retirement_and_pipe_tasks().await;
}

struct TestService {
    descriptor: ComponentDescriptor,
    calls: Arc<AtomicUsize>,
    handler: Option<Arc<dyn ControlHandler>>,
}
#[async_trait::async_trait]
impl Component for TestService {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn control_handler(&self) -> Option<Arc<dyn ControlHandler>> {
        self.handler.clone()
    }
    crate::passive_component_lifecycle!();
}
#[async_trait::async_trait]
impl Service for TestService {
    async fn run(&mut self) -> anyhow::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::future::pending().await
    }
}

struct PanicHandler;
#[async_trait::async_trait]
impl ControlHandler for PanicHandler {
    async fn on_message(&self, message: PeerMessage, _: ComponentControl) -> anyhow::Result<()> {
        if matches!(message.notification, ControlNotification::Custom { .. }) {
            panic!("control panic while start completion is pending");
        }
        Ok(())
    }
}

struct QuarantineAtPublication {
    slot: Arc<InstanceSlot>,
    fired: AtomicBool,
}
impl PublicationObserver for QuarantineAtPublication {
    fn publish(&self, _: &GraphInspection, current: &GraphInspection) {
        if current.observed.components[&self.slot.id].lifecycle == ComponentLifecycle::Running
            && !self.fired.swap(true, Ordering::SeqCst)
        {
            self.slot.quarantine(GraphError::Component {
                component: self.slot.id.clone(),
                operation: "control notification",
                source: ComponentPanic::new(anyhow::anyhow!(
                    "panic between validation and dispatch"
                ))
                .into(),
            });
        }
    }
}

async fn start_completion_race() {
    for during_publication in [false, true] {
        let bad_calls = Arc::new(AtomicUsize::new(0));
        let healthy_calls = Arc::new(AtomicUsize::new(0));
        let service = |number: u128, calls, handler| {
            Box::new(TestService {
                descriptor: ComponentDescriptor::try_new(id(number), vec![]).unwrap(),
                calls,
                handler,
            })
        };
        let mut graph = Graph::builder("start-panic-race")
            .service(
                ComponentName::try_new("bad").unwrap(),
                service(6, bad_calls.clone(), Some(Arc::new(PanicHandler))),
            )
            .service(
                ComponentName::try_new("healthy").unwrap(),
                service(7, healthy_calls.clone(), None),
            )
            .build()
            .unwrap();
        let (_cancel, mut cancel) = watch::channel(false);
        let mut operations = Operations::default();
        let controls = deploy(&mut graph, &mut cancel, &mut operations)
            .await
            .unwrap();
        // As the event loop does after a deployment.
        for &index in &graph.order {
            operations.attach_control(&graph, index).unwrap();
        }
        operations.refresh_connections(&graph).unwrap();
        let bad = graph.ids[&id(6)];
        let healthy = graph.ids[&id(7)];
        operations.begin_start(&graph, BTreeSet::from([bad]), None, true);
        operations.advance_start(&graph).unwrap();
        let completed = operations.futures.next().await.unwrap();
        assert!(completed.result.as_ref().is_ok_and(|result| result.is_ok()));

        let observer: Option<Arc<dyn PublicationObserver>> = if during_publication {
            let observer: Arc<dyn PublicationObserver> = Arc::new(QuarantineAtPublication {
                slot: graph.components[bad].clone(),
                fired: AtomicBool::new(false),
            });
            graph.inspector.observe(&observer);
            Some(observer)
        } else {
            // While `healthy` reads `bad`, the two are neighbours on the
            // control channel.
            graph.snapshot.subscriptions = vec![(id(6), id(7))].into();
            operations.refresh_connections(&graph).unwrap();
            operations.peer_controls[&healthy]
                .notify_neighbor(
                    &id(6),
                    ControlNotification::Custom {
                        kind: "panic".into(),
                        payload: serde_json::Value::Null,
                    },
                )
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while graph.components[bad].damage().is_none() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            graph.snapshot.subscriptions = Arc::from([]);
            operations.refresh_connections(&graph).unwrap();
            None
        };
        operations
            .complete(&graph, completed, &controls)
            .expect("a quarantined start is a local outcome, not driver failure");
        operations.advance_start(&graph).unwrap();
        assert!(matches!(
            graph.observed().startup.as_ref().unwrap().components[&id(6)],
            StartOutcome::StartFailed(_)
        ));
        // The start hook ran, so the failure goes through Stopping: the
        // component is Failed when its stop has returned.
        assert_eq!(
            graph.observed().components[&id(6)].lifecycle,
            ComponentLifecycle::Stopping
        );
        operations.advance_stop(&graph).unwrap();
        let stopped = operations.futures.next().await.unwrap();
        operations.complete(&graph, stopped, &controls).unwrap();
        assert_eq!(
            graph.observed().components[&id(6)].lifecycle,
            ComponentLifecycle::Failed
        );
        assert!(graph.observed().components[&id(6)]
            .failure
            .as_ref()
            .unwrap()
            .cause
            .damages_generation());
        assert_eq!(bad_calls.load(Ordering::SeqCst), 0);
        operations.begin_start(&graph, BTreeSet::from([healthy]), None, true);
        operations.advance_start(&graph).unwrap();
        let completed = operations.futures.next().await.unwrap();
        operations.complete(&graph, completed, &controls).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while healthy_calls.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(graph.observed().components[&id(7)].failure.is_none());
        drop(observer);
        drop(operations);
        drop(controls);
        graph.shutdown().await.unwrap();
        assert!(graph.tasks.is_empty());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn start_success_racing_control_quarantine_current_thread() {
    start_completion_race().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_success_racing_control_quarantine_multi_thread() {
    start_completion_race().await;
}

struct Resource(Arc<AtomicUsize>);
#[async_trait::async_trait]
impl ResourceCleanup for Resource {
    async fn shutdown(&self) -> anyhow::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
struct Constructor(Arc<AtomicUsize>);
#[async_trait::async_trait]
impl ResourceConstructor for Constructor {
    async fn construct(&self) -> anyhow::Result<ResourceHandle> {
        let resource = Arc::new(Resource(self.0.clone()));
        Ok(ResourceHandle::new(ResourcePurpose::State, resource.clone()).with_cleanup(resource))
    }
}

struct PendingConstructor;
#[async_trait::async_trait]
impl ResourceConstructor for PendingConstructor {
    async fn construct(&self) -> anyhow::Result<ResourceHandle> {
        std::future::pending().await
    }
}

#[tokio::test]
async fn queued_reconciliation_retains_rejected_resources_through_shutdown() {
    let mut graph = Graph::builder("queued-reconciliation").build().unwrap();
    let previous = graph.snapshot().select(GraphSelection::All).unwrap();
    let mut desired = previous.clone();
    let resource_id = ResourceId::try_new("queued-resource").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let resource = Arc::new(Resource(calls.clone()));
    desired.resources.push(ResourceSpecification {
        id: resource_id.clone(),
        purpose: ResourcePurpose::State,
        ownership: ResourceOwnership::Graph,
        binding: "queued-resource".into(),
    });
    let (reply, result) = oneshot::channel();
    graph
        .pending_exclusive_commands
        .push_back(Command::ReconcileComponents {
            previous,
            desired,
            bindings: TopologyBindings {
                resources: BTreeMap::from([(
                    resource_id,
                    ResourceHandle::new(ResourcePurpose::State, resource.clone())
                        .with_cleanup(resource),
                )]),
                ..Default::default()
            },
            activation: BTreeMap::new(),
            delete_owned_resources: BTreeSet::new(),
            updates: BTreeMap::new(),
            reply,
        });
    graph.dispose().await.unwrap();
    assert!(matches!(result.await.unwrap(), Err(GraphError::Cancelled)));
    assert!(graph.pending_exclusive_commands.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    graph.dispose().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn resource_construction_uses_its_configured_phase_budget() {
    let resource = ResourceId::try_new("slow-resource").unwrap();
    let mut graph = Graph::builder("resource-deadline")
        .resource_construction_timeout(Duration::from_secs(2))
        .cleanup_timeout(Duration::from_secs(9))
        .declare_resource(ResourceSpecification {
            id: resource.clone(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Graph,
            binding: "resource".into(),
        })
        .unwrap()
        .build()
        .unwrap();
    let began = tokio::time::Instant::now();
    let job = super::super::super::resource_tasks::construct(
        &graph,
        &resource,
        Arc::new(PendingConstructor),
        BTreeMap::new(),
        ResourcePurpose::State,
    )
    .unwrap();
    let error = job.wait().await.unwrap_err();
    assert_eq!(began.elapsed(), Duration::from_secs(2));
    match error.underlying() {
        GraphError::ResourceCreation {
            resource: owner,
            source,
        } => {
            assert_eq!(owner, &resource);
            assert!(source
                .downcast_ref::<tokio::time::error::Elapsed>()
                .is_some());
        }
        _ => panic!("expected the resource's timeout cause, got {error:#}"),
    }
    assert!(super::super::super::resource_tasks::complete(&mut graph, &job).is_err());
    assert!(graph.observed().resources[&resource].failure.is_some());
    graph.dispose().await.unwrap();
    assert!(graph.tasks.is_empty());
}

struct HeldResource {
    release: Arc<tokio::sync::Semaphore>,
    calls: Arc<AtomicUsize>,
}
#[async_trait::async_trait]
impl ResourceCleanup for HeldResource {
    async fn shutdown(&self) -> anyhow::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.release.acquire().await?.forget();
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn graph_dispose_deadline_retains_the_unfinished_resource_owner() {
    let id = ResourceId::try_new("held-resource").unwrap();
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let resource = Arc::new(HeldResource {
        release: release.clone(),
        calls: calls.clone(),
    });
    let weak = Arc::downgrade(&resource);
    let mut graph = Graph::builder("dispose-deadline")
        .shutdown_timeout(Duration::from_secs(1))
        .cleanup_timeout(Duration::from_secs(30))
        .declare_resource(ResourceSpecification {
            id: id.clone(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Graph,
            binding: "resource".into(),
        })
        .unwrap()
        .provide_resource(
            id,
            ResourceHandle::new(ResourcePurpose::State, resource.clone()).with_cleanup(resource),
        )
        .unwrap()
        .build()
        .unwrap();
    let began = tokio::time::Instant::now();
    assert!(matches!(
        graph.dispose().await,
        Err(GraphError::LifecycleTimeout(_))
    ));
    assert_eq!(began.elapsed(), Duration::from_secs(1));
    assert_eq!(graph.state(), GraphState::CleanupRequired);
    assert!(weak.upgrade().is_some());
    release.add_permits(1);
    graph.dispose().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(weak.upgrade().is_none());
}

async fn resource_without_control_or_drain() {
    let mut graph = Graph::empty("unconsumed-resource").unwrap();
    let resource = ResourceId::try_new("resource").unwrap();
    graph.snapshot.resources.insert(
        resource.clone(),
        ResourceSpecification {
            id: resource.clone(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Graph,
            binding: "resource".into(),
        },
    );
    update(&graph, |state| {
        state.resources.insert(
            resource.clone(),
            ObservedResource {
                realization: ResourceRealization::Pending,
                generation: 1,
                revision: state.revision,
                transition_time: Utc::now(),
                failure: None,
            },
        );
    });
    let closes = Arc::new(AtomicUsize::new(0));
    let job = super::super::super::resource_tasks::construct(
        &graph,
        &resource,
        Arc::new(Constructor(closes.clone())),
        BTreeMap::new(),
        ResourcePurpose::State,
    )
    .unwrap();
    job.wait().await.unwrap();
    assert!(graph.tasks.controls.is_empty() && graph.tasks.drains.is_empty());
    assert!(graph.tasks.resources.contains(&resource));
    assert!(!graph.resource_handles.contains_key(&resource));
    graph.shutdown().await.unwrap();
    assert!(
        graph.tasks.is_empty(),
        "successful shutdown must settle every job family"
    );
    assert!(
        graph.resource_handles.contains_key(&resource),
        "the completed constructor value must be published, not dropped"
    );
    graph.dispose().await.unwrap();
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(graph.tasks.is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn unconsumed_resource_without_drains_is_settled_current_thread() {
    resource_without_control_or_drain().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unconsumed_resource_without_drains_is_settled_multi_thread() {
    resource_without_control_or_drain().await;
}

#[test]
fn force_scope_rejects_unfinished_resource_cleanup_before_effects() {
    let mut graph = Graph::builder("unfinished-resource-scope")
        .service(
            ComponentName::try_new("user").unwrap(),
            Box::new(TestService {
                descriptor: ComponentDescriptor::try_new(id(8), vec![]).unwrap(),
                calls: Arc::default(),
                handler: None,
            }),
        )
        .build()
        .unwrap();
    let resource = ResourceId::try_new("resource").unwrap();
    graph.snapshot.resources.insert(
        resource.clone(),
        ResourceSpecification {
            id: resource.clone(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Graph,
            binding: "resource".into(),
        },
    );
    graph
        .snapshot
        .component_resources
        .insert(id(8), BTreeSet::from([resource.clone()]));
    let selected = BTreeSet::from([graph.ids[&id(8)]]);
    assert!(Operations::force_scope(&graph, &selected).is_ok());
    graph.pending_resource_cleanup.insert(
        resource.clone(),
        ResourceHandle::new(ResourcePurpose::State, Arc::new(1usize)),
    );
    let rejected = Operations::force_scope(&graph, &selected).unwrap_err();
    assert!(matches!(rejected, GraphError::Validation { source, .. }
        if source.downcast_ref::<ForceCancellationResourceUnavailable>()
            .is_some_and(|unavailable| unavailable.resource == resource)));
    assert!(graph.components[selected.first().copied().unwrap()]
        .damage()
        .is_none());
    graph.pending_resource_cleanup.clear();
}

#[test]
fn reserved_resource_identity_fences_aliases_without_retaining_ownership() {
    let provider = Arc::new(7usize);
    let original = ResourceHandle::new(ResourcePurpose::State, Arc::new(1usize))
        .with_shared_identity(provider.clone());
    let reservation = original.scope_identity();
    let alias = ResourceHandle::new(ResourcePurpose::State, Arc::new(2usize))
        .with_shared_identity(provider.clone());
    let unrelated = ResourceHandle::new(ResourcePurpose::State, Arc::new(3usize))
        .with_shared_identity(Arc::new(7usize));
    assert!(reservation.matches(&original));
    assert!(reservation.matches(&alias));
    assert!(!reservation.matches(&unrelated));
    let weak = Arc::downgrade(&provider);
    drop(provider);
    drop(original);
    drop(alias);
    assert!(
        weak.upgrade().is_none(),
        "a reservation must not retain storage ownership"
    );
    assert!(!reservation.matches(&unrelated));
}
