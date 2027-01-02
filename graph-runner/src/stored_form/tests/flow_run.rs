// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A logged flow whose writes go through the stored form into a store in memory. After every
//! write all rows are read back, and are the graph that [`flow::Stored::apply`] makes of the
//! same writes: in the places of the flow, and in those of a new process.

use std::num::NonZeroUsize;

use drasi_contracts::contract::{graph_side, Node, RecordId, Row, SourceTime};
use drasi_core::in_memory_index::in_memory_graph_log::InMemoryGraphLogStore;
use drasi_core_types::interface::{GraphLog, GraphLogStore};
use drasi_graph_flow::{
    Change as Redefined, ComponentDefinition, Doing, FlowError, Graph, GraphFlow, Lifecycle,
    Logged, Logging, Object, Output, Phase, Report, Start,
};
use futures_util::FutureExt;

use super::*;

type Flow = GraphFlow<Stored, Logged<Stored, CallersPart>>;
type InStore = flow::Stored<Stored, CallersPart>;

const ORDERS: Place = Place(0);
const RETURNS: Place = Place(1);
const BIG_ORDERS: Place = Place(2);
const EMAIL: Place = Place(3);
const AUDIT: Place = Place(4);

/// A clock that is behind the count of the flow, so the store has that count.
const EARLY: GraphTime = GraphTime::from_millis(0);

/// The store in memory never waits.
fn now<T>(future: impl std::future::Future<Output = T>) -> T {
    future.now_or_never().expect("a call that does not wait")
}

fn connection(sender: Place, port: usize, reader: Place) -> Connection {
    let component = sender;
    let from = PortId { component, port };
    Connection { from, reader }
}

struct Host {
    flow: Flow,
    log: Arc<dyn GraphLog>,
    form: StoredForm,
    epochs: Epochs,
    names: Arc<Names>,
    /// The names at each write that is on the line.
    line: BTreeMap<u64, Arc<Names>>,
    /// What the store must have.
    expected: InStore,
    /// The names of what the store has. A place that was given away has its old name until the
    /// store has something of the component that has it now.
    in_store: Names,
    /// The members that left and whose place another one has in the store now.
    gone: BTreeMap<Member, u64>,
    objects: u64,
    random: Random,
    /// The id of each record that was sent.
    sent: Vec<RecordId>,
    seen: Seen,
}

/// What the run has to show, or it proves nothing.
#[derive(Debug, Default, PartialEq, Eq)]
struct Seen {
    a_component_left: bool,
    its_place_was_given_away: bool,
    its_definition_changed: bool,
    an_input_left: bool,
    a_buffer_began_again: bool,
    a_base_moved: bool,
    a_stored_record_was_deleted: bool,
    a_part: bool,
}

fn definition(ports: usize) -> ComponentDefinition {
    let size = NonZeroUsize::new(3).expect("a size");
    ComponentDefinition {
        start: Start::Empty,
        switched_on: true,
        grows_before_push: false,
        window: 0,
        read_ahead: NonZeroUsize::MIN,
        ports: vec![size; ports],
    }
}

impl Host {
    /// `orders` and `returns` feed `big-orders`, which feeds `email` and, through its second OUT
    /// port, `audit`. All run.
    fn new(seed: u64, ahead: usize) -> Self {
        let logging = Logging {
            ahead,
            ..Logging::default()
        };
        let graph = Graph::new(Vec::new(), []).expect("a graph of nothing");
        // An empty store and a graph of nothing: the Graph Time begins at 0, and no component is in the graph yet.
        let in_graph = std::collections::BTreeSet::new();
        let flow = Flow::logged(graph, logging, &InStore::default(), 0, &in_graph).expect("a flow");
        let store = InMemoryGraphLogStore::default();
        let mut host = Self {
            flow,
            log: now(store.open_log("shop")).expect("a log"),
            form: StoredForm::default(),
            epochs: Epochs::new(MADE_AT),
            names: Arc::default(),
            line: BTreeMap::new(),
            expected: InStore::default(),
            in_store: Names::default(),
            gone: BTreeMap::new(),
            objects: 0,
            random: Random(seed),
            sent: Vec::new(),
            seen: Seen::default(),
        };
        host.looks();
        host.adds(member("orders"), &["out"], ORDERS);
        host.adds(member("returns"), &["out"], RETURNS);
        host.adds(member("big-orders"), &["out", "out1"], BIG_ORDERS);
        host.adds(member("email"), &[], EMAIL);
        // The sender of the notices of a component has the id of the component.
        let notices = Member {
            is_for_notices: true,
            ..member("orders")
        };
        host.adds(notices, &[], AUDIT);
        host.connects(connection(ORDERS, 0, BIG_ORDERS), "in");
        host.connects(connection(RETURNS, 0, BIG_ORDERS), "returns");
        host.connects(connection(BIG_ORDERS, 0, EMAIL), "in");
        host.connects(connection(BIG_ORDERS, 1, AUDIT), "in");
        for at in [ORDERS, RETURNS, BIG_ORDERS, EMAIL, AUDIT] {
            host.begins(at);
        }
        host
    }

