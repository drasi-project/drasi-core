// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The notices of a component (C10).
//!
//! The models have no delayed work, and nothing here is new to the flow: a
//! component with ports for notices has one more sender, which only the runner
//! knows. The flow has it as a source with an OUT port for each port of notices,
//! and it goes where its component goes ([`World::moves`]). When a notice is due it
//! sends one record, with the due time as its Source Time, and the record passes
//! through the join as every other.

use std::{collections::BTreeMap, num::NonZeroUsize, sync::Arc, time::Duration};

use drasi_contracts::{
    contract::{graph_side::ReadPorts, Change, GraphTime, Ports, Row, SourceTime},
    Role,
};
use drasi_graph_flow::{
    Command, ComponentDefinition, ComponentId as Place, Connection, Doing, FlowError, Lifecycle,
    PortId, Start as FlowStart, Switch,
};

use super::{flow, EndsAt, Node, Rest, With, World};
use crate::{Observed, RunnerError, Start};

/// The notices that a component has asked for and that have not been sent, by port
/// and key.
pub(super) type Notices = BTreeMap<(String, String), GraphTime>;

fn name_of_sender(component: &str) -> String {
    format!("{component} (notices)")
}

impl World {
    /// The component has another name, and so have the sender of its notices and a plan that waits.
    pub(crate) fn renamed(&mut self, at: Place, name: Arc<str>) -> Result<(), RunnerError> {
        if let Some(sender) = self.node(at)?.notice_sender {
            self.node_mut(sender)?.name = name_of_sender(&name).into();
        }
        if let Some(plan) = self.plan_that_waits(at) {
            plan.name = name.to_string();
        }
        let node = self.node_mut(at)?;
        (node.name, node.renames) = (name, node.renames + 1);
        Ok(())
    }

    /// Gives a new component the sender of its notices.
    pub(super) fn add_sender_of_notices(
        &mut self,
        at: Place,
        switched_on: bool,
    ) -> Result<(), RunnerError> {
        match self.adds_the_sender_of_notices(at, switched_on)? {
            Some(sender) => self.report(sender, Lifecycle::AtRest),
            None => Ok(()),
        }
    }

    /// The same, before the flow hears that the sender is there. None: the component has no ports
    /// for notices.
    pub(super) fn adds_the_sender_of_notices(
        &mut self,
        at: Place,
        switched_on: bool,
    ) -> Result<Option<Place>, RunnerError> {
        let node = self.node(at)?;
        let names = node.ports.notice_ports().to_vec();
        if names.is_empty() {
            return Ok(None);
        }
        let mut ports = Ports::default();
        for name in &names {
            ports.output(name).without_present_state();
        }
        let definition = ComponentDefinition {
            start: FlowStart::Empty,
            switched_on,
            grows_before_push: false,
            window: 0,
            read_ahead: NonZeroUsize::MIN,
            // One notice at a time: the others stay in the list.
            ports: vec![NonZeroUsize::MIN; names.len()],
        };
        // Its records are named after the component and the port of notices.
        let name = name_of_sender(&node.name);
        let mut sender = Node::new(node.id.clone(), name, Role::Source, ports);
        sender.start = Start::Empty;
        sender.readers.push(at);
        let sender = self.add_node(sender, definition)?;
        for (port, name) in names.iter().enumerate() {
            let from = PortId {
                component: sender,
                port,
            };
            let connection = Connection { from, reader: at };
            self.definition_changes();
            self.flow.add_connection(connection)?;
            self.observe(|| Observed::Connected(connection, name.clone()));
            let (name, number) = (name.as_str().into(), port);
            self.in_ports.insert(connection, EndsAt { name, number });
        }
        self.node_mut(at)?.notice_sender = Some(sender);
        Ok(Some(sender))
    }

    /// The connection is one of the runner's own, for notices.
    pub(super) fn is_for_notices(&self, connection: Connection) -> bool {
        let reader = self.node(connection.reader);
        reader.is_ok_and(|node| node.notice_sender == Some(connection.from.component))
    }

    /// The component has another state or another object, and the sender of its
    /// notices has the same with it.
    ///
    /// What begins, begins with the sender: it is Running, or has its new object,
    /// before its reader. What ends, ends with the reader. So a component that
    /// works never sees a sender of notices that has ceased (S1).
    pub(super) fn moves(
        &mut self,
        at: Place,
        lifecycle: Lifecycle,
        begins: bool,
    ) -> Result<(), RunnerError> {
        let node = self.node(at)?;
        let object = node.object;
        let Some(sender) = node.notice_sender else {
            return self.report(at, lifecycle);
        };
        self.node_mut(sender)?.object = object;
        let order = if begins { [sender, at] } else { [at, sender] };
        for place in order {
            self.report(place, lifecycle)?;
        }
        Ok(())
    }

