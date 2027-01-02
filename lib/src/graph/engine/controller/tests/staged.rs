// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The staged object of a component (`controller/staged.rs`), on `orders` -> `big-orders` ->
//! `email`: each test drives the controller itself, as a change will.

use std::{
    future::Future,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::contract::{Change, ComponentObject, Loss, Node, Ports};
use drasi_core::{
    graph::{BundleCleanup, IndexBundle, StateStore, StorageOwner, StoreInventory},
    interface::{IndexError, StorageDurability},
};
use drasi_scripted_components::{Call, Hook, Script, ScriptedModel, Scripts, With};

use super::super::{reconcile, *};
use crate::{
    graph::{
        component_type::{Given, PlannedChange, ToBuild, TypeDescription, TypeDescriptor},
        engine::ComponentUpdateExecution,
        *,
    },
    management::UpdatePlan,
    test_fixtures::{
        component_id as id, rocks_provider,
        scripted::{failure as fails, graph_component, graph_edge, graph_reaction, graph_source},
    },
};

const ORDERS: u128 = 1;
const BIG_ORDERS: u128 = 2;
const EMAIL: u128 = 3;
const LIMIT: Duration = Duration::from_secs(20);

fn big_order(name: &str) -> Change {
    Change::insert(Node::new("Order", name))
}

/// The graph, with the controller in the hands of the test.
struct Controlled {
    scripts: Scripts,
    graph: Graph,
    operations: Operations,
    cancel: watch::Receiver<bool>,
    commands: CommandReceiver,
    /// Without them the controller ends.
    _host: (watch::Sender<bool>, CommandSender),
}

impl Controlled {
    /// The three components run. `store` is the store of `big-orders`.
    async fn running(store: Option<Arc<dyn StateStore>>) -> Self {
        let scripts = Scripts::new();
        let name = |name: &str| ComponentName::try_new(name).unwrap();
        let stream = |name: &str| StreamId::try_new(name).unwrap();
        let first = graph_edge(&id(ORDERS), &id(BIG_ORDERS));
        let second = graph_edge(&id(BIG_ORDERS), &id(EMAIL));
        let (orders, source) = graph_source(id(ORDERS));
        let (mut big_orders, model) = graph_component::<ScriptedModel>(
            id(BIG_ORDERS),
            serde_json::json!({ "needs": ["indexStore"], "keptSetting": "old" }),
        );
        big_orders.descriptor = big_orders
            .descriptor
            .with_flow(drasi_contracts::FlowSettings {
                starts_from: drasi_contracts::StartsFrom::Nothing,
                ..Default::default()
            });
        let (email, reaction) = graph_reaction(id(EMAIL));
        let mut builder = Graph::builder(scripts.instance().as_str());
        if let Some(store) = store {
            let state = ResourceId::try_new("state-store/disk").unwrap();
            big_orders.dependencies = BTreeMap::from([("state".into(), vec![state.clone()])]);
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: state.clone(),
                    purpose: ResourcePurpose::StateStore,
                    ownership: ResourceOwnership::Borrowed,
                    binding: "disk".into(),
                })
                .unwrap()
                .provide_resource(
                    state,
                    QueryStateStoreResource::handle(ResourcePurpose::StateStore, store),
                )
                .unwrap();
        }
        let mut graph = builder
            .component(name("orders"), orders, source)
            .component(name("big-orders"), big_orders, model)
            .component(name("email"), email, reaction)
            .bind_stream(first.from.clone(), stream("orders/out"))
            .bind_stream(second.from.clone(), stream("big-orders/out"))
            .connect(first)
            .connect(second)
            .build()
            .unwrap();
        let (cancels, mut cancel) = watch::channel(false);
        let (sender, commands) = command_channel();
        let mut operations = Operations::default();
        deploy(&mut graph, &mut cancel, &mut operations)
            .await
            .unwrap();
        let (reply, started) = oneshot::channel();
        let all = graph.ids.values().copied().collect();
        operations.begin_start(&graph, all, Some(reply), StartedBy::Person);
        let mut it = Self {
            scripts,
            graph,
            operations,
            cancel,
            commands,
            _host: (cancels, sender),
        };
        let report = it.drive(started).await.unwrap().unwrap();
        assert_eq!(report.summary, OperationSummary::Completed);
        it.order_reaches_email("first").await;
        it
    }

    fn script(&self, name: &str) -> Script {
        self.scripts.script(name)
    }

    fn big_orders(&self) -> usize {
        self.graph.ids[&id(BIG_ORDERS)]
    }

    fn slot(&self) -> &Arc<InstanceSlot> {
        &self.graph.components[self.big_orders()]
    }

    /// Does the work of the controller until `until` is ready.
    async fn drive<T>(&mut self, until: impl Future<Output = T>) -> T {
        let changes = self.graph.metadata_changes.clone();
        let (graph, operations) = (&self.graph, &mut self.operations);
        let work = async {
            tokio::pin!(until);
            loop {
                operations.advance_additions(graph).unwrap();
                operations.advance_switches(graph).unwrap();
                operations.advance_drains(graph).unwrap();
                operations.advance_start(graph).unwrap();
                operations.advance_stop(graph).unwrap();
                tokio::select! {
                    ended = &mut until => return ended,
                    Some(completion) = operations.futures.next() => {
                        operations.complete(graph, completion).unwrap();
                    }
                    () = changes.notified() => publish_changes(graph),
                }
            }
        };
        let done = tokio::time::timeout(LIMIT, work).await;
        done.expect("the controller comes to it")
    }

    /// An update of `big-orders` that loses the object.
    fn update(&self, operation: &str) -> ComponentUpdateExecution {
        let current = &self.graph.snapshot.specifications[&id(BIG_ORDERS)];
        let mut proposed = current.clone();
        let setting = ConfigurationValue::Literal(operation.into());
        let settings = &mut proposed.configuration;
        settings.insert("keptSetting".into(), setting);
        ComponentUpdateExecution {
            operation_id: operation.into(),
            plan: UpdatePlan {
                loses: Loss::Object,
                restarts: false,
            },
            current: Arc::new(current.clone()),
            proposed: Arc::new(proposed),
            require_confirmation: false,
            loses_its_store: false,
        }
    }

    fn stage(&mut self, operation: &str) -> oneshot::Receiver<GraphResult<()>> {
        let (index, update) = (self.big_orders(), self.update(operation));
        let staged = self.operations.stage(&self.graph, index, update.into());
        staged.expect("the build begins")
    }

    /// `big-orders` is to go on with the object of this update.
    fn switches(&mut self, operation: &str) {
        let (index, update) = (self.big_orders(), self.update(operation));
        let generation = ComponentGeneration(self.graph.next_generation);
        self.graph.next_generation += 1;
        self.operations
            .switch_to(&self.graph, index, update, generation, false);
    }

    async fn staged(&mut self, operation: &str) -> GraphResult<()> {
        let staged = self.stage(operation);
        self.drive(staged).await.unwrap()
    }

    /// `orders` sends one order, and the active object of `big-orders` passes it on.
    async fn order_reaches_email(&mut self, order: &str) {
        let (orders, email) = (self.script("orders"), self.script("email"));
        let records = email.records().len() + 1;
        self.drive(async {
            let out = orders.outputs().await.unwrap();
            out.push("out", big_order(order)).await.unwrap();
            email.wait_records(records).await.unwrap();
        })
        .await;
        assert_eq!(email.received().last().unwrap().id(), big_order(order).id());
    }

    /// Every publication since then has `big-orders` as it was then.
    fn is_as_published(&self, then: &GraphInspection) {
        let before = &then.observed.components[&id(BIG_ORDERS)];
        assert_eq!(before.state(), LifecycleState::Running);
        for later in self.graph.inspector.history(then.sequence).unwrap() {
            assert_eq!(&later.observed.components[&id(BIG_ORDERS)], before);
        }
        assert_eq!(&self.graph.observed().components[&id(BIG_ORDERS)], before);
    }

    /// The calls on `big-orders` for its life since `mark`, with the number of the object.
    fn life(&self, mark: usize) -> Vec<(Hook, u64)> {
        let calls = self.scripts.calls_since(mark).into_iter();
        calls
            .filter(|call| call.component == "big-orders" && call.hook.is_life())
            .map(|call| (call.hook, call.object))
            .collect()
    }

    async fn shut_down(&mut self) {
        // The controller ends with the operations that it had.
        self.operations = Operations::default();
        self.graph.dispose().await.unwrap();
        self.every_object_is_disposed();
    }

    /// Each object that a build returned has one `dispose` that succeeded, and no call
    /// after it.
    fn every_object_is_disposed(&self) {
        let calls = self.scripts.calls();
        let built = |call: &&Call| call.hook == Hook::Build && call.succeeded;
        for build in calls.iter().filter(built) {
            let its = calls.iter().filter(|call| call.object == build.object);
            let its: Vec<_> = its.collect();
            let disposes = its.iter().filter(|call| call.hook == Hook::Dispose);
            assert_eq!(disposes.count(), 1, "{build}: {its:?}");
            let last = its.last().unwrap();
            assert!(last.hook == Hook::Dispose && last.succeeded, "{last}");
        }
        assert!(!self.slot().staged.is_taken());
    }
}

