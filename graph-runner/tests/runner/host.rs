// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The controller, as a test plays it: it holds the objects, calls the hooks,
//! and tells the runner what changed.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::NonZeroUsize,
    sync::Arc,
    time::Duration,
};

use drasi_contracts::contract::{
    graph_side::{self, ReadOutPort, ReadPorts},
    prelude::*,
    ComponentObject, ComponentType,
};
use drasi_graph_runner::{
    BuiltObject, ComponentFlow, ComponentPlan, EndedBy, Event, Failure, Input, LogOptions,
    ObjectNumber, Observed, Options, Prepared, Returned, RunEnd, Runner, RunnerError,
    SettingsAnswer, Start, StartedBy, WholeGraph, WithoutAPlan,
};
use drasi_scripted_components::{
    Script, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts, WAIT,
};
use serde_json::{json, Value};
use tokio::{
    runtime::Handle,
    sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender},
    time::timeout,
};

/// The Graph Time at the start of each test.
pub const BEGIN: GraphTime = GraphTime::from_millis(1_000_000);

fn is_of(event: &Event, name: &str) -> bool {
    let (Event::Failed { component, .. }
    | Event::WorkEnded { component, .. }
    | Event::RunReturned { component, .. }
    | Event::Ready { component }
    | Event::IsSlow { component, .. }
    | Event::LostItsPlace { component, .. }
    | Event::SettingsChanged { component, .. }) = event;
    *component == id(name)
}

pub struct Host {
    pub runner: Arc<Runner>,
    pub scripts: Scripts,
    pub observed: UnboundedReceiver<Observed>,
    events: UnboundedReceiver<Event>,
    behind: Vec<Event>,
    /// The components that have their starting data, in the order of the events. Most tests
    /// see this in what the component received.
    ready: Vec<ComponentId>,
    /// Events that came while the test waited for another component.
    waiting: VecDeque<Event>,
    /// The objects that the controller has now.
    objects: BTreeMap<String, Returned>,
    /// The number of the last object of each, as the runner knows it.
    pub numbers: BTreeMap<String, ObjectNumber>,
    /// What ended the work of each at last.
    ends: BTreeMap<String, EndedBy>,
    /// The components whose object comes back by itself, after a failure.
    failed: BTreeSet<String>,
    names: BTreeMap<ComponentId, String>,
    types: BTreeMap<String, (ComponentType, Value)>,
    /// Gets what each process of the graph observes.
    observer: UnboundedSender<Observed>,
    /// The definition of the graph, as the test has added to it.
    pub plans: Vec<ComponentPlan>,
    pub inputs: Vec<Input>,
    /// The components whose plan the next process does not have at its beginning.
    pub without_a_plan: BTreeSet<ComponentId>,
    /// What the controller keeps with the data of each, from its next object on.
    pub records: BTreeMap<String, &'static str>,
}

/// What a component had before an exchange.
pub struct Before {
    pub object: BuiltObject,
    pub plan: ComponentPlan,
    pub inputs: Vec<Input>,
}

pub fn id(name: &str) -> ComponentId {
    ComponentId::predictable([("name", name)])
}

pub fn order(id: &str, total: i64) -> Change {
    Change::insert(Node::new("Order", id).set("total", total))
}

/// The orders with these ids.
pub fn orders<const N: usize>(ids: [&str; N]) -> Changes {
    ids.map(|id| order(id, 100)).to_vec()
}

fn input(reader: &str, in_port: &str, sender: &str) -> Input {
    Input {
        reader: id(reader),
        in_port: in_port.to_owned(),
        sender: id(sender),
        out_port: "out".to_owned(),
    }
}

fn observed_by(observer: &UnboundedSender<Observed>, options: Options) -> Options {
    Options {
        observer: Some(observer.clone()),
        ..options
    }
}

/// Every task has done what it can: the paused clock moves only then.
pub async fn quiet() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

impl Host {
    pub fn new() -> Self {
        Self::with(Options {
            graph_time: Some(BEGIN),
            ..Options::default()
        })
    }

    pub fn with(options: Options) -> Self {
        let (observer, observed) = unbounded_channel();
        let options = observed_by(&observer, options);
        let made = Runner::new(Handle::current(), options).expect("a runner");
        Self::over(made, observer, observed)
    }

