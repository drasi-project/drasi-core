// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the watcher is told of the flow ([`Moment`]), and about which ports it is asked. A moment
//! is collected here under the lock, by the code that moves the numbers, and told when the lock
//! is open. Without a watcher nothing here does anything.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use drasi_contracts::contract::graph_side::{ReadInPort, ReadPorts};
use drasi_graph_flow::{ComponentId as Place, Connection, Doing, Output, PortId};
use tokio::time::Instant;

use super::{Node, Stored, World};
use crate::{
    transforms::Form,
    watch::{
        empty_list, in_ports, ChangeCounts, GraphMoment, Hears, LoadOutcome, Moment, PortNames,
        ReaderOf, Told,
    },
    ComponentPlan, Input,
};

/// What waits for the lock to open, and what must be remembered to tell each thing once.
#[derive(Default)]
pub(super) struct Watching {
    moments: Vec<Told>,
    /// The loads whose end was not told: who heard of the beginning, and when it was.
    loads: BTreeMap<Place, (Arc<Hears>, Instant)>,
    /// S3: the places whose loss was told, until the reader has a place there again.
    lost: BTreeSet<Connection>,
}

/// A record as the component has processed it, in the words of [`Moment::Processed`].
#[derive(Clone, Copy)]
pub(super) struct Done {
    pub(super) connection: Connection,
    /// The number of the IN port.
    pub(super) port: usize,
    pub(super) late: bool,
    pub(super) changes: usize,
}

fn hears(nodes: &[Option<Node>], at: Place) -> Option<&Arc<Hears>> {
    nodes.get(at.0)?.as_ref()?.hears.as_ref()
}

fn names_of_outs(ports: &Form) -> Vec<Arc<str>> {
    let numbers = 0..ports.out_ports().len();
    numbers.map(|port| ports.out_name(port)).collect()
}

impl World {
    // ---- Who hears of a component

    /// The graph has a watcher from now on. `asks` asks it about a component. Nobody else has this
    /// world yet, so no lock is held.
    pub(crate) fn is_watched(&mut self, asks: impl Fn(PortNames) -> Arc<Hears>) {
        // An error that the store has was told by the process in which it happened.
        let inputs = self.in_ports.keys().filter(|input| {
            let lost = self.flow.inputs_in_error(input.reader);
            lost.is_ok_and(|lost| lost.contains(input))
        });
        let lost = inputs.copied().collect();
        self.watching = Some(Watching {
            lost,
            ..Watching::default()
        });
        let places: Vec<_> = self.places.values().copied().collect();
        for at in places {
            let hears = self.ports_now(at).map(&asks);
            self.is_heard_by(at, hears);
        }
        for at in std::mem::take(&mut self.began_at_first) {
            self.tells_began_again(at);
        }
    }

    /// Who hears of a component. The sender of its notices has nobody.
    pub(crate) fn who_hears(&self, at: Place) -> Option<Arc<Hears>> {
        hears(&self.nodes, at).cloned()
    }

    /// The answer of the watcher hears of the component from now on, by the numbers of the ports
    /// in the question. None: the watcher was not asked, and nothing changes.
    pub(super) fn is_heard_by(&mut self, at: Place, asked: Option<Arc<Hears>>) {
        let Some(asked) = asked else {
            return;
        };
        if let Ok(node) = self.node_mut(at) {
            let hears = Some(asked.clone()).filter(|asked| asked.is_somebody());
            let old = std::mem::replace(&mut node.hears, hears);
            // It is code of the host.
            self.thrown_away.push(Box::new(old));
        }
        let of_notices = self.node(at).ok().and_then(|node| node.notice_sender);
        for (connection, port) in &mut self.in_ports {
            if connection.reader == at && Some(connection.from.component) != of_notices {
                port.number = asked.number_of(&port.name).unwrap_or_default();
            }
        }
    }