/// `test.continuous-model/scripted` whose next builds wait before they make an object. The
/// `build` of the contract has no await, so no script can hold it.
struct HeldBuild {
    of: Arc<dyn TypeDescription>,
    entered: Arc<tokio::sync::Semaphore>,
    /// It has a permit for each build that may go on.
    goes_on: Arc<tokio::sync::Semaphore>,
}

impl HeldBuild {
    /// Takes the place of the type of `big-orders`.
    fn begins(it: &mut Controlled) -> (Arc<tokio::sync::Semaphore>, Arc<tokio::sync::Semaphore>) {
        let kind = &it.graph.snapshot.specifications[&id(BIG_ORDERS)].implementation;
        let of = it.graph.component_types[kind].clone();
        let held = Self {
            of,
            entered: Arc::new(tokio::sync::Semaphore::new(0)),
            goes_on: Arc::new(tokio::sync::Semaphore::new(0)),
        };
        let gates = (held.entered.clone(), held.goes_on.clone());
        let kind = kind.clone();
        it.graph.component_types.insert(kind, Arc::new(held));
        gates
    }
}

#[async_trait]
impl TypeDescription for HeldBuild {
    fn descriptor(&self) -> &TypeDescriptor {
        self.of.descriptor()
    }
    fn settings_schema(&self) -> &serde_json::Value {
        self.of.settings_schema()
    }
    fn specification(
        &self,
        id: ComponentId,
        settings: ConfigurationValue,
        in_ports: &[&str],
    ) -> anyhow::Result<ComponentSpecification> {
        self.of.specification(id, settings, in_ports)
    }
    fn ports(&self, specification: &ComponentSpecification) -> anyhow::Result<Ports> {
        self.of.ports(specification)
    }
    fn check_settings(
        &self,
        settings: &BTreeMap<Arc<str>, serde_json::Value>,
    ) -> anyhow::Result<()> {
        self.of.check_settings(settings)
    }
    fn names_ports_after_inputs(&self, specification: &ComponentSpecification) -> bool {
        self.of.names_ports_after_inputs(specification)
    }
    fn uses_slot(&self, specification: &ComponentSpecification, slot: &str) -> bool {
        self.of.uses_slot(specification, slot)
    }
    fn unmet_needs(
        &self,
        component: &ComponentName,
        specification: &ComponentSpecification,
        given: Given<'_>,
    ) -> Vec<DependencyWait> {
        self.of.unmet_needs(component, specification, given)
    }
    fn loss_of(&self, change: &PlannedChange<'_>) -> anyhow::Result<Loss> {
        self.of.loss_of(change)
    }
    async fn build(&self, to_build: ToBuild) -> Result<ComponentObject, ComponentCreationError> {
        self.entered.add_permits(1);
        self.goes_on.acquire().await.expect("it is open").forget();
        self.of.build(to_build).await
    }
}

