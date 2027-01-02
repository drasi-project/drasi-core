// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An all-or-nothing change in the graph (`controller/open_change.rs`), on `orders` ->
//! `big-orders` -> `email`: each test gives the controller what the driver of the instance
//! will give it, and reads what it will read.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use drasi_contracts::contract::{Change, Error, Loss, Node};
use drasi_scripted_components::{
    Call, Hook, Keep, Script, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts, With,
};
use serde_json::{json, Value};

use super::super::{NewObject, OpenChangePhase, OpenChangeStatus};
use crate::{
    graph::{
        engine::{ComponentUpdateExecution, GraphRegistrySnapshot},
        *,
    },
    lib_core::api::state::graph_state,
    management::UpdatePlan,
    status::{ChangeStatus, Problem},
    test_fixtures::{
        component_id as id, rocks_provider,
        scripted::{failure as fails, graph_component, graph_edge},
    },
};
use drasi_contracts::{
    configuration_change::PutBackReason, ComponentName, FlowSettings, StartsFrom,
};

const ORDERS: u128 = 1;
const BIG_ORDERS: u128 = 2;
const EMAIL: u128 = 3;
const AUDIT: u128 = 4;
const SMALL_ORDERS: u128 = 5;
const LIMIT: Duration = Duration::from_secs(20);
const REVISION: u64 = 7;

fn order(name: &str) -> Change {
    Change::insert(Node::new("Order", name))
}

/// The entry of a scripted component that starts empty.
fn entry(name: &str, number: u128, settings: Value) -> DesiredComponent {
    let ports = settings["outputs"].as_array().cloned();
    let ports = ports.unwrap_or_else(|| vec![json!("out")]);
    let (mut specification, _) = match number {
        ORDERS => graph_component::<ScriptedSource>(id(number), settings),
        BIG_ORDERS | SMALL_ORDERS => graph_component::<ScriptedModel>(id(number), settings),
        _ => graph_component::<ScriptedReaction>(id(number), settings),
    };
    if number != ORDERS {
        specification.descriptor = specification.descriptor.with_flow(FlowSettings {
            starts_from: StartsFrom::Nothing,
            ..Default::default()
        });
    }
    let mut entry =
        DesiredComponent::declaration(ComponentName::try_new(name).expect("a name"), specification);
    entry.lifecycle = LifecyclePolicy { auto_start: true };
    if [ORDERS, BIG_ORDERS, SMALL_ORDERS].contains(&number) {
        entry.streams = ports
            .iter()
            .map(|port| {
                let port = port.as_str().expect("a name");
                let stream = format!("{name}/{port}");
                (
                    PortId::try_new(port).expect("a port"),
                    StreamId::try_new(stream).expect("a stream"),
                )
            })
            .collect();
    }
    entry
}

fn put(topology: &mut DesiredTopology, entry: DesiredComponent) {
    let id = entry.descriptor.id();
    topology.components.retain(|it| it.descriptor.id() != id);
    topology.components.push(entry);
}

fn connect(topology: &mut DesiredTopology, from: u128, to: u128) {
    topology.relationships.push(DesiredRelationship {
        definition: graph_edge(&id(from), &id(to)),
        policy: RelationshipPolicy::default(),
    });
}

/// `audit` reads `big-orders` too.
fn add_audit(topology: &mut DesiredTopology) {
    put(topology, entry("audit", AUDIT, json!({})));
    connect(topology, BIG_ORDERS, AUDIT);
}

fn big_orders(settings: Value) -> DesiredComponent {
    entry("big-orders", BIG_ORDERS, settings)
}

fn disk() -> ResourceId {
    ResourceId::try_new("state-store/disk").expect("an ID")
}

/// `big-orders` keeps its index in the store `disk`.
fn on_disk(settings: Value) -> DesiredComponent {
    let mut entry = big_orders(settings);
    if let ComponentConstruction::Factory(specification) = &mut entry.construction {
        specification.dependencies = [("state".into(), vec![disk()])].into();
    }
    entry
}

fn add_disk(topology: &mut DesiredTopology) {
    topology.resources.push(ResourceSpecification {
        id: disk(),
        purpose: ResourcePurpose::StateStore,
        ownership: ResourceOwnership::Borrowed,
        binding: "disk".into(),
    });
}

/// The graph runs, and the test has its control.
struct Shop {
    scripts: Scripts,
    control: GraphControl,
    /// The configuration that the driver works with.
    accepted: DesiredTopology,
    run: tokio::task::JoinHandle<Graph>,
    folder: tempfile::TempDir,
}

impl Shop {
    /// The three components run.
    async fn running() -> Self {
        let shop = Self::begins(|_, _| {}).await;
        for component in [ORDERS, BIG_ORDERS, EMAIL] {
            shop.reaches(component, LifecycleState::Running).await;
        }
        shop.order_reaches("email", "first").await;
        shop
    }

    /// The graph gets the three components, after `change`.
    async fn begins(change: impl FnOnce(&Scripts, &mut DesiredTopology)) -> Self {
        let scripts = Scripts::new();
        let mut graph = Graph::builder(scripts.instance().as_str())
            .retry_limit(1)
            .build()
            .expect("an empty graph");
        let empty = graph.snapshot().select(GraphSelection::All).expect("it");
        let (sender, control) = tokio::sync::oneshot::channel();
        let run = tokio::spawn(async move {
            let run = graph.run().expect("it runs");
            assert!(sender.send(run.control()).is_ok());
            // The end of each test cancels it.
            match run.await {
                Err(GraphError::Cancelled) => {}
                ended => panic!("it ends by itself: {ended:?}"),
            }
            graph
        });
        let control = control.await.expect("the control");
        control.deployment_report().await.expect("it is deployed");
        let mut first = empty.clone();
        put(&mut first, entry("orders", ORDERS, json!({})));
        put(&mut first, big_orders(json!({ "keptSetting": "old" })));
        put(&mut first, entry("email", EMAIL, json!({})));
        connect(&mut first, ORDERS, BIG_ORDERS);
        connect(&mut first, BIG_ORDERS, EMAIL);
        change(&scripts, &mut first);
        let mut shop = Self {
            scripts,
            control,
            accepted: empty,
            run,
            folder: tempfile::tempdir().expect("a folder"),
        };
        shop.gets(first).await;
        shop
    }

    /// What the graph needs for the parts of `topology`.
    fn bindings(&self, topology: &DesiredTopology) -> TopologyBindings {
        let mut bindings = TopologyBindings::default();
        let nothing = || json!({});
        for (_, component_type) in [
            graph_component::<ScriptedSource>(id(1), nothing()),
            graph_component::<ScriptedModel>(id(1), nothing()),
            graph_component::<ScriptedReaction>(id(1), nothing()),
        ] {
            // The graph gets them once.
            if self.accepted.components.is_empty() {
                bindings
                    .component_types
                    .insert(component_type)
                    .expect("a type");
            }
        }
        let has = |id: &ResourceId| self.accepted.resources.iter().any(|it| it.id == *id);
        for resource in topology.resources.iter().filter(|it| !has(&it.id)) {
            let store = rocks_provider(self.folder.path());
            let store = QueryStateStoreResource::handle(ResourcePurpose::StateStore, store);
            bindings.resources.insert(resource.id.clone(), store);
        }
        bindings
    }

    /// The driver gives the graph another configuration, as one of best effort.
    async fn gets(&mut self, desired: DesiredTopology) {
        self.erases(desired, []).await;
    }

    /// The driver gives the graph a new setting for the object that `big-orders` has, as a
    /// change of best effort.
    async fn gets_a_live_setting(&mut self) {
        let mut desired = self.accepted.clone();
        with_a_live_setting(&mut desired);
        self.gets_live_settings(desired, &[BIG_ORDERS]).await;
    }

    /// The same for the objects of `components`.
    async fn gets_live_settings(&mut self, desired: DesiredTopology, components: &[u128]) {
        let settings_of = |topology: &DesiredTopology, component: u128| {
            let mut nodes = topology.components.iter();
            let node = nodes.find(|it| *it.descriptor.id() == id(component));
            match &node.expect("a component").construction {
                ComponentConstruction::Factory(specification) => Arc::new(specification.clone()),
                _ => panic!("it has settings"),
            }
        };
        let update = |component: u128| ComponentUpdateExecution {
            // The same settings are the same update, given again.
            operation_id: format!("{:?}", settings_of(&desired, component)).into(),
            plan: UpdatePlan {
                loses: Loss::None,
                restarts: false,
            },
            current: settings_of(&self.accepted, component),
            proposed: settings_of(&desired, component),
            require_confirmation: false,
            loses_its_store: false,
        };
        let updates = components.iter().map(|it| (id(*it), update(*it)));
        let updates = updates.collect();
        self.reconciles(desired, [], updates).await;
    }