    // ---- The definition

    fn adds(&mut self, member: Member, ports: &[&str], place: Place) {
        let is_reaction = ports.is_empty();
        let definition = definition(ports.len());
        let added = self.changes(|flow| flow.add_component(definition.clone(), is_reaction));
        assert_eq!(added, place);
        let ports = ports.iter().map(|port| (*port).to_owned()).collect();
        Arc::make_mut(&mut self.names).name_component(place, member, ports);
    }

    /// A change of the definition waits only for the end of an action.
    fn changes<R>(&mut self, change: impl Fn(&mut Flow) -> Result<R, flow::GraphError>) -> R {
        loop {
            match change(&mut self.flow) {
                Err(flow::GraphError::WaitsForTheStore) => self.stores(),
                answer => return answer.expect("a change"),
            }
        }
    }

    fn connects(&mut self, connection: Connection, in_port: &str) {
        self.changes(|flow| flow.add_connection(connection));
        Arc::make_mut(&mut self.names).name_input(connection, in_port.to_owned());
    }

    /// The component leaves the definition with its inputs, and another one gets its place.
    fn gives_the_place_away(&mut self, at: Place, member: Member, in_port: &str) {
        let connections: Vec<_> = self.flow.flow().graph().connections().collect();
        let inputs: Vec<_> = connections.iter().filter(|k| k.reader == at).collect();
        self.reports(at, Lifecycle::NotInGraph, false);
        for input in &inputs {
            self.changes(|flow| flow.remove_connection(**input));
            Arc::make_mut(&mut self.names).inputs.remove(input);
        }
        self.changes(|flow| flow.remove_component(at));
        Arc::make_mut(&mut self.names).components.remove(&at);
        self.looks();
        // Sometimes a write goes between the two, and sometimes one has both.
        if self.random.below(2) == 0 {
            self.pushes(ORDERS);
        }
        self.adds(member, &[], at);
        for input in inputs {
            self.connects(*input, in_port);
        }
        self.begins(at);
    }

    /// The component is erased and gets these OUT ports and its inputs in their place. Each
    /// reader stays at the port with the name of its own.
    fn gets_other_ports(&mut self, at: Place, ports: &[&str]) {
        self.reports(at, Lifecycle::NotInGraph, false);
        let (member, before) = self.names.components[&at].clone();
        let of_now = |name: &String| ports.iter().position(|port| port == name);
        let stay = before.iter().enumerate();
        let stay: BTreeMap<_, _> = stay
            .filter_map(|(was, it)| Some((was, of_now(it)?)))
            .collect();
        let inputs = self.names.inputs.keys().filter(|k| k.reader == at);
        let change = Redefined {
            definition: definition(ports.len()),
            ports_that_stay: stay.clone(),
            inputs: inputs.map(|k| k.from).collect(),
        };
        self.changes(|flow| flow.change_component(at, change.clone()));
        let names = Arc::make_mut(&mut self.names);
        let ports = ports.iter().map(|port| (*port).to_owned()).collect();
        names.name_component(at, member, ports);
        let inputs = std::mem::take(&mut names.inputs).into_iter();
        names.inputs = inputs
            .map(|(mut k, name)| {
                if k.from.component == at {
                    k.from.port = stay[&k.from.port];
                }
                (k, name)
            })
            .collect();
        self.looks();
        // Sometimes the next write is of another component, and sometimes its own beginning.
        if self.random.below(2) == 0 {
            self.pushes(ORDERS);
        }
        self.begins(at);
        self.follows_errors();
    }

    // ---- The states

    fn reports(&mut self, at: Place, lifecycle: Lifecycle, has_object: bool) {
        // Out of Running only through Stopping, and the object goes when the component is at rest.
        let now = self.flow.joint(at).expect("a component").lifecycle;
        let object = self.flow.joint(at).expect("a component").object;
        if now == Lifecycle::Running && lifecycle != Lifecycle::Running {
            self.report(at, Lifecycle::Stopping { abort: true }, object);
            self.report(at, Lifecycle::AtRest, object);
        }
        if !has_object && object.is_some() {
            self.report(at, Lifecycle::AtRest, None);
        }
        let object = has_object.then(|| {
            object.unwrap_or_else(|| {
                self.objects += 1;
                self.objects
            })
        });
        self.report(at, lifecycle, object);
    }

    fn report(&mut self, at: Place, lifecycle: Lifecycle, object: Option<u64>) {
        let object = object.map(|number| Object {
            number,
            keeps_data: false,
        });
        let report = Report { lifecycle, object };
        let followed = self.waits(|flow| flow.changed(at, report));
        // What the graph has to do then: `follows_errors` does it.
        let _due = followed.expect("a report that can be");
    }

    fn begins(&mut self, at: Place) {
        self.reports(at, Lifecycle::AtRest, true);
        self.reports(at, Lifecycle::Running, true);
        self.settles();
    }