#[tokio::test]
async fn u6_a_staged_build_publishes_no_state() {
    let mut it = Controlled::running(None).await;
    let then = it.graph.inspector.snapshot();
    let (entered, goes_on) = HeldBuild::begins(&mut it);
    let initialize = it.script("big-orders").hold(Hook::Initialize);
    let mut staged = it.stage("new");
    it.drive(entered.acquire()).await.unwrap().forget();
    it.order_reaches_email("during the build").await;
    goes_on.add_permits(1);
    it.drive(initialize.entered()).await.unwrap();
    it.order_reaches_email("during initialize").await;
    assert!(staged.try_recv().is_err(), "the gate is closed");
    initialize.release();
    it.drive(staged).await.unwrap().unwrap();
    it.order_reaches_email("after the build").await;
    // The staged build made no publication at all.
    assert_eq!(it.graph.inspector.snapshot().sequence, then.sequence);
    it.is_as_published(&then);
    it.shut_down().await;
}

#[tokio::test]
async fn u6_a_staged_object_is_built_and_initialized_and_never_started() {
    let mut it = Controlled::running(None).await;
    let mark = it.scripts.mark();
    let connections = it.graph.observed().relationships.clone();
    it.staged("new").await.unwrap();
    it.order_reaches_email("second").await;
    let life = it.life(mark);
    let [(Hook::Build, new), (Hook::Initialize, initialized)] = life[..] else {
        panic!("{life:?}");
    };
    assert_eq!(new, initialized);
    // It got no record either, and nothing else was called on it.
    let calls = it.scripts.calls_since(mark);
    let its: Vec<_> = calls.iter().filter(|call| call.object == new).collect();
    assert_eq!(its.len(), 2, "{its:?}");
    let With::Build { settings, .. } = &its[0].with else {
        panic!("{its:?}");
    };
    assert_eq!(settings.kept_setting, Some("new".into()));
    assert_eq!(it.graph.observed().relationships, connections);

    // Only the object of this update is ready for the exchange.
    assert!(!it.slot().is_ready_for("other"));
    assert!(it.slot().is_ready_for("new"));
    let index = it.big_orders();
    let gone = it
        .operations
        .discard(&it.graph, index, DisposeReason::Replacement);
    it.drive(gone).await.unwrap().unwrap();
    assert!(!it.slot().staged.is_taken());
    it.shut_down().await;
}