    async fn erases(&mut self, desired: DesiredTopology, erased: impl IntoIterator<Item = u128>) {
        self.reconciles(desired, erased, Default::default()).await;
    }

    async fn reconciles(
        &mut self,
        desired: DesiredTopology,
        erased: impl IntoIterator<Item = u128>,
        updates: BTreeMap<ComponentId, ComponentUpdateExecution>,
    ) {
        let bindings = self.bindings(&desired);
        let previous = std::mem::replace(&mut self.accepted, desired.clone());
        let given = self.control.reconcile_components(
            previous,
            desired,
            bindings,
            Default::default(),
            erased.into_iter().map(id).collect(),
            updates,
        );
        let report = in_time("the change", given).await.expect("it is taken");
        assert!(report.committed, "{:?}", report.failures);
    }

    /// The driver makes its pass over what failed.
    async fn passes(&mut self) {
        self.gets(self.accepted.clone()).await;
    }

    /// Opens an all-or-nothing change.
    async fn opens(&self, change: impl FnOnce(&mut DesiredTopology)) {
        let mut desired = self.accepted.clone();
        change(&mut desired);
        let bindings = self.bindings(&desired);
        let previous = self.accepted.clone();
        let opened = self.control.open_change(
            REVISION,
            [previous.clone(), previous],
            desired,
            bindings,
            Default::default(),
            false,
        );
        in_time("the open change", opened)
            .await
            .expect("it is open");
    }

    async fn is_prepared(&self) {
        self.waits_for("prepared", |now| {
            phase(now) == Some(OpenChangePhase::Prepared)
        })
        .await;
    }

    async fn applies(&self) {
        self.control
            .apply_change(Default::default())
            .await
            .expect("it is to be applied");
    }

    async fn is_applied(&self) {
        self.waits_for("applied", |now| {
            phase(now) == Some(OpenChangePhase::Applied)
        })
        .await;
    }

    /// Opens a change, and applies it.
    async fn applied(&self, change: impl FnOnce(&mut DesiredTopology)) {
        self.opens(change).await;
        self.applies().await;
        self.is_applied().await;
    }

    async fn puts_back(&self) {
        self.control.put_back_change().await.expect("it is open");
        self.has_ended().await;
    }

    async fn has_ended(&self) {
        self.waits_for("ended", |now| now.open_change.is_none())
            .await;
    }

    async fn ends(&self) {
        self.control.end_change().await.expect("it is applied");
        assert_eq!(self.publication().open_change, None);
    }

    /// The failure for which the change is put back.
    async fn fails(&self) -> PutBackReason {
        let told = |now: &GraphRegistrySnapshot| {
            now.open_change
                .as_ref()
                .is_some_and(|open| open.failure.is_some())
        };
        let now = self.waits_for("failed", told).await;
        let open = now.open_change.as_ref().expect("it is open");
        open.failure.as_ref().expect("a failure").reason()
    }

    fn publication(&self) -> Arc<GraphRegistrySnapshot> {
        self.control.subscribe_registry().borrow().clone()
    }

    fn open(&self) -> OpenChangeStatus {
        let now = self.publication();
        now.open_change.as_deref().expect("it is open").clone()
    }

    async fn waits_for(
        &self,
        what: &str,
        is_so: impl Fn(&GraphRegistrySnapshot) -> bool,
    ) -> Arc<GraphRegistrySnapshot> {
        let mut publications = self.control.subscribe_registry();
        let reached = async {
            let reached = publications.wait_for(|now| is_so(now)).await;
            reached.expect("the graph").clone()
        };
        match tokio::time::timeout(LIMIT, reached).await {
            Ok(reached) => reached,
            Err(_) => {
                let now = self.publication();
                let states: Vec<_> = now.observed.components.iter().collect();
                let calls: Vec<_> = self.scripts.calls().iter().map(Call::to_string).collect();
                panic!("not {what}: {:?} {states:?} {calls:?}", now.open_change)
            }
        }
    }

    /// The number of the latest publication.
    fn now(&self) -> u64 {
        self.control.inspector().snapshot().sequence
    }

    /// The states of `component` in the publication `first` and in every one after it, each
    /// one once in a row.
    fn states_from(&self, first: u64, component: u128) -> Vec<LifecycleState> {
        let published = self.published_from(first, component);
        let mut states: Vec<_> = published.iter().map(ObservedComponent::state).collect();
        states.dedup();
        states
    }

    fn published_from(&self, first: u64, component: u128) -> Vec<ObservedComponent> {
        let before = first.checked_sub(1).expect("it is not the first one");
        let published = self.control.inspector().history(before);
        let published = published.expect("the publications are kept");
        let published = published.iter();
        published
            .map(|it| it.observed.components[&id(component)].clone())
            .collect()
    }

    /// Since the publication `first`, `big-orders` went from `rest` to Failed directly, and
    /// that publication has all of it.
    fn failed_directly(&self, first: u64, rest: LifecycleState) {
        let states = self.states_from(first, BIG_ORDERS);
        assert_eq!(states, [rest, LifecycleState::Failed]);
        let published = self.published_from(first, BIG_ORDERS);
        let mut failed = published.iter();
        let failed = failed.find(|it| it.state() == LifecycleState::Failed);
        let failed = failed.expect("it is Failed");
        assert_eq!(failed.realization, RealizationState::Created);
        assert_eq!(failed.waiting_for, []);
        assert_eq!(failed.health, ComponentHealth::Unavailable);
        let failure = failed.failure.as_ref().expect("a failure");
        assert_eq!(failure.disposition, FailureDisposition::Terminal);
        let at_rest = published.iter().filter(|it| it.state() == rest);
        assert!(at_rest.into_iter().all(|it| it.failure.is_none()));
    }

    fn observed(&self, component: u128) -> ObservedComponent {
        self.publication().observed.components[&id(component)].clone()
    }

    fn state(&self, component: u128) -> LifecycleState {
        self.observed(component).state()
    }

    async fn reaches(&self, component: u128, state: LifecycleState) {
        let what = format!("{component} {state:?}");
        let is_so = |now: &GraphRegistrySnapshot| {
            let node = now.observed.components.get(&id(component));
            node.is_some_and(|node| node.state() == state)
        };
        self.waits_for(&what, is_so).await;
    }

    fn handle(&self, component: u128) -> ComponentHandle {
        let handle = self.control.component_handle_by_id(&id(component));
        handle.expect("a component")
    }

    fn script(&self, name: &str) -> Script {
        self.scripts.script(name)
    }

    async fn order_reaches(&self, reader: &str, order_id: &str) {
        let reader = self.script(reader);
        let records = reader.records().len() + 1;
        let pushed = self.script("orders").push("out", order(order_id)).await;
        pushed.expect("it is sent");
        reader.wait_records(records).await.expect("it comes");
        assert_eq!(
            reader.received().last().expect("one").id(),
            order(order_id).id()
        );
    }

    /// `big-orders` counts the orders in its state: the count after one more.
    async fn count_after(&self, order_id: &str) -> u64 {
        let email = self.script("email");
        let records = email.records().len() + 1;
        let pushed = self.script("orders").push("out", order(order_id)).await;
        pushed.expect("it is sent");
        email.wait_records(records).await.expect("it comes");
        let records = email.records();
        let row = format!("{:?}", records.last().expect("one").changes());
        let count = row
            .split("Integer(")
            .nth(1)
            .and_then(|it| it.split(')').next());
        count
            .and_then(|it| it.parse().ok())
            .unwrap_or_else(|| panic!("{row}"))
    }

    /// The calls on `name` for its life since `mark`, with the number of the object.
    fn life(&self, name: &str, mark: usize) -> Vec<(Hook, u64)> {
        let calls = self.scripts.calls_since(mark).into_iter();
        calls
            .filter(|call| call.component == name && call.hook.is_life())
            .map(|call| (call.hook, call.object))
            .collect()
    }

    /// The last object of `name` that was built, with the value of its setting.
    fn last_built(&self, name: &str) -> (u64, Option<Value>) {
        let calls = self.script(name).calls().into_iter().rev();
        let mut built = calls.filter_map(|call| match call.with {
            With::Build { settings, .. } => Some((call.object, settings.kept_setting.clone())),
            _ => None,
        });
        built.next().expect("a build")
    }