    /// A graph with a log, which has nothing.
    pub async fn logged(options: Options, log: LogOptions) -> Self {
        let (observer, observed) = unbounded_channel();
        let options = observed_by(&observer, options);
        let made = Runner::logged(Handle::current(), options, log, WholeGraph::default()).await;
        Self::over(made.expect("a runner"), observer, observed)
    }

    /// The process has ended, and this is the next one, over the log that it left. The graph has
    /// the plans and the inputs that are here now. The scripts, and what was observed, go on.
    pub async fn in_a_new_process(
        &mut self,
        options: Options,
        log: LogOptions,
    ) -> Result<(), RunnerError> {
        let options = observed_by(&self.observer, options);
        let plans = self.plans.iter();
        let (without, with): (Vec<_>, Vec<_>) =
            plans.partition(|plan| self.without_a_plan.contains(&plan.id));
        let without = without.into_iter().map(|plan| WithoutAPlan {
            id: plan.id.clone(),
            name: plan.name.clone(),
            role: plan.role,
            start: plan.start.clone(),
            switched_on: plan.switched_on,
            reorder_window: plan.reorder_window,
        });
        let graph = WholeGraph {
            components: with.into_iter().cloned().collect(),
            without_a_plan: without.collect(),
            inputs: self.inputs.clone(),
        };
        let (runner, events) = Runner::logged(Handle::current(), options, log, graph).await?;
        (self.runner, self.events) = (Arc::new(runner), events);
        self.objects.clear();
        self.numbers.clear();
        self.ends.clear();
        self.failed.clear();
        self.waiting.clear();
        self.behind.clear();
        self.ready.clear();
        Ok(())
    }

    fn over(
        (runner, events): (Runner, UnboundedReceiver<Event>),
        observer: UnboundedSender<Observed>,
        observed: UnboundedReceiver<Observed>,
    ) -> Self {
        Self {
            runner: Arc::new(runner),
            scripts: Scripts::new(),
            observed,
            events,
            ready: Vec::new(),
            behind: Vec::new(),
            waiting: VecDeque::new(),
            objects: BTreeMap::new(),
            numbers: BTreeMap::new(),
            ends: BTreeMap::new(),
            failed: BTreeSet::new(),
            names: BTreeMap::new(),
            types: BTreeMap::new(),
            observer,
            plans: Vec::new(),
            inputs: Vec::new(),
            without_a_plan: BTreeSet::new(),
            records: BTreeMap::new(),
        }
    }

    /// `orders`, which feeds `big-orders`, which feeds `email`: all Running.
    pub async fn line() -> Self {
        let mut host = Self::new();
        host.source("orders", 100).await;
        host.model("big-orders", "orders", 100).await;
        host.reaction("email", "big-orders").await;
        host
    }

    /// `orders`, which feeds `email` and `audit`: all Running.
    pub async fn two_readers(buffer: usize) -> Self {
        let mut host = Self::new();
        host.source("orders", buffer).await;
        host.reaction("email", "orders").await;
        host.reaction("audit", "orders").await;
        host
    }

    pub fn script(&self, name: &str) -> Script {
        self.scripts.script(name)
    }

    // ---- Components

    pub async fn source(&mut self, name: &str, buffer: usize) {
        self.add::<ScriptedSource>(name, buffer);
        self.begins(name).await;
    }

    pub async fn model(&mut self, name: &str, sender: &str, buffer: usize) {
        self.add::<ScriptedModel>(name, buffer);
        self.connect(name, sender);
        self.begins(name).await;
    }

    /// `orders`, which feeds `big-orders` with a port `due` for notices, which feeds
    /// `email`: all Running.
    pub async fn with_notices(window: Duration) -> Self {
        let mut host = Self::new();
        host.source("orders", 100).await;
        host.add_with::<ScriptedModel>("big-orders", 100, json!({"notices": ["due"]}), |plan| {
            plan.start = Start::Empty;
            plan.reorder_window = window;
        });
        host.connect("big-orders", "orders");
        host.begins("big-orders").await;
        host.reaction("email", "big-orders").await;
        host
    }

    pub async fn reaction(&mut self, name: &str, sender: &str) {
        self.add::<ScriptedReaction>(name, 1);
        self.connect(name, sender);
        self.begins(name).await;
    }