    /// The number of an IN port for who hears of its component.
    pub(super) fn number_of(&self, at: Place, in_port: &str) -> usize {
        let hears = hears(&self.nodes, at);
        let number = hears.and_then(|hears| hears.number_of(in_port));
        number.unwrap_or_default()
    }

    /// The ports that a component has, each list in the order of the flow.
    pub(super) fn ports_now(&self, at: Place) -> Option<PortNames> {
        let node = self.node(at).ok()?;
        let sender = node.notice_sender.and_then(|sender| self.node(sender).ok());
        let inputs = self.in_ports.iter();
        let inputs = inputs.filter(|(k, _)| k.reader == at && !self.is_for_notices(**k));
        Some(PortNames {
            component: node.id.clone(),
            ins: in_ports(&node.ports, inputs.map(|(_, port)| port.name.clone())),
            outs: names_of_outs(&node.ports),
            notices: sender.map_or_else(Vec::new, |sender| names_of_outs(&sender.ports)),
        })
    }

    /// The ports of a component that is not there yet. None: [`Self::add`] refuses it.
    pub(crate) fn ports_to_add(&self, plan: &ComponentPlan) -> Option<PortNames> {
        let is_new = self.has_room() && !self.places.contains_key(&plan.id);
        is_new.then(|| PortNames::of(plan, []))
    }

    /// The ports of a reader that gets this input. None: it has no other port for it, or the
    /// input is refused.
    pub(crate) fn ports_to_connect(&self, input: &Input) -> Option<PortNames> {
        let at = self.place(&input.reader).ok()?;
        let node = self.node(at).ok()?;
        let name = input.in_port.as_str();
        let mut declared = node.ports.in_ports().iter();
        let hears = node.hears.as_ref();
        let is_new = node.ports.has_inputs_of_definition()
            && !declared.any(|port| port.name() == name)
            && hears.is_none_or(|hears| hears.number_of(name).is_none());
        if !is_new || !self.has_room() {
            return None;
        }
        let mut ports = self.ports_now(at)?;
        ports.ins.push(name.into());
        Some(ports)
    }

    // ---- What is told

    /// What has happened under this lock. None: nothing that somebody hears.
    #[inline]
    pub(crate) fn moments(&mut self) -> Option<Vec<Told>> {
        let moments = &mut self.watching.as_mut()?.moments;
        (!moments.is_empty()).then(|| std::mem::replace(moments, empty_list()))
    }

    fn tells(&mut self, at: Place, moment: Moment<'static>) {
        if let (Some(watching), Some(hears)) = (&mut self.watching, hears(&self.nodes, at)) {
            let told = Told::OfAComponent(Some(hears.clone()), moment);
            watching.moments.push(told);
        }
    }

    /// What was told since there were `before` moments has not happened: the flow refused it.
    pub(super) fn untells(&mut self, before: usize) {
        if let Some(watching) = &mut self.watching {
            watching.moments.truncate(before);
        }
    }

    /// L1.
    pub(super) fn tells_stored(&mut self, not_stored: usize, took: Duration) {
        if let Some(watching) = &mut self.watching {
            let moment = GraphMoment::Stored { not_stored, took };
            watching.moments.push(Told::OfTheGraph(moment));
        }
    }

    // ---- The records. What a push or a step sends is told before the flow takes it.

    /// C6: a push of a source. Returns how many moments there were before, for
    /// [`Self::untells`].
    #[inline]
    pub(super) fn tells_a_push(&mut self, at: Place, outputs: &[Output<Stored>]) -> usize {
        match self.watching {
            Some(_) => self.tells_its_push(at, outputs),
            None => 0,
        }
    }

    fn tells_its_push(&mut self, at: Place, outputs: &[Output<Stored>]) -> usize {
        let Some(watching) = &mut self.watching else {
            return 0;
        };
        let moments = &mut watching.moments;
        let before = moments.len();
        let Some(hears) = hears(&self.nodes, at) else {
            return before;
        };
        let pushed = |changes| Moment::Pushed {
            port: match outputs {
                [output] => Some(output.port),
                _ => None,
            },
            records: outputs.len() as u64,
            changes,
        };
        // It comes first, and only the records after it say how many changes it has.
        let first = pushed(ChangeCounts::default());
        moments.push(Told::OfAComponent(Some(hears.clone()), first));
        let all = sends(moments, outputs);
        if let Some(Told::OfAComponent(_, first)) = moments.get_mut(before) {
            *first = pushed(all);
        }
        before
    }

