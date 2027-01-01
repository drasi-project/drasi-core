// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::super::*;
use crate::{graph::*, test_fixtures::scripted::graph_source};
use drasi_scripted_components::{Hook, Scripts};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

fn id(value: u128) -> ComponentId {
    ComponentId::from_uuid(uuid::Uuid::from_u128(value))
}

/// A graph of scripted sources that nobody reads, each with its number and its name.
fn sources(scripts: &Scripts, members: &[(u128, &str)]) -> Graph {
    let builder = Graph::builder(scripts.instance().as_str());
    let builder = members.iter().fold(builder, |builder, (number, name)| {
        let (specification, component_type) = graph_source(id(*number));
        let name = ComponentName::try_new(*name).unwrap();
        builder.component(name, specification, component_type)
    });
    builder.build().unwrap()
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

async fn cleanup_independent_retirement_tasks() {
    for panic in [false, true] {
        let mut graph = sources(&Scripts::new(), &[(5, "source")]);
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
        drop(operations);
        assert!(graph.tasks.preparations.is_empty());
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
async fn cleanup_independent_retirement_tasks_current_thread() {
    cleanup_independent_retirement_tasks().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cleanup_independent_retirement_tasks_multi_thread() {
    cleanup_independent_retirement_tasks().await;
}

fn panicked(component: &ComponentId) -> GraphError {
    GraphError::Component {
        component: component.clone(),
        operation: "control notification",
        source: ComponentPanic::new(anyhow::anyhow!("panic between validation and dispatch"))
            .into(),
    }
}

struct QuarantineAtPublication {
    slot: Arc<InstanceSlot>,
    fired: AtomicBool,
}
impl QuarantineAtPublication {
    fn publish(&self, current: &GraphInspection) {
        if current.observed.components[&self.slot.id].lifecycle == ComponentLifecycle::Running
            && !self.fired.swap(true, Ordering::SeqCst)
        {
            self.slot.quarantine(panicked(&self.slot.id));
        }
    }
}

async fn start_completion_race() {
    for during_publication in [false, true] {
        let scripts = Scripts::new();
        let mut graph = sources(&scripts, &[(6, "bad"), (7, "healthy")]);
        let runs = |name| scripts.script(name).count(Hook::Run);
        let (_cancel, mut cancel) = watch::channel(false);
        let mut operations = Operations::default();
        deploy(&mut graph, &mut cancel, &mut operations)
            .await
            .unwrap();
        let bad = graph.ids[&id(6)];
        let healthy = graph.ids[&id(7)];
        operations.begin_start(&graph, BTreeSet::from([bad]), None, StartedBy::Person);
        operations.advance_start(&graph).unwrap();
        let completed = operations.futures.next().await.unwrap();
        assert!(completed.result.as_ref().is_ok_and(|result| result.is_ok()));

        if during_publication {
            let quarantine = QuarantineAtPublication {
                slot: graph.components[bad].clone(),
                fired: AtomicBool::new(false),
            };
            let inspector = &graph.inspector;
            inspector.in_publication(move |current| quarantine.publish(current));
        } else {
            graph.components[bad].quarantine(panicked(&id(6)));
        }
        operations
            .complete(&graph, completed)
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
        operations.complete(&graph, stopped).unwrap();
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
        assert_eq!(runs("bad"), 0);
        operations.begin_start(&graph, BTreeSet::from([healthy]), None, StartedBy::Person);
        operations.advance_start(&graph).unwrap();
        let completed = operations.futures.next().await.unwrap();
        operations.complete(&graph, completed).unwrap();
        let healthy = scripts.script("healthy");
        healthy.wait_count(Hook::Run, 1).await.unwrap();
        assert!(graph.observed().components[&id(7)].failure.is_none());
        drop(operations);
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
            activation: None,
            delete_owned_resources: BTreeSet::new(),
            updates: BTreeMap::new(),
            comes_later: Default::default(),
            is_between: false,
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