    /// The component is in the graph, and starts empty. `buffer` is the size of
    /// each OUT port.
    pub fn add<C: Component>(&mut self, name: &str, buffer: usize) {
        let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
        self.add_with::<C>(name, buffer, json!({}), empty);
    }

    /// The component reads the sender, starts in this way, and is Running.
    pub async fn starts<C: Component>(&mut self, name: &str, sender: &str, start: Start) {
        self.add_with::<C>(name, 100, json!({}), |plan| plan.start = start);
        self.connect(name, sender);
        self.begins(name).await;
    }

    pub fn add_with<C: Component>(
        &mut self,
        name: &str,
        buffer: usize,
        settings: Value,
        change: impl FnOnce(&mut ComponentPlan),
    ) {
        let plan = Self::plan::<C>(name, buffer, &settings, change);
        self.runner.add(plan.clone()).expect("a new component");
        self.plans.push(plan);
        self.names.insert(id(name), name.to_owned());
        let kind = ComponentType::of::<C>().expect("a kind");
        self.types.insert(name.to_owned(), (kind, settings));
    }

    /// The plan of a component that the graph has in the next process.
    pub fn plans_a<C: Component>(&mut self, plan: ComponentPlan, settings: Value) {
        self.names.insert(plan.id.clone(), plan.name.clone());
        let kind = ComponentType::of::<C>().expect("a kind");
        self.types.insert(plan.name.clone(), (kind, settings));
        self.plans.push(plan);
    }

    /// What the runner must know of a component. `buffer` is the size of each OUT port.
    pub fn plan<C: Component>(
        name: &str,
        buffer: usize,
        settings: &Value,
        change: impl FnOnce(&mut ComponentPlan),
    ) -> ComponentPlan {
        let kind = ComponentType::of::<C>().expect("a kind");
        let ports = kind.ports(settings).expect("the ports");
        let size = NonZeroUsize::new(buffer).expect("a size");
        let outs = ports.out_ports().iter();
        let buffers = outs.map(|port| (port.name().to_owned(), size)).collect();
        let mut plan = ComponentPlan {
            buffers,
            ..ComponentPlan::new(id(name), name, kind.kind().role(), ports)
        };
        change(&mut plan);
        plan
    }

    pub fn connect(&mut self, reader: &str, sender: &str) {
        self.connects(input(reader, "in", sender));
    }

    pub fn connect_to(&mut self, reader: &str, in_port: &str, sender: &str) {
        self.connects(input(reader, in_port, sender));
    }

    fn connects(&mut self, input: Input) {
        self.runner.connect(&input).expect("a connection");
        self.inputs.push(input);
    }

    /// The plan of a component, to change it for the next process.
    pub fn plan_of(&mut self, name: &str) -> &mut ComponentPlan {
        let mut plans = self.plans.iter_mut();
        plans.find(|plan| plan.id == id(name)).expect("a plan")
    }

    /// The port `in` of the reader reads the port `out` of the sender.
    pub fn input(&self, reader: &str, sender: &str) -> Input {
        input(reader, "in", sender)
    }

    /// `in_port` of the reader reads this OUT port.
    pub fn connect_ports(&mut self, reader: &str, in_port: &str, sender: &str, out_port: &str) {
        let input = Input {
            out_port: out_port.to_owned(),
            ..input(reader, in_port, sender)
        };
        self.connects(input);
    }

    /// `left` and `right`, which feed `joined`; `left` feeds `audit` too. The
    /// join waits this long for a sender that lags, and `joined` starts empty.
    pub async fn joined(window: Duration) -> Self {
        Self::joined_with(window, 100).await
    }

    /// The same with a buffer of this many records at `right`.
    pub async fn joined_with(window: Duration, buffer: usize) -> Self {
        let mut host = Self::new();
        host.source("left", 100).await;
        host.source("right", buffer).await;
        host.add_with::<ScriptedModel>("joined", 100, json!({"inputs": ["l", "r"]}), |plan| {
            plan.start = Start::Empty;
            plan.reorder_window = window;
        });
        host.connect_to("joined", "l", "left");
        host.connect_to("joined", "r", "right");
        host.begins("joined").await;
        host.reaction("audit", "left").await;
        host
    }

    /// The controller builds an object.
    pub fn build(&mut self, name: &str, keeps_data: bool) {
        let object = self.staged(name);
        self.switches_to(name, object, keeps_data);
    }