    /// Each component that can begin does so.
    fn settles(&mut self) {
        for at in (0..self.flow.flow().world().components.len()).map(Place) {
            if self.flow.flow().doing(at) != Ok(Doing::Starts) {
                continue;
            }
            let phase = self.flow.flow().world().components[at.0].phase;
            let began = match phase {
                Phase::New => self.waits(|flow| flow.begin(at)),
                _ => self.waits(|flow| flow.restart(at)),
            };
            // Its sender may not have begun.
            assert!(
                matches!(began, Ok(()) | Err(FlowError::Refused { .. })),
                "{began:?}"
            );
        }
    }

    // ---- The data

    /// The records of one step, on each OUT port or on some.
    fn sends(&mut self, at: Place, cause: Option<&RecordId>) -> Vec<Output<Stored>> {
        let world = self.flow.flow().world();
        let epoch = world.components[at.0].epoch;
        let buffers = self.flow.flow().graph().ports().zip(&world.buffers);
        let ends = buffers.filter(|(port, _)| port.component == at);
        let ends =
            ends.map(|(port, buffer)| (port.port, buffer.base + buffer.records.len() as u64));
        let mut outputs = Vec::new();
        for (port, end) in ends.collect::<Vec<_>>() {
            if self.random.below(4) == 0 {
                continue;
            }
            let buffer = self.names.buffer(PortId {
                component: at,
                port,
            });
            let BufferOf { member, port: name } = buffer.expect("a name");
            let place = self.epochs.of_output(epoch, end + 1);
            let id = graph_side::record_id(member.component, name, place, cause.cloned());
            let total = i64::try_from(self.random.below(1_000)).expect("a total");
            let order = Node::new("Order", "1").set("total", total);
            let changes = [
                Change::insert(order).at(SourceTime::from_millis(end)),
                Change::delete("2"),
                Change::update(Row::new("3").set("late", true)),
            ];
            let payload = Stored {
                id,
                changes: changes[..self.random.below(4)].into(),
                log_position: self.random.maybe(),
                accepted: None,
            };
            outputs.push(Output { port, payload });
        }
        outputs
    }

    fn does(
        &mut self,
        outputs: &[Output<Stored>],
        action: impl Fn(&mut Flow, Vec<Output<Stored>>) -> Result<(), FlowError>,
    ) {
        let part = vec![7; self.random.below(20)];
        let done = self.waits(|flow| {
            let outputs = outputs.to_vec();
            flow.with_part(part.clone(), |flow| action(flow, outputs)).0
        });
        // A component that waits, or whose switch is off, sends nothing.
        match done {
            Ok(()) => self
                .sent
                .extend(outputs.iter().map(|output| output.payload.id.clone())),
            Err(FlowError::Refused { .. }) => {}
            Err(error) => panic!("{error}"),
        }
        self.follows_errors();
    }

    /// G9: a reader that lost its place fails, and a start ends its error.
    fn follows_errors(&mut self) {
        let behind: Vec<_> = self.flow.behind().collect();
        for at in behind {
            let joint = self.flow.joint(at).expect("a component");
            let (lifecycle, object) = (joint.lifecycle, joint.object);
            self.report(at, lifecycle, object);
            self.report(at, Lifecycle::Stopping { abort: true }, object);
            self.report(at, Lifecycle::AtRest, object);
            self.report(at, Lifecycle::Running, object);
        }
        self.settles();
    }

    fn pushes(&mut self, source: Place) {
        let time = self.random.below(100) as u64;
        let outputs = self.sends(source, None);
        self.does(&outputs, |flow, outputs| flow.create(source, time, outputs));
    }

    fn processes(&mut self, at: Place) {
        let Some(next) = self.flow.flow().next_to_take(at) else {
            return;
        };
        let Ok(ticket) = self.waits(|flow| flow.take(next)) else {
            return;
        };
        let next = self.flow.flow().next_record(at).expect("a record");
        let cause = next.record.payload.id.clone();
        let outputs = self.sends(at, Some(&cause));
        self.does(&outputs, |flow, outputs| flow.process(ticket, outputs));
    }

    fn resizes(&mut self) {
        let ports: Vec<_> = self.flow.flow().graph().ports().collect();
        let port = *self.random.one_of(&ports);
        let size = NonZeroUsize::new(1 + self.random.below(5)).expect("a size");
        let resized = self.waits(|flow| flow.resize(port, size));
        assert!(
            matches!(resized, Ok(()) | Err(FlowError::Refused { .. })),
            "{resized:?}"
        );
        self.follows_errors();
    }

    /// LG3: nothing of its data is left, and it begins with a new epoch.
    fn is_erased(&mut self, at: Place) {
        self.reports(at, Lifecycle::NotInGraph, false);
        self.begins(at);
    }

    fn does_anything(&mut self) {
        match self.random.below(20) {
            0..5 => self.pushes(ORDERS),
            5..8 => self.pushes(RETURNS),
            8..12 => self.processes(BIG_ORDERS),
            12..15 => self.processes(EMAIL),
            15..17 => self.processes(AUDIT),
            17 => self.resizes(),
            18 => self.stores_if_any(),
            _ => {
                let at = *self.random.one_of(&[ORDERS, BIG_ORDERS, EMAIL]);
                self.is_erased(at);
            }
        }
        self.looks();
    }

    // ---- The store

