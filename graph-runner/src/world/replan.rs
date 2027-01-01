// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Another plan for a component that has never run.
//!
//! The flow has the way to start (B1 to B3), the sizes of the buffers and the window of
//! a component in its definition, and no model changes that of a component that stays. So
//! a plan with another definition is the component going and coming back, by the actions
//! that the flow has for it, and it follows their guards. A plan that only names the
//! bootstrap provider or brings other stores is no change of the flow (A10).
//!
//! In a logged graph something can be kept of a component that has never run: when it had an
//! object that has gone (LG2), or when the last process ended in its erase or in its first
//! beginning. Then it is erased first, through the line (LG3).

use std::sync::Arc;

use drasi_contracts::contract::graph_side::ReadOutPort;
use drasi_graph_flow::{ComponentDefinition, ComponentId as Place, Connection, Lifecycle};

use super::{Node, Rest, World};
use crate::{
    state::Store,
    transforms::Form,
    watch::{Hears, PortNames},
    ComponentPlan, Input, RunnerError, Start,
};

/// Another plan for a component that holds nothing.
pub(super) struct Replan {
    pub(super) at: Place,
    pub(super) plan: ComponentPlan,
    /// Its connections, which are the same after it.
    inputs: Vec<Input>,
    hears: Option<Arc<Hears>>,
}

impl World {
    /// The ports of the component with this plan, for the watcher. They stay in the order that they
    /// have in the flow when the plan changes nothing there. None: the plan is refused.
    pub(crate) fn ports_to_replan(&self, plan: &ComponentPlan) -> Option<PortNames> {
        let at = self.place(&plan.id).ok()?;
        let node = self.node(at).ok()?;
        let can = self.has_room() && !node.has_no_plan && !node.has_run;
        if !can || **node.ports != plan.ports {
            return None;
        }
        let now = self.ports_now(at)?;
        Some(match has_the_definition_of(node, plan) {
            true => now,
            false => PortNames::of(plan, now.ins),
        })
    }

    /// `hears` is the answer of the watcher about the ports of the plan.
    pub(crate) fn replan(
        &mut self,
        mut plan: ComponentPlan,
        hears: Option<Arc<Hears>>,
    ) -> Result<(), RunnerError> {
        let (at, inputs) = match self.prepares_for(&mut plan) {
            Ok((at, None)) => {
                self.takes(at, plan)?;
                self.is_heard_by(at, hears);
                return Ok(());
            }
            Ok((at, Some(inputs))) => (at, inputs),
            Err(error) => {
                // Its stores are code of the host.
                self.thrown_away.push(Box::new(plan));
                return Err(error);
            }
        };
        // Nothing after this is refused.
        if self.log_has_something_of(at) {
            // The log gets the erasure of all that it has of the component.
            self.moves(at, Lifecycle::NotInGraph, false)?;
        }
        let replan = Replan {
            at,
            plan,
            inputs,
            hears,
        };
        self.follows(Rest::Replan(Box::new(replan)))
    }

    /// LG3: there can be something to erase of the component, or of the sender of its notices
    /// alone. So it is in a new process when the last one ended between the two, and also after a
    /// whole erase: the log does not show it of a source. No host knows of that sender, so none can
    /// name it in [`WholeGraph::open_erases`](crate::WholeGraph::open_erases).
    pub(super) fn log_has_something_of(&self, at: Place) -> bool {
        let sender = self.node(at).ok().and_then(|node| node.notice_sender);
        let logged = self.flow.as_logged();
        logged.is_some_and(|flow| {
            let mut both = [Some(at), sender].into_iter().flatten();
            both.any(|at| flow.born(at) != Ok(0))
        })
    }

    /// The component holds nothing, and comes back with its other plan.
    pub(super) fn replans(&mut self, replan: Box<Replan>) -> Result<(), RunnerError> {
        if !self.is_free() {
            self.leaves_for_later(Rest::Replan(replan));
            return Ok(());
        }
        let Replan {
            at,
            plan,
            inputs,
            hears,
        } = *replan;
        // The answer is code of the host. When one of these fails, the last of it still goes after
        // the lock is open.
        self.thrown_away.push(Box::new(hears.clone()));
        self.removes(at)?;
        self.adds(plan, hears)?;
        for input in &inputs {
            self.connects(input)?;
        }
        self.settle()
    }

