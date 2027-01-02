// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The [`World`] of a logged graph at its beginning: the plan as it is now, with the data that
//! the log has (L4, LG4).
//!
//! The plan is taken first, by the same code as each later change of the graph, so the same is
//! refused. A component without a plan is made from the rows that the log has of it
//! ([`super::without_a_plan`]). Then the flow is made anew from the graph that this gave and from the stored rows.
//! Every component of the plan has its data then, and none has an object. The first write of
//! the flow says what is new, and takes away what the plan lacks. Nothing happens before the
//! store has it.

use std::{collections::BTreeSet, num::NonZeroUsize, sync::Arc};

use drasi_contracts::{
    contract::{graph_side::ReadOutPort, ComponentId, GraphTime},
    Role,
};
use drasi_graph_flow::{
    ComponentId as Place, Connection, FlowError, Lifecycle, Logging, Phase, PortId, Reason, Report,
};
use tokio::sync::mpsc::UnboundedSender;

use super::{epochs::Epochs, flow, flow::Flow, OnTheLine, Rest, World};
use crate::{
    beginning::Found,
    stored_form::{Placed, StoredData, StoredForm, StoredGraph},
    Began, BeganPlace, Event, LogOptions, Observed, RunnerError, WholeGraph,
};

impl World {
    /// The graph of this definition, without its data. `stored` says what the log has of the
    /// components that have no plan. The events begin here, and there is none before the graph
    /// [has its data](Self::begins_from).
    pub(crate) fn planned(
        events: UnboundedSender<Event>,
        log: &LogOptions,
        graph: WholeGraph,
        stored: &StoredGraph,
    ) -> Result<(Self, OpenErases), RunnerError> {
        let mut without = graph.without_a_plan.iter().map(|it| &it.id);
        if let Some(both) = without.find(|id| graph.components.iter().any(|it| it.id == **id)) {
            return Err(RunnerError::WithAndWithoutAPlan(both.clone()));
        }
        let mut world = Self::new(events, None, GraphTime::default())?;
        world.line = Some(Box::new(OnTheLine::new(log.log.clone())));
        let without = graph.without_a_plan.iter().map(|it| it.id.clone());
        let without: BTreeSet<_> = without.collect();
        // A plan can name one of them as its bootstrap provider.
        world.adds_place_holders(graph.without_a_plan, &graph.inputs, stored)?;
        for plan in graph.components {
            world.adds(plan, None)?;
        }
        for input in graph.inputs {
            let ends = [&input.reader, &input.sender];
            let is_there = |id: &ComponentId| world.places.contains_key(id);
            let is_known = ends.iter().all(|id| is_there(id) || without.contains(id));
            let is_stored = ends.iter().all(|id| is_there(id)) && stored.has_input(&input);
            let has_no_plan = ends.iter().any(|id| without.contains(id));
            if is_known && has_no_plan && !is_stored {
                world.not_connected.push(input);
            } else {
                world.connects(&input)?;
            }
        }
        let open = graph.open_erases.iter();
        let mut open: BTreeSet<_> = open
            .filter_map(|id| world.places.get(id).copied())
            .collect();
        // The sender of its notices goes with it.
        let senders = open
            .iter()
            .filter_map(|at| world.node(*at).ok()?.notice_sender);
        let senders: Vec<_> = senders.collect();
        open.extend(senders);
        Ok((world, OpenErases(open)))
    }