    /// The next object is built with these settings.
    pub fn settings(&mut self, name: &str, settings: Value) {
        self.types.get_mut(name).expect("a component").1 = settings;
    }

    /// The controller has built an object, and the runner does not know of it.
    pub fn staged(&self, name: &str) -> ComponentObject {
        let side = self.runner.graph_side(&id(name)).expect("a side");
        let instance = self.scripts.instance().clone();
        let build = graph_side::build(id(name), instance, name, None, side);
        let (kind, settings) = &self.types[name];
        kind.build(settings, &build).expect("an object")
    }

    /// Another plan for a component that has an object: with these settings and inputs,
    /// buffers of 100 records, and an empty start if `change` does not say another one.
    pub fn prepares<C: Component>(
        &self,
        name: &str,
        settings: &Value,
        inputs: &[Input],
        change: impl FnOnce(&mut ComponentPlan),
    ) -> Result<Prepared, RunnerError> {
        let plan = Self::plan::<C>(name, 100, settings, |plan| {
            plan.start = Start::Empty;
            change(plan);
        });
        self.runner.prepares(plan, inputs.to_vec())
    }

    /// An object of a prepared plan, beside the one that the component has.
    pub fn staged_for<C: Component>(
        &self,
        prepared: &Prepared,
        settings: &Value,
    ) -> Result<ComponentObject> {
        let plan = prepared.plan();
        let instance = self.scripts.instance().clone();
        let side = prepared.graph_side();
        let build = graph_side::build(plan.id.clone(), instance, &plan.name, None, side);
        let kind = ComponentType::of::<C>().expect("a kind");
        kind.build(settings, &build)
    }

    /// The component has this object and the prepared plan from now on. The controller keeps
    /// what it had before. A refused object is dropped.
    pub fn exchanges(
        &mut self,
        name: &str,
        prepared: &Prepared,
        object: ComponentObject,
    ) -> Result<Before, RunnerError> {
        let record = self.records.get(name).map(|it| it.as_bytes().into());
        let exchanged = self.runner.built_with(prepared, object, record);
        let exchanged = exchanged.map_err(|refused| refused.error)?;
        let old = self.take_object(name);
        assert_eq!(old.number(), exchanged.old_object);
        let number = exchanged.object.number();
        self.numbers.insert(name.to_owned(), number);
        let object = Returned::Whole(exchanged.object);
        self.objects.insert(name.to_owned(), object);
        Ok(Before {
            object: old,
            plan: exchanged.old_plan,
            inputs: exchanged.old_inputs,
        })
    }

    pub fn record_of(&self, name: &str) -> Option<String> {
        let record = self.runner.record_of(&id(name)).expect("a component");
        record.map(|it| String::from_utf8_lossy(&it).into_owned())
    }

    /// This is the object of the component from now on.
    pub fn switches_to(&mut self, name: &str, object: ComponentObject, keeps_data: bool) {
        self.tries_to_build(name, object, keeps_data)
            .expect("built");
    }

    /// The controller builds an object, which may be refused.
    pub fn try_build(&mut self, name: &str, keeps_data: bool) -> Result<(), RunnerError> {
        let object = self.staged(name);
        self.tries_to_build(name, object, keeps_data)
    }

    /// A refused object is dropped.
    pub fn tries_to_build(
        &mut self,
        name: &str,
        object: ComponentObject,
        keeps_data: bool,
    ) -> Result<(), RunnerError> {
        let record = self.records.get(name).map(|it| it.as_bytes().into());
        let built = self.runner.built(&id(name), object, keeps_data, record);
        let built = built.map_err(|refused| refused.error)?;
        self.numbers.insert(name.to_owned(), built.number());
        self.objects.insert(name.to_owned(), Returned::Whole(built));
        Ok(())
    }

    pub async fn begins(&mut self, name: &str) {
        self.build(name, false);
        self.start(name).await;
    }

    /// The object, which only the controller has while the component does not
    /// work.
    pub fn object(&mut self, name: &str) -> &mut Returned {
        self.objects
            .get_mut(name)
            .expect("the controller has the object")
    }

    /// An object that can run.
    pub fn take_object(&mut self, name: &str) -> BuiltObject {
        match self.objects.remove(name) {
            Some(Returned::Whole(object)) => object,
            other => panic!("`{name}` has no whole object: {other:?}"),
        }
    }

