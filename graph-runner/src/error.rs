// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use drasi_contracts::{
    contract::{ComponentId, Error, Need},
    sync::Poisoned,
    Role,
};
use drasi_graph_flow::{FlowError, GraphError};

use crate::{event::names, Input, LostInput, ObjectNumber};

/// Why the runner refused a call of the controller. A refused call changed
/// nothing.
#[derive(Debug, Clone, thiserror::Error)]
pub enum RunnerError {
    /// The runner has no such component.
    #[error("the graph has no component {0}")]
    UnknownComponent(ComponentId),
    /// The component is there already.
    #[error("the component {0} is there already")]
    IsThere(ComponentId),
    /// The component of a logged graph is a place holder
    /// ([`WholeGraph::without_a_plan`](crate::WholeGraph::without_a_plan)), and the call needs its
    /// plan: [`Runner::gets_its_plan`](crate::Runner::gets_its_plan) gives it.
    #[error("nothing is known of `{0}` but its data: it has no plan now")]
    HasNoPlan(String),
    /// [`Runner::gets_its_plan`](crate::Runner::gets_its_plan) is for a component without a plan.
    #[error("`{0}` has a plan already")]
    HasAPlan(String),
    /// [`WholeGraph`](crate::WholeGraph) has the component with a plan and without one.
    #[error("the graph is to begin with a plan of the component {0} and without one")]
    WithAndWithoutAPlan(ComponentId),
    /// The plan of a place holder has another way to start or another window than
    /// [`WholeGraph::without_a_plan`](crate::WholeGraph::without_a_plan) said. That is a change
    /// of the definition of a component that keeps its data, and it does not come with the plan.
    #[error("the plan of `{component}` has another {differs} than the graph began with")]
    OtherDefinition {
        /// The name of the component.
        component: String,
        /// What differs: its way to start, the window of its join, or both.
        differs: &'static str,
    },
    /// The component has no such port.
    #[error("`{component}` has no port `{port}`")]
    NoSuchPort {
        /// The name of the component.
        component: String,
        /// The name of the port.
        port: String,
    },
    /// C3, C4: a port cannot have this transform.
    #[error("`{component}`: {place}: {reason}")]
    RefusedTransform {
        /// The name of the component.
        component: String,
        /// The place of the transform at the component, such as `ports.in.transforms[0]`.
        place: String,
        /// Why it is refused.
        reason: String,
    },
    /// K4: the plan does not have something that the ports of the component need.
    #[error("`{component}` needs {}, and its plan has none", what(*need))]
    Lacks {
        /// The name of the component.
        component: String,
        /// What it needs.
        need: Need,
    },
    /// L5, M1: a logged graph has the state and the indexes of every component in its log, and the
    /// plan names a store for them.
    #[error("the graph has the data of `{0}` in its log, and the plan names another store")]
    HasItsOwnStore(String),
    /// C1: an IN port reads one OUT port.
    #[error("the IN port `{port}` of `{component}` has a sender already")]
    HasASender {
        /// The name of the reader.
        component: String,
        /// The name of its IN port.
        port: String,
    },
    /// The OUT port feeds this reader already.
    #[error("{} is there already", reads(.0))]
    ConnectedTwice(Input),
    /// K6: the connections would make a cycle.
    #[error("{} makes a cycle", reads(.0))]
    Cycle(Input),
    /// There is no such connection.
    #[error("{} is not there", reads(.0))]
    NotConnected(Input),
    /// K2: the reader has run, and holds a place at its inputs. In a memory graph it holds it
    /// until its object is gone ([`Runner::object_gone`](crate::Runner::object_gone)). In a
    /// logged graph the data outlives the object (LG2), and only
    /// [`Runner::leaves`](crate::Runner::leaves) erases it (LG3).
    /// [`Runner::built_with`](crate::Runner::built_with) gives this for a reader of an OUT port
    /// that goes: that one only has to be at rest (P7).
    #[error("{} cannot come or go while its reader, which has run, has its object or its data", reads(.0))]
    ReaderHasRun(Input),
    /// [`Runner::sender_is_back`](crate::Runner::sender_is_back) is for a sender that has
    /// left the graph.
    #[error("{} cannot change while its sender is in the graph", reads(.0))]
    SenderIsThere(Input),
    /// [`Runner::sender_is_back`](crate::Runner::sender_is_back) names one IN port.
    #[error("{} is another input than the one whose sender has left", reads(.0))]
    OtherInput(Input),
    /// [`Runner::prepares`](crate::Runner::prepares) takes the inputs of one component.
    #[error("{} is an input of another component", reads(.0))]
    NotItsInput(Input),
    /// The component was removed and added again since
    /// [`Runner::prepares`](crate::Runner::prepares), so the plan and the object that was built
    /// with its side are for another one.
    #[error("the plan was prepared for another component than the `{0}` of now")]
    PreparedForAnother(String),
    /// [`Runner::gets_its_place`](crate::Runner::gets_its_place) is for a logged graph. In a memory
    /// graph a component without an object is removed and added again.
    #[error("`{0}` is in a memory graph, where it gets another plan with an object")]
    InAMemoryGraph(String),
    /// The component starts from its inputs or empty, so it names no bootstrap provider.
    #[error("`{0}` starts without a bootstrap provider")]
    StartsWithoutProvider(String),
    /// The component cannot be removed before its object is gone, and gets no other index
    /// store, buffers, window or way to start.
    #[error("`{0}` has an object")]
    HasAnObject(String),
    /// The component has run, so [`Runner::replan`](crate::Runner::replan) does not change
    /// it: its readers have what it sent (G5).
    #[error("`{0}` has run, and keeps its plan")]
    HasRun(String),
    /// [`Runner::replan`](crate::Runner::replan) does not change the ports of a component.
    #[error("the new plan of `{0}` has other ports")]
    OtherPorts(String),
    /// The object of a component has the role that its plan says, and a new plan has the role of
    /// the one before it.
    #[error("`{component}` is a {} in its plan, and not a {}", planned.words(), other.words())]
    OtherRole {
        /// The name of the component.
        component: String,
        /// The role in the plan that the component was added with.
        planned: Role,
        /// The role of the object or of the new plan.
        other: Role,
    },
    /// T2: the plan of the component names no bootstrap provider yet
    /// ([`Start::FromMissingProvider`](crate::Start::FromMissingProvider)).
    #[error("`{0}` waits for its bootstrap provider, which is not in the graph")]
    WaitsForProvider(String),
    /// The component cannot be removed before its readers are disconnected.
    #[error("`{reader}` reads `{component}`")]
    HasAReader {
        /// The name of the component.
        component: String,
        /// The name of the reader.
        reader: String,
    },
    /// The component has left the graph, and has no switch until it is there again.
    #[error("`{0}` has left the graph")]
    HasLeft(String),
    /// F2: the user set the switch to where it is. The controller takes it as done.
    #[error("the switch of `{component}` is {} already", if *.on { "on" } else { "off" })]
    SwitchIsThere {
        /// The name of the component.
        component: String,
        /// Where the switch is.
        on: bool,
    },
    /// [`Runner::built`](crate::Runner::built) has not named an object for the component.
    #[error("`{0}` has no object: `built` names one")]
    NotBuilt(String),
    /// [`Runner::rests`](crate::Runner::rests) is missing after a stop or a failure.
    #[error("the stop of `{0}` has not ended: `rests` says that it has")]
    NotAtRest(String),
    /// The runner has the object of the component, so its work has not ended.
    #[error("the work of `{0}` has not ended")]
    Works(String),
    /// The runner has no object of the component.
    #[error("`{0}` does not work now")]
    DoesNotWork(String),
    /// The connections of the component are not the ones that its ports need.
    #[error("`{component}`: {error}")]
    Inputs {
        /// The name of the component.
        component: String,
        /// Why, with the place in the definition.
        error: Error,
    },
    /// B3: a component names it as its bootstrap provider.
    #[error("`{provider}` gives `{reader}` its starting data")]
    GivesStartingData {
        /// The name of the bootstrap provider.
        provider: String,
        /// The name of the component that starts from it.
        reader: String,
    },
    /// C6: the state store panicked in a write or a clear, so nobody knows what it has:
    /// it can have a part of a step, or lack a step that the index store has. Only an
    /// object that begins again can run. This is so after a step with starting data too,
    /// though the next load would have emptied the state.
    #[error(
        "nobody knows what the state store of `{0}` has: it needs an object that begins again"
    )]
    Torn(String),
    /// G9: the component lost its place, and only a start request of a person ends
    /// that error.
    #[error("`{component}` was too slow to keep up with its inputs, and only a person starts it again:{}", names(.inputs))]
    InError {
        /// The name of the component.
        component: String,
        /// The inputs that it was too slow for.
        inputs: Vec<LostInput>,
    },
    /// The work of the component failed, so its object comes back by itself and
    /// cannot pause.
    #[error("the work of `{0}` has failed")]
    HasFailed(String),
    /// The component is Stopping, so it cannot pause.
    #[error("`{0}` is stopping")]
    Stops(String),
    /// The component of a memory graph has no object whose data another one could keep (G6). In a
    /// logged graph the data is that of the graph, and this is never given (LG2).
    #[error("`{0}` has no object, so a new one cannot keep its data")]
    NoDataToKeep(String),
    /// Another object has taken the place of this one, or it is gone already.
    #[error("`{component}` does not have the object {object}")]
    NotItsObject {
        /// The name of the component.
        component: String,
        /// The object that was named.
        object: ObjectNumber,
    },
    /// The state store of the component failed. Its cause is the error.
    #[error("the state of `{component}`: {error}")]
    State {
        /// The name of the component.
        component: String,
        /// The error of the store.
        error: Error,
    },
    /// The controller dropped the receiver of the events, so no object could come
    /// back.
    #[error("nobody reads the events of the runner")]
    NobodyReadsTheEvents,
    /// L2: the store of a logged graph is as many steps behind as it may be. Nothing is wrong,
    /// and nothing has changed: [`Runner::with_room`](crate::Runner::with_room) waits for the
    /// store and makes the call again. A memory graph never gives this.
    #[error("the graph is as far ahead of its store as it may be, so the call has to wait")]
    WaitsForTheStore,
    /// L1: the store of a logged graph did not take a write. The runner has ended with it:
    /// every call gets this error, and every object goes back
    /// ([`EndedBy::StoreFailed`](crate::EndedBy::StoreFailed)). No component has failed for it.
    #[error("the store of the graph has failed, and the graph has stopped: {0}")]
    StoreFailed(#[source] Arc<dyn std::error::Error + Send + Sync>),
    /// L4: the log of a logged graph cannot be read, or lacks something of the graph, so no
    /// runner begins from it. Nothing was written.
    #[error("the log of the graph cannot be read, and nothing in it has changed: {0}")]
    LogNotRead(#[source] Arc<dyn std::error::Error + Send + Sync>),
    /// The runner is closed.
    #[error("the runner is closed")]
    Closed,
    /// The flow does not allow it. No mistake of a controller gives this: it is a fault
    /// of the runner.
    #[error(transparent)]
    Flow(#[from] FlowError),
    /// The graph cannot be like this. This too is a fault of the runner.
    #[error(transparent)]
    Graph(#[from] GraphError),
    /// A panic left the flow half changed.
    #[error(transparent)]
    Poisoned(#[from] Poisoned),
}

fn reads(input: &Input) -> String {
    let (reader, in_port) = (&input.reader, &input.in_port);
    let (sender, out_port) = (&input.sender, &input.out_port);
    format!("the connection of `{in_port}` of {reader} to `{out_port}` of {sender}")
}

fn what(need: Need) -> &'static str {
    match need {
        Need::StateStore => "a state store on disk",
        Need::IndexStore => "an index store",
        Need::Archive => "an index store with an archive",
        Need::Identity => "an identity provider",
    }
}