    fn disposed(&self, object: u64) -> usize {
        let calls = self.scripts.calls();
        let its = calls.iter().filter(|call| call.object == object);
        its.filter(|call| call.hook == Hook::Dispose).count()
    }

    fn needs_fixing(&self) -> Vec<Problem> {
        let causes = graph_state(&self.publication()).needs_fixing;
        causes.into_iter().map(|cause| cause.problem).collect()
    }

    /// The graph ends, and each object that a build returned has one `dispose`.
    async fn shut_down(self) {
        self.control.cancel();
        let mut graph = in_time("the end", self.run).await.expect("it ends");
        graph.dispose().await.expect("nothing is left");
        let calls = self.scripts.calls();
        let built = calls
            .iter()
            .filter(|call| call.hook == Hook::Build && call.succeeded);
        for build in built {
            let its = calls.iter().filter(|call| call.object == build.object);
            let its: Vec<_> = its.map(Call::to_string).collect();
            let disposes = calls.iter().filter(|call| {
                call.object == build.object && call.hook == Hook::Dispose && call.succeeded
            });
            assert_eq!(disposes.count(), 1, "{build}: {its:?}");
            assert!(its.last().expect("a call").contains("Dispose"), "{its:?}");
        }
    }
}

fn phase(now: &GraphRegistrySnapshot) -> Option<OpenChangePhase> {
    now.open_change.as_ref().map(|open| open.phase)
}

async fn in_time<T>(what: &str, until: impl std::future::Future<Output = T>) -> T {
    let ended = tokio::time::timeout(LIMIT, until).await;
    ended.unwrap_or_else(|_| panic!("{what} takes too long"))
}

fn new_settings(topology: &mut DesiredTopology) {
    put(topology, big_orders(json!({ "keptSetting": "new" })));
}

