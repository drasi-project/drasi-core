// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::{
    graph::{
        Endpoint, GraphBuilder, QueryStateStoreResource, ResourceCleanup, ResourcePurpose,
        ResourceRealization, ResourceSpecification,
    },
    test_fixtures::{
        rocks_provider,
        scripted::{erased, failure, graph_component, graph_edge, graph_reaction, graph_source},
    },
};
use async_trait::async_trait;
use drasi_contracts::contract::{Changes, PushError};
use drasi_core::{
    graph::{IndexBundle, StateStore, StorageOwner},
    interface::{IndexError, StorageDurability},
};
use drasi_scripted_components::{Hook, Script, ScriptedSource, Scripts};
use std::time::Duration;

/// A store on disk that counts who opens it. With `hangs`, an opening does not end.
struct CountedStore {
    disk: Arc<dyn StateStore>,
    hangs: bool,
    /// The openings that go on.
    active: std::sync::atomic::AtomicUsize,
    openings: std::sync::atomic::AtomicUsize,
    returned: std::sync::atomic::AtomicUsize,
    /// It is open for its owner until its clean-up succeeds.
    acquired: std::sync::atomic::AtomicBool,
    fail_cleanup: std::sync::atomic::AtomicBool,
    cleanups: std::sync::atomic::AtomicUsize,
}

impl CountedStore {
    fn new(folder: &std::path::Path, hangs: bool) -> Arc<Self> {
        Arc::new(Self {
            disk: rocks_provider(folder),
            hangs,
            active: Default::default(),
            openings: Default::default(),
            returned: Default::default(),
            acquired: Default::default(),
            fail_cleanup: Default::default(),
            cleanups: Default::default(),
        })
    }

    fn resource(self: &Arc<Self>) -> ResourceHandle {
        QueryStateStoreResource::handle(ResourcePurpose::StateStore, self.clone())
            .with_cleanup(self.clone())
    }
}

#[async_trait]
impl ResourceCleanup for CountedStore {
    async fn shutdown(&self) -> anyhow::Result<()> {
        use std::sync::atomic::Ordering;
        self.cleanups.fetch_add(1, Ordering::SeqCst);
        anyhow::ensure!(
            !self.fail_cleanup.load(Ordering::SeqCst),
            "acquisition cleanup failed"
        );
        assert_eq!(self.active.load(Ordering::SeqCst), 0);
        self.acquired.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct Opening<'a>(&'a CountedStore);
impl Drop for Opening<'_> {
    fn drop(&mut self) {
        self.0
            .active
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl StateStore for CountedStore {
    async fn create_indexes(
        &self,
        scope: &str,
        owner: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        use std::sync::atomic::Ordering;
        // The records of an instance are not the data of a component.
        if scope.starts_with("made-with/") && !self.hangs {
            return self.disk.create_indexes(scope, owner).await;
        }
        self.openings.fetch_add(1, Ordering::SeqCst);
        self.acquired.store(true, Ordering::SeqCst);
        self.active.fetch_add(1, Ordering::SeqCst);
        let _opening = Opening(self);
        if self.hangs {
            std::future::pending::<()>().await;
        }
        let bundle = self.disk.create_indexes(scope, owner).await?;
        self.returned.fetch_add(1, Ordering::SeqCst);
        Ok(bundle)
    }

    fn durability(&self) -> StorageDurability {
        self.disk.durability()
    }

    async fn erase_owner(&self, owner: &StorageOwner) -> Result<(), IndexError> {
        self.disk.erase_owner(owner).await
    }
}

/// How the creation of the component ends.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Creation {
    BuildFails,
    /// Its store does not open, so that the graph cuts it.
    IsCut,
    InitializeFails,
}

#[tokio::test(flavor = "current_thread")]
async fn destructive_declaration_removal_retains_acquisitions_and_constructed_owners() {
    use std::sync::atomic::Ordering;
    for ends in [Creation::BuildFails, Creation::IsCut, Creation::InitializeFails] {
        let initialized = ends == Creation::InitializeFails;
        let folder = tempfile::tempdir().unwrap();
        let owner = CountedStore::new(&folder.path().join("owned"), ends == Creation::IsCut);
        let borrowed = CountedStore::new(&folder.path().join("borrowed"), false);
        let scripts = Scripts::new();
        let failed = scripts.script("failed");
        match ends {
            Creation::BuildFails => failed.fail_next(Hook::Build, failure("construction failed")),
            Creation::IsCut => {}
            Creation::InitializeFails => failed.fail_next(
                Hook::Initialize,
                failure("initialization failed after construction"),
            ),
        }
        let id = ComponentId::generate();
        let resource = ResourceId::try_new("acquisition").unwrap();
        let borrowed_id = ResourceId::try_new("borrowed").unwrap();
        let (mut specification, component_type) = graph_component::<ScriptedSource>(
            id.clone(),
            serde_json::json!({ "needs": ["indexStore"] }),
        );
        specification.dependencies = BTreeMap::from([("state".into(), vec![resource.clone()])]);
        let mut builder = Graph::builder(scripts.instance().as_str())
            .component(
                ComponentName::try_new("failed").unwrap(),
                specification,
                component_type,
            )
            .declare_resource(ResourceSpecification {
                id: resource.clone(),
                purpose: ResourcePurpose::StateStore,
                ownership: ResourceOwnership::Graph,
                binding: "acquisition".into(),
            })
            .unwrap()
            .provide_resource(resource.clone(), owner.resource())
            .unwrap()
            .declare_resource(ResourceSpecification {
                id: borrowed_id.clone(),
                purpose: ResourcePurpose::StateStore,
                ownership: ResourceOwnership::Borrowed,
                binding: "borrowed".into(),
            })
            .unwrap()
            .provide_resource(borrowed_id.clone(), borrowed.resource())
            .unwrap();
        if ends == Creation::IsCut {
            builder = builder.construction_timeout(Duration::from_millis(50));
        }
        let mut graph = builder.build().unwrap();
        let run = graph.run().unwrap();
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            assert!(control
                .component_handle_by_id(&id)
                .unwrap()
                .wait_created()
                .await
                .is_err());
            assert!(owner.acquired.load(Ordering::SeqCst));
            assert_eq!(owner.active.load(Ordering::SeqCst), 0);
            tokio::task::yield_now().await;
            assert_eq!(owner.openings.load(Ordering::SeqCst), 1);
            assert_eq!(
                owner.returned.load(Ordering::SeqCst),
                usize::from(ends != Creation::IsCut)
            );
            assert_eq!(
                failed.count(Hook::Build),
                usize::from(ends != Creation::IsCut),
                "a creation that was cut cannot make a late object"
            );
            assert_eq!(failed.count(Hook::Initialize), usize::from(initialized));
            if initialized {
                let mut preview = control
                    .preview(
                        control.desired_snapshot().revision,
                        vec![DesiredMutation::RemoveComponents {
                            selection: GraphSelection::Exact(vec![id.clone()]),
                            policy: RemovalPolicy::Reject,
                        }],
                    )
                    .await
                    .unwrap();
                preview.delete_owned_resources.insert(id.clone());
                let report = control
                    .reconcile(preview, TopologyBindings::default())
                    .await
                    .unwrap();
                // The object was disposed when its initialization failed, so
                // the removal erases only what the graph keeps for it.
                assert!(report.committed, "{:?}", report.failures);
                assert_eq!(erased(&failed), 0);
                assert_eq!(failed.count(Hook::Dispose), 1);
                assert!(owner.acquired.load(Ordering::SeqCst));
                assert_eq!(owner.cleanups.load(Ordering::SeqCst), 0);
            }
            owner.fail_cleanup.store(true, Ordering::SeqCst);
            for retry in [false, true] {
                let mut preview = control
                    .preview(
                        control.desired_snapshot().revision,
                        (!initialized)
                            .then(|| DesiredMutation::RemoveComponents {
                                selection: GraphSelection::Exact(vec![id.clone()]),
                                policy: RemovalPolicy::Reject,
                            })
                            .into_iter()
                            .chain([DesiredMutation::RemoveResource {
                                resource: resource.clone(),
                                policy: RemovalPolicy::Reject,
                            }])
                            .collect(),
                    )
                    .await
                    .unwrap();
                if !initialized {
                    preview.delete_owned_resources.insert(id.clone());
                }
                let report = control
                    .reconcile(preview, TopologyBindings::default())
                    .await
                    .unwrap();
                if !retry {
                    assert!(!report.committed);
                    assert!(owner.acquired.load(Ordering::SeqCst));
                    assert!(
                        control.observed().resources[&resource].failure.is_some(),
                        "{ends:?}: {report:?}"
                    );
                    assert_eq!(
                        control.observed().resources[&resource].realization,
                        ResourceRealization::CleanupRequired
                    );
                    owner.fail_cleanup.store(false, Ordering::SeqCst);
                } else {
                    assert!(report.committed, "{:?}", report.failures);
                    assert!(report.failures.is_empty());
                    assert!(!owner.acquired.load(Ordering::SeqCst));
                }
                assert_eq!(erased(&failed), 0);
                assert_eq!(failed.count(Hook::Dispose), usize::from(initialized));
                assert_eq!(borrowed.cleanups.load(Ordering::SeqCst), 0);
            }
            assert_eq!(owner.cleanups.load(Ordering::SeqCst), 2);
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    }
}

fn id(value: u128) -> ComponentId {
    ComponentId::from_uuid(uuid::Uuid::from_u128(value))
}

fn component_name(name: &str) -> ComponentName {
    ComponentName::try_new(name).unwrap()
}

/// A graph of scripted sources that nobody reads, each with its number and its name.
fn sources(scripts: &Scripts, members: &[(u128, &str)]) -> GraphBuilder {
    let builder = Graph::builder(scripts.instance().as_str());
    members.iter().fold(builder, |builder, (number, name)| {
        let (specification, component_type) = graph_source(id(*number));
        builder.component(component_name(name), specification, component_type)
    })
}

#[tokio::test(start_paused = true)]
async fn activation_deadline_is_local_and_every_attempted_owner_is_cleaned_up() {
    let scripts = Scripts::new();
    let _held = scripts.script("held").hold(Hook::Start);
    let mut graph = sources(&scripts, &[(3, "held"), (4, "healthy")])
        .activation_timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let run = graph.run().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        control.deployment_report().await.unwrap();
        let started = tokio::time::Instant::now();
        let report = control
            .start_components(GraphRevision(1), GraphSelection::All)
            .await
            .unwrap();
        assert_eq!(report.summary, OperationSummary::CompletedWithFailures);
        let StartOutcome::StartFailed(failure) = &report.components[&id(3)] else {
            panic!("hung activation must have a per-component failure");
        };
        assert!(failure.cause.to_string().contains("activation timeout"));
        assert_eq!(
            control.observed().components[&id(4)].lifecycle,
            ComponentLifecycle::Running
        );
        assert_eq!(started.elapsed(), std::time::Duration::from_secs(2));
        control.cancel();
    });
    assert!(result.is_err());
    let stops = ["held", "healthy"].map(|name| scripts.script(name).count(Hook::Stop));
    assert_eq!(stops, [1, 1]);
}