    /// Does it as soon as the store is far enough.
    fn waits<R>(
        &mut self,
        action: impl Fn(&mut Flow) -> Result<R, FlowError>,
    ) -> Result<R, FlowError> {
        loop {
            let before = self.log.stored_through();
            let answer = action(&mut self.flow);
            self.looks();
            let has_moved = self.log.stored_through() > before;
            match answer {
                // One step of a report was an action with its own write.
                Err(error) if error.waits_for_the_store() && has_moved => {}
                Err(error) if error.waits_for_the_store() => self.stores(),
                answer => return answer,
            }
        }
    }

    /// Notes the names of each write that is new on the line, and stores the write of an action
    /// that is not over without it.
    fn looks(&mut self) {
        for write in self.flow.flow().log().line() {
            let names = || self.names.clone();
            self.line.entry(write.number).or_insert_with(names);
        }
        while self.flow.flow().is_in_an_action() {
            self.stores();
        }
    }

    fn stores_if_any(&mut self) {
        if self.flow.flow().log().line().len() > 0 {
            self.stores();
        }
    }

    fn stores(&mut self) {
        let write = self.flow.next_write().expect("a write on the line");
        let names = self.line.remove(&write.number).expect("its names");
        // The numbers of the store are not those of the flow.
        let number = self.log.stored_through() + 1;
        let epochs = self.epochs.to_store(number);
        let bytes = self.form.write(number, &write, EARLY, &names, epochs);
        let mut bytes = bytes.expect("the bytes");
        // What the step changed in the state of its component goes after the rows of the flow.
        let of_a_step = write.part.as_ref().map(|part| part.component);
        let member = of_a_step.and_then(|at| names.member(at));
        if let Some(member) = member.filter(|member| !member.is_for_notices) {
            bytes.changes.push(LogChange::Put {
                part: LogPart::Component(member.component.clone()),
                key: b"total".to_vec(),
                value: vec![1],
            });
        }
        self.notes(&write, &bytes, &names);
        now(self.log.write(bytes)).expect("the store takes it");
        self.expected.apply(&write);
        self.flow.store(write.number).expect("the flow hears of it");
        self.is_the_same(epochs);
    }

    fn notes(&mut self, write: &FlowWrite, bytes: &GraphWrite, names: &Names) {
        let seen = &mut self.seen;
        seen.a_component_left |= !write.removed_components.is_empty();
        seen.an_input_left |= !write.removed_readings.is_empty();
        seen.a_part |= write.part.is_some();
        for buffer in &write.buffers {
            let before = self.expected.buffers.get(&buffer.port);
            let had_records = before.is_some_and(|before| !before.records.is_empty());
            seen.a_buffer_began_again |= buffer.begins_again && had_records;
            let base = before.map(|before| before.base);
            seen.a_base_moved |= !buffer.begins_again && base < Some(buffer.base);
        }
        seen.a_stored_record_was_deleted |= bytes.changes.iter().any(
            |change| matches!(change, LogChange::Delete { key, .. } if key[0] == keys::RECORD),
        );
        for connection in &write.removed_readings {
            self.in_store.inputs.remove(connection);
        }
        for (at, _) in &write.removed_components {
            let before = self.in_store.components.get_mut(at).expect("it was there");
            if let Some(now) = names.components.get(at).filter(|now| now.0 == before.0) {
                self.seen.its_definition_changed |= now.1 != before.1;
                before.1.clone_from(&now.1);
            }
        }
        for (at, _) in &write.components {
            let now = names.components[at].clone();
            self.gone.remove(&now.0);
            if let Some(before) = self.in_store.components.insert(*at, now.clone()) {
                if before.0 != now.0 {
                    let epochs = self.expected.epochs.get(at).copied();
                    let left = write.removed_components.iter().find(|(gone, _)| gone == at);
                    let epoch = left.map(|(_, epoch)| *epoch).or(epochs);
                    self.gone.insert(before.0, epoch.expect("its last epoch"));
                    self.seen.its_place_was_given_away = true;
                }
            }
        }
        for (connection, _) in &write.readings {
            let in_port = names.inputs[connection].clone();
            self.in_store.inputs.insert(*connection, in_port);
        }
    }

    fn rows(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut rows: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        loop {
            let after = rows.last().map(|(key, _)| key.clone());
            let page = self.log.scan(&LogPart::Flow, b"", after.as_deref(), 3);
            let page = now(page).expect("a page");
            if page.is_empty() {
                return rows;
            }
            rows.extend(page);
        }
    }