    /// C6: a record that the component has processed, and what its step sends. Without a step
    /// (B4) that is None. Returns what [`Self::tells_a_push`] does.
    #[inline]
    pub(super) fn tells_processed(
        &mut self,
        done: Done,
        outputs: Option<&[Output<Stored>]>,
    ) -> usize {
        match self.watching {
            Some(_) => self.tells_its_record(done, outputs),
            None => 0,
        }
    }

    fn tells_its_record(&mut self, done: Done, outputs: Option<&[Output<Stored>]>) -> usize {
        let notice = self.is_for_notices(done.connection);
        let at = done.connection.reader;
        let Some(watching) = &mut self.watching else {
            return 0;
        };
        let moments = &mut watching.moments;
        let before = moments.len();
        let Some(hears) = hears(&self.nodes, at) else {
            return before;
        };
        let processed = Moment::Processed {
            port: done.port,
            notice,
            late: done.late,
            step: outputs.is_some(),
            changes: done.changes as u64,
        };
        moments.push(Told::OfAComponent(Some(hears.clone()), processed));
        sends(moments, outputs.unwrap_or_default());
        before
    }

    /// C5.
    #[inline]
    pub(super) fn tells_taken(&mut self, connection: Connection) {
        if self.watching.is_some() {
            self.tells_its_take(connection);
        }
    }

    fn tells_its_take(&mut self, connection: Connection) {
        let at = connection.reader;
        if !hears(&self.nodes, at).is_some_and(|hears| hears.wants_takes) {
            return;
        }
        let notice = self.is_for_notices(connection);
        let port = self.in_ports.get(&connection).map(|port| port.number);
        let port = port.unwrap_or_default();
        self.tells(at, Moment::Taken { port, notice });
    }

    /// C10. `port` is the number of the port for notices.
    pub(super) fn tells_notice(&mut self, at: Place, port: usize) {
        self.tells(at, Moment::NoticeDue { port });
    }

    // ---- The readers and the buffers

    fn tells_of_its_input(&mut self, input: Connection, moment: fn(ReaderOf) -> Moment<'static>) {
        if self.watching.is_none() {
            return;
        }
        let PortId { component, port } = input.from;
        let (Some(in_port), Ok(sender)) = (self.in_ports.get(&input), self.node(component)) else {
            return;
        };
        let of = ReaderOf {
            port: in_port.number,
            sender: sender.id.clone(),
            sender_port: sender.ports.out_name(port),
        };
        self.tells(input.reader, moment(of));
    }

    /// S4.
    pub(super) fn tells_slow(&mut self, connection: Connection) {
        self.tells_of_its_input(connection, Moment::Slow);
    }

    /// S3: a place that the starting data lost, which the flow does not know of.
    pub(super) fn tells_lost(&mut self, connection: Connection) {
        self.tells_of_its_input(connection, Moment::PlaceLost);
    }