#[tokio::test]
async fn u6_nothing_is_switched_while_the_change_is_prepared() {
    let shop = Shop::running().await;
    let (mark, before) = (shop.scripts.mark(), shop.publication());
    let (old, _) = shop.last_built("big-orders");

    shop.opens(|change| {
        new_settings(change);
        put(change, entry("email", EMAIL, json!({ "liveSetting": 2 })));
        add_audit(change);
    })
    .await;
    shop.is_prepared().await;

    let (new, setting) = shop.last_built("big-orders");
    assert_eq!(setting, Some(json!("new")));
    let life = shop.life("big-orders", mark);
    let life: Vec<_> = life.into_iter().filter(|it| it.0 != Hook::Loses).collect();
    assert_eq!(life, [(Hook::Build, new), (Hook::Initialize, new)]);
    let of_others = shop
        .life("email", mark)
        .into_iter()
        .chain(shop.life("orders", mark));
    assert_eq!(of_others.filter(|it| it.0 != Hook::Loses).count(), 0);
    for component in [ORDERS, BIG_ORDERS, EMAIL] {
        let was = &before.observed.components[&id(component)];
        let is = shop.observed(component);
        assert_eq!((is.state(), is.generation), (was.state(), was.generation));
        assert_eq!(
            shop.publication().desired.specifications[&id(component)],
            before.desired.specifications[&id(component)],
        );
    }
    shop.order_reaches("email", "second").await;
    assert_eq!(shop.disposed(old), 0);
    assert_eq!(
        graph_state(&shop.publication()).change,
        ChangeStatus::Changing
    );
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_an_unbuilt_component_gets_its_earlier_settings_meanwhile() {
    // It waits for a store, which comes while the change is open.
    let mut shop = Shop::begins(|_, first| {
        put(
            first,
            on_disk(json!({ "keptSetting": "old", "needs": ["indexStore"] })),
        );
    })
    .await;
    shop.reaches(ORDERS, LifecycleState::Running).await;
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Pending);

    shop.opens(|change| {
        put(
            change,
            on_disk(json!({ "keptSetting": "new", "needs": ["indexStore"] })),
        );
    })
    .await;
    let mut with_disk = shop.accepted.clone();
    add_disk(&mut with_disk);
    shop.gets(with_disk).await;
    shop.is_prepared().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    let builds = shop.script("big-orders").calls().into_iter();
    let builds: Vec<_> = builds
        .filter_map(|call| match call.with {
            With::Build { settings, .. } => settings.kept_setting,
            _ => None,
        })
        .collect();
    assert_eq!(builds, [json!("old"), json!("new")]);

    // It takes its update as any other.
    shop.applies().await;
    shop.is_applied().await;
    let running = shop.script("big-orders").calls();
    let started = running.iter().rfind(|call| call.hook == Hook::Start);
    assert_eq!(
        started.expect("a start").object,
        shop.last_built("big-orders").0
    );
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_the_graph_has_the_settings_of_the_change_only_from_the_apply() {
    let shop = Shop::begins(|scripts, first| {
        let failure = Error::retryable("the store is away");
        scripts
            .script("big-orders")
            .fail_next(Hook::Initialize, failure);
        let _ = first;
    })
    .await;
    let mut shop = shop;
    shop.reaches(BIG_ORDERS, LifecycleState::CreationFailed)
        .await;
    shop.opens(new_settings).await;
    let is = |shop: &Shop| {
        let now = shop.publication();
        let settings = &now.desired.specifications[&id(BIG_ORDERS)].configuration;
        settings["keptSetting"].clone()
    };
    assert_eq!(is(&shop), ConfigurationValue::Literal(json!("old")));
    // The graph builds it again by itself.
    shop.passes().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    let object = shop.script("big-orders").calls();
    let started = object.iter().rfind(|call| call.hook == Hook::Start);
    let started = started.expect("a start").object;
    let with = object.iter().find_map(|call| match &call.with {
        With::Build { settings, .. } if call.object == started => settings.kept_setting.clone(),
        _ => None,
    });
    assert_eq!(with, Some(json!("old")));
    shop.is_prepared().await;
    assert_eq!(is(&shop), ConfigurationValue::Literal(json!("old")));

    shop.applies().await;
    shop.is_applied().await;
    assert_eq!(is(&shop), ConfigurationValue::Literal(json!("new")));
    assert_eq!(shop.last_built("big-orders").1, Some(json!("new")));
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_nothing_is_applied_during_a_build_of_the_graph() {
    let mut shop = Shop::running().await;
    // `audit` is of an earlier change, and its build goes on.
    let gate = shop.script("audit").hold(Hook::Initialize);
    let mut with_audit = shop.accepted.clone();
    add_audit(&mut with_audit);
    let bindings = TopologyBindings {
        deferred_management_validation: true,
        ..shop.bindings(&with_audit)
    };
    let previous = std::mem::replace(&mut shop.accepted, with_audit.clone());
    let none = Default::default;
    let report = shop
        .control
        .reconcile_components(
            previous,
            with_audit,
            bindings,
            none(),
            Default::default(),
            Default::default(),
        )
        .await
        .expect("it is taken");
    assert!(report.committed);
    gate.entered().await.expect("the build goes on");

    shop.opens(new_settings).await;
    shop.applies().await;
    let (new, _) = {
        shop.waits_for("built", |_| {
            shop.last_built("big-orders").1 == Some(json!("new"))
        })
        .await;
        shop.last_built("big-orders")
    };
    shop.script("big-orders")
        .wait_calls(new, Hook::Initialize)
        .await;
    shop.control.caught_up().await.expect("the graph");
    assert_eq!(shop.open().phase, OpenChangePhase::Preparing);
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Running);

    gate.release();
    shop.is_applied().await;
    shop.shut_down().await;
}

/// To wait for a call that no publication follows.
trait WaitCalls {
    async fn wait_calls(&self, object: u64, hook: Hook);
}

impl WaitCalls for Script {
    async fn wait_calls(&self, object: u64, hook: Hook) {
        let done = async {
            while !self
                .calls()
                .iter()
                .any(|call| call.object == object && call.hook == hook && call.succeeded)
            {
                tokio::task::yield_now().await;
            }
        };
        in_time("the call", done).await;
    }
}

#[tokio::test]
async fn u6_an_added_component_waits_for_its_change() {
    let shop = Shop::running().await;
    shop.opens(add_audit).await;
    shop.is_prepared().await;
    let mark = shop.scripts.mark();
    let (object, _) = shop.last_built("audit");
    assert_eq!(
        shop.life("audit", 0),
        [(Hook::Build, object), (Hook::Initialize, object)]
    );
    assert_eq!(shop.state(AUDIT), LifecycleState::Pending);
    assert_eq!(shop.needs_fixing(), []);
    // A start request is kept, and starts nothing yet.
    let _ = shop.handle(AUDIT).start().await;
    assert_eq!(shop.state(AUDIT), LifecycleState::Pending);
    assert_eq!(shop.life("audit", mark), []);

    shop.applies().await;
    shop.is_applied().await;
    assert_eq!(shop.state(AUDIT), LifecycleState::Running);
    assert_eq!(shop.life("audit", mark), [(Hook::Start, object)]);
    shop.order_reaches("audit", "second").await;
    shop.ends().await;
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_an_added_component_that_was_stopped_meanwhile_does_not_start() {
    let shop = Shop::running().await;
    shop.opens(add_audit).await;
    shop.is_prepared().await;
    shop.handle(AUDIT).stop().await.expect("a stop is valid");
    shop.applies().await;
    shop.is_applied().await;
    assert_eq!(shop.state(AUDIT), LifecycleState::Stopped);
    assert_eq!(shop.script("audit").count(Hook::Start), 0);
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_an_added_component_leaves_at_a_put_back() {
    for is_applied in [false, true] {
        let shop = Shop::running().await;
        shop.opens(add_audit).await;
        shop.is_prepared().await;
        if is_applied {
            shop.applies().await;
            shop.is_applied().await;
        }
        let (object, _) = shop.last_built("audit");
        shop.puts_back().await;
        let now = shop.publication();
        assert!(!now.observed.components.contains_key(&id(AUDIT)));
        assert!(!now
            .desired
            .nodes
            .iter()
            .any(|node| node.name.as_str() == "audit"));
        assert_eq!(shop.disposed(object), 1);
        assert_eq!(shop.needs_fixing(), []);
        shop.order_reaches("email", "second").await;
        // Another change can come.
        shop.applied(add_audit).await;
        shop.ends().await;
        shop.shut_down().await;
    }
}

#[tokio::test]
async fn u6_an_open_change_keeps_the_old_object() {
    let mut shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    shop.applied(new_settings).await;
    let (new, _) = shop.last_built("big-orders");
    assert_ne!(old, new);
    let mark = shop.scripts.mark();
    shop.handle(BIG_ORDERS).stop().await.expect("it stops");
    shop.control.request_retry(&id(BIG_ORDERS));
    shop.passes().await;
    let _ = shop.control.retry_new_object(&id(BIG_ORDERS)).await;
    shop.handle(BIG_ORDERS).start().await.expect("it starts");
    assert_eq!(
        shop.life("big-orders", mark),
        [(Hook::Stop, new), (Hook::Start, new)]
    );
    let its = shop.scripts.calls();
    let its: Vec<_> = its.iter().filter(|call| call.object == old).collect();
    assert_eq!(its.last().expect("a call").hook, Hook::Stop);
    shop.ends().await;
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_kept_object_is_disposed_when_the_change_ends() {
    let shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    shop.applied(new_settings).await;
    assert_eq!(shop.disposed(old), 0);
    shop.ends().await;
    let gone = |now: &GraphRegistrySnapshot| now.new_objects.is_empty();
    shop.waits_for("disposed", gone).await;
    assert_eq!(shop.disposed(old), 1);
    let calls = shop.scripts.calls();
    let dispose = calls
        .iter()
        .find(|call| call.object == old && call.hook == Hook::Dispose);
    assert_eq!(
        dispose.expect("a dispose").with,
        With::Dispose(drasi_contracts::contract::Data::Keep),
    );
    shop.control.end_change().await.expect_err("none is open");
    shop.order_reaches("email", "second").await;
    shop.shut_down().await;
}

/// The store of the driver has the end by then, so the failure is one of the component.
#[tokio::test]
async fn u6_a_failure_after_the_change_is_applied_does_not_hold_its_end() {
    let mut shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    shop.applied(new_settings).await;
    let (new, _) = shop.last_built("big-orders");
    shop.script("big-orders").fail_step(1, fails("a bad order"));
    let _ = shop.script("orders").push("out", order("bad")).await;
    // It is told all the same: a driver that has not ended the change puts it back.
    let PutBackReason::Failed { component, .. } = shop.fails().await else {
        panic!("another reason");
    };
    assert_eq!(component, "big-orders");
    shop.reaches(BIG_ORDERS, LifecycleState::Failed).await;
    shop.ends().await;
    let gone = |now: &GraphRegistrySnapshot| now.new_objects.is_empty();
    shop.waits_for("disposed", gone).await;
    assert_eq!((shop.disposed(old), shop.disposed(new)), (1, 0));
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Failed);
    let mut after = shop.accepted.clone();
    new_settings(&mut after);
    shop.gets(after).await;

    shop.control.request_retry(&id(BIG_ORDERS));
    shop.passes().await;
    let handle = shop.handle(BIG_ORDERS);
    in_time("the start", handle.start()).await.expect("it runs");
    assert_eq!(shop.last_built("big-orders").1, Some(json!("new")));
    shop.order_reaches("email", "second").await;
    shop.shut_down().await;
}

/// The mark is for the end only: a put-back that has begun goes on.
#[tokio::test]
async fn u6_a_change_that_goes_back_does_not_end() {
    let shop = Shop::running().await;
    shop.applied(new_settings).await;
    let held = shop.script("big-orders").hold(Hook::Stop);
    shop.control.put_back_change().await.expect("it is open");
    shop.control.end_change().await.expect_err("it goes back");
    in_time("the stop", held.entered()).await.expect("a stop");
    shop.control.end_change().await.expect_err("it goes back");
    held.release();
    shop.has_ended().await;
    shop.shut_down().await;
}

/// The list of what needs fixing names the absent part, for a component that goes on with
/// its old object and for one that the change adds.
#[tokio::test]
async fn p13_the_absent_part_of_a_preparation_is_named() {
    let mut shop = Shop::running().await;
    shop.opens(|change| {
        let needs = json!({ "keptSetting": "new", "needs": ["indexStore"] });
        put(change, on_disk(needs));
        let mut audit = entry("audit", AUDIT, json!({}));
        if let ComponentConstruction::Factory(specification) = &mut audit.construction {
            specification.dependencies = [("state".into(), vec![disk()])].into();
        }
        put(change, audit);
        connect(change, BIG_ORDERS, AUDIT);
    })
    .await;
    let named = |now: &GraphRegistrySnapshot| now.new_objects.len() == 2;
    let now = shop.waits_for("named", named).await;
    for component in [BIG_ORDERS, AUDIT] {
        let object = &now.new_objects[&id(component)];
        assert_eq!(object.waits_for, [DependencyWait::Resource { id: disk() }]);
        let only_waits = NewObject {
            waits_for: object.waits_for.clone(),
            ..NewObject::default()
        };
        assert_eq!(object, &only_waits);
    }
    let state = graph_state(&now);
    assert_eq!(state.change, ChangeStatus::Changing);
    let causes: Vec<_> = state.needs_fixing.iter().map(ToString::to_string).collect();
    assert_eq!(causes.len(), 2, "{causes:?}");
    for (cause, name) in causes.iter().zip(["audit", "big-orders"]) {
        assert!(cause.contains(name) && cause.contains("disk"), "{cause}");
    }

    let mut with_disk = shop.accepted.clone();
    add_disk(&mut with_disk);
    shop.gets(with_disk).await;
    shop.is_prepared().await;
    assert!(shop.publication().new_objects.is_empty());
    assert_eq!(shop.needs_fixing(), []);
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_switch_back_starts_the_same_object() {
    let shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    let first = shop.observed(BIG_ORDERS).generation;
    shop.applied(new_settings).await;
    let (new, _) = shop.last_built("big-orders");
    let second = shop.observed(BIG_ORDERS).generation;
    let mark = shop.scripts.mark();
    shop.puts_back().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    let third = shop.observed(BIG_ORDERS).generation;
    assert!(first != second && second != third && first != third);
    let mut life = shop.life("big-orders", mark);
    life.retain(|it| it.0 != Hook::Loses);
    life.sort();
    let mut expected = [(Hook::Stop, new), (Hook::Start, old), (Hook::Dispose, new)];
    expected.sort();
    assert_eq!(life, expected);
    shop.order_reaches("email", "second").await;
    shop.shut_down().await;
}

/// The object from before has other ports, so its place in the data flow is another one too.
#[tokio::test]
async fn u6_a_switch_back_to_other_ports_begins_again_with_the_same_object() {
    let shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    shop.applied(|change| {
        let settings = json!({ "keptSetting": "new", "outputs": ["out", "small"] });
        put(change, big_orders(settings));
    })
    .await;
    shop.order_reaches("email", "second").await;
    shop.puts_back().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    let calls = shop.script("big-orders").calls();
    let started = calls.iter().rfind(|call| call.hook == Hook::Start);
    assert_eq!(started.expect("a start").object, old);
    shop.reaches(EMAIL, LifecycleState::Running).await;
    shop.order_reaches("email", "third").await;
    // Its side of the graph works too.
    let out = shop.script("big-orders").port("out").await.expect("a port");
    assert_eq!(out.readers().len(), 1);
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_put_back_before_the_exchange_starts_the_old_object_again() {
    let shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    shop.opens(new_settings).await;
    shop.is_prepared().await;
    let (new, _) = shop.last_built("big-orders");
    let mark = shop.scripts.mark();
    let gate = shop.script("big-orders").hold(Hook::Stop);
    shop.applies().await;
    gate.entered().await.expect("it stops");
    shop.control.put_back_change().await.expect("it is open");
    shop.control.caught_up().await.expect("the graph");
    gate.release();
    shop.has_ended().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    let mut life = shop.life("big-orders", mark);
    life.retain(|it| it.0 != Hook::Loses && it.1 == old);
    assert_eq!(life, [(Hook::Stop, old), (Hook::Start, old)]);
    assert_eq!((shop.disposed(old), shop.disposed(new)), (0, 1));
    shop.order_reaches("email", "second").await;
    shop.shut_down().await;
}

fn with_a_live_setting(topology: &mut DesiredTopology) {
    let settings = json!({ "keptSetting": "old", "liveSetting": 2 });
    put(topology, big_orders(settings));
}

#[tokio::test]
async fn u6_an_update_in_place_is_put_back_in_place() {
    for runs in [true, false] {
        let shop = Shop::running().await;
        let (old, _) = shop.last_built("big-orders");
        if !runs {
            shop.handle(BIG_ORDERS).stop().await.expect("it stops");
        }
        let mark = shop.scripts.mark();
        shop.applied(with_a_live_setting).await;
        shop.puts_back().await;
        let calls = shop.scripts.calls_since(mark).into_iter();
        let given: Vec<_> = calls
            .filter_map(|call| match call.with {
                With::Settings(settings) => Some((call.object, settings.live_setting)),
                _ => None,
            })
            .collect();
        assert_eq!(given, [(old, Some(json!(2))), (old, None)]);
        assert_eq!(shop.script("big-orders").count(Hook::Build), 1);
        let state = match runs {
            true => LifecycleState::Running,
            false => LifecycleState::Stopped,
        };
        assert_eq!(shop.state(BIG_ORDERS), state);
        shop.shut_down().await;
    }
}

#[tokio::test]
async fn u6_a_refused_update_in_place_is_told_and_the_component_goes_on() {
    for runs in [true, false] {
        let shop = Shop::running().await;
        let (old, _) = shop.last_built("big-orders");
        if !runs {
            shop.handle(BIG_ORDERS).stop().await.expect("it stops");
        }
        let state = shop.state(BIG_ORDERS);
        let mark = shop.scripts.mark();
        let script = shop.script("big-orders");
        script.fail_next(Hook::SettingsChanged, fails("not these"));
        shop.opens(with_a_live_setting).await;
        shop.applies().await;
        let PutBackReason::Failed { component, cause } = shop.fails().await else {
            panic!("another reason");
        };
        assert_eq!(component, "big-orders");
        assert!(cause.contains("not these"), "{cause}");
        assert_eq!(shop.state(BIG_ORDERS), state);
        assert_eq!(shop.observed(BIG_ORDERS).failure, None);
        shop.puts_back().await;
        let mut life = shop.life("big-orders", mark);
        life.retain(|it| it.0 != Hook::Loses);
        assert_eq!(life, [(Hook::SettingsChanged, old)]);
        assert_eq!(shop.state(BIG_ORDERS), state);
        if runs {
            shop.order_reaches("email", "second").await;
        }
        shop.shut_down().await;
    }
}

#[tokio::test]
async fn u6_a_part_that_is_absent_holds_the_change_open() {
    let mut shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    shop.opens(|change| {
        put(
            change,
            on_disk(json!({ "keptSetting": "new", "needs": ["indexStore"] })),
        );
    })
    .await;
    shop.applies().await;
    shop.passes().await;
    assert_eq!(shop.open().phase, OpenChangePhase::Preparing);
    assert_eq!(shop.open().failure, None);
    assert_eq!(shop.last_built("big-orders").0, old);
    shop.order_reaches("email", "second").await;

    let mut with_disk = shop.accepted.clone();
    add_disk(&mut with_disk);
    shop.gets(with_disk).await;
    shop.is_applied().await;
    assert_eq!(shop.last_built("big-orders").1, Some(json!("new")));
    shop.order_reaches("email", "third").await;
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_failed_creation_is_built_again_at_the_apply() {
    let shop = Shop::begins(|scripts, _| {
        scripts
            .script("big-orders")
            .fail_next(Hook::Initialize, fails("not with the old setting"));
    })
    .await;
    shop.reaches(BIG_ORDERS, LifecycleState::CreationFailed)
        .await;
    shop.opens(new_settings).await;
    shop.is_prepared().await;
    assert_eq!(shop.script("big-orders").count(Hook::Build), 1);
    shop.applies().await;
    shop.is_applied().await;
    assert_eq!(shop.last_built("big-orders").1, Some(json!("new")));
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Running);
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_creation_that_fails_again_at_the_apply_is_told() {
    let shop = Shop::begins(|scripts, _| {
        let script = scripts.script("big-orders");
        script.nth(
            Hook::Initialize,
            1,
            drasi_scripted_components::Outcome::Fail(fails("old")),
        );
        script.nth(
            Hook::Initialize,
            2,
            drasi_scripted_components::Outcome::Fail(fails("new")),
        );
    })
    .await;
    shop.reaches(BIG_ORDERS, LifecycleState::CreationFailed)
        .await;
    shop.opens(new_settings).await;
    shop.applies().await;
    let PutBackReason::Failed { cause, .. } = shop.fails().await else {
        panic!("another reason");
    };
    assert!(cause.contains("new"), "{cause}");
    shop.puts_back().await;
    // It is built once more, from the settings from before.
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    assert_eq!(shop.last_built("big-orders").1, Some(json!("old")));
    shop.shut_down().await;
}

/// `big-orders` with its index in the store `disk`, which the graph has.
async fn on_a_store() -> Shop {
    let shop = Shop::begins(|_, first| {
        add_disk(first);
        put(
            first,
            on_disk(json!({ "keptSetting": "old", "needs": ["indexStore"] })),
        );
    })
    .await;
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    shop.reaches(EMAIL, LifecycleState::Running).await;
    shop
}

/// The change takes `big-orders` off the store, and the store out of the graph.
fn without_the_store(change: &mut DesiredTopology) {
    new_settings(change);
    change.resources.clear();
}

#[tokio::test]
async fn u6_a_removed_resource_stays_until_the_change_ends() {
    let mut shop = on_a_store().await;
    shop.applied(without_the_store).await;
    assert!(shop.publication().desired.resources.contains_key(&disk()));
    shop.ends().await;
    let mut after = shop.accepted.clone();
    without_the_store(&mut after);
    shop.gets(after).await;
    assert!(!shop.publication().desired.resources.contains_key(&disk()));
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Running);
    shop.order_reaches("email", "second").await;
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_an_object_comes_back_with_its_store() {
    let shop = on_a_store().await;
    let (old, _) = shop.last_built("big-orders");
    shop.applied(without_the_store).await;
    shop.order_reaches("email", "second").await;
    shop.puts_back().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    let calls = shop.script("big-orders").calls();
    let started = calls.iter().rfind(|call| call.hook == Hook::Start);
    assert_eq!(started.expect("a start").object, old);
    shop.order_reaches("email", "third").await;
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_part_that_leaves_disposes_the_kept_object_too() {
    let mut shop = on_a_store().await;
    let (old, _) = shop.last_built("big-orders");
    shop.applied(without_the_store).await;
    // The host takes the store away, so its own configuration waits for it.
    let mut without = shop.accepted.clone();
    without.resources.clear();
    shop.gets(without).await;
    assert_eq!(shop.disposed(old), 1);
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Running);
    shop.puts_back().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Pending).await;
    let waits = shop.observed(BIG_ORDERS).waiting_for;
    assert_eq!(waits, [DependencyWait::Resource { id: disk() }]);
    shop.shut_down().await;
}

/// A panic in a step damages the object of `big-orders`.
async fn is_damaged(shop: &Shop) {
    // The hook panics as it takes its settings, or in a step.
    shop.script("big-orders").panic_next(Hook::Step);
    let _ = shop.script("orders").push("out", order("bad")).await;
    shop.reaches(BIG_ORDERS, LifecycleState::Failed).await;
}

#[tokio::test]
async fn u6_a_damaged_object_is_kept_in_an_open_change() {
    let shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    is_damaged(&shop).await;
    shop.applied(new_settings).await;
    assert_eq!(shop.disposed(old), 0);
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Running);
    assert_eq!(shop.observed(BIG_ORDERS).failure, None);
    shop.ends().await;
    shop.waits_for("disposed", |now| now.new_objects.is_empty())
        .await;
    assert_eq!(shop.disposed(old), 1);
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_damaged_object_comes_back_failed() {
    let mut shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    is_damaged(&shop).await;
    let first = shop.observed(BIG_ORDERS).failure.expect("a failure");
    shop.applied(new_settings).await;
    let mark = shop.scripts.mark();
    let running = shop.now();
    shop.puts_back().await;
    assert_eq!(
        shop.states_from(running, BIG_ORDERS),
        [
            LifecycleState::Running,
            LifecycleState::Stopping,
            LifecycleState::Stopped,
            LifecycleState::Failed
        ]
    );
    let failure = shop.observed(BIG_ORDERS).failure.expect("a failure");
    assert_eq!(failure.cause.to_string(), first.cause.to_string());
    assert_eq!(failure.disposition, FailureDisposition::Terminal);
    assert_eq!(shop.observed(BIG_ORDERS).retries, 0);
    shop.passes().await;
    assert!(!shop.life("big-orders", mark).contains(&(Hook::Start, old)));
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Failed);

    // A start request takes a new object.
    shop.control.request_retry(&id(BIG_ORDERS));
    shop.passes().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    let (third, setting) = shop.last_built("big-orders");
    assert_eq!(setting, Some(json!("old")));
    assert_ne!(third, old);
    shop.waits_for("disposed", |now| now.new_objects.is_empty())
        .await;
    assert_eq!(shop.disposed(old), 1);
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_an_object_that_had_failed_comes_back_without_its_failure() {
    let shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    shop.script("big-orders").fail_step(1, fails("a bad order"));
    let _ = shop.script("orders").push("out", order("bad")).await;
    shop.reaches(BIG_ORDERS, LifecycleState::Failed).await;
    shop.applied(new_settings).await;
    let mark = shop.scripts.mark();
    shop.puts_back().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    assert_eq!(shop.observed(BIG_ORDERS).failure, None);
    assert!(shop.life("big-orders", mark).contains(&(Hook::Start, old)));
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_failure_with_the_new_settings_is_told_once_before_a_retry() {
    let mut shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    shop.opens(new_settings).await;
    shop.is_prepared().await;
    let script = shop.script("big-orders");
    script.fail_next(Hook::Start, Error::retryable("the warehouse is away"));
    shop.applies().await;
    let PutBackReason::Failed { component, cause } = shop.fails().await else {
        panic!("another reason");
    };
    assert_eq!(component, "big-orders");
    assert!(cause.contains("the warehouse is away"), "{cause}");
    let told = shop.open().failure;
    // The graph's own retry comes after it, and changes nothing of what is told.
    shop.passes().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    script.fail_step(1, fails("a bad order"));
    let _ = shop.script("orders").push("out", order("bad")).await;
    shop.reaches(BIG_ORDERS, LifecycleState::Failed).await;
    assert_eq!(shop.open().failure, told);
    shop.puts_back().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
    let calls = shop.script("big-orders").calls();
    let started = calls.iter().rfind(|call| call.hook == Hook::Start);
    assert_eq!(started.expect("a start").object, old);
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_an_earlier_failure_is_not_told() {
    let shop = Shop::running().await;
    shop.script("email").fail_step(1, fails("a bad order"));
    let _ = shop.script("orders").push("out", order("bad")).await;
    shop.reaches(EMAIL, LifecycleState::Failed).await;
    // `email` is unchanged, and `big-orders` fails while the change is prepared.
    shop.opens(new_settings).await;
    shop.is_prepared().await;
    shop.script("big-orders").fail_step(1, fails("another one"));
    let _ = shop.script("orders").push("out", order("bad-too")).await;
    shop.reaches(BIG_ORDERS, LifecycleState::Failed).await;
    shop.control.caught_up().await.expect("the graph");
    assert_eq!(shop.open().failure, None);
    shop.applies().await;
    shop.is_applied().await;
    assert_eq!(shop.open().failure, None);
    assert_eq!(shop.state(EMAIL), LifecycleState::Failed);
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Running);
    shop.ends().await;
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_stop_that_keeps_failing_is_told() {
    let shop = Shop::running().await;
    let script = shop.script("big-orders");
    script.fail_next(Hook::Stop, fails("it holds on"));
    // Also while the change is prepared: a person stops it.
    shop.opens(new_settings).await;
    shop.is_prepared().await;
    let _ = shop.handle(BIG_ORDERS).stop().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Stopping).await;
    let PutBackReason::Failed { component, cause } = shop.fails().await else {
        panic!("another reason");
    };
    assert_eq!(component, "big-orders");
    assert!(cause.contains("it holds on"), "{cause}");
    shop.puts_back().await;
    let _ = shop.handle(BIG_ORDERS).stop().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Stopped).await;

    let shop_of_the_apply = Shop::running().await;
    let shop = {
        shop.shut_down().await;
        shop_of_the_apply
    };
    let script = shop.script("big-orders");
    script.fail_next(Hook::Stop, fails("it holds on"));
    shop.opens(new_settings).await;
    shop.applies().await;
    let PutBackReason::Failed { cause, .. } = shop.fails().await else {
        panic!("another reason");
    };
    assert!(cause.contains("it holds on"), "{cause}");
    shop.puts_back().await;
    assert_eq!(shop.script("big-orders").count(Hook::Dispose), 1);
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_switch_back_follows_the_answer_about_the_data() {
    for (loses, counts) in [(Loss::Object, [1, 2, 3]), (Loss::Data, [1, 1, 1])] {
        let shop = Shop::begins(|scripts, _| scripts.script("big-orders").keep(Keep::Count)).await;
        shop.reaches(EMAIL, LifecycleState::Running).await;
        shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
        shop.script("big-orders").loses(Ok(loses));
        assert_eq!(shop.count_after("first").await, counts[0]);
        shop.applied(new_settings).await;
        assert_eq!(shop.count_after("second").await, counts[1], "{loses:?}");
        shop.puts_back().await;
        shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
        assert_eq!(shop.count_after("third").await, counts[2], "{loses:?}");
        shop.shut_down().await;
    }
}

#[tokio::test]
async fn u6_a_removal_does_not_begin_while_the_change_is_open() {
    let mut shop = Shop::running().await;
    let without_email = |change: &mut DesiredTopology| {
        change
            .components
            .retain(|node| node.descriptor.id() != &id(EMAIL));
        change
            .relationships
            .retain(|edge| edge.definition.to.component != id(EMAIL));
        new_settings(change);
    };
    shop.applied(without_email).await;
    assert_eq!(shop.state(EMAIL), LifecycleState::Running);
    shop.order_reaches("email", "second").await;
    shop.ends().await;
    assert_eq!(shop.script("email").count(Hook::Stop), 0);
    let mut after = shop.accepted.clone();
    without_email(&mut after);
    shop.erases(after, [EMAIL]).await;
    assert!(!shop
        .publication()
        .observed
        .components
        .contains_key(&id(EMAIL)));
    assert_eq!(shop.script("email").count(Hook::Dispose), 1);
    assert_eq!(shop.script("big-orders").count(Hook::Build), 2);
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_shutdown_of_an_open_change_disposes_every_object() {
    for is_applied in [false, true] {
        let shop = Shop::running().await;
        shop.opens(|change| {
            new_settings(change);
            add_audit(change);
        })
        .await;
        shop.is_prepared().await;
        if is_applied {
            shop.applies().await;
            shop.is_applied().await;
        }
        let registry = shop.control.subscribe_registry();
        shop.shut_down().await;
        assert_eq!(registry.borrow().open_change, None);
    }
}

#[tokio::test]
async fn p11_a_node_that_waits_for_its_change_says_so() {
    // `email` names `big-orders`, which is not in the graph.
    let shop = Shop::begins(|_, first| {
        first
            .components
            .retain(|node| node.descriptor.id() != &id(BIG_ORDERS));
        first.relationships.clear();
        let name = ComponentName::try_new("big-orders").expect("a name");
        let part = AwaitedPart::Component(name);
        first.awaiting.insert(id(EMAIL), [part].into());
    })
    .await;
    shop.reaches(EMAIL, LifecycleState::Blocked).await;
    let needed = shop.needs_fixing();
    assert_eq!(needed.len(), 1, "{needed:?}");

    shop.opens(|change| {
        new_settings(change);
        change.awaiting.clear();
        connect(change, ORDERS, BIG_ORDERS);
        connect(change, BIG_ORDERS, EMAIL);
    })
    .await;
    shop.is_prepared().await;
    let node = shop.observed(BIG_ORDERS);
    assert_eq!(node.state(), LifecycleState::Pending);
    let wait = DependencyWait::ItsChange { revision: REVISION };
    assert_eq!(
        wait.to_string(),
        "its change (revision 7) is not applied yet"
    );
    assert_eq!(node.waiting_for, [wait]);
    assert_eq!(shop.open().waits, [id(BIG_ORDERS)].into());
    // For its reader it is not in the graph yet, and no connection of it is there.
    assert_eq!(shop.needs_fixing(), needed);
    let now = shop.publication();
    assert!(now.desired.edges.is_empty());
    assert_eq!(shop.state(EMAIL), LifecycleState::Blocked);

    shop.applies().await;
    shop.is_applied().await;
    assert_eq!(shop.needs_fixing(), []);
    shop.order_reaches("email", "first").await;
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_failed_preparation_is_told_and_touches_nothing() {
    let shop = Shop::running().await;
    let mark = shop.scripts.mark();
    shop.script("big-orders")
        .fail_next(Hook::Initialize, fails("not these"));
    shop.opens(new_settings).await;
    let PutBackReason::Failed { component, cause } = shop.fails().await else {
        panic!("another reason");
    };
    assert_eq!(component, "big-orders");
    assert!(cause.contains("not these"), "{cause}");
    // An apply that was on its way does nothing any more.
    let _ = shop.control.apply_change(Default::default()).await;
    shop.control.caught_up().await.expect("the graph");
    shop.puts_back().await;
    let life = shop.life("big-orders", mark);
    assert!(
        !life
            .iter()
            .any(|it| [Hook::Stop, Hook::Start].contains(&it.0)),
        "{life:?}"
    );
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Running);
    assert_eq!(shop.needs_fixing(), []);
    shop.order_reaches("email", "second").await;
    shop.shut_down().await;
}

#[tokio::test]
async fn u6_a_stopped_component_stays_stopped() {
    let shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    shop.handle(BIG_ORDERS).stop().await.expect("it stops");
    shop.applied(new_settings).await;
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Stopped);
    shop.puts_back().await;
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Stopped);
    assert_eq!(shop.script("big-orders").count(Hook::Start), 1);
    shop.handle(BIG_ORDERS).start().await.expect("it starts");
    let calls = shop.script("big-orders").calls();
    let started = calls.iter().rfind(|call| call.hook == Hook::Start);
    assert_eq!(started.expect("a start").object, old);
    shop.shut_down().await;
}

/// The new object cannot be stopped, and only a person can go on. So the put-back ends, also when
/// the change brought a store that the object still has, and the one from before waits.
#[tokio::test]
async fn u5_p12_a_put_back_ends_when_the_new_object_does_not_stop() {
    let with_a_store = |change: &mut DesiredTopology| {
        add_disk(change);
        put(
            change,
            on_disk(json!({ "keptSetting": "new", "needs": ["indexStore"] })),
        );
    };
    for has_a_store in [false, true] {
        let mut shop = Shop::running().await;
        let (old, _) = shop.last_built("big-orders");
        match has_a_store {
            false => shop.applied(new_settings).await,
            true => shop.applied(with_a_store).await,
        }
        shop.script("big-orders")
            .fail_next(Hook::Stop, fails("it holds on"));
        shop.puts_back().await;
        let node = shop.observed(BIG_ORDERS);
        assert_eq!(node.state(), LifecycleState::Stopping);
        assert!(node.failure.is_some());
        assert_eq!(shop.disposed(old), 0);
        let has_the_store = |shop: &Shop| {
            let now = shop.publication();
            now.desired.resources.contains_key(&disk())
        };
        assert_eq!(has_the_store(&shop), has_a_store);
        shop.handle(BIG_ORDERS).stop().await.expect("it stops");
        shop.reaches(BIG_ORDERS, LifecycleState::Stopped).await;
        assert_eq!(shop.disposed(old), 0);
        shop.handle(BIG_ORDERS).start().await.expect("it starts");
        let calls = shop.script("big-orders").calls();
        let started = calls.iter().rfind(|call| call.hook == Hook::Start);
        assert_eq!(started.expect("a start").object, old);
        shop.order_reaches("email", "second").await;
        shop.passes().await;
        assert!(!has_the_store(&shop));
        shop.shut_down().await;
    }
}

/// The recorder of the steps has words for a change that is open, and its checks hold.
#[cfg(feature = "test-support")]
#[tokio::test]
async fn u6_the_steps_of_an_open_change_are_in_order() {
    use crate::test_support::reconciliation::{checks, record, ComponentOperation, Exchange, Step};
    for is_put_back in [false, true] {
        let shop = Shop::running().await;
        let recording = record(shop.scripts.instance().as_str());
        shop.applied(new_settings).await;
        match is_put_back {
            true => shop.puts_back().await,
            false => shop.ends().await,
        }
        shop.waits_for("disposed", |now| now.new_objects.is_empty())
            .await;
        shop.reaches(BIG_ORDERS, LifecycleState::Running).await;
        let mut steps = recording.take();
        assert_eq!(checks::exchanges(&steps, |_| true), []);
        let exchanged = steps.iter().filter_map(|step| match step {
            Step::Exchanged { exchange, .. } => Some(*exchange),
            _ => None,
        });
        let exchanged: Vec<_> = exchanged.collect();
        let ended = steps.iter().position(|step| *step == Step::ChangeEnded);
        if is_put_back {
            assert_eq!(exchanged, [Exchange::KeepsTheOld, Exchange::ComesBack]);
            assert_eq!(ended, None);
        } else {
            assert_eq!(exchanged, [Exchange::KeepsTheOld]);
            // A kept object that goes before the end is found.
            let gone = |step: &Step| {
                matches!(step, Step::Launched { operation, .. }
                    if *operation == ComponentOperation::Discard { replaced: true })
            };
            let gone = steps.iter().position(gone).expect("it goes");
            steps.swap(ended.expect("it ends"), gone);
            let found = checks::exchanges(&steps, |_| true);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].rule, checks::Rule::KeptUntilTheChangeEnds);
        }
        shop.shut_down().await;
    }
}

/// A change that adds a component and its reader: both wait for it, and neither needs fixing.
#[tokio::test]
async fn u6_an_added_reader_waits_for_its_change_too() {
    let shop = Shop::running().await;
    shop.opens(|change| {
        put(change, entry("small-orders", SMALL_ORDERS, json!({})));
        put(change, entry("audit", AUDIT, json!({})));
        connect(change, ORDERS, SMALL_ORDERS);
        connect(change, SMALL_ORDERS, AUDIT);
    })
    .await;
    shop.is_prepared().await;
    for component in [SMALL_ORDERS, AUDIT] {
        assert_eq!(shop.state(component), LifecycleState::Pending);
        let wait = DependencyWait::ItsChange { revision: REVISION };
        assert_eq!(shop.observed(component).waiting_for, [wait]);
    }
    assert_eq!(shop.needs_fixing(), []);
    // The data flow has no reader more.
    let out = shop.script("orders").port("out").await.expect("a port");
    assert_eq!(out.readers().len(), 1);
    shop.applies().await;
    shop.is_applied().await;
    shop.order_reaches("audit", "second").await;
    shop.ends().await;
    shop.shut_down().await;
}

/// `orders` leaves the graph, and `big-orders` still names it.
fn without_orders(topology: &mut DesiredTopology) {
    let nodes = &mut topology.components;
    nodes.retain(|node| *node.descriptor.id() != id(ORDERS));
    let edges = &mut topology.relationships;
    edges.retain(|edge| edge.definition.from.component != id(ORDERS));
    let name = ComponentName::try_new("orders").expect("a name");
    let part = AwaitedPart::Component(name);
    topology.awaiting.insert(id(BIG_ORDERS), [part].into());
}

/// `big-orders` is Blocked, because `orders` left the graph.
async fn is_blocked(shop: &mut Shop) {
    let mut without = shop.accepted.clone();
    without_orders(&mut without);
    shop.erases(without, [ORDERS]).await;
    shop.reaches(BIG_ORDERS, LifecycleState::Blocked).await;
    assert_ne!(shop.observed(BIG_ORDERS).waiting_for, []);
}

/// `big-orders` is at rest in the state `rest`, and its object will refuse the next setting.
async fn will_refuse_at_rest(rest: LifecycleState) -> Shop {
    let mut shop = Shop::running().await;
    match rest {
        LifecycleState::Blocked => is_blocked(&mut shop).await,
        _ => shop.handle(BIG_ORDERS).stop().await.expect("it stops"),
    }
    assert_eq!(shop.state(BIG_ORDERS), rest);
    let script = shop.script("big-orders");
    script.fail_next(Hook::SettingsChanged, fails("not these"));
    shop
}

#[tokio::test]
async fn p3_a_stopped_component_that_refuses_becomes_failed_directly() {
    let mut shop = will_refuse_at_rest(LifecycleState::Stopped).await;
    let first = shop.now();
    shop.gets_a_live_setting().await;
    shop.failed_directly(first, LifecycleState::Stopped);
    shop.shut_down().await;
}

#[tokio::test]
async fn p3_a_blocked_component_that_refuses_becomes_failed_directly() {
    let mut shop = will_refuse_at_rest(LifecycleState::Blocked).await;
    let first = shop.now();
    shop.gets_a_live_setting().await;
    shop.failed_directly(first, LifecycleState::Blocked);
    shop.shut_down().await;
}

/// `big-orders` gets a new object in an open change, and is Blocked when the change is put
/// back.
#[tokio::test]
async fn p3_a_damaged_object_of_a_blocked_component_comes_back_failed_directly() {
    let mut shop = Shop::running().await;
    is_damaged(&shop).await;
    shop.applied(new_settings).await;
    is_blocked(&mut shop).await;
    let first = shop.now();
    shop.puts_back().await;
    shop.failed_directly(first, LifecycleState::Blocked);
    shop.shut_down().await;
}

#[tokio::test]
async fn p3_a_running_component_that_refuses_still_stops_first() {
    let mut shop = Shop::running().await;
    let (object, _) = shop.last_built("big-orders");
    let script = shop.script("big-orders");
    script.fail_next(Hook::SettingsChanged, fails("not these"));
    let (first, mark) = (shop.now(), shop.scripts.mark());
    shop.gets_a_live_setting().await;
    shop.reaches(BIG_ORDERS, LifecycleState::Failed).await;
    assert_eq!(
        shop.states_from(first, BIG_ORDERS),
        [LifecycleState::Running, LifecycleState::Stopping, LifecycleState::Failed]
    );
    assert_eq!(
        shop.life("big-orders", mark),
        [(Hook::SettingsChanged, object), (Hook::Stop, object)]
    );
    shop.shut_down().await;
}

/// UF4, `needsNew`: `big-orders` fails while `orders` takes its new setting, and its own turn
/// comes while its `stop` goes on. The change that brought the setting builds the new object:
/// nobody makes another pass here.
#[tokio::test(start_paused = true)]
async fn uf4_a_component_that_failed_first_gets_its_new_object_in_the_same_change() {
    let mut shop = Shop::running().await;
    let (orders, script) = (shop.script("orders"), shop.script("big-orders"));
    let mut desired = shop.accepted.clone();
    put(
        &mut desired,
        entry("orders", ORDERS, json!({ "liveSetting": 2 })),
    );
    with_a_live_setting(&mut desired);
    let (given, stop) = (orders.hold(Hook::SettingsChanged), script.hold(Hook::Stop));
    script.fail_next(Hook::Step, fails("not this order"));
    let fails_first = async {
        given.entered().await.expect("the turn of `orders`");
        orders
            .push("out", order("second"))
            .await
            .expect("it is sent");
        stop.entered().await.expect("it failed");
        given.release();
        // The clock moves when no task can go on, so the turn of `big-orders` has come.
        tokio::time::sleep(Duration::from_millis(1)).await;
        stop.release();
    };
    tokio::join!(
        shop.gets_live_settings(desired, &[ORDERS, BIG_ORDERS]),
        fails_first
    );
    assert_eq!(built_with(&script), [None, Some(json!(2))]);
    shop.shut_down().await;
}

/// The live setting with which each object was built.
fn built_with(script: &Script) -> Vec<Option<Value>> {
    let calls = script.calls().into_iter();
    calls
        .filter_map(|call| match call.with {
            With::Build { settings, .. } => Some(settings.live_setting),
            _ => None,
        })
        .collect()
}

/// Rule 17, `needsNew`: a step goes on when the change of `liveSetting: 2` ends, and the object
/// refuses 2 while the change of 3 waits for it. That change builds the new object with 3.
#[tokio::test(start_paused = true)]
async fn u4_a_refusal_of_an_earlier_setting_leaves_the_next_to_its_change() {
    let mut shop = Shop::running().await;
    let (orders, script) = (shop.script("orders"), shop.script("big-orders"));
    script.fail_next(Hook::SettingsChanged, fails("not these"));
    let step = script.hold_step();
    let sent = orders.push("out", order("second")).await;
    sent.expect("it is sent");
    step.entered().await.expect("the step");
    shop.gets_a_live_setting().await;
    assert_eq!(script.count(Hook::SettingsChanged), 0);
    let mut desired = shop.accepted.clone();
    let settings = json!({ "keptSetting": "old", "liveSetting": 3 });
    put(&mut desired, big_orders(settings));
    let refuses = async {
        // The clock moves when no task can go on, so the change waits for the object.
        tokio::time::sleep(Duration::from_millis(1)).await;
        step.release();
    };
    tokio::join!(shop.gets_live_settings(desired, &[BIG_ORDERS]), refuses);
    assert_eq!(built_with(&script), [None, Some(json!(3))]);
    shop.shut_down().await;
}

/// The driver gives an update again while the store has no mark of its end. A refusal is that
/// end, whether or not the `stop` after it failed (U4).
#[tokio::test(start_paused = true)]
async fn u4_an_update_that_was_refused_is_not_carried_out_again() {
    for stop_fails in [false, true] {
        let mut shop = Shop::running().await;
        let script = shop.script("big-orders");
        script.fail_next(Hook::SettingsChanged, fails("not these"));
        if stop_fails {
            script.fail_next(Hook::Stop, fails("not now"));
        }
        let mark = shop.scripts.mark();
        for _ in 0..2 {
            shop.gets_a_live_setting().await;
            tokio::time::sleep(LIMIT).await;
        }
        let life = shop.life("big-orders", mark).into_iter();
        let hooks: Vec<_> = life.map(|(hook, _)| hook).collect();
        assert_eq!(hooks, [Hook::SettingsChanged, Hook::Stop], "{stop_fails}");
        shop.shut_down().await;
    }
}

/// The next passes of the driver call none either, and a component that a person had
/// stopped stays not to run.
#[tokio::test]
async fn p3_no_hook_is_called_on_the_way_to_failed_at_rest() {
    for rest in [LifecycleState::Stopped, LifecycleState::Blocked] {
        let mut shop = will_refuse_at_rest(rest).await;
        let (object, _) = shop.last_built("big-orders");
        let to_run = shop.observed(BIG_ORDERS).to_run;
        assert_eq!(to_run, rest == LifecycleState::Blocked);
        let mark = shop.scripts.mark();
        shop.gets_a_live_setting().await;
        shop.passes().await;
        assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Failed);
        assert_eq!(shop.observed(BIG_ORDERS).to_run, to_run);
        let life = shop.life("big-orders", mark);
        assert_eq!(life, [(Hook::SettingsChanged, object)], "{rest}");
        shop.shut_down().await;
    }

    let mut shop = Shop::running().await;
    let (old, _) = shop.last_built("big-orders");
    is_damaged(&shop).await;
    shop.applied(new_settings).await;
    is_blocked(&mut shop).await;
    let mark = shop.scripts.mark();
    shop.puts_back().await;
    shop.passes().await;
    assert_eq!(shop.state(BIG_ORDERS), LifecycleState::Failed);
    let life = shop.life("big-orders", mark).into_iter();
    let hooks =
        life.filter(|(hook, object)| *object == old || matches!(hook, Hook::Start | Hook::Stop));
    assert_eq!(hooks.collect::<Vec<_>>(), []);
    shop.shut_down().await;
}