    /// The rows of the store are the graph that the flow has given out.
    fn is_the_same(&self, epochs: StoredEpochs) {
        let graph = StoredGraph::read(self.rows()).expect("the rows");
        let here = graph.clone().placed(&Arc::new(self.in_store.clone()));
        let here = here.expect("the graph");
        assert_eq!(here.stored, self.expected);
        assert_eq!(here.epochs, Some(epochs));
        assert_eq!(here.form.held, self.form.held);
        // C9: only the epoch is left of a component whose place another one has.
        let left = here.left_components.into_iter().map(|(member, rows)| {
            assert!(rows.state.is_none() && rows.buffers.is_empty() && rows.part.is_none());
            (member, rows.epoch.expect("its epoch"))
        });
        assert_eq!(left.collect::<BTreeMap<_, _>>(), self.gone);
        assert!(here.form.strays.is_empty());
        // The state of a component is there from its first step on, until it leaves. The one of
        // `orders` stays when the sender of its notices leaves.
        let has_state = |member: &Member| {
            let part = LogPart::Component(member.component.clone());
            now(self.log.get(&part, b"total"))
                .expect("the state")
                .is_some()
        };
        for (at, (member, _)) in &self.in_store.components {
            if !member.is_for_notices {
                assert_eq!(has_state(member), self.expected.parts.contains_key(at));
            }
        }
        let gone = self.gone.keys();
        assert!(!gone.filter(|gone| !gone.is_for_notices).any(has_state));
        let there = graph.placed(&Arc::new(self.other_places().names(&self.in_store)));
        let there = there.expect("the graph in a new process");
        assert_eq!(there.stored, self.other_places().graph(&self.expected));
    }

    fn other_places(&self) -> OtherPlaces {
        let names = self.in_store.components.iter();
        OtherPlaces {
            ports: names.map(|(at, (_, ports))| (*at, ports.len())).collect(),
        }
    }
}

/// A process in which each component has another place, and the OUT ports of each have the
/// other order.
struct OtherPlaces {
    ports: BTreeMap<Place, usize>,
}

impl OtherPlaces {
    fn component(&self, at: Place) -> Place {
        Place((at.0 + 2) % 5)
    }

    fn port(&self, port: PortId) -> PortId {
        PortId {
            component: self.component(port.component),
            port: self.ports[&port.component] - 1 - port.port,
        }
    }

    fn connection(&self, connection: Connection) -> Connection {
        Connection {
            from: self.port(connection.from),
            reader: self.component(connection.reader),
        }
    }

    fn names(&self, names: &Names) -> Names {
        let mut other = Names::default();
        for (at, (member, ports)) in &names.components {
            let ports = ports.iter().rev().cloned().collect();
            other.name_component(self.component(*at), member.clone(), ports);
        }
        for (connection, port) in &names.inputs {
            other.name_input(self.connection(*connection), port.clone());
        }
        other
    }

    fn graph(&self, stored: &InStore) -> InStore {
        let InStore {
            begun,
            graph_time,
            components,
            epochs,
            buffers,
            readings,
            parts,
        } = stored.clone();
        let parts = parts.into_values().map(|part| flow::Part {
            component: self.component(part.component),
            ..part
        });
        InStore {
            begun,
            graph_time,
            components: components
                .into_iter()
                .map(|(at, row)| (self.component(at), row))
                .collect(),
            epochs: epochs
                .into_iter()
                .map(|(at, epoch)| (self.component(at), epoch))
                .collect(),
            buffers: buffers
                .into_iter()
                .map(|(port, buffer)| (self.port(port), buffer))
                .collect(),
            readings: readings
                .into_iter()
                .map(|(k, row)| (self.connection(k), row))
                .collect(),
            parts: parts.map(|part| (part.component, part)).collect(),
        }
    }
}

/// L1, L4: the store has the whole graph after every write, in the places of any process.
#[test]
fn l1_l4_the_rows_of_the_store_are_the_graph_after_every_write() {
    for ahead in [0, 2] {
        let mut seen = Seen::default();
        for seed in 0..40 {
            let mut host = Host::new(seed, ahead);
            for turn in 0..90 {
                host.does_anything();
                if turn == 30 {
                    host.gives_the_place_away(EMAIL, member("sms"), "in");
                }
                if turn == 45 {
                    host.gets_other_ports(BIG_ORDERS, &["out1", "late", "out"]);
                }
                if turn == 60 {
                    host.gives_the_place_away(AUDIT, member("archive"), "in1");
                }
                if turn == 70 {
                    host.gets_other_ports(BIG_ORDERS, &["out", "out1"]);
                }
                if turn == 75 {
                    host.gives_the_place_away(EMAIL, member("email"), "in");
                }
            }
            while host.flow.flow().log().line().len() > 0 {
                host.stores();
            }
            // C9: no two records of the run have one id.
            let shown = host.sent.iter().map(|id| format!("{id:?}"));
            assert_eq!(shown.collect::<BTreeSet<_>>().len(), host.sent.len());
            seen = Seen {
                a_component_left: seen.a_component_left | host.seen.a_component_left,
                its_place_was_given_away: seen.its_place_was_given_away
                    | host.seen.its_place_was_given_away,
                its_definition_changed: seen.its_definition_changed
                    | host.seen.its_definition_changed,
                an_input_left: seen.an_input_left | host.seen.an_input_left,
                a_buffer_began_again: seen.a_buffer_began_again | host.seen.a_buffer_began_again,
                a_base_moved: seen.a_base_moved | host.seen.a_base_moved,
                a_stored_record_was_deleted: seen.a_stored_record_was_deleted
                    | host.seen.a_stored_record_was_deleted,
                a_part: seen.a_part | host.seen.a_part,
            };
        }
        let all = Seen {
            a_component_left: true,
            its_place_was_given_away: true,
            its_definition_changed: true,
            an_input_left: true,
            a_buffer_began_again: true,
            a_base_moved: true,
            a_stored_record_was_deleted: true,
            a_part: true,
        };
        assert_eq!(seen, all, "ahead {ahead}");
    }
}