    /// S3: the places that a push, a step or a resize of `sender` has just taken. The flow
    /// keeps the error of a reader until it begins again. A reader that has begun again has
    /// its place at the end of the buffer, so at least one record is sent before it can lose
    /// that one too, and here the first loss is forgotten.
    pub(super) fn tells_who_lost(&mut self, sender: Place) {
        let Some(watching) = &self.watching else {
            return;
        };
        let Ok(node) = self.node(sender) else {
            return;
        };
        // Each push and each step comes here, and nearly none takes a place.
        let mut readers = node.readers.iter();
        let is_in_error = |reader: &Place| self.flow.is_in_error(*reader) != Ok(false);
        if watching.lost.is_empty() && !readers.any(is_in_error) {
            return;
        }
        let mut in_error = BTreeSet::new();
        for reader in &node.readers {
            let inputs = self.flow.inputs_in_error(*reader);
            let inputs = inputs.unwrap_or_default().into_iter();
            in_error.extend(inputs.filter(|input| input.from.component == sender));
        }
        let new: Vec<_> = in_error.difference(&watching.lost).copied().collect();
        if let Some(watching) = &mut self.watching {
            let lost = &mut watching.lost;
            lost.retain(|input| input.from.component != sender || in_error.contains(input));
            lost.extend(&new);
        }
        for connection in new {
            self.tells_lost(connection);
        }
    }

    /// The connections are others now. None: that one is gone.
    pub(super) fn renames_who_lost(&mut self, now: impl Fn(Connection) -> Option<Connection>) {
        if let Some(watching) = &mut self.watching {
            let lost = std::mem::take(&mut watching.lost).into_iter();
            watching.lost = lost.filter_map(now).collect();
        }
    }

    /// S8.
    pub(super) fn tells_resized(&mut self, port: PortId, size: usize) {
        let (at, port) = (port.component, port.port);
        let size = size as u64;
        self.tells(at, Moment::Resized { port, size });
    }

    // ---- The beginnings

    /// B6, B7, G6. Whether it has begun before is asked by who calls this.
    pub(super) fn tells_began_again(&mut self, at: Place) {
        self.tells(at, Moment::BeganAgain);
    }

    /// B2, B3. A load that a sender has cut can begin again in the same moment.
    pub(super) fn tells_load_began(&mut self, at: Place) {
        self.tells_load_ended(at, LoadOutcome::GivenUp);
        if let (Some(watching), Some(hears)) = (&mut self.watching, hears(&self.nodes, at)) {
            let began = (hears.clone(), Instant::now());
            watching.loads.insert(at, began);
            self.tells(at, Moment::LoadBegan);
        }
    }

    /// B2: a part of the starting data is in the state of the component. It has the number of its
    /// IN port and the count of its changes.
    pub(super) fn tells_load_went_on(
        &mut self,
        at: Place,
        (port, changes): (usize, usize),
        commit: Option<Duration>,
    ) {
        let changes = changes as u64;
        self.tells(
            at,
            Moment::LoadWentOn {
                port,
                changes,
                commit,
            },
        );
    }

    pub(super) fn tells_load_ended(&mut self, at: Place, outcome: LoadOutcome) {
        if let Some(watching) = &mut self.watching {
            if let Some((hears, began)) = watching.loads.remove(&at) {
                let took = began.elapsed();
                let ended = Moment::LoadEnded { outcome, took };
                watching
                    .moments
                    .push(Told::OfAComponent(Some(hears), ended));
            }
        }
    }

    /// The flow has moved, and some components may load no more (A8, S3, S5).
    pub(super) fn tells_loads_that_ended(&mut self) {
        let Some(watching) = &self.watching else {
            return;
        };
        let ended = watching.loads.keys().copied();
        let ended = ended.filter(|at| self.flow.doing(*at) != Ok(Doing::Loads));
        for at in ended.collect::<Vec<_>>() {
            let failed = self.node(at).is_ok_and(|node| node.failed);
            let outcome = match failed {
                true => LoadOutcome::Failed,
                false => LoadOutcome::GivenUp,
            };
            self.tells_load_ended(at, outcome);
        }
    }
}

/// C2: a moment for each record, of the component that the last moment is of. Returns the
/// changes of all of them.
fn sends(moments: &mut Vec<Told>, sent: &[Output<Stored>]) -> ChangeCounts {
    let mut all = ChangeCounts::default();
    for output in sent {
        let changes = ChangeCounts::of(&output.payload.changes);
        all.add(changes);
        let port = output.port;
        let sent = Moment::Sent { port, changes };
        moments.push(Told::OfAComponent(None, sent));
    }
    all
}