#[tokio::test]
async fn busy_start_group_does_not_drop_unrelated_start_requests() {
    let (graph, mut operations, _, _) = fixture().await;
    let source = graph.ids[&id(1)];
    let reaction = graph.ids[&id(2)];
    // It failed while it ran, so it is Failed after Stopping.
    for state in [crate::graph::LifecycleState::Stopping, crate::graph::LifecycleState::Failed] {
        crate::graph::engine::controller::publish_state(&graph, &id(1), state);
    }
    crate::graph::engine::controller::publish_state(
        &graph,
        &id(2),
        crate::graph::LifecycleState::Running,
    );
    let mut held = graph.components[source].take().unwrap();
    held.attempted = true;
    let (reply, mut blocked) = oneshot::channel();
    operations.begin_start(
        &graph,
        BTreeSet::from([source]),
        Some(reply),
        StartedBy::Person,
    );
    let (reply, independent) = oneshot::channel();
    operations.begin_start(
        &graph,
        BTreeSet::from([reaction]),
        Some(reply),
        StartedBy::Person,
    );
    operations.advance_start(&graph).unwrap();
    assert!(matches!(
        blocked.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    assert_eq!(
        independent.await.unwrap().unwrap().summary,
        OperationSummary::Completed
    );
    assert_eq!(operations.starting.len(), 1);
    drop(held);
    operations.advance_start(&graph).unwrap();
    assert!(blocked.await.unwrap().is_ok());
}

#[tokio::test]
async fn individual_handle_start_waits_for_the_reconciliation_reservation() {
    for committed in [false, true] {
        let (mut graph, mut operations, _, _) = fixture().await;
        let component = id(1);
        let index = graph.ids[&component];
        let generation = graph.components[index].generation();
        set_to_run(&graph, [&component], false);
        operations.reconciliation = Some(ReconciliationReservation {
            components: BTreeSet::from([component.clone()]),
            committed,
        });
        let (reply, mut result) = oneshot::channel();
        let (_cancel, mut cancel) = watch::channel(false);
        let (_sender, mut commands) = command_channel();
        handle_command(
            &mut graph,
            &mut operations,
            &mut cancel,
            Command::HandleStart {
                component: component.clone(),
                generation,
                asked: Asked::Start,
                another: None,
                reply,
            },
            &mut commands,
        )
        .await
        .unwrap();
        assert!(matches!(
            result.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert_eq!(operations.handle_requests.len(), 1);
        assert!(
            !begin_handle_requests(&mut graph, &mut operations, &mut cancel)
                .await
                .unwrap()
        );
        assert!(!graph.observed().components[&component].to_run);

        operations.reconciliation = None;
        assert!(
            begin_handle_requests(&mut graph, &mut operations, &mut cancel)
                .await
                .unwrap()
        );
        assert!(operations.handle_requests.is_empty());
        assert!(graph.observed().components[&component].to_run);
        assert!(operations
            .starting
            .iter()
            .any(|group| group.pending.contains(&index)));
        assert_eq!(graph.components[index].generation(), generation);
    }
}

async fn created_group_start_waits_for_the_committed_binding_reservation() {
    let (mut graph, mut operations, _, _) = fixture().await;
    let members = BTreeMap::from([id(1), id(2)].map(|id| {
        let observed = graph.observed();
        assert_eq!(
            observed.components[&id].realization,
            RealizationState::Created
        );
        let generation = observed.components[&id].generation;
        (id, generation)
    }));
    set_to_run(&graph, members.keys(), false);
    operations.reconciliation = Some(ReconciliationReservation {
        components: BTreeSet::from([id(2)]),
        committed: true,
    });
    let (_cancel, mut cancel) = watch::channel(false);
    let (_sender, mut commands) = command_channel();
    let (reply, result) = oneshot::channel();
    let revision = graph.snapshot.revision;
    handle_command(
        &mut graph,
        &mut operations,
        &mut cancel,
        Command::Start {
            revision,
            selection: GraphSelection::Exact(members.keys().cloned().collect()),
            force: true,
            reply,
        },
        &mut commands,
    )
    .await
    .unwrap();
    assert!(matches!(
        result.await.unwrap(),
        Err(GraphError::OperationInProgress)
    ));
    for id in members.keys() {
        assert!(!graph.observed().components[id].to_run);
    }
    // The start of the instance says which members are to run, and their start does not.
    set_to_run(&graph, members.keys(), true);

    let (reply, mut result) = oneshot::channel();
    handle_command(
        &mut graph,
        &mut operations,
        &mut cancel,
        Command::StartMembers {
            members: members.clone(),
            reply,
        },
        &mut commands,
    )
    .await
    .unwrap();
    assert!(matches!(
        result.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    assert_eq!(operations.handle_requests.len(), 1);
    assert!(
        !begin_handle_requests(&mut graph, &mut operations, &mut cancel)
            .await
            .unwrap()
    );

    operations.reconciliation = None;
    assert!(
        begin_handle_requests(&mut graph, &mut operations, &mut cancel)
            .await
            .unwrap()
    );
    let deadline = graph.cleanup_timeout;
    let report = drive_reconciliation(
        &mut graph,
        &mut operations,
        &mut cancel,
        &mut commands,
        deadline,
        async { result.await.map_err(|_| GraphError::ControllerClosed)? },
    )
    .await
    .unwrap();
    assert_eq!(report.summary, OperationSummary::Completed);
    for (id, generation) in members {
        assert!(matches!(report.components[&id], StartOutcome::Started));
        let observed = graph.observed();
        assert_eq!(observed.components[&id].generation, generation);
        assert_eq!(
            observed.components[&id].lifecycle,
            ComponentLifecycle::Running
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn created_group_start_waits_for_the_committed_binding_reservation_current_thread() {
    created_group_start_waits_for_the_committed_binding_reservation().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn created_group_start_waits_for_the_committed_binding_reservation_multi_thread() {
    created_group_start_waits_for_the_committed_binding_reservation().await;
}

#[tokio::test]
async fn stale_completion_keeps_the_current_operation_and_controller_alive() {
    let (graph, mut operations, _, _) = fixture().await;
    let index = graph.ids[&id(1)];
    let generation = graph.components[index].generation();
    operations
        .complete(
            &graph,
            Completion {
                index,
                generation,
                epoch: OperationEpoch(99),
                operation: Operation::Start,
                result: Ok(Ok(())),
            },
        )
        .unwrap();
    let (abort, _) = AbortHandle::new_pair();
    operations.active.insert(
        index,
        Active {
            epoch: OperationEpoch(2),
            operation: Operation::Start,
            abort,
            withdrawn: Arc::default(),
            asked: watch::channel(None).0,
            settings: mpsc::unbounded_channel().0,
            given: None,
            reply: None,
        },
    );
    operations
        .complete(
            &graph,
            Completion {
                index,
                generation,
                epoch: OperationEpoch(1),
                operation: Operation::Start,
                result: Ok(Ok(())),
            },
        )
        .unwrap();
    assert_eq!(operations.active[&index].epoch, OperationEpoch(2));
}

#[tokio::test]
async fn reconciliation_rejects_changed_impact_without_changing_revision() {
    let (mut graph, mut operations, _, _) = fixture().await;
    let changes = vec![DesiredMutation::Restart(GraphSelection::Exact(vec![id(1)]))];
    let supplied = preview(&graph, changes.clone()).unwrap();
    assert!(supplied.rebind.is_empty());
    let edge = graph.snapshot.edges[0].definition.clone();
    update(&graph, |state| {
        state.relationships.get_mut(&edge).unwrap().binding = BindingState::Declared;
    });
    assert!(!preview(&graph, changes).unwrap().rebind.is_empty());
    let previous = graph.desired.borrow().clone();
    let (_cancel, mut cancel) = watch::channel(false);
    let (_sender, mut commands) = command_channel();
    let error = execute(
        &mut graph,
        &mut operations,
        &mut cancel,
        supplied,
        TopologyBindings::default(),
        &mut commands,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, GraphError::StalePreview { .. }));
    assert!(Arc::ptr_eq(&previous, &graph.desired.borrow()));
    assert!(operations.reconciliation.is_none());
}

#[tokio::test]
async fn all_declaration_paths_reject_invalid_streams() {
    let (graph, _, _, _) = fixture().await;
    let original = graph.desired.borrow().clone();
    for port in ["out", "undeclared"] {
        let (specification, _) = graph_source(id(5));
        let mut added = DesiredComponent::declaration(component_name("duplicate"), specification);
        added.streams.insert(
            crate::graph::PortId::try_new(port).unwrap(),
            crate::graph::StreamId::try_new("source/out").unwrap(),
        );
        assert!(preview(&graph, vec![DesiredMutation::PutComponent(added)]).is_err());
        assert!(Arc::ptr_eq(&original, &graph.desired.borrow()));
    }
}

async fn preflight_waits_for_retained_metadata_retirement() {
    let (mut graph, mut operations, _, prepared) = fixture().await;
    drop(prepared);
    let plan = preview(&graph, vec![]).unwrap();
    let (release, released) = tokio::sync::oneshot::channel();
    let identity = super::super::super::execution::GraphIdentity {
        graph: graph.snapshot.id.clone(),
        run_epoch: graph.observed().run_epoch,
        phase: FailurePhase::Removal,
    };
    let (abort, _registration) = AbortHandle::new_pair();
    let joined = graph
        .tasks
        .retirements
        .spawn(identity, abort, async move {
            released.await.map_err(|_| GraphError::ControllerClosed)?;
            Ok(())
        })
        .unwrap();
    operations.retirements.push(
        async move {
            RetirementCompletion {
                slot: None,
                result: joined.await.and_then(|result| result),
            }
        }
        .boxed(),
    );
    let (_cancel, mut cancel) = watch::channel(false);
    let (_sender, mut commands) = command_channel();
    let prepared = {
        let preparation = prepare_owned(
            &mut graph,
            &mut operations,
            &mut cancel,
            &mut commands,
            &plan,
            TopologyBindings::default(),
        );
        tokio::pin!(preparation);
        tokio::select! {
            _ = &mut preparation => panic!("preflight must join the retained retirement"),
            _ = tokio::time::sleep(std::time::Duration::from_millis(20)) => {}
        }
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), preparation)
            .await
            .unwrap()
            .unwrap()
    };
    assert!(graph.tasks.retirements.is_empty());
    assert!(graph.tasks.preparations.is_empty());
    drop(prepared);
    drop(operations);
    graph.shutdown().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn preflight_waits_for_retained_metadata_retirement_current_thread() {
    preflight_waits_for_retained_metadata_retirement().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preflight_waits_for_retained_metadata_retirement_multi_thread() {
    preflight_waits_for_retained_metadata_retirement().await;
}

/// What a graph gets to add the two components of [`startup_binding_batch`].
struct StartupBinding {
    definition: DesiredTopology,
    bindings: TopologyBindings,
}

/// A source and a reaction that reads it, which do not start by themselves. Without the
/// source, the connection of the reaction waits for it.
fn startup_binding_batch(scripts: &Scripts, with_source: bool) -> StartupBinding {
    let edge = graph_edge(&id(1), &id(2));
    let (specification, reaction) = graph_reaction(id(2));
    let mut component_types = vec![reaction.clone()];
    let mut builder = Graph::builder(scripts.instance().as_str())
        .component(component_name("reaction"), specification, reaction)
        .lifecycle_policy(id(2), LifecyclePolicy { auto_start: false });
    if with_source {
        let (specification, source) = graph_source(id(1));
        component_types.push(source.clone());
        builder = builder
            .component(component_name("source"), specification, source)
            .lifecycle_policy(id(1), LifecyclePolicy { auto_start: false })
            .bind_stream(
                edge.from.clone(),
                crate::graph::StreamId::try_new("source/out").unwrap(),
            )
            .connect(edge.clone());
    }
    let graph = builder.build().unwrap();
    let mut definition = graph.snapshot().select(GraphSelection::All).unwrap();
    if !with_source {
        definition.boundary_relationships.push(DesiredRelationship {
            definition: edge,
            policy: Default::default(),
        });
    }
    let mut bindings = TopologyBindings {
        deferred_management_validation: true,
        defer_activation: true,
        ..Default::default()
    };
    for component_type in component_types {
        bindings.component_types.insert(component_type).unwrap();
    }
    StartupBinding {
        definition,
        bindings,
    }
}

async fn start_members_joins_committed_construction_and_binding() {
    let scripts = Scripts::new();
    let source = scripts.script("source");
    let initializer = source.hold(Hook::Initialize);
    let mut batch = startup_binding_batch(&scripts, true);
    // The members of a start are to run: the start of the instance has said so.
    for node in &mut batch.definition.components {
        node.lifecycle.auto_start = node.descriptor.id() == &id(2);
    }
    let edge = batch.definition.relationships[0].definition.clone();
    let mut graph = Graph::builder(scripts.instance().as_str()).build().unwrap();
    let run = graph.run().unwrap();
    let control = run.control();
    let scenario = async {
        control.deployment_report().await.unwrap();
        let preview = control
            .preview(
                control.desired_snapshot().revision,
                vec![DesiredMutation::SetTopology(batch.definition)],
            )
            .await
            .unwrap();
        control
            .reconcile(preview, batch.bindings)
            .await
            .unwrap()
            .ensure_committed()
            .unwrap();
        initializer.entered().await.unwrap();
        let mut observations = control.subscribe_observed();
        // The reaction is created after its source (7.7): it waits for it.
        observations
            .wait_for(|observed| {
                let reaction = &observed.components[&id(2)];
                reaction.realization == RealizationState::Pending
                    && reaction
                        .waiting_for
                        .contains(&crate::graph::DependencyWait::Component { id: id(1) })
            })
            .await
            .unwrap();
        let generation = control.component_handle_by_id(&id(2)).unwrap().generation();
        let start = control.start_members(BTreeMap::from([(id(2), generation)]));
        tokio::pin!(start);
        let mut premature = match futures::poll!(&mut start) {
            std::task::Poll::Ready(result) => Some(result),
            std::task::Poll::Pending => None,
        };
        if premature.is_none() {
            // A later read-only command fences admission without releasing the initializer.
            tokio::select! {
                biased;
                result = &mut start => premature = Some(result),
                result = control.preview(control.desired_snapshot().revision, Vec::new()) => {
                    result.unwrap();
                }
            }
            if premature.is_none() {
                if let std::task::Poll::Ready(result) = futures::poll!(&mut start) {
                    premature = Some(result);
                }
            }
        }
        initializer.release();
        let replied_before_binding = premature.is_some();
        let report = match premature {
            Some(result) => result,
            None => start.await,
        };
        observations
            .wait_for(|observed| {
                !matches!(
                    observed.components[&id(1)].realization,
                    RealizationState::Pending | RealizationState::Creating
                )
            })
            .await
            .unwrap();
        let publication = control.registry_snapshot();
        control.cancel();
        (replied_before_binding, report, publication)
    };
    let (result, (premature, report, publication)) =
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            tokio::join!(run, scenario)
        })
        .await
        .expect("startup must settle after releasing the committed initializer");
    assert!(matches!(result, Err(GraphError::Cancelled)));
    assert_eq!(source.count(Hook::Initialize), 1);
    assert_eq!(source.count(Hook::Dispose), 1);
    assert!(
        !premature,
        "start replied before its declared input could bind: {report:?}"
    );
    assert_eq!(report.unwrap().summary, OperationSummary::Completed);
    assert_eq!(
        publication.observed.relationships[&edge].binding,
        BindingState::Bound
    );
    assert_eq!(
        publication.observed.components[&id(2)].realization,
        RealizationState::Created
    );
    assert!(publication.observed.components[&id(2)].started);
}

#[tokio::test(flavor = "current_thread")]
async fn start_members_joins_committed_construction_and_binding_current_thread() {
    start_members_joins_committed_construction_and_binding().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_members_joins_committed_construction_and_binding_multi_thread() {
    start_members_joins_committed_construction_and_binding().await;
}

async fn start_members_preserves_missing_declaration_waits() {
    let scripts = Scripts::new();
    let batch = startup_binding_batch(&scripts, false);
    let mut graph = Graph::builder(scripts.instance().as_str()).build().unwrap();
    let run = graph.run().unwrap();
    let control = run.control();
    let scenario = async {
        control.deployment_report().await.unwrap();
        let preview = control
            .preview(
                control.desired_snapshot().revision,
                vec![DesiredMutation::SetTopology(batch.definition)],
            )
            .await
            .unwrap();
        control
            .reconcile(preview, batch.bindings)
            .await
            .unwrap()
            .ensure_committed()
            .unwrap();
        let generation = control.component_handle_by_id(&id(2)).unwrap().generation();
        let report = control
            .start_members(BTreeMap::from([(id(2), generation)]))
            .await;
        let publication = control.registry_snapshot();
        control.cancel();
        (report, publication)
    };
    let (result, (report, publication)) =
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            tokio::join!(run, scenario)
        })
        .await
        .expect("a missing declaration must remain an observable wait, not hang startup");
    assert!(matches!(result, Err(GraphError::Cancelled)));
    let report = report.unwrap();
    assert_eq!(report.summary, OperationSummary::CompletedWithFailures);
    assert!(matches!(
        report.components[&id(2)],
        StartOutcome::NotCreated
    ));
    let reaction = &publication.observed.components[&id(2)];
    assert_eq!(reaction.realization, RealizationState::Blocked);
    assert_eq!(reaction.lifecycle, ComponentLifecycle::Stopped);
    assert!(!reaction.started);
    assert!(reaction.failure.is_none());
    assert!(reaction
        .waiting_for
        .contains(&crate::graph::DependencyWait::Component { id: id(1) }));
    assert!(reaction
        .waiting_for
        .contains(&crate::graph::DependencyWait::Connection {
            endpoint: Endpoint::new(id(2), crate::graph::PortId::try_new("in").unwrap()),
        }));
    assert!(!publication.observed.components.contains_key(&id(1)));
}

#[tokio::test(flavor = "current_thread")]
async fn start_members_preserves_missing_declaration_waits_current_thread() {
    start_members_preserves_missing_declaration_waits().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_members_preserves_missing_declaration_waits_multi_thread() {
    start_members_preserves_missing_declaration_waits().await;
}

fn completed_stops(script: &Script) -> usize {
    let calls = script.calls().into_iter();
    calls
        .filter(|call| call.hook == Hook::Stop && call.succeeded)
        .count()
}

/// Whether the last `run` of the source has ended: then it can send nothing.
async fn run_is_joined(source: &Script) -> bool {
    let outputs = source.outputs().await.expect("the source ran");
    matches!(
        outputs.push("out", Changes::new()).await,
        Err(PushError::NotRunning)
    )
}

async fn stop_members_joins_real_reconciliation(precommit: bool) {
    let scripts = Scripts::new();
    let [target, sibling, _] = ["target", "sibling", "unrelated"].map(|name| scripts.script(name));
    let members = [(3, "target"), (4, "sibling"), (5, "unrelated")];
    let mut graph = sources(&scripts, &members).build().unwrap();
    let run = graph.run().unwrap();
    let control = run.control();
    let scenario = async {
        control.deployment_report().await.unwrap();
        let members: BTreeMap<_, _> = [3, 4, 5]
            .into_iter()
            .map(|number| {
                let handle = control.component_handle_by_id(&id(number)).unwrap();
                (id(number), handle.generation())
            })
            .collect();
        assert_eq!(
            control
                .start_members(members.clone())
                .await
                .unwrap()
                .summary,
            OperationSummary::Completed
        );
        let target_handle = control.component_handle_by_id(&id(3)).unwrap();
        let unrelated_handle = control.component_handle_by_id(&id(5)).unwrap();
        target_handle.wait_started().await.unwrap();
        unrelated_handle.wait_started().await.unwrap();
        let initial_revision = control.desired_snapshot().revision;
        target.wait_count(Hook::Run, 1).await.unwrap();
        let (mut held_stop, mut held_start) = (None, None);
        let restart = if precommit {
            held_stop = Some(target.hold(Hook::Stop));
            vec![id(3)]
        } else {
            held_start = Some(sibling.hold(Hook::Start));
            vec![id(3), id(4)]
        };
        let preview = control
            .preview(
                initial_revision,
                vec![DesiredMutation::Restart(GraphSelection::Exact(restart))],
            )
            .await
            .unwrap();
        let reconciliation = control.reconcile(preview, TopologyBindings::default());
        tokio::pin!(reconciliation);
        if let Some(held_stop) = &held_stop {
            tokio::select! {
                result = &mut reconciliation => panic!("reconciliation bypassed held stop: {result:?}"),
                entered = held_stop.entered() => entered.unwrap(),
            }
        } else if let Some(held_start) = &held_start {
            tokio::select! {
                result = &mut reconciliation => panic!("reconciliation bypassed held activation: {result:?}"),
                entered = held_start.entered() => entered.unwrap(),
            }
            let mut registry = control.subscribe_registry();
            loop {
                let running = registry
                    .borrow_and_update()
                    .observed
                    .components
                    .get(&id(3))
                    .is_some_and(|observed| {
                        observed.generation == target_handle.generation()
                            && observed.lifecycle == ComponentLifecycle::Running
                    });
                if running {
                    break;
                }
                registry.changed().await.unwrap();
            }
            held_stop = Some(target.hold(Hook::Stop));
        }
        let held_stop = held_stop.expect("a held stop");
        let held_revision = control.desired_snapshot().revision;
        let held_target = target_handle.observed().unwrap();
        let completed_before_stop = completed_stops(&target);

        let queued_start = control.start_members(BTreeMap::from([(id(3), members[&id(3)])]));
        tokio::pin!(queued_start);
        let mut early_start = match futures::poll!(&mut queued_start) {
            std::task::Poll::Ready(result) => Some(result),
            std::task::Poll::Pending => None,
        };
        if early_start.is_none() {
            tokio::select! {
                biased;
                result = &mut queued_start => early_start = Some(result),
                result = control.preview(held_revision, Vec::new()) => { result.unwrap(); }
            }
        }

        let stop = control.stop_members(BTreeMap::from([(id(3), members[&id(3)])]));
        tokio::pin!(stop);
        let mut early_stop = match futures::poll!(&mut stop) {
            std::task::Poll::Ready(result) => Some(result),
            std::task::Poll::Pending => None,
        };
        if early_stop.is_none() {
            tokio::select! {
                biased;
                result = &mut stop => early_stop = Some(result),
                result = control.preview(held_revision, Vec::new()) => { result.unwrap(); }
            }
        }
        if early_start.is_none() {
            if let std::task::Poll::Ready(result) = futures::poll!(&mut queued_start) {
                early_start = Some(result);
            }
        }
        let unrelated_stop = control
            .stop_members(BTreeMap::from([(id(5), members[&id(5)])]))
            .await
            .unwrap();
        // A stop of members is the stop of the instance, and it starts nothing until its start.
        control.instance_starts().await.unwrap();
        let unrelated_start = control
            .start_members(BTreeMap::from([(id(5), members[&id(5)])]))
            .await
            .unwrap();
        unrelated_handle.wait_started().await.unwrap();
        if early_stop.is_none() {
            if let std::task::Poll::Ready(result) = futures::poll!(&mut stop) {
                early_stop = Some(result);
            }
        }
        if early_start.is_none() {
            if let std::task::Poll::Ready(result) = futures::poll!(&mut queued_start) {
                early_start = Some(result);
            }
        }
        let stop_was_early = early_stop.is_some();
        let start_superseded_while_reserved = early_start.as_ref().is_some_and(|result| {
            matches!(result, Err(GraphError::StartSuperseded { component }) if component == &id(3))
        });
        let completed_while_reserved = completed_stops(&target);

        match &held_start {
            None => held_stop.release(),
            Some(held_start) => held_start.release(),
        }
        let reconciled = reconciliation.await.unwrap();
        let mut completed_before_callback_release = None;
        if !precommit && !stop_was_early {
            tokio::select! {
                result = &mut stop => completed_before_callback_release = Some(result),
                entered = held_stop.entered() => entered.unwrap(),
            }
            if completed_before_callback_release.is_none() {
                tokio::select! {
                    biased;
                    result = &mut stop => completed_before_callback_release = Some(result),
                    result = control.preview(control.desired_snapshot().revision, Vec::new()) => {
                        result.unwrap();
                    }
                }
            }
        }
        let stop_completed_before_cleanup = completed_before_callback_release.is_some();
        target.clear(Hook::Stop);
        held_stop.release();
        let stopped = match early_stop.or(completed_before_callback_release) {
            Some(result) => result,
            None => stop.await,
        };
        let restarted = match early_start {
            Some(result) => result,
            None => queued_start.await,
        };
        let final_target = target_handle.observed().unwrap();
        let starts_before_cancel = target.count(Hook::Start);
        let runs_before_cancel = target.count(Hook::Run);
        let joined_before_cancel = run_is_joined(&target).await;
        let completed_after_stop = completed_stops(&target);
        control.cancel();
        (
            initial_revision,
            held_revision,
            held_target,
            completed_before_stop,
            completed_while_reserved,
            stop_was_early,
            start_superseded_while_reserved,
            unrelated_stop,
            unrelated_start,
            reconciled,
            stop_completed_before_cleanup,
            stopped,
            restarted,
            final_target,
            starts_before_cancel,
            runs_before_cancel,
            joined_before_cancel,
            completed_after_stop,
        )
    };
    let (run_result, evidence) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(run, scenario)
    })
    .await
    .expect("held reconciliation must finish after explicit callback releases");
    let (
        initial_revision,
        held_revision,
        held_target,
        completed_before_stop,
        completed_while_reserved,
        stop_was_early,
        start_superseded_while_reserved,
        unrelated_stop,
        unrelated_start,
        reconciled,
        stop_completed_before_cleanup,
        stopped,
        restarted,
        final_target,
        starts_before_cancel,
        runs_before_cancel,
        joined_before_cancel,
        completed_after_stop,
    ) = evidence;
    eprintln!(
        "E02 stop reservation evidence AFTER callback releases and joined graph shutdown: \
         precommit={precommit}; run_result={run_result:#?}; \
         initial_revision={initial_revision:?}; held_revision={held_revision:?}; \
         held_target={held_target:#?}; final_target={final_target:#?}; \
         completed_before_stop={completed_before_stop}; \
         completed_while_reserved={completed_while_reserved}; \
         completed_after_stop={completed_after_stop}; \
         stop_was_early={stop_was_early}; \
         start_superseded_while_reserved={start_superseded_while_reserved}; \
         stop_completed_before_cleanup={stop_completed_before_cleanup}; \
         starts_before_cancel={starts_before_cancel}; \
         runs_before_cancel={runs_before_cancel}; joined_before_cancel={joined_before_cancel}; \
         unrelated_stop={unrelated_stop:#?}; unrelated_start={unrelated_start:#?}; \
         reconciliation_report={reconciled:#?}; \
         explicit_stop_result={stopped:#?}; superseded_start_result={restarted:#?}"
    );
    assert!(matches!(run_result, Err(GraphError::Cancelled)));
    if precommit {
        assert_eq!(held_revision, initial_revision);
        assert_eq!(completed_before_stop, 0);
    } else {
        assert!(held_revision > initial_revision);
        assert_eq!(
            held_target.lifecycle,
            ComponentLifecycle::Running,
            "target must be running within the committed reservation"
        );
        assert_eq!(completed_before_stop, 1);
    }
    assert_eq!(completed_while_reserved, completed_before_stop);
    assert!(
        !stop_was_early,
        "a current-generation stop must join the real reserved owner, not return Busy or success: {stopped:?}"
    );
    assert!(
        start_superseded_while_reserved,
        "stop admission must supersede the older queued start before the reservation releases: {restarted:?}"
    );
    assert_eq!(unrelated_stop.summary, OperationSummary::Completed);
    assert_eq!(unrelated_start.summary, OperationSummary::Completed);
    assert!(reconciled.committed);
    if precommit {
        assert!(reconciled.creation.is_empty(), "{reconciled:#?}");
        assert!(reconciled.removed.is_empty(), "{reconciled:#?}");
        assert!(reconciled.failures.is_empty(), "{reconciled:#?}");
        let startup = reconciled
            .startup
            .as_ref()
            .expect("the reserved target activation must retain its startup report");
        assert_eq!(startup.revision, reconciled.revision);
        assert_eq!(startup.components.len(), 1, "{startup:#?}");
        match (
            reconciled.summary,
            startup.summary,
            startup.components.get(&id(3)),
        ) {
            (
                OperationSummary::CompletedWithFailures,
                OperationSummary::CompletedWithFailures,
                Some(StartOutcome::StartFailed(failure)),
            ) => {
                assert_eq!(failure.phase, FailurePhase::Activation);
                assert_eq!(failure.disposition, FailureDisposition::Retryable);
                assert!(matches!(failure.cause.as_ref(), GraphError::Cancelled));
            }
            (
                OperationSummary::Completed,
                OperationSummary::Completed,
                Some(StartOutcome::Started),
            ) => {
                assert_eq!(
                    (starts_before_cancel, completed_after_stop),
                    (2, 2),
                    "a completed activation must have its matching awaited stop"
                );
                assert!(
                    final_target.started,
                    "a completed activation must retain its successful-start history"
                );
            }
            _ => panic!("unexpected reserved target activation: {reconciled:#?}"),
        }
    } else {
        assert_eq!(reconciled.summary, OperationSummary::Completed);
    }
    assert!(
        !stop_completed_before_cleanup,
        "stop replied before its actual stop callback completed"
    );
    assert_eq!(stopped.unwrap().summary, OperationSummary::Completed);
    assert!(matches!(
        restarted,
        Err(GraphError::StartSuperseded { component }) if component == id(3)
    ));
    assert_eq!(final_target.lifecycle, ComponentLifecycle::Stopped);
    if !precommit {
        assert!(
            final_target.started,
            "stopping retains the successful-start history of the committed target"
        );
    }
    assert_eq!(
        final_target.generation, held_target.generation,
        "a restart and its queued stop must keep the same actual generation"
    );
    assert!(joined_before_cancel, "processing ownership must be joined");
    if precommit {
        assert!(
            matches!(
                (starts_before_cancel, completed_after_stop),
                (1, 1) | (2, 2)
            ),
            "stop must join exactly the starts that entered: \
             starts={starts_before_cancel}; completed_stops={completed_after_stop}"
        );
        assert_eq!(
            runs_before_cancel, 1,
            "the superseded activation must not launch a second processing owner"
        );
    } else {
        assert_eq!(
            starts_before_cancel, 2,
            "the superseded queued start must not reactivate"
        );
        assert_eq!(
            completed_after_stop, 2,
            "restart cleanup and explicit stop must both complete"
        );
    }
}

#[tokio::test]
async fn stop_members_joins_precommit_reconciliation_current_thread() {
    stop_members_joins_real_reconciliation(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_members_joins_precommit_reconciliation_multi_thread() {
    stop_members_joins_real_reconciliation(true).await;
}

#[tokio::test]
async fn stop_members_joins_committed_activation_reconciliation_current_thread() {
    stop_members_joins_real_reconciliation(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_members_joins_committed_activation_reconciliation_multi_thread() {
    stop_members_joins_real_reconciliation(false).await;
}

async fn fixture() -> (Graph, Operations, ReconciliationPreview, Prepared) {
    let scripts = Scripts::new();
    let edge = graph_edge(&id(1), &id(2));
    let (source, source_type) = graph_source(id(1));
    let (reaction, reaction_type) = graph_reaction(id(2));
    let mut graph = Graph::builder(scripts.instance().as_str())
        .component(component_name("source"), source, source_type)
        .component(component_name("reaction"), reaction, reaction_type)
        .bind_stream(
            edge.from.clone(),
            crate::graph::StreamId::try_new("source/out").unwrap(),
        )
        .connect(edge.clone())
        .build()
        .unwrap();
    let (_cancel, mut cancel) = watch::channel(false);
    let mut operations = Operations::default();
    deploy(&mut graph, &mut cancel, &mut operations)
        .await
        .unwrap();
    let desired = graph
        .snapshot
        .select(GraphSelection::All)
        .unwrap()
        .components
        .into_iter()
        .find(|node| node.descriptor.id() == &id(2))
        .unwrap();
    let plan = preview(
        &graph,
        vec![
            DesiredMutation::ReplaceComponent(desired),
            DesiredMutation::Bind(DesiredRelationship {
                definition: edge,
                policy: Default::default(),
            }),
        ],
    )
    .unwrap();
    let prepared = prepare(
        &PreparationSnapshot::capture(&graph),
        &plan,
        TopologyBindings::default(),
    )
    .unwrap();
    (graph, operations, plan, prepared)
}

#[tokio::test]
async fn commit_publishes_one_coherent_revision_and_takes_the_replaced_object_out() {
    let (mut graph, mut operations, mut plan, mut prepared) = fixture().await;
    // As it is for an object that cannot be built beside the old one.
    plan.replace = std::mem::take(&mut plan.beside);
    let old_slot = graph.components[graph.ids[&id(2)]].clone();
    // A reconciliation stops and disposes a replaced component before it
    // commits: the component is published as Disposing.
    crate::graph::engine::controller::publish_state(
        &graph,
        &id(2),
        crate::graph::LifecycleState::Disposing,
    );
    assert_eq!(plan.replace, BTreeSet::from([id(2)]));
    let before = old_slot.generation();
    let previous = graph.inspector.snapshot();
    commit_desired(&mut graph, &mut operations, &plan, &mut prepared).unwrap();
    let next = graph.inspector.snapshot();
    assert_eq!(next.sequence, previous.sequence + 1);
    assert_eq!(next.desired.revision, next.observed.revision);
    assert_eq!(next.desired.revision, plan.desired.revision);
    assert!(next.observed.components[&id(2)].generation > before);
    // The next object is built in the same slot.
    let slot = &graph.components[graph.ids[&id(2)]];
    assert!(Arc::ptr_eq(slot, &old_slot));
    assert_eq!(
        slot.generation(),
        next.observed.components[&id(2)].generation
    );
    assert!(!slot.is_constructed());
}

#[tokio::test]
async fn draining_stop_keeps_suspended_start_members_in_their_original_report() {
    let (graph, mut operations, _, _) = fixture().await;
    let source = graph.ids[&id(1)];
    let reaction = graph.ids[&id(2)];
    // The reaction processes: it is published as running.
    crate::graph::engine::controller::publish_state(
        &graph,
        &id(2),
        crate::graph::LifecycleState::Running,
    );
    operations
        .launch(&graph, reaction, Operation::Process)
        .unwrap();
    let (reply, mut started) = oneshot::channel();
    operations.begin_start(
        &graph,
        BTreeSet::from([source]),
        Some(reply),
        StartedBy::Person,
    );
    let (reply, _stopped) = oneshot::channel();
    operations.begin_drain(
        &graph,
        BTreeSet::from([source, reaction]),
        DrainReply::Stop(reply),
    );
    operations.advance_drains(&graph).unwrap();
    operations.advance_start(&graph).unwrap();
    assert!(matches!(
        started.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    assert_eq!(operations.starting[0].pending, BTreeSet::from([source]));
    assert!(!operations.active.contains_key(&source));
    while !operations.draining.is_empty() {
        let completion = operations.futures.next().await.unwrap();
        operations.complete(&graph, completion).unwrap();
        operations.advance_drains(&graph).unwrap();
    }
    operations.advance_start(&graph).unwrap();
    let report = started.await.unwrap().unwrap();
    assert!(matches!(
        report.components[&id(1)],
        StartOutcome::NotRequested
    ));
    assert!(!graph.observed().components[&id(1)].started);
}

#[tokio::test]
async fn resume_collects_all_failures_and_still_restarts_later_members() {
    for failed_ids in [vec![id(2)], vec![id(2), id(1)]] {
        let (graph, mut operations, _, _) = fixture().await;
        let selected = BTreeSet::from([id(2), id(1)]);
        for id in &selected {
            operations.paused.insert(graph.ids[id]);
        }
        for id in graph.observed().components.keys() {
            crate::graph::engine::controller::publish_state(
                &graph,
                id,
                crate::graph::LifecycleState::Quiesced,
            );
        }
        update(&graph, |state| {
            for id in &failed_ids {
                state
                    .components
                    .get_mut(id)
                    .expect("observed component")
                    .operation = OperationEpoch(u64::MAX);
            }
        });
        let error = resume(&graph, &mut operations, &selected).unwrap_err();
        let GraphError::Cleanup {
            primary: None,
            errors,
        } = error
        else {
            panic!("expected aggregate resume errors");
        };
        assert_eq!(errors.len(), failed_ids.len());
        let failures = errors
            .iter()
            .map(|error| {
                let GraphError::Component {
                    component,
                    operation: "resume processing",
                    ..
                } = error.underlying()
                else {
                    panic!("resume failure lost its component identity: {error}");
                };
                component.clone()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            failures.into_iter().collect::<BTreeSet<_>>(),
            failed_ids.iter().cloned().collect()
        );
        let observed = graph.observed();
        for id in selected {
            let index = graph.ids[&id];
            let node = &observed.components[&id];
            if failed_ids.contains(&id) {
                assert_eq!(node.lifecycle, ComponentLifecycle::Quiesced);
                assert_eq!(node.health, ComponentHealth::Unavailable);
                assert!(operations.paused.contains(&index));
                assert!(!operations.active.contains_key(&index));
            } else {
                assert_eq!(node.lifecycle, ComponentLifecycle::Starting);
                assert!(!operations.paused.contains(&index));
                assert!(operations.active.contains_key(&index));
            }
        }
    }
}

async fn reconciliation_wires_retained_inflight_constructor() {
    let scripts = Scripts::new();
    let script = scripts.script("source");
    let initializer = script.hold(Hook::Initialize);
    let mut batch = startup_binding_batch(&scripts, true);
    let desired = batch.definition.clone();
    let edge = desired.relationships[0].definition.clone();
    batch.definition.relationships.clear();
    let initial = batch.definition;
    let mut graph = Graph::builder(scripts.instance().as_str()).build().unwrap();
    let previous = graph.snapshot.select(GraphSelection::All).unwrap();
    let run = graph.run().unwrap();
    let control = run.control();
    let (run_result, result) = tokio::join!(run, async {
        let result = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            control.deployment_report().await?;
            control
                .reconcile_components(
                    previous,
                    initial.clone(),
                    batch.bindings,
                    None,
                    BTreeSet::new(),
                    BTreeMap::new(),
                )
                .await?
                .ensure_committed()?;
            initializer.entered().await.unwrap();
            let source = control.component_handle_by_id(&id(1))?;
            let reaction = control.component_handle_by_id(&id(2))?;
            let mut wiring = Box::pin(control.reconcile_components(
                initial,
                desired,
                TopologyBindings {
                    deferred_management_validation: true,
                    defer_activation: true,
                    ..Default::default()
                },
                None,
                BTreeSet::new(),
                BTreeMap::new(),
            ));
            let premature = match futures::poll!(wiring.as_mut()) {
                std::task::Poll::Ready(result) => Some(result),
                std::task::Poll::Pending => None,
            };
            let mut observed = control.subscribe_observed();
            let premature = match premature {
                Some(result) => Some(result),
                None => tokio::select! {
                    result = &mut wiring => Some(result),
                    declared = observed.wait_for(|state| state.relationships.contains_key(&edge)) => {
                        declared?;
                        None
                    }
                },
            };
            if premature.as_ref().is_some_and(|result| {
                result
                    .as_ref()
                    .is_ok_and(|report| report.committed && report.failures.is_empty())
            }) {
                observed
                    .wait_for(|state| state.relationships.contains_key(&edge))
                    .await?;
            }
            // The wiring makes the last revision, and the controller answers while the
            // construction is held.
            control
                .preview(control.desired_snapshot().revision, vec![])
                .await?;
            let source_before = source.observed()?;
            let reaction_before = reaction.observed()?;
            let held_binding = control.observed().relationships.get(&edge).cloned();
            initializer.release();
            let report = match premature {
                Some(result) => result?,
                None => wiring.await?,
            };
            if report.committed && report.failures.is_empty() {
                let mut observed = control.subscribe_observed();
                observed
                    .wait_for(|state| {
                        state.components.values().any(|node| node.failure.is_some())
                            || state.relationships.get(&edge).is_some_and(|relationship| {
                                relationship.failure.is_some()
                                    || relationship.binding == BindingState::Bound
                                        && [&id(1), &id(2)].iter().all(|id| {
                                            state.components.get(*id).is_some_and(|node| {
                                                node.realization == RealizationState::Created
                                            })
                                        })
                            })
                    })
                    .await?;
            }
            let source_after = source.observed()?;
            let reaction_after = reaction.observed()?;
            let binding = control.observed().relationships.get(&edge).cloned();
            let early_disposals = script.count(Hook::Dispose);
            Ok::<_, anyhow::Error>((
                source_before,
                reaction_before,
                report,
                source_after,
                reaction_after,
                held_binding,
                binding,
                early_disposals,
            ))
        })
        .await;
        initializer.release();
        control.cancel();
        result
    });
    let (
        source_before,
        reaction_before,
        report,
        source_after,
        reaction_after,
        held_binding,
        binding,
        early_disposals,
    ) = result
        .expect("retained construction wiring exceeded the existing three-second budget")
        .expect("managed initial wiring witness failed");
    assert!(matches!(run_result, Err(GraphError::Cancelled)));
    assert!(
        report.committed && report.failures.is_empty(),
        "initial managed wiring rejected its retained Creating owner: {report:?}"
    );
    assert!(report.removed.is_empty());
    assert!(report.creation.is_empty());
    assert_eq!(source_before.realization, RealizationState::Creating);
    assert_eq!(source_before.generation, source_after.generation);
    assert_eq!(reaction_before.generation, reaction_after.generation);
    assert_eq!(source_after.realization, RealizationState::Created);
    assert_eq!(reaction_after.realization, RealizationState::Created);
    assert!(source_after.failure.is_none());
    assert!(reaction_after.failure.is_none());
    assert!(!source_after.started);
    assert!(!reaction_after.started);
    let held_binding = held_binding.expect("initial wiring waited for retained initialization");
    // A connection does not wait for the build of its ends.
    assert_eq!(held_binding.binding, BindingState::Bound);
    assert!(held_binding.failure.is_none());
    let binding = binding.expect("managed wiring did not retain the actual relationship");
    assert_eq!(binding.binding, BindingState::Bound);
    assert!(binding.failure.is_none());
    assert_eq!(early_disposals, 0);
    assert_eq!(script.count(Hook::Initialize), 1);
    assert_eq!(script.count(Hook::Dispose), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn reconciliation_wires_retained_inflight_constructor_current_thread() {
    reconciliation_wires_retained_inflight_constructor().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconciliation_wires_retained_inflight_constructor_multi_thread() {
    reconciliation_wires_retained_inflight_constructor().await;
}