/// A16: a push that the store does not have is lost with the process. In the next one the
/// records that the store has keep their ids, and the push that is made again gets its old one.
#[test]
fn a16_a_record_has_the_same_id_in_a_new_process() {
    let mut host = Host::new(5, 2);
    while host.flow.flow().log().line().len() > 0 {
        host.stores();
    }
    let sent = |host: &Host| host.sent.len();
    while sent(&host) < 2 {
        host.pushes(ORDERS);
    }
    while host.flow.flow().log().line().len() > 0 {
        host.stores();
    }
    let has = sent(&host);
    while sent(&host) == has {
        host.pushes(ORDERS);
    }
    let (kept, lost) = (&host.sent[..has], &host.sent[has]);
    // The process ends here. The next one has other places and another clock.
    let names = host.other_places().names(&host.in_store);
    let graph = StoredGraph::read(host.rows()).expect("the rows");
    let next = graph.placed(&Arc::new(names)).expect("the graph");
    let at = host.other_places().component(ORDERS);
    let port = PortId {
        component: at,
        port: 0,
    };
    let buffer = &next.stored.buffers[&port];
    let ids: Vec<_> = buffer
        .records
        .iter()
        .map(|record| &record.payload.id)
        .collect();
    assert!(!ids.is_empty() && kept.ends_with(&ids.into_iter().cloned().collect::<Vec<_>>()));
    let epochs = Epochs::from_stored(next.epochs.expect("the epochs"));
    let end = buffer.records.back().expect("a record").number;
    let place = epochs.of_output(next.stored.components[&at].epoch, end + 1);
    let again = graph_side::record_id(id("orders"), "out", place, None);
    assert_eq!(again, *lost);
}

// ---- What cannot be read, and what the definition does not have

/// The rows of a graph that has one of every kind.
fn rows_of_every_kind() -> (Vec<(Vec<u8>, Vec<u8>)>, Names) {
    for seed in 0.. {
        let mut host = Host::new(seed, 0);
        for _ in 0..10 {
            host.does_anything();
        }
        host.gives_the_place_away(EMAIL, member("sms"), "in");
        host.pushes(ORDERS);
        let rows = host.rows();
        let kinds: BTreeSet<u8> = rows.iter().map(|(key, _)| key[0]).collect();
        if kinds.len() == 7 {
            return (rows, host.in_store);
        }
    }
    unreachable!()
}

#[test]
fn a_version_that_is_not_known_is_refused() {
    let (rows, _) = rows_of_every_kind();
    for at in 0..rows.len() {
        let mut rows = rows.clone();
        rows[at].1[0] = 2;
        let error = StoredGraph::read(rows).err().expect("a refusal");
        assert!(
            matches!(error, FormError::OtherVersion { found: 2, .. }),
            "{error}"
        );
        let text = error.to_string();
        assert!(
            text.contains("version 2") && text.contains("version 1"),
            "{text}"
        );
    }
}

#[test]
fn a_damaged_row_is_an_error_and_never_a_guess() {
    let (rows, _) = rows_of_every_kind();
    for at in 0..rows.len() {
        for length in 0..rows[at].1.len() {
            let mut rows = rows.clone();
            rows[at].1.truncate(length);
            assert!(StoredGraph::read(rows).is_err(), "the row {at}, {length}");
        }
        let mut longer = rows.clone();
        longer[at].1.push(0);
        assert!(StoredGraph::read(longer).is_err());
    }
    // A graph without its first row, and a buffer that lacks a record in the middle.
    assert!(StoredGraph::read(rows[1..].to_vec()).is_err());
    let is_record = |(key, _): &(Vec<u8>, Vec<u8>)| key[0] == keys::RECORD;
    let buffers = rows.iter().filter(|(key, _)| key[0] != keys::BUFFER);
    assert!(rows.iter().any(is_record));
    assert!(StoredGraph::read(buffers.cloned().collect::<Vec<_>>()).is_err());
}