    /// The switch of a component, and of the sender of its notices, in the order
    /// of [`Self::moves`].
    pub(super) fn switches(&mut self, at: Place, command: Command) -> Result<(), RunnerError> {
        let sender = self.node(at)?.notice_sender;
        let begins = command == Command::Start;
        let first = sender.filter(|_| begins);
        let last = match sender {
            // It has nothing to finish, so it is off already when a stop ends the drain of
            // the component (A12).
            Some(sender) if !begins && self.flow.joint(sender)?.on => Some(sender),
            _ => None,
        };
        // Both have the same state and the same switch, so one refusal is for both.
        for place in first.into_iter().chain([at]).chain(last) {
            self.follows(Rest::Command(place, command))?;
        }
        self.settle()
    }

    pub(super) fn commands(&mut self, at: Place, command: Command) -> Result<(), RunnerError> {
        let before = self.on_the_line();
        match self.flow.command(at, command) {
            Err(error) if flow::waits(&error) => {
                self.leaves_for_later(Rest::Command(at, command));
            }
            done => {
                done?;
                self.error_has_ended(at, before)?;
                self.observe(|| Observed::Command(at, command));
            }
        }
        Ok(())
    }

    /// The notices of a step that the graph has taken.
    pub(super) fn takes_notices(
        &mut self,
        at: Place,
        notices: BTreeMap<(String, String), Option<GraphTime>>,
    ) -> Result<(), FlowError> {
        let node = self.node_mut(at)?;
        for (place, due) in notices {
            match due {
                Some(due) => node.notices.insert(place, due),
                None => node.notices.remove(&place),
            };
        }
        Ok(())
    }

    /// The component works, and its switch is on. A notice that falls due in a
    /// drain, a wait, a load or a stop comes after it.
    fn gets_notices(&self, at: Place) -> Result<bool, FlowError> {
        let has = !self.node(at)?.notices.is_empty();
        Ok(has && self.flow.switch(at)? == Switch::On && self.flow.doing(at)? == Doing::Processes)
    }

    /// The earliest notice that is due and has room, with its sender.
    pub(super) fn due_notice(
        &self,
        at: Place,
        now: GraphTime,
    ) -> Result<Option<(Place, (String, String), GraphTime)>, FlowError> {
        let Some(sender) = self.node(at)?.notice_sender else {
            return Ok(None);
        };
        if !self.gets_notices(at)? {
            return Ok(None);
        }
        let notices = self.node(at)?.notices.iter();
        let due = notices.filter(|((port, _), due)| {
            **due <= now && self.would_lose_a_reader(sender, port) == Some(false)
        });
        let first = due.min_by_key(|(_, due)| **due);
        Ok(first.map(|(place, due)| (sender, place.clone(), *due)))
    }

    /// Sends the earliest notice that is due, when there is room for it: a
    /// component never loses its place at its own notices (S3). From here on the
    /// buffer has the notice and the list does not: a step that withdraws it is too
    /// late, and one that asks again gets another.
    pub(super) fn sends_notice(&mut self, at: Place, now: GraphTime) -> Result<(), FlowError> {
        let Some((sender, place, due)) = self.due_notice(at, now)? else {
            return Ok(());
        };
        let source_time = due.as_millis();
        let time = SourceTime::from_millis(source_time);
        let (port, key) = place.clone();
        let record = (port, vec![Change::insert(Row::new(key))]);
        // The port is one of its own, and it is the only one.
        let Ok((outputs, records)) = self.outputs(sender, vec![record], time, None, (None, None))
        else {
            return Err(FlowError::UnknownComponent(sender));
        };
        let before = self.on_the_line();
        let port = outputs.first().map_or(0, |output| output.port);
        self.flow.create(sender, source_time, outputs)?;
        self.is_made(sender, before)?;
        self.tells_notice(at, port);
        self.observe(|| Observed::Create {
            source: sender,
            source_time,
            records,
        });
        self.node_mut(at)?.notices.remove(&place);
        if self.line.is_some() {
            // C10: the store never has both the record and the entry of the list, or neither.
            let mut with = With::of(self.node(at)?.id.clone());
            with.data.notices.insert(place, None);
            self.goes_with(at, before, with)?;
        }
        Ok(())
    }

    /// How long until the next notice is due. One that is due already waits for the
    /// step that makes room for it.
    pub(super) fn until_notice(
        &self,
        at: Place,
        now: GraphTime,
    ) -> Result<Option<Duration>, FlowError> {
        if !self.gets_notices(at)? {
            return Ok(None);
        }
        let due = self.node(at)?.notices.values();
        let next = due.filter(|due| **due > now).min();
        Ok(next.map(|due| Duration::from_millis(due.as_millis() - now.as_millis())))
    }
}