/// A store on disk that counts what is open of it.
struct Counted {
    disk: Arc<dyn StateStore>,
    openings: AtomicUsize,
    open: Arc<AtomicUsize>,
    erased: AtomicUsize,
}

impl Counted {
    fn new(folder: &std::path::Path) -> Arc<Self> {
        Arc::new(Self {
            disk: rocks_provider(folder),
            openings: AtomicUsize::default(),
            open: Arc::default(),
            erased: AtomicUsize::default(),
        })
    }

    /// The openings so far, what is open now, and how often an owner was erased.
    fn counts(&self) -> [usize; 3] {
        [&self.openings, &*self.open, &self.erased].map(|count| count.load(Ordering::SeqCst))
    }
}

/// Counts the end of what is open, and passes everything on.
struct Closing {
    disk: Arc<dyn BundleCleanup>,
    open: Arc<AtomicUsize>,
}

#[async_trait]
impl BundleCleanup for Closing {
    fn cancel(&self) {
        self.disk.cancel();
    }

    async fn shutdown(&self) -> Result<(), IndexError> {
        self.disk.shutdown().await?;
        self.open.fetch_sub(1, Ordering::SeqCst);
        Ok(())
    }

    async fn quiesce(&self) -> Result<(), IndexError> {
        self.disk.quiesce().await
    }
}

#[async_trait]
impl StateStore for Counted {
    async fn create_indexes(
        &self,
        scope: &str,
        owner: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        let bundle = self.disk.create_indexes(scope, owner).await?;
        // The records of an instance are not the data of a component.
        if scope.starts_with("made-with/") {
            return Ok(bundle);
        }
        self.openings.fetch_add(1, Ordering::SeqCst);
        self.open.fetch_add(1, Ordering::SeqCst);
        let disk = bundle.cleanup().cloned().ok_or(IndexError::NotSupported)?;
        let open = self.open.clone();
        Ok(bundle.with_cleanup(Arc::new(Closing { disk, open })))
    }

    fn durability(&self) -> StorageDurability {
        self.disk.durability()
    }