    // ---- Starts and stops

    /// The component is Running, and its `run` has begun.
    pub async fn start(&mut self, name: &str) {
        self.start_now(name).await;
        quiet().await;
    }

    /// The component is Running, and its task has had no turn yet.
    pub async fn start_now(&mut self, name: &str) {
        self.object(name).hooks().start().await.expect("`start`");
        let started = self.try_start(name, StartedBy::Person).await;
        started.expect("it runs");
    }

    /// The same as [`Self::start`], and it says who asks.
    pub async fn start_as(&mut self, name: &str, by: StartedBy) {
        self.object(name).hooks().start().await.expect("`start`");
        self.try_start(name, by).await.expect("it runs");
        quiet().await;
    }

    /// No hook is called. The controller has the object again after a refusal.
    pub async fn try_start(&mut self, name: &str, by: StartedBy) -> Result<(), RunnerError> {
        let object = self.take_object(name);
        self.runner.runs(object, by).map_err(|refused| {
            let object = Returned::Whole(refused.object);
            self.objects.insert(name.to_owned(), object);
            refused.error
        })
    }

    /// What a panic did to the last object that came back.
    pub fn damage(&self, name: &str) -> Option<String> {
        match self.objects.get(name) {
            Some(Returned::Damaged { panic, .. }) => Some(panic.clone()),
            _ => None,
        }
    }

    /// What ended the last work of the component.
    pub fn ended_by(&self, name: &str) -> EndedBy {
        self.ends[name]
    }

    /// The object of the component is disposed.
    pub fn object_gone(&self, name: &str) -> Result<(), RunnerError> {
        self.runner.object_gone(&id(name), self.numbers[name])
    }

    /// The controller goes away, and reads no event any more.
    pub fn drops_the_events(&mut self) {
        self.events = unbounded_channel().1;
    }

    /// A stop as a user asks for it: a drain, `stop`, Stopped.
    pub async fn stop(&mut self, name: &str) {
        self.runner
            .stops(&id(name), StopMode::Drain)
            .expect("a stop");
        self.stops_now(name, StopMode::Drain).await;
    }

    /// The controller fails the component: `stop` with `Abort`, and then Failed.
    pub async fn fail(&mut self, name: &str) {
        self.runner
            .stops(&id(name), StopMode::Abort)
            .expect("a stop");
        self.stops_now(name, StopMode::Abort).await;
    }

    /// The rest of a stop that the test has asked for.
    pub async fn stops_now(&mut self, name: &str, mode: StopMode) {
        self.gets_back(name).await;
        self.object(name).hooks().stop(mode).await.expect("`stop`");
        self.runner.rests(&id(name)).expect("at rest");
    }

    /// The component leaves the graph: `dispose`, and then its node is not there.
    pub async fn leaves(&mut self, name: &str) {
        let mut object = self.take_object(name);
        let disposed = object.hooks().dispose(Data::Erase).await;
        disposed.expect("`dispose`");
        self.runner.leaves(&id(name)).expect("it leaves");
    }

    /// The same for a component whose object is gone already.
    pub fn leaves_without_an_object(&self, name: &str) {
        self.runner.leaves(&id(name)).expect("it leaves");
    }

    pub fn command(&self, name: &str, command: drasi_graph_runner::Command) {
        self.runner.command(&id(name), command).expect("a command");
    }

    pub fn flow_of(&self, name: &str) -> ComponentFlow {
        self.runner.flow_of(&id(name)).expect("a component")
    }

    // ---- What comes back

    /// The next event of the component.
    pub async fn event(&mut self, name: &str) -> Event {
        let is_mine = |event: &Event| is_of(event, name);
        if let Some(at) = self.waiting.iter().position(is_mine) {
            return self.waiting.remove(at).expect("an event");
        }
        loop {
            let event = timeout(WAIT, self.events.recv()).await;
            let event = event.unwrap_or_else(|_| {
                panic!(
                    "waited {WAIT:?} for an event of `{name}`; {:?}",
                    self.waiting
                )
            });
            let event = event.expect("the runner is there");
            let is_only_told = matches!(
                event,
                Event::Ready { .. } | Event::IsSlow { .. } | Event::LostItsPlace { .. }
            );
            if is_mine(&event) && !is_only_told {
                return event;
            }
            self.keep(event);
        }
    }

