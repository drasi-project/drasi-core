// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The object of a component, tied to its number while the controller has it.

use std::{fmt, sync::Arc};

use drasi_contracts::contract::{
    graph_side::GraphSide, AnyComponent, ComponentId, ComponentObject,
};
use drasi_graph_flow::ComponentId as Place;

use crate::{
    shared::Shared,
    side::Side,
    world::{Owner, Staged},
    ComponentPlan, Input, RunnerError,
};

/// One object of a component. No two objects of a runner have the same number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ObjectNumber(pub(crate) u64);

impl fmt::Display for ObjectNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// An object that the runner knows, from [`Runner::built`](crate::Runner::built) on. Only
/// this can run ([`Runner::runs`](crate::Runner::runs)), so an object that a panic damaged,
/// and one that was never built, cannot. The controller calls the hooks through
/// [`Self::hooks`].
#[derive(Debug)]
pub struct BuiltObject {
    pub(crate) component: ComponentId,
    pub(crate) number: ObjectNumber,
    pub(crate) object: ComponentObject,
}

impl BuiltObject {
    /// The component that it was built for.
    pub fn component(&self) -> &ComponentId {
        &self.component
    }

    /// Its number, for [`Runner::object_gone`](crate::Runner::object_gone).
    pub fn number(&self) -> ObjectNumber {
        self.number
    }

    /// The object, for its hooks.
    pub fn hooks(&mut self) -> &mut dyn AnyComponent {
        self.object.any_mut()
    }

    /// The object without its number. The way back is one more
    /// [`Runner::built`](crate::Runner::built): for a change that goes back to the object
    /// from before it (UF3).
    pub fn into_object(self) -> ComponentObject {
        self.object
    }
}

/// The object that comes back with [`Event::WorkEnded`](crate::Event::WorkEnded).
#[derive(Debug)]
pub enum Returned {
    /// It can run again.
    Whole(BuiltObject),
    /// A panic of the work damaged it, also one while the work was dropped. It never
    /// runs again: the controller drops it, or disposes it, and builds another one.
    Damaged {
        /// Its number.
        number: ObjectNumber,
        /// The object. It is not for [`Runner::built`](crate::Runner::built).
        object: ComponentObject,
        /// The message of the panic.
        panic: String,
    },
}

impl Returned {
    /// The number of the object.
    pub fn number(&self) -> ObjectNumber {
        match self {
            Self::Whole(object) => object.number,
            Self::Damaged { number, .. } => *number,
        }
    }

    /// The object, for its hooks. Also a damaged one has a `stop` and a `dispose`.
    pub fn hooks(&mut self) -> &mut dyn AnyComponent {
        match self {
            Self::Whole(object) => object.hooks(),
            Self::Damaged { object, .. } => object.any_mut(),
        }
    }
}

/// Another plan and other inputs for a component that keeps what it has until
/// [`Runner::built_with`](crate::Runner::built_with). The graph does not know of it, so
/// dropping it undoes nothing.
pub struct Prepared {
    pub(crate) shared: Arc<Shared>,
    pub(crate) place: (Place, Owner),
    pub(crate) staged: Arc<Staged>,
}

impl Prepared {
    /// The graph's side of the contract, to build the new object with. Its `index()` is the one
    /// of the new plan. It answers nothing else before the exchange (UF1). From then on it
    /// is as the one of [`Runner::graph_side`](crate::Runner::graph_side).
    pub fn graph_side(&self) -> Arc<dyn GraphSide> {
        let side = Side::new(self.shared.clone(), &self.plan().id, self.place);
        Arc::new(side.of_a_plan(self.staged.clone()))
    }

    /// The plan.
    pub fn plan(&self) -> &ComponentPlan {
        self.staged.plan()
    }

    /// The inputs.
    pub fn inputs(&self) -> &[Input] {
        self.staged.inputs()
    }
}

/// What [`Runner::built_with`](crate::Runner::built_with) did. The controller has the old
/// object, and with the plan and the inputs here it can put it back: by one more
/// [`Runner::prepares`](crate::Runner::prepares) and `built_with`.
pub struct Exchanged {
    /// The new object.
    pub object: BuiltObject,
    /// The number of the old object, which cannot run any more.
    pub old_object: ObjectNumber,
    /// The plan that the component had with it, with its name, its bootstrap provider and
    /// its switch as they were at the exchange.
    pub old_plan: ComponentPlan,
    /// The inputs that the component had with it.
    pub old_inputs: Vec<Input>,
}

/// [`Runner::built`](crate::Runner::built) was refused, and this is the object.
#[derive(Debug)]
pub struct NotBuilt {
    /// Why.
    pub error: RunnerError,
    /// The object, which the runner does not know.
    pub object: ComponentObject,
}

/// [`Runner::runs`](crate::Runner::runs) was refused, and this is the object.
#[derive(Debug)]
pub struct NotStarted {
    /// Why.
    pub error: RunnerError,
    /// The object, which did no work.
    pub object: BuiltObject,
}

impl fmt::Display for NotBuilt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for NotBuilt {}

impl fmt::Display for NotStarted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for NotStarted {}

/// The refusal of a call, for [`Runner::with_room`](crate::Runner::with_room).
pub trait GivesBack<G>: Sized {
    /// What the call was given, when it only has to wait for the store of a logged graph
    /// ([`RunnerError::WaitsForTheStore`]).
    ///
    /// # Errors
    ///
    /// Returns every other refusal as it is.
    fn given_back(self) -> Result<G, Self>;
}

impl GivesBack<()> for RunnerError {
    fn given_back(self) -> Result<(), Self> {
        match self {
            Self::WaitsForTheStore => Ok(()),
            error => Err(error),
        }
    }
}

impl GivesBack<ComponentObject> for NotBuilt {
    fn given_back(self) -> Result<ComponentObject, Self> {
        match self.error {
            RunnerError::WaitsForTheStore => Ok(self.object),
            _ => Err(self),
        }
    }
}

impl GivesBack<BuiltObject> for NotStarted {
    fn given_back(self) -> Result<BuiltObject, Self> {
        match self.error {
            RunnerError::WaitsForTheStore => Ok(self.object),
            _ => Err(self),
        }
    }
}