/// What the names lack is beside the graph, whole and by its lasting ids.
#[test]
fn what_the_definition_does_not_have_is_beside_the_graph() {
    let (rows, names) = rows_of_every_kind();
    let whole = StoredGraph::read(rows).expect("the rows");
    // Nothing has a name: everything is left.
    let none = whole.clone().placed(&Arc::default()).expect("the graph");
    assert_eq!(none.left_components.len(), whole.components.len());
    assert!(none.form.strays.iter().eq(whole.inputs.keys()));
    assert!(none.stored.components.is_empty() && none.stored.begun);
    // `returns` has gone, and the second OUT port of `big-orders` and the port `in` have
    // other names.
    let mut other = names.clone();
    other.components.remove(&RETURNS);
    other.inputs.remove(&connection(RETURNS, 0, BIG_ORDERS));
    let big_orders = other.components.get_mut(&BIG_ORDERS).expect("a component");
    big_orders.1[1] = "out2".to_owned();
    other.name_input(connection(ORDERS, 0, BIG_ORDERS), "orders".to_owned());
    let placed = whole.clone().placed(&Arc::new(other)).expect("the graph");
    assert!(!placed.stored.components.contains_key(&RETURNS));
    let returns = &placed.left_components[&member("returns")];
    assert!(returns.state.is_some() && returns.buffers.contains_key("out"));
    let rows = &placed.left_components[&member("big-orders")];
    assert!(rows.state.is_none());
    assert_eq!(rows.buffers.keys().collect::<Vec<_>>(), ["out1"]);
    let left: Vec<_> = placed
        .form
        .strays
        .iter()
        .map(|input| &*input.port)
        .collect();
    // `in` and `returns` of `big-orders`, and `in` of the reader of `out1`.
    assert_eq!(left.len(), 3, "{left:?}");
    // A new process names all of that after what it has: `returns`, the port `out1` and the
    // readers of both. So the first write of the flow can take it away.
    let mut all = names.clone();
    all.components.remove(&RETURNS);
    all.inputs.clear();
    let big_orders = all.components.get_mut(&BIG_ORDERS).expect("a component");
    big_orders.1 = vec!["out2".to_owned()];
    let next = all.components.keys().next_back().expect("a place").0 + 1;
    whole.names_the_rest(&mut all);
    let (returns, ports) = &all.components[&Place(next)];
    assert_eq!(
        (returns, &ports[..]),
        (&member("returns"), &["out".to_owned()][..])
    );
    let out_ports: BTreeSet<_> = all.components[&BIG_ORDERS].1.iter().cloned().collect();
    assert_eq!(all.components[&BIG_ORDERS].1[0], "out2");
    let stored = &whole.components[&member("big-orders")];
    assert!(stored.buffers.keys().all(|port| out_ports.contains(port)));
    let placed = whole.clone().placed(&Arc::new(all)).expect("the graph");
    let without_a_name = placed.left_components.values();
    assert!(without_a_name.into_iter().all(|rows| rows.state.is_none()));
    assert!(placed.form.strays.is_empty(), "{:?}", placed.form.strays);
    // Two places for one component are a mistake of the caller.
    let mut twice = names;
    twice.name_component(Place(9), member("orders"), Vec::new());
    let refused = whole.placed(&Arc::new(twice)).err().expect("a refusal");
    assert!(matches!(refused, FormError::TwoPlaces(two) if two == member("orders")));
}

#[test]
fn an_empty_store_gives_a_graph_that_never_began() {
    let nothing = StoredGraph::read([]).expect("no rows");
    let nothing = nothing.placed(&Arc::default()).expect("an empty graph");
    assert!(nothing.stored.is_empty() && nothing.epochs.is_none());
}

/// C8: the store has the time that the runner told, or the count of the flow when that is ahead.
#[test]
fn c8_the_row_has_the_later_of_the_two_times() {
    let mut write = FlowWrite {
        number: 1,
        graph_time: 0,
        components: Vec::new(),
        buffers: Vec::new(),
        readings: Vec::new(),
        removed_components: Vec::new(),
        removed_readings: Vec::new(),
        part: None,
    };
    let epochs = Epochs::new(MADE_AT).to_store(0);
    for (counted, told, stored) in [(5, 9, 9), (9, 5, 9), (7, 7, 7)] {
        write.graph_time = counted;
        let told = GraphTime::from_millis(told);
        let bytes = StoredForm::default().write(1, &write, told, &Arc::default(), epochs);
        let store = InMemoryGraphLogStore::default();
        let log = now(store.open_log("shop")).expect("a log");
        now(log.write(bytes.expect("the bytes"))).expect("the store takes it");
        let rows = now(log.scan(&LogPart::Flow, b"", None, 100)).expect("a page");
        let graph = StoredGraph::read(rows).expect("the rows");
        assert_eq!(graph.graph_time(), GraphTime::from_millis(stored));
        // The flow of the next process begins with it.
        let placed = graph.placed(&Arc::default()).expect("the graph");
        assert_eq!(placed.stored.graph_time, stored);
        assert_eq!(placed.epochs, Some(epochs));
    }
}

/// A write whose component has no name is refused: nothing is stored under a wrong one.
#[test]
fn a_write_without_the_names_is_refused() {
    let host = Host::new(1, 0);
    let mut write = FlowWrite {
        number: 1,
        graph_time: 0,
        components: Vec::new(),
        buffers: Vec::new(),
        readings: Vec::new(),
        removed_components: Vec::new(),
        removed_readings: Vec::new(),
        part: None,
    };
    write.components = vec![(ORDERS, host.expected.components[&ORDERS])];
    let epochs = host.epochs.to_store(0);
    let refused = StoredForm::default().write(1, &write, EARLY, &Arc::default(), epochs);
    assert!(matches!(refused, Err(FormError::NoName(_))));
}