    async fn erase_owner(&self, owner: &StorageOwner) -> Result<(), IndexError> {
        if let StoreInventory::Listed { owners, .. } = self.disk.inventory().await? {
            let has_data = owners.contains(owner);
            self.erased.fetch_add(has_data.into(), Ordering::SeqCst);
        }
        self.disk.erase_owner(owner).await
    }
}

#[tokio::test]
async fn u6_a_staged_object_does_not_open_the_store() {
    let folder = tempfile::tempdir().unwrap();
    let store = Counted::new(folder.path());
    let mut it = Controlled::running(Some(store.clone())).await;
    assert_eq!(store.counts(), [1, 1, 0]);
    let initialize = it.script("big-orders").hold(Hook::Initialize);
    let staged = it.stage("new");
    it.drive(initialize.entered()).await.unwrap();
    assert_eq!(store.counts(), [1, 1, 0]);
    initialize.release();
    it.drive(staged).await.unwrap().unwrap();
    assert_eq!(store.counts(), [1, 1, 0]);

    // A build that fails does not close the one of the active object.
    let failed = fails("no object");
    it.script("big-orders").fail_next(Hook::Build, failed);
    it.staged("newer").await.unwrap_err();
    assert_eq!(store.counts(), [1, 1, 0]);
    it.order_reaches_email("second").await;
    it.shut_down().await;
    assert_eq!(store.counts(), [1, 0, 0]);
}

#[tokio::test]
async fn u6_a_staged_build_that_fails_leaves_the_active_object_running() {
    for (hook, panics) in
        [(Hook::Build, false), (Hook::Initialize, false), (Hook::Initialize, true)]
    {
        let mut it = Controlled::running(None).await;
        let script = it.script("big-orders");
        if panics {
            script.panic_next(hook);
        } else {
            script.fail_next(hook, fails("no object"));
        }
        let then = it.graph.inspector.snapshot();
        let mark = it.scripts.mark();
        let error = it.staged("new").await.unwrap_err();
        let kept = it
            .slot()
            .staged
            .failed_build()
            .expect("the failure is kept");
        assert_eq!(&*kept.update, "new");
        assert_eq!(kept.failure.cause.to_string(), error.to_string());
        assert_eq!(kept.failure.phase, FailurePhase::Creation);
        assert!(!it.slot().staged.is_taken());
        assert!(it.slot().damage().is_none());

        // The graph goes on, and does not build it again.
        it.order_reaches_email("second").await;
        let (index, update) = (it.big_orders(), it.update("new"));
        assert!(it
            .operations
            .stage(&it.graph, index, update.into())
            .is_err());
        assert!(it.operations.staging.is_empty());
        let life = it.life(mark);
        let new = life[0].1;
        let mut all = vec![(Hook::Build, new)];
        if hook == Hook::Initialize {
            all.extend([(Hook::Initialize, new), (Hook::Dispose, new)]);
        }
        assert_eq!(life, all);
        it.is_as_published(&then);

        it.slot().clear_failed_build();
        assert!(it.slot().staged.failed_build().is_none());
        it.staged("new").await.unwrap();
        it.is_as_published(&then);
        it.shut_down().await;
    }
}

/// Where the older build is when the newer one is asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Older {
    InBuild,
    InInitialize,
    Ready,
}

#[tokio::test]
async fn u6_a_newer_staged_build_disposes_the_older_staged_object() {
    for older in [Older::InBuild, Older::InInitialize, Older::Ready] {
        let mut it = Controlled::running(None).await;
        let then = it.graph.inspector.snapshot();
        let mark = it.scripts.mark();
        let mut held = None;
        let mut first = match older {
            Older::InBuild => {
                let (entered, goes_on) = HeldBuild::begins(&mut it);
                let first = it.stage("older");
                it.drive(entered.acquire()).await.unwrap().forget();
                held = Some(goes_on);
                first
            }
            Older::InInitialize => {
                let gate = it.script("big-orders").hold(Hook::Initialize);
                let first = it.stage("older");
                it.drive(gate.entered()).await.unwrap();
                first
            }
            Older::Ready => it.stage("older"),
        };
        if older == Older::Ready {
            it.drive(&mut first).await.unwrap().unwrap();
        }
        let second = it.stage("newer");
        if let Some(goes_on) = held {
            goes_on.add_permits(1);
        }
        it.drive(second).await.unwrap().unwrap();
        if older != Older::Ready {
            let cut = first.await.unwrap().unwrap_err();
            assert!(matches!(cut.underlying(), GraphError::Cancelled), "{cut}");
        }
        assert!(it.slot().staged.failed_build().is_none());
        let life = it.life(mark);
        let new = life.last().unwrap().1;
        let built = [(Hook::Build, new), (Hook::Initialize, new)];
        if older == Older::InBuild {
            // The build that was cut has made no object.
            assert_eq!(life, built);
        } else {
            let old = life[0].1;
            let gone = [Hook::Build, Hook::Initialize, Hook::Dispose].map(|hook| (hook, old));
            assert_eq!(life, [&gone[..], &built[..]].concat(), "{older:?}");
        }
        it.order_reaches_email("second").await;
        it.is_as_published(&then);
        it.shut_down().await;
    }
}