    fn keep(&mut self, event: Event) {
        match event {
            Event::Ready { component } => self.ready.push(component),
            Event::IsSlow { .. } | Event::LostItsPlace { .. } => self.behind.push(event),
            event => self.waiting.push_back(event),
        }
    }

    fn reads_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.keep(event);
        }
    }

    /// How often it was told that the component has its starting data.
    pub async fn times_ready(&mut self, name: &str) -> usize {
        quiet().await;
        self.reads_events();
        let its = self.ready.iter().filter(|ready| **ready == id(name));
        its.count()
    }

    /// What was told of readers that are slow or lost their place without work, as text.
    pub async fn told_behind(&mut self) -> Vec<String> {
        quiet().await;
        self.reads_events();
        let told = std::mem::take(&mut self.behind).into_iter();
        let told = told.map(|event| match event {
            Event::IsSlow { component, input } => {
                format!("{component} is slow for {} of {}", input.port, input.sender)
            }
            Event::LostItsPlace { component, inputs } => {
                let inputs = inputs.iter();
                let inputs = inputs.map(|input| format!(" {} of {}", input.port, input.sender));
                format!("{component} lost{}", inputs.collect::<String>())
            }
            other => panic!("{other:?}"),
        });
        told.collect()
    }

    /// The object comes back.
    pub async fn gets_back(&mut self, name: &str) {
        match self.event(name).await {
            Event::WorkEnded {
                object, ended_by, ..
            } => {
                self.failed.remove(name);
                self.objects.insert(name.to_owned(), object);
                self.ends.insert(name.to_owned(), ended_by);
            }
            other => panic!("not the end of the work of `{name}`: {other:?}"),
        }
    }

    pub async fn failure(&mut self, name: &str) -> Failure {
        self.failure_and_loads(name).await.0
    }

    /// The failure, and whether the component was loading its starting data.
    pub async fn failure_and_loads(&mut self, name: &str) -> (Failure, bool) {
        match self.event(name).await {
            Event::Failed { failure, loads, .. } => {
                self.failed.insert(name.to_owned());
                (failure, loads)
            }
            other => panic!("not a failure of `{name}`: {other:?}"),
        }
    }

    pub async fn run_returned(&mut self, name: &str) -> RunEnd {
        match self.event(name).await {
            Event::RunReturned { how, .. } => how,
            other => panic!("not the end of `run` of `{name}`: {other:?}"),
        }
    }

    pub async fn settings_answer(&mut self, name: &str) -> SettingsAnswer {
        match self.event(name).await {
            Event::SettingsChanged { answer, .. } => answer,
            other => panic!("not an answer of `{name}`: {other:?}"),
        }
    }

    /// Nothing more was told than what the test has read. The object of a component
    /// whose failure the test has read comes back by itself, and may have come.
    pub async fn no_event(&mut self) {
        quiet().await;
        self.reads_events();
        let (failed, names) = (&self.failed, &self.names);
        let mut others = self.waiting.iter().filter(|event| {
            let back = matches!(event, Event::WorkEnded { component, .. }
                if failed.contains(&names[component]));
            !back
        });
        assert!(others.next().is_none(), "{:?}", self.waiting);
    }

    /// Nothing about this component was told, and its object is not back.
    pub async fn nothing_came(&mut self, name: &str) {
        quiet().await;
        self.reads_events();
        let its: Vec<_> = self.waiting.iter().filter(|e| is_of(e, name)).collect();
        assert!(its.is_empty(), "{its:?}");
    }

    // ---- Data

    /// The source sends one order with this Source Time.
    pub async fn push_at(&self, source: &str, id: &str, time: u64) {
        let change = order(id, 100).at(SourceTime::from_millis(time));
        let pushed = self.script(source).push("out", change).await;
        pushed.expect("a push");
    }

    /// `orders` sends one record with one order.
    pub async fn push(&self, order: &str) -> Result<(), PushError> {
        self.script("orders").push("out", orders([order])).await
    }

    pub async fn pushes<const N: usize>(&self, ids: [&str; N]) {
        for id in ids {
            self.push(id).await.expect("a push");
        }
    }

    /// The ids of the orders that the component has processed.
    pub fn received(&self, name: &str) -> Vec<String> {
        let received = self.script(name).received();
        received
            .iter()
            .map(|change| change.id().to_owned())
            .collect()
    }
}
