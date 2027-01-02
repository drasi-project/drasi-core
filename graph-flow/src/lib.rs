// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The flow of change data between the components of one Computation Graph,
//! as the design models `lib/spec/mcg.qnt` and `lib/spec/lcg.qnt` define it.
//!
//! There is no clock, no task and no input or output here: the Graph Time is
//! a part of the state, and it moves on as the model says. Each action of the
//! model is one method of [`Flow`], so a run of the model replays on this code
//! (`tests/flow/replay.rs`).
//!
//! A [`Graph`] says what the graph is made of. A [`Flow`] is one graph and its
//! [`World`], the state that mirrors the model's world field for field. Only the
//! age of a record is not in the record: [`World::age`] gives it (C5). A
//! record is stored once, in the buffer of the OUT port that it was sent to,
//! and a reader holds a position there (C2). The payload of a record is any
//! type: the flow never looks at it.
//!
//! # The actions
//!
//! Every action also has the consequences that follow at once (the model's
//! `after`): a load that a sender can no longer serve is given up (A8), a
//! drain with nothing to finish is over (A12), a component whose senders are
//! all normal works again (S2), and the Graph Time at which a component ceased
//! processing is noted (S1, C8). These change `phase`, `readings`, `buffers`,
//! `switch`, `held`, `since` and `now`, and stand in the last row. A sender from
//! which nothing more comes counts nowhere as one that has ceased (S1, G5):
//! [`GraphFlow::leaves`] says which those are.
//!
//! | Model | Function | Inputs | What it changes | Rules |
//! |---|---|---|---|---|
//! | `create` | [`Flow::create`] | the source, the Source Time, what it sends | `steps`, `made`, `buffers`, and `readings`, `inside`, `waited`, `worked` of a reader that loses its place | C1, C2, C6, C8, S3, S9, F1, F3, A1 |
//! | `take` | [`Flow::take`] | the connection | `read`, `inside`, `waited` of the reader | C5, S1, F1, A2 |
//! | `process` | [`Flow::process`] | the component, what it sends | `done`, `inside`, `steps`, `passed`, `lates`, `buffers`, and as `create` for a reader that loses its place | C2, C5, C6, C8, S1, S3, S9, F1, A1, A2 |
//! | `hold` | [`Flow::hold`] | the component | `held`, `inside`, `read`, `waited`, `worked` | S1, S6, A12 |
//! | `begin` | [`Flow::begin`] | the component | `phase`, `readings` | B1, S3, A3, A9 |
//! | `openStreams` | [`Flow::open_streams`] | the component | `phase`, `readings` | B2, B3, B4, B5, S3, A3, A7, A10 |
//! | `finishLoad` | [`Flow::finish_load`] | the component | `phase`, `readings` | B2, B3, A8, A9 |
//! | `restart` | [`Flow::restart`] | the component | `phase`, `epoch`, `steps`, `passed`, `held`, `inside`, `waited`, `worked`, `readings`, and the buffers and the readers of its OUT ports | B6, B7, S3, A6 |
//! | `finishDrain` | [`Flow::finish_drain`] | the component | `switch`, `inside`, `read`, `waited`, `worked` | F2, A12 |
//! | `recover` | [`Flow::recover`] | the component | `failed` | S5, A11 |
//! | `tick` | [`Flow::tick`] | none | `ticks`, which is the age of every record, `worked` of every component that is normal, `waited` of every join that waits | C5 |
//! | `command` | [`Flow::command`] | the component, the command | `switch`, `drain_at`, `now`, `held`, `inside`, `read`, `waited`, `worked`, and `phase`, `readings` of a load that it cuts | F1, F2, S5, A8, A11, A12 |
//! | `failure` | [`Flow::failure`] | the component | `failed`, `held`, `inside`, `read`, `waited`, `worked`, and `phase`, `readings` of a load that it cuts | S5, S6, A8, A11 |
//! | `restartProcess` | [`Flow::restart_process`] | none | everything but `now`, `made`, `drain_at` and the switches | M1, A13 |
//! | `startAgain` | [`Flow::start_again`] | the component | `in_error` | S3, B6 |
//! | `resize` | [`Flow::resize`] | the OUT port, the size | `buffers`, and as `create` for a reader that loses its place | S8, S3 |
//! | `after` | none of its own | none | see above | S1, S2, S3, C8, A8, A12 |
//!
//! The questions change nothing: [`Flow::next_to_take`] and
//! [`Flow::next_record`] (C5), [`Flow::doing`] and [`Flow::readers`] (S4, S7),
//! [`Flow::would_lose`] (S9), and [`Flow::inputs_in_error`] (S3).
//!
//! [`Flow::take`] gives a [`Ticket`] and [`Flow::process`] takes it. The model
//! has no ticket. It is a guard for a component that evaluates a record while
//! other actions happen: a ticket whose record was given back is refused, and
//! no action that the model allows is.
//!
//! # The states of the components
//!
//! A [`GraphFlow`] owns a [`Flow`] and follows the states of the components,
//! as `lib/spec/graph_flow.qnt` says, and a switch to another object, as
//! `lib/spec/unit_flow.qnt` says. The graph reports, and gets back what it must
//! do as a [`Due`]. The last column has the rules of the two together.
//!
//! | In `graph_flow.qnt` | Here | Inputs | What it changes | Rules |
//! |---|---|---|---|---|
//! | `follow` | [`GraphFlow::changed`] | the component, a [`Report`] | the [`Joint`] of the component, and as `command` | G1, G2, G4, G5, G6, G9, UF1, UF2, UF4, UF5 |
//! | `flowEvent` | in [`GraphFlow::changed`] | the state, the switch | as `command` of the flow | G1, G3, G4, UF1 |
//! | `objectEvent` | in [`GraphFlow::changed`] | the object | nothing by itself | G5, G6, UF2, UF3, UF4 |
//! | `errorEvent` | in [`GraphFlow::changed`] | none | `failed_for_its_error`, and as `startAgain` at the end of an error | G9, UF5 |
//! | `released` | in [`GraphFlow::changed`] | the component | `readings`, `inside`, `waited`, `worked`, and `buffers` of its senders | G5, G9 |
//! | `begunAgain` | in [`GraphFlow::changed`] | the component | as `restart` | G6, UF2 |
//! | `hasLeft` | [`GraphFlow::leaves`], and [`GraphFlow::stays`] takes it back | the component | `removed`, and as `withWhatLeaves` | G5 |
//! | `withWhatLeaves` | in each call after which another component leaves for good | none | `leaves`, and as `after` | G5 |
//! | `failsForItsError` | [`Due::FailForItsError`] | none | the state, which the graph changes | G9, UF5 |
//! | `stopReturnsAfterTheDrain` | [`GraphFlow::stop_may_return`], [`Due::StopMayReturn`] | the component | nothing | G4, UF1 |
//! | `command` | [`GraphFlow::command`] | the component, the command | `on`, `fresh`, and as `command` of the flow | G3 |
//! | `behind` | [`GraphFlow::behind`] | none | nothing | G9 |
//! | `withoutAnObject` | [`GraphFlow::senders_without_an_object`] | the component | nothing | G7, G10 |
//! | `waitsForAnObject` | [`GraphFlow::senders_without_an_object`] names a sender | the component | nothing | G10, UF1, UF3 |
//! | `begin` | [`GraphFlow::begin`] | the component | as the flow's | G10, UF1 |
//! | `finishLoad` | [`GraphFlow::finish_load`] | the component | as the flow's | G10 |
//! | `dataStep` | [`GraphFlow::create`], [`GraphFlow::take`], [`GraphFlow::process`], [`GraphFlow::hold`], [`GraphFlow::open_streams`], [`GraphFlow::restart`], [`GraphFlow::finish_drain`], [`GraphFlow::tick`], [`GraphFlow::begin`], [`GraphFlow::finish_load`] | as the flow's | as the flow's | G1, G7, G10 |
//!
//! [`GraphFlow::changed`] takes the steps `follow` of one component together:
//! a component that is Running again and in error is one call, and two steps of
//! the model.
//!
//! In the models the components and the connections are fixed, and a component
//! can be not in the graph. So [`GraphFlow::add_component`] and
//! [`GraphFlow::remove_component`] are for a component without an object, and
//! [`GraphFlow::add_connection`] and [`GraphFlow::remove_connection`] for a
//! reader without one: the models say that nothing of it is in the flow then.
//! In a logged graph the data outlives the object (LG2), so there the data has to be gone too.
//! [`GraphFlow::change_component`] gives a component other ports, settings and inputs between two
//! of its objects, and its readers can run: it is what those four do together for readers without
//! an object. In a logged graph the component is erased first, as for a removal (LG3).
//! [`GraphFlow::resize`] is `resize` of `mcg.qnt` for a component that data
//! flows through (S8). No model joins it with the states. What else no model
//! joins with them is not here: a push that makes its buffer larger by itself
//! (S9) and a restart of the process (M1). After a restart of the
//! process the graph makes a new [`GraphFlow`], and [`Joint::on`] of the old
//! one is what each switch must be then (A13).
//!
//! # The logged graph
//!
//! A [`Flow`] is of a memory graph ([`Flow::new`]) or of a logged graph
//! ([`Flow::logged`]). Its second type says which: [`Memory`], or [`Logged`],
//! which has the line of writes. Each action is one function
//! for both. Before it changes something it asks the [`Log`] whether it may
//! happen now, and at its end it gives the log what changed of the state that
//! is stored (L1, A14). A memory graph has nothing to ask and nothing to give.
//!
//! A [`Write`] is one step on the line: what is new of each component, buffer
//! and position. Together the writes make a [`Stored`], the model's `disk`. A
//! record goes to the store with a clone of its payload, because it can leave
//! its buffer before the store has it. So give a logged graph a payload that is
//! cheap to clone, such as an `Arc`.
//!
//! The store is not here. The caller takes the writes of the line in their order
//! ([`Flow::next_write`]), stores them where and as long as it likes, and answers
//! for each in the same order: [`Flow::store`] or [`Flow::store_failed`]. It can
//! take the next one before it has answered, so one sync of a disk can be for
//! several. The caller adds a part of its own to a write with
//! [`Flow::with_part`], and finds it there and in [`Stored::parts`]: the flow
//! never looks into it. What it has to store when no action comes gets a write
//! with [`GraphFlow::writes_no_change`]. No model has that write, because the
//! state that is stored is the same after it.
//!
//! When the store may be no step behind ([`Logging::ahead`] is zero), the model
//! stores a step in the action itself (`logged` of `lcg.qnt`). Here that one
//! action has two halves, the call and the answer of the store.
//! [`Flow::is_in_an_action`] is true between them, and every other action is
//! refused, also one that is not stored. So no action sees the middle, and the
//! action of the model happens at the answer. The same holds for `init` and
//! `crash` of every logged graph, which change `disk` too. When the store has
//! failed, or the process ends in the middle, the step is gone after the crash (L4).
//!
//! | In `lcg.qnt` | Function | On the line | What the logged graph adds | Rules |
//! |---|---|---|---|---|
//! | `create` | [`Flow::create`] | yes | waits when it would drop a record that is not stored ([`Flow::push_waits`]) | L1, L2, L6 |
//! | `take` | [`Flow::take`] | no | a reaction takes only a record that is stored | L3, A14 |
//! | `process` | [`Flow::process`] | yes | as `create` | L1, L2, L6 |
//! | `hold` | [`Flow::hold`] | no | nothing | A14 |
//! | `begin` | [`Flow::begin`] | yes | a reaction waits until every step of its senders is stored | L2, A14, A15 |
//! | `openStreams` | [`Flow::open_streams`] | no | as `begin`, where the starting data comes from the inputs | A14, A15 |
//! | `finishLoad` | [`Flow::finish_load`] | yes | as `begin`, where the starting data comes from a provider | L2, A14, A15 |
//! | `restart` | [`Flow::restart`] | yes | nothing | L2, A14 |
//! | `finishDrain` | [`Flow::finish_drain`] | yes | nothing | L2, A14 |
//! | `recover` | [`Flow::recover`] | no | nothing | A14 |
//! | `tick` | [`Flow::tick`] | no | nothing | A14 |
//! | `command` | [`Flow::command`] | yes | nothing | L2, A14 |
//! | `failure` | [`Flow::failure`] | no | nothing | A14 |
//! | `startAgain` | [`Flow::start_again`] | yes | nothing | L2, A14 |
//! | `resize` | [`Flow::resize`] | yes | waits when it would drop a record that is not stored | L2, L6, A14 |
//! | `store` | [`Flow::store`] | takes one off | the store has the oldest step of the line, which [`Flow::next_write`] gave out | L1 |
//! | `accept` | [`Flow::accept`] | no | a source answers "accepted" for its oldest stored change | L3 |
//! | `crash` | [`Flow::crash`] | empties it | everything is as the store has it | L4, A14, A16 |
//!
//! An action that waits for the store is refused, and
//! [`FlowError::waits_for_the_store`] is true: call it again after a
//! [`Flow::store`]. When the store fails, no action happens until
//! [`Flow::crash`] ([`FlowError::StoreFailed`]). No model has a store that
//! fails. In a new process [`Flow::logged`] is the `crash` of the flow that
//! wrote the store. L5 is about a call that hands over an object, which never comes here.
//!
//! # The states of the components of a logged graph
//!
//! A [`GraphFlow`] of a logged graph ([`GraphFlow::logged`]) follows the states
//! as `lib/spec/graph_flow_logged.qnt` says. The table has what differs from a
//! memory graph.
//!
//! | In `graph_flow_logged.qnt` | Here | Inputs | What differs | Rules |
//! |---|---|---|---|---|
//! | `follow` | [`GraphFlow::follow`], [`GraphFlow::changed`] | the component, a [`Report`] | it goes onto the line of writes, and can wait for the store | LG1 |
//! | `objectEvent` | in [`GraphFlow::follow`] | the object | a new object goes on, and only a removal erases | LG2, LG3 |
//! | `keeps` | [`GraphFlow::born`] | the component | nothing | LG2, LG3, LG4 |
//! | `errorEvent` | in [`GraphFlow::follow`] | none | the end of the error goes onto the line of writes | LG6 |
//! | `withoutAnObject` | [`GraphFlow::senders_without_an_object`] | the component | after a crash no component has an object, and one that has its place in the store waits for none | LG4 |
//! | `diskStep` | [`GraphFlow::store`], [`GraphFlow::accept`] | the source, for `accept` | they go on also while the flow has not followed the states | LG1 |
//! | `crash` | [`GraphFlow::crash`], and [`GraphFlow::logged`] in a new process | the components that the definition has | no component has an object, and the definition stays | LG4, LG5, LG6 |
//!
//! No model has these for a logged graph, so they are not here: an object that
//! takes the place of another in one step
//! ([`ReportFault::ExchangedInALoggedGraph`]), and other inputs for a component
//! that has run ([`GraphError::ReaderKeepsItsData`]).
//!
//! The definition is not on the line of writes (LG5). So the changes of
//! the graph are no step on it, and they wait only for the end of an action. In
//! the models every component has its place from the beginning. Here the store
//! has nothing of a component before its first stored step, which means the
//! same. What the definition drops leaves the store with the next write
//! ([`Write::removed_components`], [`Write::removed_readings`]), and the
//! epoch of a component stays there for the next one with its id
//! ([`Stored::epochs`], C9). The change that erases is the report that the
//! component is not in the graph (LG3), and it comes first.

#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
#![warn(unreachable_pub)]

mod action;
mod flow;
mod graph;
mod graph_flow;
mod log;
mod stored;
mod world;

pub use action::{Action, FlowError, Reason};
pub use flow::{Command, Doing, Flow, NextRecord, Output, ReaderStatus, Ticket};
pub use graph::{ComponentDefinition, ComponentId, Connection, Graph, GraphError, PortId, Start};
pub use graph_flow::{
    Change, Due, Followed, GraphFlow, Joint, Lifecycle, LoggedGraphError, Object, Report,
    ReportFault,
};
pub use log::{Log, Logged, Logging, Memory};
pub use stored::{BufferWrite, Part, Stored, StoredComponent, StoredReading, Write};
pub use world::{
    Arrivals, Buffer, ComponentState, Entry, Phase, Place, Reading, Record, Switch, World,
};