    /// L4, LG4: the graph goes on from what was found. Returns what makes the rows of the writes
    /// that come now.
    pub(crate) fn begins_from(
        &mut self,
        found: Found,
        OpenErases(open): OpenErases,
        steps_behind: usize,
        now: GraphTime,
        observer: Option<UnboundedSender<Observed>>,
    ) -> Result<StoredForm, RunnerError> {
        let mut names = self.names();
        found.graph.names_the_rest(&mut names);
        let names = Arc::new(names);
        let placed = found.graph.placed(&names);
        let placed = placed.map_err(|error| RunnerError::LogNotRead(Arc::new(error)))?;
        let nodes = self.nodes.iter().enumerate();
        let nodes = nodes.filter_map(|(at, node)| Some((Place(at), node.as_ref()?)));
        let reactions = nodes
            .clone()
            .filter(|(_, node)| node.role == Role::Reaction);
        let logging = Logging {
            ahead: steps_behind,
            reactions: reactions.map(|(at, _)| at).collect(),
        };
        let places: Vec<_> = nodes.map(|(at, _)| at).collect();
        let in_graph = places.iter().filter(|at| !open.contains(at));
        let in_graph: BTreeSet<_> = in_graph.copied().collect();
        let graph = self.flow.graph().clone();
        self.flow = Flow::logged(
            graph.clone(),
            logging.clone(),
            &placed.stored,
            now,
            &in_graph,
        )?;
        self.ticked = now.as_millis();
        self.observer = observer;
        self.observe(|| {
            Observed::Began(Box::new(Began {
                graph,
                logging,
                graph_time: now,
                in_graph: in_graph.clone(),
                writes: found.writes,
                places: names.places().map(BeganPlace::from).collect(),
                in_ports: names.in_ports(),
            }))
        });
        self.goes_on_with_the_epochs(&placed, now);
        let mut found = found.components;
        for at in places {
            let of_the_store = placed.stored.components.get(&at);
            let of_the_store = of_the_store.filter(|_| in_graph.contains(&at));
            // One that begins again in the first write, or is erased after it, has no data.
            let goes_on = of_the_store.is_some_and(|row| row.epoch == self.epoch_of_the_flow(at));
            let had_begun =
                of_the_store.is_some_and(|row| row.epoch > 0 && row.phase == Phase::Ready);
            if had_begun && !goes_on {
                self.began_at_first.push(at);
            }
            let data = found.remove(&self.node(at)?.id).filter(|_| goes_on);
            self.gets_its_data(at, &placed, in_graph.contains(&at), data)?;
            let node = self.node_mut(at)?;
            node.has_begun = node.has_run && goes_on && had_begun;
        }
        self.follows_at_first(&open);
        Ok(placed.form)
    }

    /// A16, C9: the same record has the same id in every process.
    fn goes_on_with_the_epochs(&mut self, placed: &Placed, now: GraphTime) {
        self.epochs = match placed.epochs {
            Some(epochs) => Epochs::from_stored(epochs),
            None => Epochs::new(now),
        };
        // Who left while no process was there. A component that comes under its id later begins
        // after this one.
        for (at, row) in &placed.stored.components {
            if self.node(*at).is_err() {
                let after = placed.epochs_after.get(at).copied().unwrap_or(0);
                self.epochs.left(after.saturating_add(row.epoch));
            }
        }
    }

    /// One component of the plan has what the store has of it. `data` is None when it begins
    /// anew.
    fn gets_its_data(
        &mut self,
        at: Place,
        placed: &Placed,
        in_graph: bool,
        data: Option<StoredData>,
    ) -> Result<(), RunnerError> {
        let epochs_after = match placed.stored.components.contains_key(&at) {
            true => placed.epochs_after.get(&at).copied().unwrap_or(0),
            false => self.epochs.given(),
        };
        // One whose erase is open has the data for one more moment, and is new after that.
        let has_run = in_graph && self.has_data(at)?;
        let told_lost = self.flow.inputs_in_error(at)?.len();
        let mut definitions = self.flow.graph().components();
        let definition = definitions.find(|(place, _)| *place == at);
        let (_, definition) = definition.ok_or(FlowError::UnknownComponent(at))?;
        let sizes = definition.ports.clone();
        drop(definitions);
        let sizes = self.sizes_to_change(at, &sizes);
        let node = self.node_mut(at)?;
        (node.epochs_after, node.has_run) = (epochs_after, has_run);
        (node.told_lost, node.sizes) = (told_lost, sizes);
        if self.is_a_sender_of_notices(at) {
            return Ok(());
        }
        let Some(data) = data else {
            return Ok(());
        };
        let input = |world: &Self, port: &str| world.input_at(at, port);
        let positions = data.has_up_to.iter();
        let positions = positions.filter_map(|(port, up_to)| Some((input(self, port)?, *up_to)));
        let positions: Vec<_> = positions.collect();
        let lost = data.in_error.iter();
        let lost: Vec<_> = lost.filter_map(|port| input(self, port)).collect();
        let stored_error = lost.iter().map(|lost| self.in_port(*lost)).collect();
        let node = self.node_mut(at)?;
        let written = node.state.write(data.state);
        written.map_err(|error| RunnerError::State {
            component: node.name.to_string(),
            error,
        })?;
        (node.notices, node.record) = (data.notices, data.record);
        for (port, log) in node.ports.out_ports().iter().zip(&mut node.logs) {
            *log = data.logs.get(port.name()).copied().unwrap_or_default();
        }
        node.has_up_to = positions.into_iter().collect();
        // LG6, G9: the first start is the one that fails for it.
        node.owes_its_error = !lost.is_empty();
        (node.lost_at_the_load, node.stored_error) = (lost, stored_error);
        Ok(())
    }