#[tokio::test]
async fn u6_a_newer_staged_build_waits_for_the_dispose_of_the_older_object() {
    let mut it = Controlled::running(None).await;
    let script = it.script("big-orders");
    it.staged("older").await.unwrap();
    script.fail_next(Hook::Dispose, fails("not now"));
    let mark = it.scripts.mark();
    it.staged("newer").await.unwrap_err();
    // The older object is still there, so nothing is built.
    let [(Hook::Dispose, old)] = it.life(mark)[..] else {
        panic!("{:?}", it.life(mark));
    };
    assert_eq!(&*it.slot().staged.failed_build().unwrap().update, "newer");
    it.slot().clear_failed_build();
    it.staged("newer").await.unwrap();
    let life = it.life(mark);
    assert_eq!(life[1], (Hook::Dispose, old));
    assert_eq!(life[2].0, Hook::Build);
    assert_eq!(life.len(), 4);
    assert!(!it.slot().is_ready_for("older"));
    it.order_reaches_email("second").await;
    let last = it.scripts.calls_since(mark);
    assert_eq!(last.iter().filter(|call| call.object == old).count(), 2);
    // The failed call is no second object of the shutdown.
    let index = it.big_orders();
    let gone = DisposeReason::Replacement;
    let gone = it.operations.discard(&it.graph, index, gone);
    it.drive(gone).await.unwrap().unwrap();
    assert!(!it.slot().staged.is_taken());
}

#[tokio::test]
async fn u6_a_shutdown_disposes_both_objects() {
    for older in [Older::InBuild, Older::InInitialize, Older::Ready] {
        let folder = tempfile::tempdir().unwrap();
        let store = Counted::new(folder.path());
        let mut it = Controlled::running(Some(store.clone())).await;
        let mut staged = None;
        match older {
            Older::InBuild => {
                let (entered, _) = HeldBuild::begins(&mut it);
                staged = Some(it.stage("new"));
                it.drive(entered.acquire()).await.unwrap().forget();
            }
            Older::InInitialize => {
                let gate = it.script("big-orders").hold(Hook::Initialize);
                staged = Some(it.stage("new"));
                it.drive(gate.entered()).await.unwrap();
            }
            Older::Ready => it.staged("new").await.unwrap(),
        }
        let mark = it.scripts.mark();
        it.shut_down().await;
        drop(staged);
        let calls = it.scripts.calls_since(mark);
        let mut disposed = calls.iter().filter(|call| call.hook == Hook::Dispose);
        assert!(disposed.all(|call| call.with == With::Dispose(Data::Keep)));
        let life = it.life(mark);
        let disposes = life.iter().filter(|(hook, _)| *hook == Hook::Dispose);
        let objects = if older == Older::InBuild { 1 } else { 2 };
        assert_eq!(disposes.count(), objects, "{older:?}: {life:?}");
        assert_eq!(store.counts(), [1, 0, 0]);
    }
}

