// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The names of the actions, and why an action is refused.

use std::fmt;

use crate::flow::Ticket;
use crate::graph::{ComponentId, Connection, PortId};
use crate::graph_flow::ReportFault;

macro_rules! actions {
    ($($(#[$doc:meta])* $action:ident = $name:literal,)* @logged $($(#[$log_doc:meta])* $log_action:ident = $log_name:literal,)*) => {
        /// The actions of the flow: the ones that the action `step` of `mcg.qnt` or of `lcg.qnt` can take.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Action {
            $($(#[$doc])* $action,)*
            $($(#[$log_doc])* $log_action,)*
        }

        impl Action {
            /// Every action of the memory graph, in the order of the `step` of `mcg.qnt`.
            pub const ALL: &'static [Self] = &[$(Self::$action,)*];

            /// The name of the action in the model.
            pub const fn model_name(self) -> &'static str {
                match self {
                    $(Self::$action => $name,)*
                    $(Self::$log_action => $log_name,)*
                }
            }
        }
    };
}

actions! {
    /// [`Flow::create`](crate::Flow::create)
    Create = "create",
    /// [`Flow::take`](crate::Flow::take)
    Take = "take",
    /// [`Flow::process`](crate::Flow::process)
    Process = "process",
    /// [`Flow::hold`](crate::Flow::hold)
    Hold = "hold",
    /// [`Flow::begin`](crate::Flow::begin)
    Begin = "begin",
    /// [`Flow::open_streams`](crate::Flow::open_streams)
    OpenStreams = "openStreams",
    /// [`Flow::finish_load`](crate::Flow::finish_load)
    FinishLoad = "finishLoad",
    /// [`Flow::restart`](crate::Flow::restart)
    Restart = "restart",
    /// [`Flow::finish_drain`](crate::Flow::finish_drain)
    FinishDrain = "finishDrain",
    /// [`Flow::recover`](crate::Flow::recover)
    Recover = "recover",
    /// [`Flow::tick`](crate::Flow::tick)
    Tick = "tick",
    /// [`Flow::command`](crate::Flow::command)
    Command = "command",
    /// [`Flow::failure`](crate::Flow::failure)
    Failure = "failure",
    /// [`Flow::restart_process`](crate::Flow::restart_process)
    RestartProcess = "restartProcess",
    /// [`Flow::start_again`](crate::Flow::start_again)
    StartAgain = "startAgain",
    /// [`Flow::resize`](crate::Flow::resize)
    Resize = "resize",
    @logged
    /// [`Flow::store`](crate::Flow::store)
    Store = "store",
    /// [`Flow::accept`](crate::Flow::accept)
    Accept = "accept",
    /// [`Flow::crash`](crate::Flow::crash)
    Crash = "crash",
}

impl Action {
    /// Every action of the logged graph, in the order of the `step` of `lcg.qnt`.
    pub const LOGGED: &'static [Self] = &[
        Self::Create,
        Self::Take,
        Self::Process,
        Self::Hold,
        Self::Begin,
        Self::OpenStreams,
        Self::FinishLoad,
        Self::Restart,
        Self::FinishDrain,
        Self::Recover,
        Self::Tick,
        Self::Command,
        Self::Failure,
        Self::StartAgain,
        Self::Resize,
        Self::Store,
        Self::Accept,
        Self::Crash,
    ];

    /// L1, A14: in a logged graph the action goes onto the line of writes.
    /// What a component has read and not processed, its waiting, its failure
    /// and a load that is not finished do not.
    pub const fn is_logged(self) -> bool {
        match self {
            Self::Create
            | Self::Process
            | Self::Begin
            | Self::FinishLoad
            | Self::Restart
            | Self::FinishDrain
            | Self::Command
            | Self::StartAgain
            | Self::Resize => true,
            Self::Take
            | Self::Hold
            | Self::OpenStreams
            | Self::Recover
            | Self::Tick
            | Self::Failure
            | Self::RestartProcess
            | Self::Store
            | Self::Accept
            | Self::Crash => false,
        }
    }
}

/// Why an action cannot happen now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The component has failed.
    Failed,
    /// S3: the component lost its place to a push or a reduce, and waits for a person.
    InError,
    /// F1: the switch of the component is off.
    SwitchedOff,
    /// The component has not its starting data.
    NotStarted,
    /// B7: the component has lost its place, and must restart completely.
    LostItsPlace,
    /// S1: the component waits for a sender.
    WaitsForASender,
    /// The action is one of a component that has inputs, and this one is a source.
    IsASource,
    /// The action is one of a source, and this component has inputs.
    IsNotASource,
    /// The inside buffer holds as many records as the join reads ahead.
    InsideBufferFull,
    /// C5: the join has no record that it may take, takes one of another connection first, or waits for a sender that lags.
    NotNext,
    /// The component has no record that it may process.
    NothingToProcess,
    /// A12: the drain of the component is over, and [`Flow::finish_drain`](crate::Flow::finish_drain) comes next.
    DrainIsOver,
    /// The component has records that it must process first.
    WorkLeft,
    /// Every sender of the component is normal.
    NoSenderCeased,
    /// The component has started, or is loading.
    HasStarted,
    /// The component starts in another way.
    OtherStart,
    /// A7: a sender cannot give its state.
    SenderHasNoState,
    /// G10: a sender has no object, and the component does not load from its
    /// inputs, so it does not take its place yet. The caller asks again when the
    /// flow has followed a new object.
    /// [`GraphFlow::senders_without_an_object`](crate::GraphFlow::senders_without_an_object) names each such sender.
    SenderHasNoObject,
    /// The component is not loading.
    NotLoading,
    /// The component has its place on each input.
    HasItsPlace,
    /// The component does not drain.
    NotDraining,
    /// The component has not failed.
    HasNotFailed,
    /// A tick would change nothing: no record is younger than the window of a reader, and
    /// no component that is normal has worked for less than its window.
    TimeChangesNothing,
    /// The switch is there already, or cannot go there from where it is.
    SwitchIsThere,
    /// The component is not in error.
    NotInError,
    /// The buffer has this size.
    SameSize,
    /// L2: the store is as many steps behind as it may be. Where it may be no
    /// step behind, or the graph begins or comes back from a crash, the flow is
    /// in the middle of an action until the store has its write, and this is
    /// the answer to every action, also to one that is not stored
    /// ([`Flow::is_in_an_action`](crate::Flow::is_in_an_action)). The caller does
    /// the same in both cases: it waits for the store and asks again.
    LineIsFull,
    /// L3: the store does not have the record that a reaction would be given.
    RecordNotStored,
    /// A15: the store does not have every step of a sender that a reaction would take its position in.
    SenderNotStored,
    /// L6: the store does not have a record that the push or the reduce would drop.
    WouldDropUnstored,
    /// The store has every step.
    NothingToStore,
    /// The answer is not for the oldest write that is with the store now: that
    /// write was not given out, comes after another one that has no answer, was
    /// answered, or was given out before a crash.
    NotTheWriteThatIsOut,
    /// L3: the store has no change of the source that is not answered yet.
    NothingToAccept,
}

impl Reason {
    /// The action waits for the store: it can happen only after another
    /// [`Flow::store`](crate::Flow::store).
    pub const fn waits_for_the_store(self) -> bool {
        matches!(
            self,
            Self::LineIsFull
                | Self::RecordNotStored
                | Self::SenderNotStored
                | Self::WouldDropUnstored
        )
    }
}

/// The answer to a call that changed nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowError {
    /// The graph has no such component.
    UnknownComponent(ComponentId),
    /// The graph has no such OUT port.
    UnknownPort(PortId),
    /// The graph has no such connection.
    UnknownConnection(Connection),
    /// C6: one step has two records for one OUT port.
    TwoRecordsForOnePort(PortId),
    /// The component gave back the record of the ticket after the join took it:
    /// it was stopped, failed, lost its place or began to wait (A11, S1).
    StaleTicket(Ticket),
    /// The flow has not followed this component yet, and no step of the data
    /// or command comes before that. [`GraphFlow::changed`](crate::GraphFlow::changed) comes next.
    NotFollowed(ComponentId),
    /// G3: a command is for a component that is in the graph.
    NotInTheGraph(ComponentId),
    /// The states of the design have no such step of a component.
    ImpossibleReport {
        /// The component that the report was about.
        component: ComponentId,
        /// What cannot be.
        fault: ReportFault,
    },
    /// The action cannot happen now.
    Refused {
        /// The action that was called.
        action: Action,
        /// Why it cannot happen.
        reason: Reason,
    },
    /// The flow has taken as many actions as it can count.
    Exhausted,
    /// The store of a logged graph did not take a write
    /// ([`Flow::store_failed`](crate::Flow::store_failed)), or what it gave back
    /// is not the whole graph. The process has to end there: no action happens
    /// until [`Flow::crash`](crate::Flow::crash) goes on from what the store has.
    /// An action that could happen else is refused with this. One that could
    /// not says its own reason, as always.
    StoreFailed,
}

impl FlowError {
    /// The action waits for the store, and can happen after a
    /// [`Flow::store`](crate::Flow::store).
    pub const fn waits_for_the_store(&self) -> bool {
        matches!(self, Self::Refused { reason, .. } if reason.waits_for_the_store())
    }
}

impl fmt::Display for FlowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownComponent(at) => write!(f, "the graph has no {at:?}"),
            Self::UnknownPort(at) => write!(f, "the graph has no {at:?}"),
            Self::UnknownConnection(at) => write!(f, "the graph has no {at:?}"),
            Self::TwoRecordsForOnePort(at) => write!(f, "one step has two records for {at:?}"),
            Self::StaleTicket(ticket) => write!(f, "{ticket:?} is stale"),
            Self::NotFollowed(at) => write!(f, "the flow has not followed {at:?} yet"),
            Self::NotInTheGraph(at) => write!(f, "{at:?} is not in the graph"),
            Self::ImpossibleReport { component, fault } => {
                write!(f, "the report about {component:?} cannot be: {fault:?}")
            }
            Self::Refused { action, reason } => {
                write!(f, "`{}` cannot happen now: {reason:?}", action.model_name())
            }
            Self::Exhausted => write!(f, "the flow has taken as many actions as it can count"),
            Self::StoreFailed => write!(f, "the store of the graph failed"),
        }
    }
}

impl std::error::Error for FlowError {}