    /// The connection that ends at this IN port of the component, which is none for notices.
    fn input_at(&self, at: Place, port: &str) -> Option<Connection> {
        let mut inputs = self.in_ports.iter();
        let found = inputs.find(|(input, name)| {
            input.reader == at && ***name == *port && !self.is_for_notices(**input)
        });
        found.map(|(input, _)| *input)
    }

    /// LG4, LG3: what the flow does when the store has the first write, before any call is
    /// taken: it follows whom the end of the process left behind, and repeats each open erase.
    fn follows_at_first(&mut self, open: &BTreeSet<Place>) {
        let behind = self.flow.all_behind();
        let behind = behind.into_iter().filter(|at| !open.contains(at));
        let behind = behind.map(|at| (at, Lifecycle::AtRest));
        let erased = open.iter().map(|at| (*at, Lifecycle::NotInGraph));
        let again = open.iter().map(|at| (*at, Lifecycle::AtRest));
        let all: Vec<_> = behind.chain(erased).chain(again).collect();
        for (at, lifecycle) in all {
            let object = None;
            self.leaves_for_later(Rest::Report(at, Report { lifecycle, object }));
        }
        self.leaves_for_later(Rest::Settle);
    }

    // ---- S8: the sizes of the plan

    /// `sizes` are those of the plan, in the order of the ports in the flow.
    pub(super) fn sizes_to_change(
        &self,
        at: Place,
        sizes: &[NonZeroUsize],
    ) -> Vec<(PortId, NonZeroUsize)> {
        let ports = sizes.iter().enumerate();
        let ports = ports.map(|(port, size)| {
            (
                PortId {
                    component: at,
                    port,
                },
                *size,
            )
        });
        let others = ports.filter(|(port, size)| {
            let buffer = self.buffer(*port);
            buffer.is_some_and(|buffer| buffer.size != size.get())
        });
        others.collect()
    }

    /// S8: a buffer of the store has another size than the plan says, and gets that one. The
    /// flow changes the size for a component only that could push, so this comes in the moment
    /// in which it can, before it pushes anything.
    pub(super) fn takes_the_sizes_of_its_plan(&mut self, at: Place) -> Result<(), RunnerError> {
        while let Some((port, size)) = self.node(at)?.sizes.last().copied() {
            let resized = self.flow.resize(port, size);
            match resized {
                Err(error) if flow::waits(&error) => {
                    self.leaves_for_later(Rest::Settle);
                    return Ok(());
                }
                Ok(())
                | Err(FlowError::Refused {
                    reason: Reason::SameSize,
                    ..
                }) => {}
                // It could not push now, and gets the size when it goes on.
                Err(FlowError::Refused { .. }) => return Ok(()),
                Err(error) => return Err(error.into()),
            }
            self.node_mut(at)?.sizes.pop();
            if resized.is_ok() {
                self.is_resized(port, size)?;
                if !self.rest.is_empty() {
                    self.leaves_for_later(Rest::Settle);
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

/// LG3: the places of the components whose erase was open, and of the senders of their notices.
pub(crate) struct OpenErases(BTreeSet<Place>);