/// A component that leaves takes every record with it that the store still has, and what the
/// form knew of them. The flow empties a buffer when its last reader leaves, so the run above
/// never has such a write.
#[test]
fn l1_a_component_that_leaves_takes_its_records_with_it() {
    let host = Host::new(1, 0);
    let record = |number| Record {
        number,
        epoch: 1,
        step: number,
        source_time: 0,
        graph_time: 0,
        payload: Stored {
            id: graph_side::record_id(id("orders"), "out", host.epochs.of_output(1, number), None),
            changes: Vec::new().into(),
            log_position: None,
            accepted: None,
        },
    };
    let port = PortId {
        component: ORDERS,
        port: 0,
    };
    let mut write = FlowWrite {
        number: 1,
        graph_time: 1,
        components: vec![(ORDERS, host.expected.components[&ORDERS])],
        buffers: vec![flow::BufferWrite {
            port,
            begins_again: false,
            size: 3,
            base: 0,
            records: vec![record(1), record(2)],
        }],
        readings: Vec::new(),
        removed_components: Vec::new(),
        removed_readings: Vec::new(),
        part: None,
    };
    let store = InMemoryGraphLogStore::default();
    let (mut form, mut expected) = (StoredForm::default(), InStore::default());
    let log = now(store.open_log("shop")).expect("a log");
    let mut stores = |number, write: &FlowWrite, names: &Arc<Names>| {
        let bytes = form.write(number, write, EARLY, names, host.epochs.to_store(0));
        now(log.write(bytes.expect("the bytes"))).expect("the store takes it");
        expected.apply(write);
        let rows = now(log.scan(&LogPart::Flow, b"", None, 100)).expect("a page");
        let graph = StoredGraph::read(rows.clone()).expect("the rows");
        let placed = graph.placed(&host.names).expect("the graph");
        assert_eq!(placed.stored, expected);
        assert_eq!(placed.form.held, form.held);
        rows
    };
    let mut rows = stores(1, &write, &host.names);
    // Records of two epochs are never in one buffer.
    let last = rows.iter_mut().rfind(|(key, _)| key[0] == keys::RECORD);
    let key = &mut last.expect("a record").0;
    let epoch = key.len() - 9;
    key[epoch] += 1;
    assert!(matches!(
        StoredGraph::read(rows),
        Err(FormError::Damaged { .. })
    ));

    write.components.clear();
    write.buffers.clear();
    write.removed_components = vec![(ORDERS, 1)];
    let rows = stores(2, &write, &Arc::default());
    // The graph and the epoch of `orders`.
    assert_eq!(rows.len(), 2);
}

/// C9, LG3, A16: `orders` left with its third epoch, and is in the graph again at a place where
/// the flow counts from 1. The store has what its epochs count after, also in a new process.
#[test]
fn c9_a_component_that_is_added_again_never_counts_an_epoch_a_second_time() {
    let host = Host::new(1, 0);
    let of_epoch = |at, epoch| {
        let row = StoredComponent {
            epoch,
            ..host.expected.components[&ORDERS]
        };
        (at, row)
    };
    let mut write = FlowWrite {
        number: 1,
        graph_time: 0,
        components: vec![of_epoch(ORDERS, 3)],
        buffers: Vec::new(),
        readings: Vec::new(),
        removed_components: Vec::new(),
        removed_readings: Vec::new(),
        part: None,
    };
    let names = |at, after| {
        let mut names = Names::default();
        names.name_component(at, member("orders"), Vec::new());
        names.epochs_after(at, after);
        Arc::new(names)
    };
    let store = InMemoryGraphLogStore::default();
    let log = now(store.open_log("shop")).expect("a log");
    let (mut form, mut epochs) = (StoredForm::default(), Epochs::new(MADE_AT));
    let mut stores = |number, write: &FlowWrite, names: &Arc<Names>, epochs: &Epochs| {
        let bytes = form.write(number, write, EARLY, names, epochs.to_store(0));
        now(log.write(bytes.expect("the bytes"))).expect("the store takes it");
        let rows = now(log.scan(&LogPart::Flow, b"", None, 100)).expect("a page");
        let graph = StoredGraph::read(rows).expect("the rows");
        graph.placed(names).expect("the graph")
    };
    let first = stores(1, &write, &names(ORDERS, 0), &epochs);
    assert!(first.epochs_after.is_empty());
    let mut given = BTreeSet::from([3]);
    epochs.left(3);
    (write.components, write.removed_components) = (Vec::new(), vec![(ORDERS, 3)]);
    let gone = stores(2, &write, &Arc::default(), &epochs);
    assert_eq!(gone.left_components[&member("orders")].epoch, Some(3));

    write.removed_components.clear();
    for epoch in [1, 2] {
        write.components = vec![of_epoch(AUDIT, epoch)];
        let names = names(AUDIT, epochs.given());
        let there = stores(2 + epoch, &write, &names, &epochs);
        let count = there.epochs_after[&AUDIT] + there.stored.components[&AUDIT].epoch;
        assert!(given.last() < Some(&count) && given.insert(count));
        // The next process counts on for a component that is new there.
        let next = Epochs::from_stored(there.epochs.expect("the epochs"));
        assert_eq!(next.given(), 3);
    }
}