#[tokio::test]
async fn u6_a_component_that_leaves_takes_its_staged_object_with_it() {
    let folder = tempfile::tempdir().unwrap();
    let store = Counted::new(folder.path());
    let mut it = Controlled::running(Some(store.clone())).await;
    it.staged("new").await.unwrap();
    let mark = it.scripts.mark();
    let slot = it.slot().clone();
    let mut without = it.graph.snapshot.select(GraphSelection::All).unwrap();
    let leaves = id(BIG_ORDERS);
    let is_its = |edge: &DesiredRelationship| {
        [&edge.definition.from, &edge.definition.to].map(|end| end.component == leaves)
    };
    without
        .components
        .retain(|it| it.descriptor.id() != &leaves);
    without
        .relationships
        .retain(|edge| !is_its(edge).contains(&true));
    without.component_resources.remove(&leaves);
    let changes = vec![DesiredMutation::SetTopology(without)];
    let mut change = reconcile::preview(&it.graph, changes).unwrap();
    change.delete_owned_resources.insert(leaves.clone());
    let report = reconcile::execute(
        &mut it.graph,
        &mut it.operations,
        &mut it.cancel,
        change,
        TopologyBindings::default(),
        &mut it.commands,
    );
    let report = tokio::time::timeout(LIMIT, report).await.unwrap().unwrap();
    assert!(report.committed, "{report:?}");
    assert!(!it.graph.observed().components.contains_key(&leaves));
    assert!(!slot.staged.is_taken());
    let calls = it.scripts.calls_since(mark);
    // `email` gets a new object too, because it has other connections now.
    let its = |call: &&Call| call.component == "big-orders" && call.hook == Hook::Dispose;
    let disposed = calls.iter().filter(its);
    let disposed: Vec<_> = disposed.map(|call| call.with.clone()).collect();
    // The active object has the data, so only that one erases it.
    let once = [Data::Erase, Data::Keep].map(With::Dispose);
    assert_eq!(disposed, once);
    assert_eq!(store.counts(), [1, 0, 1]);
    it.operations = Operations::default();
    it.graph.dispose().await.unwrap();
}

/// P12: the object of `big-orders` for its new settings is ready, and the one that works has
/// still an order to end. Then the new object is gone. The graph builds another one, and does
/// not ask again and again for an exchange without an object.
#[tokio::test]
async fn p12_a_ready_object_that_is_gone_is_built_again() {
    let mut it = Controlled::running(None).await;
    let (orders, big_orders) = (it.script("orders"), it.script("big-orders"));
    let step = big_orders.hold_step();
    it.drive(async {
        let out = orders.outputs().await.unwrap();
        out.push("out", big_order("second")).await.unwrap();
        step.entered().await.unwrap();
    })
    .await;
    let mark = it.scripts.mark();
    it.switches("new");
    let index = it.big_orders();
    // The controller knows that it is ready.
    while !it.operations.holds_starts(index) {
        it.drive(tokio::task::yield_now()).await;
    }
    assert!(it.slot().is_ready_for("new"));
    let gone = it
        .operations
        .discard(&it.graph, index, DisposeReason::Replacement);
    it.drive(gone).await.unwrap().unwrap();
    step.release();
    it.drive(big_orders.wait_count(Hook::Dispose, 2))
        .await
        .unwrap();
    it.order_reaches_email("third").await;
    let life = it.life(mark);
    let built = life.iter().filter(|(hook, _)| *hook == Hook::Build);
    assert_eq!(built.count(), 2, "{life:?}");
    it.shut_down().await;
}

/// H2: the objects of `big-orders` have changed places, and the controller has not looked at it.
/// Then another object is in the second place, and that one is not disposed as the old one.
#[tokio::test]
async fn h2_only_the_object_from_before_the_exchange_is_disposed_as_the_old_one() {
    let mut it = Controlled::running(None).await;
    it.switches("new");
    let exchanged = loop {
        it.operations.advance_switches(&it.graph).unwrap();
        it.operations.advance_drains(&it.graph).unwrap();
        let completion = it.operations.futures.next().await.unwrap();
        if completion.operation == Operation::Stop {
            break completion;
        }
        it.operations.complete(&it.graph, completion).unwrap();
    };
    let index = it.big_orders();
    let gone = it
        .operations
        .discard(&it.graph, index, DisposeReason::Replacement);
    it.drive(gone).await.unwrap().unwrap();
    it.staged("newest").await.unwrap();
    it.operations.complete(&it.graph, exchanged).unwrap();
    it.order_reaches_email("second").await;
    assert!(it.slot().is_ready_for("newest"));
    it.shut_down().await;
}