    /// All that can be refused. When the flow gets another definition, the readers of the
    /// component are disconnected, and this returns its connections.
    fn prepares_for(
        &mut self,
        plan: &mut ComponentPlan,
    ) -> Result<(Place, Option<Vec<Input>>), RunnerError> {
        self.takes_a_call()?;
        let at = self.place(&plan.id)?;
        self.require_a_plan(at)?;
        let node = self.node(at)?;
        let name = || node.name.to_string();
        if node.has_run {
            return Err(RunnerError::HasRun(name()));
        }
        if self.lifecycle(at)? == Lifecycle::NotInGraph {
            return Err(RunnerError::HasLeft(name()));
        }
        self.require_role(at, plan.role)?;
        if **node.ports != plan.ports {
            return Err(RunnerError::OtherPorts(name()));
        }
        self.require_what_it_names(plan)?;
        if plan.start == Start::FromProvider(plan.id.clone()) {
            return Err(RunnerError::UnknownComponent(plan.id.clone()));
        }
        // G3: the switch is the user's.
        plan.switched_on = self.flow.joint(at)?.on;
        let stays = has_the_definition_of(node, plan);
        if node.object.is_some() {
            // The object has the indexes that its `Build` gave it.
            let same_index = match (&node.index, &plan.index) {
                // They come from the log of the graph.
                _ if self.line.is_some() => true,
                (Some(has), Some(index)) => has.is(index),
                (has, _) => has.is_none(),
            };
            if !stays || !same_index {
                return Err(RunnerError::HasAnObject(name()));
            }
        }
        if stays {
            return Ok((at, None));
        }
        self.require_no_start_from(at)?;
        Ok((at, Some(self.frees(at)?)))
    }

    /// Disconnects the readers of a component. When the flow refuses one, the others are
    /// connected again: none of them has run, so none had a place.
    fn frees(&mut self, at: Place) -> Result<Vec<Input>, RunnerError> {
        let its = |k: &Connection| k.reader == at || k.from.component == at;
        let connections = self.in_ports.keys().copied().filter(its);
        let connections = connections.filter(|k| !self.is_for_notices(*k));
        let inputs = connections.map(|k| self.input(k));
        let inputs = inputs.collect::<Result<Vec<_>, _>>()?;
        let id = self.node(at)?.id.clone();
        let of_readers: Vec<_> = inputs.iter().filter(|input| input.sender == id).collect();
        for (done, input) in of_readers.iter().enumerate() {
            if let Err(refused) = self.disconnects(input) {
                for input in &of_readers[..done] {
                    self.connects(input)?;
                }
                return Err(refused);
            }
        }
        Ok(inputs)
    }

    pub(super) fn input(&self, connection: Connection) -> Result<Input, RunnerError> {
        let sender = self.node(connection.from.component)?;
        let port = sender.ports.out_ports().get(connection.from.port);
        Ok(Input {
            reader: self.node(connection.reader)?.id.clone(),
            in_port: self.in_port(connection).to_string(),
            sender: sender.id.clone(),
            out_port: port.map_or_else(String::new, |port| port.name().to_owned()),
        })
    }

    /// The component takes a plan that changes nothing in the flow.
    fn takes(&mut self, at: Place, plan: ComponentPlan) -> Result<(), RunnerError> {
        let form = Form::build(&plan.name, &plan.ports, &plan.transforms)?;
        // The ports stay as they are in the flow.
        let form = form.in_the_order_of(&self.node(at)?.ports);
        let kept = Some(Box::new(plan.clone()));
        if self.line.is_some() {
            // Its state and its indexes come from the log, so the plan has none.
            let node = self.node_mut(at)?;
            (node.ports, node.start, node.plan) = (Arc::new(form), plan.start, kept);
            return self.renamed(at, plan.name.into());
        }
        let index = plan.index;
        let state = Store::new(plan.state);
        let node = self.node(at)?;
        if node.object.is_some() {
            // It has the same index store, and what that must do first stays.
            self.thrown_away.push(Box::new(index));
            // G6: an object that has never run begins with no state.
            if !self.node(at)?.state.is(&state) {
                let (old, emptied) = state.clear();
                self.thrown_away.push(Box::new(old));
                if let Err(error) = emptied {
                    self.thrown_away.push(Box::new(state));
                    let component = self.name(at)?;
                    return Err(RunnerError::State { component, error });
                }
            }
        } else {
            let (id, ports) = (node.id.clone(), node.ports.clone());
            let index = self.index_for(&id, &ports, index);
            let node = self.node_mut(at)?;
            node.torn = false;
            let old = std::mem::replace(&mut node.index, index);
            self.thrown_away.push(Box::new(old));
        }
        let node = self.node_mut(at)?;
        // It has never run, so nothing went through the transforms that it had.
        node.ports = Arc::new(form);
        node.start = plan.start;
        let old = (
            std::mem::replace(&mut node.state, state),
            std::mem::replace(&mut node.plan, kept),
        );
        self.thrown_away.push(Box::new(old));
        self.renamed(at, plan.name.into())
    }
}

/// The plan asks for nothing else of the flow than the plan that the component has, but for its
/// switch. The flow itself can still have the sizes of the log (S8).
fn has_the_definition_of(node: &Node, plan: &ComponentPlan) -> bool {
    let switched_on = plan.switched_on;
    node.plan.as_ref().is_some_and(|has| {
        let has = ComponentDefinition {
            switched_on,
            ..has.definition()
        };
        has == plan.definition()
    })
}
