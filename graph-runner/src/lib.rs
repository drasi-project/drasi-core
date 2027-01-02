// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Runs the work of the components of one Computation Graph.
//!
//! The flow core (`drasi-graph-flow`) says what may happen to the data and
//! has no clock, task or I/O. This crate has them: it calls a source's `run`
//! and a step of a continuous model or a reaction, and it is the graph's side
//! of the component contract (`drasi_contracts::contract`). The controller of
//! DrasiLib decides the states and calls the hooks; it reaches the data only
//! through a [`Runner`].
//!
//! # Who has the object
//!
//! A hook takes `&mut self` and work takes `&self`, so the two must never
//! overlap. The object moves: [`Runner::runs`] takes it by value, one task owns it
//! while the component runs, and [`Event::WorkEnded`] gives it back by value when every
//! future of its work is dropped. So the controller has no object to call a hook on
//! while work can run, and the runner has none to work with while a hook can run.
//!
//! [`Runner::built`] ties the object to its number: a [`BuiltObject`]. The controller
//! calls the hooks through it ([`BuiltObject::hooks`]), and only it can run. An object
//! that a panic damaged comes back without that ([`Returned::Damaged`]), so it never
//! runs again.
//!
//! # What the controller must do
//!
//! The controller calls the hooks of the objects and tells the runner what has
//! changed. No call of the runner waits, but for [`Runner::close`], [`Runner::idle`] and
//! [`Runner::with_room`]: in a logged graph a call can have to wait for the store, and the last
//! of these does that for each of them. A refused call has changed nothing, gives back what it took, and returns an error with a name, so the
//! controller never has to undo one.
//!
//! **Add** a component:
//!
//! 1. [`Runner::add`] with the [`ComponentPlan`], a bootstrap provider before the
//!    component that names it. [`Runner::connect`] for each input whose sender is there.
//! 2. [`Runner::graph_side`], `drasi_contracts::contract::graph_side::build` with it, and
//!    the object from its type. It gets an identity only when the ports ask for one
//!    (`Need::Identity`): the runner has no part in that.
//! 3. [`Runner::built`] with `false`. Keep the [`BuiltObject`].
//!
//! **A bootstrap provider that is not in the graph yet**: add its reader with
//! [`Start::FromMissingProvider`], connect it and build it, and do not start it (T2). When
//! the provider comes: [`Runner::add`] for it, [`Runner::replan`] for the reader with
//! [`Start::FromProvider`], and start the reader. The object stays, and so do the readers of
//! the reader, also when they run. When the provider goes before the reader has run:
//! [`Runner::replan`] with [`Start::FromMissingProvider`], and [`Runner::remove`].
//!
//! **A bootstrap provider that goes after its reader has run** (P5): stop the reader,
//! [`Runner::names_provider`] with none, and [`Runner::remove`]. When the provider comes
//! back: [`Runner::add`] for it, [`Runner::names_provider`] with it, and start the reader. It
//! has the same object and goes on from where it was (G6).
//!
//! **A sender that was removed and is added again** (P5): its reader was stopped, and its
//! object is there. [`Runner::add`] for the new sender, [`Runner::sender_is_back`] for each
//! input that it feeds, [`Runner::remove`] for the old one, and start the reader. It has the
//! same object and restarts completely (B6), and so do its readers (B7).
//!
//! **Start** it: the hook `start`, and [`Runner::runs`] with who asks. When `runs` is
//! refused, [`NotStarted`] has the object, and the hook `stop` ends what `start` began.
//!
//! **A failure**: [`Event::Failed`], then [`Event::WorkEnded`]. Both come by themselves,
//! and the readers take nothing that was sent after the failure. The hook `stop` with
//! `StopMode::Abort`, and [`Runner::rests`]. When [`Failure::is_retryable`] says yes: start
//! it with [`StartedBy::Graph`].
//!
//! **A start by a person**: start it with [`StartedBy::Person`]. Only this ends the error
//! of a component that lost its place (G9); for the graph `runs` is refused with
//! [`RunnerError::InError`]. The start of a person can be answered with [`Event::Failed`]
//! too: the component lost its place while it was stopped, paused or in a drain, and the
//! user sees that before anything is loaded again. The next start of a person ends the
//! error. This is so after a drain that failed with [`Failure::LostItsPlace`] as well.
//!
//! **Another object** for a component (G6, UF2): build it, ask the old one what the
//! change loses, [`Runner::pauses`], [`Event::WorkEnded`], the hook `pause`,
//! [`Runner::built`] with the new object and whether it keeps the data, `start` of the new
//! object, [`Runner::runs`] with [`StartedBy::Graph`], and `dispose` of the old one. To go
//! back (UF3) keep the old one: it is one more [`Runner::built`], with the same answer.
//! When the same object goes on, there is no `built`: `resume` and [`Runner::runs`].
//!
//! **Another object with another plan or other inputs** (G6, UF2): the new object is built while
//! the old one works, and it begins again.
//!
//! 1. [`Runner::prepares`] with the new [`ComponentPlan`] and all inputs that the component
//!    has from then on.
//! 2. `build` with [`Prepared::graph_side`], and the object from its type. When this fails, drop
//!    the [`Prepared`]: the old object goes on.
//! 3. [`Runner::pauses`] or [`Runner::stops`] for the old object, as above. P7: also stop each
//!    reader of an OUT port that goes, up to [`Runner::rests`].
//! 4. [`Runner::built_with`]. Keep [`Exchanged::object`], and the old plan and inputs for as
//!    long as you can still go back.
//! 5. `start` and [`Runner::runs`] of the new object, and `dispose` of the old one.
//!
//! To go back, `prepares` with [`Exchanged::old_plan`] and [`Exchanged::old_inputs`], and
//! `built_with` with the old object. It begins again too.
//!
//! In a logged graph the exchange erases what the log has of the component, and of each reader
//! that loses its connection (LG3): the data would outlive the object there (LG2). A component
//! without an object gets its plan with [`Runner::prepares`] and [`Runner::gets_its_place`], and
//! then its object as a component that was added now. [`Runner::has_something_of`] says whether
//! there is anything to lose.
//!
//! **An object that is built before the runner can have its plan** (UF3): its component is not
//! added yet, or the plan names what is not there. The controller gives its `Build` a side of its
//! own, and `index()` of that is [`LaterIndex::handle`]. Each call of this index is refused until
//! [`Runner::gives_index`], which comes when [`Runner::built`] or [`Runner::built_with`] has
//! taken the object, and before its `start`. So the object reaches no index while another one
//! works with it.
//!
//! **A damaged object** ([`Returned::Damaged`], with or without an [`Event::Failed`]):
//! drop it, and [`Runner::built`] with a new one. It can keep the data, because the graph
//! has only whole steps. After [`RunnerError::Torn`] it cannot: `built` with `false`.
//!
//! **Stop all with a drain**, in the order of the data: a bootstrap provider before its
//! readers, `orders`, then `big-orders`, then `email`. For each: [`Runner::stops`] with
//! `StopMode::Drain`, [`Event::WorkEnded`], the hook `stop`, [`Runner::rests`], and only then
//! the next one. In another order a reader leaves the last records of its sender in the
//! buffer. When no [`Event::Failed`] came, each record was done. A component that still
//! loads its starting data gives up the load, and loads again at its next start. A drain
//! has no limit of time: a second [`Runner::stops`] with `StopMode::Abort` ends it.
//!
//! **A shutdown that keeps the data**: stop all with a drain, and then
//! [`Runner::close`]. When it returns, nothing is written to a store any more. Do **not**
//! call [`Runner::leaves`]: that is a removal, and it erases the state. The way back is
//! [`Runner::logged`] over the same log: build each component, [`Runner::built`] with `true`,
//! and start it. After a crash it is the same. A memory graph keeps nothing: in a new runner
//! [`Runner::built`] refuses `true`, and each component begins again.
//!
//! **A removal**: [`Runner::begins_to_leave`] for each component of the change that goes, then
//! stop it, `dispose` with `Data::Erase`, and [`Runner::leaves`]. **The state
//! is erased.** Its readers keep what it had sent (G5), and none waits for it (S1). When it is to
//! stay after all: [`Runner::stays`]. [`Runner::remove`] forgets it when
//! nothing reads it. Until then the way back is a new object: [`Runner::built`] with
//! `false`, and start it. It has the plan that `add` or `replan` gave it, and the switch as the user left
//! it. For another plan: [`Runner::gets_its_place`] in a logged graph. In a memory graph the readers
//! are disconnected first, then `remove` and `add`.
//!
//! [`Event::WorkEnded`] comes once for each `runs` that was not refused, and says what
//! ended the work ([`EndedBy`]), so the controller need not remember what it asked for.
//! A hook is called only when the object is back.
//!
//! ## At any time
//!
//! - [`Runner::command`] when the user sets the switch.
//! - [`Runner::renamed`] when a component gets another name. It keeps its id.
//! - [`Runner::is_failed`] when a component is Failed without a failure of its work, as after a
//!   failed `start`, and when it is Failed no more (S7).
//! - [`Runner::settings_changed`] when only `live` settings changed and the runner has
//!   the object. The answer is [`Event::SettingsChanged`]. When the controller has the
//!   object, it calls `settings_changed` of the object itself.
//! - Read the events until the runner is closed or dropped. Without a receiver no object could
//!   come back, so `runs`, `stops` and `pauses` are refused then.
//! - [`Event::RunReturned`], [`Event::Ready`], [`Event::IsSlow`] and
//!   [`Event::LostItsPlace`] are information only. No call depends on them.
//!
//! ## A graph that changes while data flows
//!
//! | The change | What the controller does |
//! |---|---|
//! | another object for a component (G6, UF2) | See "Another object" above. [`Runner::built`] while the old object is there **is** the exchange. [`Runner::object_gone`] is not called: the old object is only disposed |
//! | another object that cannot be built beside the old one (G6) | stop it, `dispose` with `Data::Keep`, [`Runner::object_gone_data_stays`], build the new one, [`Runner::built`] with `true` and start it. A reader without its place waits for the new object (G10) |
//! | an object that is built and not in use yet (UF3) | nothing: until [`Runner::built`] says so, it takes no part in the flow |
//! | other `live` settings (UF4) | [`Runner::settings_changed`] |
//! | another way to start, other sizes, another window, other transforms or other stores, and the component has an object | See "Another object with another plan" above: [`Runner::prepares`] and [`Runner::built_with`]. It begins again, and its readers restart by themselves, also when they run |
//! | the same, and the component has no object and has never run | [`Runner::replan`], and build it. A reader of it that has run is first treated as one whose connection goes (K2) |
//! | another plan, other ports or other inputs, and the component of a logged graph has no object | [`Runner::prepares`] and [`Runner::gets_its_place`], and build it. What the log has of it is erased (LG3). Its readers are treated as in an exchange |
//! | a new reader | add it and start it. Its senders go on |
//! | a connection comes or goes, and the object of the reader has never run | [`Runner::connect`] or [`Runner::disconnect`]. The object stays |
//! | a connection comes or goes, and the reader has an object (K2) | [`Runner::prepares`] and [`Runner::built_with`] for the reader, with its new inputs. It begins again |
//! | a sender goes and comes back, and the reader has run (P5) | [`Runner::sender_is_back`]. The object stays, and the reader begins again. In a logged graph it is erased in the log, and an error that it had stays there until a start request (G9) |
//! | a bootstrap provider goes and comes back, and its reader has run (P5) | [`Runner::names_provider`]. The object and the data stay |
//! | settings that change the ports of a component: a new port, or one that goes | [`Runner::prepares`] and [`Runner::built_with`]. It begins again, and so do its readers. A port that stays is one with the same name, and its readers stay connected. A reader of an OUT port that goes must be at rest when it has run (P7): it loses that connection and keeps its object, and in a logged graph its data is erased. Without an object: [`Runner::gets_its_place`] in a logged graph, and in a memory graph `remove` and `add` of the component, so its readers are disconnected first. No model has a port that comes or goes on a component that stays |
//!
//! A component in error stays in error with a new object that keeps the data (UF5):
//! the next [`Runner::runs`] is answered with [`Event::Failed`], and the one of a
//! person after it ends the error. With an object that begins again the error is gone
//! at once. In a logged graph the error stays also when the object goes and the data does not
//! ([`Runner::object_gone`], or the end of the process): it is a part of the data (LG6).
//!
//! When an object begins again, the readers of its component begin again by
//! themselves (B7); the controller does nothing for them.
//!
//! ## Each call, its refusals and its events
//!
//! Each call is refused for a component that is not there
//! ([`RunnerError::UnknownComponent`]), after a fault of the runner
//! ([`RunnerError::Poisoned`]; every object comes back then) and after
//! [`Runner::close`] ([`RunnerError::Closed`]). In a logged graph it is refused after its store
//! has failed ([`RunnerError::StoreFailed`]), and a call that changes something also while the
//! store is too far behind ([`RunnerError::WaitsForTheStore`]). [`RunnerError::Flow`] and
//! [`RunnerError::Graph`] are no mistake of a controller: they are a fault of the runner.
//!
//! For a component without a plan ("A component without a plan" below) each call that needs the
//! plan is refused with [`RunnerError::HasNoPlan`]: `replan`, `graph_side`, `built`, `prepares`,
//! `built_with`, `runs`, `settings_changed`, and `connect` for an input of it. The others answer
//! as for a component at rest without an object, `command` too: a switch needs no plan (G3).
//!
//! | Call | Refused for | The event that follows |
//! |---|---|---|
//! | [`Runner::logged`] | what `add` and `connect` refuse; a component with a plan and without one ([`RunnerError::WithAndWithoutAPlan`]); a log that cannot be read, or that lacks something of the graph ([`RunnerError::LogNotRead`]). A refusal has written nothing | none for what the log has: a place that was lost was told when it happened |
//! | [`Runner::add`] | an id that is there; a size for a port that is not there; a need of the ports for which the plan has no index store or no archive ([`RunnerError::Lacks`]); a transform that a port cannot have ([`RunnerError::RefusedTransform`]); a bootstrap provider that is not there. In a logged graph: a store in the plan ([`RunnerError::HasItsOwnStore`]) | |
//! | [`Runner::gets_its_plan`] | a component that has a plan ([`RunnerError::HasAPlan`]); what `add` refuses in a plan; another way to start or another window than the graph began with ([`RunnerError::OtherDefinition`]); a plan without a port that a connection has. With other OUT ports, other ports for notices or another role: a reader that has run and is not at rest ([`RunnerError::ReaderHasRun`]) | |
//! | [`Runner::inputs_not_connected`] | | |
//! | [`Runner::replan`] | a component that has run ([`RunnerError::HasRun`]) or has left the graph; another role ([`RunnerError::OtherRole`]); other ports ([`RunnerError::OtherPorts`]); what `add` refuses in a plan. For another kind of start, size or window: an object ([`RunnerError::HasAnObject`]), and a reader that has run ([`RunnerError::ReaderHasRun`]). For another index store: an object. In a logged graph what the log has of the component is erased first (LG3) | |
//! | [`Runner::renamed`] | | |
//! | [`Runner::connect`] | a port that is not there; an IN port that has a sender; a second connection of one OUT port to one reader ([`RunnerError::ConnectedTwice`]); a cycle ([`RunnerError::Cycle`]); a reader that has run and has its object or, in a logged graph, its data ([`RunnerError::ReaderHasRun`]) | |
//! | [`Runner::disconnect`] | a connection that is not there ([`RunnerError::NotConnected`]); a reader that has run, as for `connect` | |
//! | [`Runner::sender_is_back`] | an input that is not there; another IN port ([`RunnerError::OtherInput`]); a sender that has not left ([`RunnerError::SenderIsThere`]); a reader that works, or without `rests` after a stop; what `connect` refuses for ports, repeats and cycles; a state store that cannot be emptied. A refusal has changed nothing | |
//! | [`Runner::names_provider`] | a component that works; one that starts from its inputs or empty ([`RunnerError::StartsWithoutProvider`]); a provider that is not there, or whose removal waits for the store | |
//! | [`Runner::graph_side`] | | |
//! | [`Runner::built`] | an object of another role than its plan says ([`RunnerError::OtherRole`]); work that has not ended; inputs that the ports do not allow; `true` without an object, and without data that waits for one, in a memory graph ([`RunnerError::NoDataToKeep`]; in a logged one the component goes on from the data of the graph, and begins when there is none), or `true` for a state that is not known ([`RunnerError::Torn`]); with `false`, a state store that cannot be emptied | |
//! | [`Runner::has_something_of`] | | |
//! | [`Runner::prepares`] | in a memory graph, a component without an object ([`RunnerError::NotBuilt`]); another role; what `add` refuses in a plan; for each input what `connect` refuses, but not that its reader has run; an input of another component ([`RunnerError::NotItsInput`]); inputs that the ports do not allow. It changes nothing | |
//! | [`Runner::record_of`], [`Runner::has_record`] | | |
//! | [`Runner::gives_index`] | | |
//! | [`Runner::built_with`] | what `prepares` refuses, because the graph can have changed since; a component without an object; work that has not ended; an object of another role; a component that was removed and added again since ([`RunnerError::PreparedForAnother`]); a reader of an OUT port that goes, when it has run and is not at rest ([`RunnerError::ReaderHasRun`]); a state store that cannot be emptied. A refusal has changed nothing | |
//! | [`Runner::gets_its_place`] | a memory graph ([`RunnerError::InAMemoryGraph`]); a component with an object ([`RunnerError::HasAnObject`]); what `built_with` refuses for the plan, the inputs and the readers. A refusal has changed nothing | |
//! | [`Runner::runs`] | work that has not ended; an object that is gone, also when its data waits ([`RunnerError::NotBuilt`]), or that another one has replaced ([`RunnerError::NotItsObject`]); no `rests` after a stop ([`RunnerError::NotAtRest`]); [`RunnerError::Torn`]; a plan that names no bootstrap provider yet ([`RunnerError::WaitsForProvider`]); [`StartedBy::Graph`] for a component in error; inputs that the ports do not allow; no receiver of the events | [`Event::WorkEnded`], once. Before it: [`Event::RunReturned`] for each `run`, [`Event::Ready`] each time that the component takes its place on its inputs, [`Event::Failed`] at most once |
//! | [`Runner::stops`] | a component without work, but not after a failure; no receiver of the events | [`Event::WorkEnded`]. [`Event::Failed`] can come before it, also for a place that is lost in the drain |
//! | [`Runner::pauses`] | a component without work, one that has failed, one that is stopping; no receiver of the events | [`Event::WorkEnded`]. [`Event::Failed`] can come before it, when the component lost its place or failed during a commit |
//! | [`Runner::rests`] | work that has not ended | |
//! | [`Runner::object_gone`] | work that has not ended; an object that is not the one of the component. In a memory graph the data goes with the object (G5). A logged graph keeps it, and an error with it, for the next object (LG2, LG6) | |
//! | [`Runner::object_gone_data_stays`] | what `object_gone` refuses, and an object for which this was said already ([`RunnerError::NotItsObject`]). In a memory graph the data waits for the next object, and an error with it (G6, UF5); [`Runner::object_gone`] then gives both up. In a logged graph it is `object_gone` | |
//! | [`Runner::leaves`] | work that has not ended; a state store that cannot be emptied | |
//! | [`Runner::remove`] | a component with an object or with a reader; a bootstrap provider that a component names; in a logged graph, a component with a plan and its data, which [`Runner::leaves`] erases | |
//! | [`Runner::command`] | a switch that is there already ([`RunnerError::SwitchIsThere`]), which the controller takes as done, but not a stop in a drain (F2); a component that has left the graph | |
//! | [`Runner::settings_changed`] | a component without work | [`Event::SettingsChanged`], once for each call and before [`Event::WorkEnded`] |
//! | [`Runner::close`] | | none: no object comes back any more |
//!
//! With [`SettingsAnswer::WorkEnded`] the object can have a part of the settings, so
//! the controller gives them again or builds a new object.
//!
//! # A logged graph
//!
//! [`Runner::logged`] makes the runner of a logged graph (M1), from its log and its whole
//! definition. It is the one choice, and everything else on this page is the same:
//!
//! ```ignore
//! let log = LogOptions { log: store.open_log("shop").await?, steps_behind: 2 };
//! let graph = WholeGraph { components, without_a_plan, inputs };
//! let (runner, events) = Runner::logged(Handle::current(), options, log, graph).await?;
//! // Each component is there, with its data. It gets an object, and goes on.
//! let orders = runner.with_room(orders, |runner, it| runner.built(&id, it, true, None)).await?;
//! runner.with_room((), |runner, ()| runner.stops(&big_orders, StopMode::Drain)).await?;
//! ```
//!
//! - Every step, command and start is one write, and one task gives the writes to the log in
//!   the order in which they happened (L1). It holds no lock while it does.
//! - The write of a step has all of it (C6): what the step changed in the indexes, its position
//!   and what it sent, what it changed in the state, and the notices that it asked for or took
//!   back. So has the write of a push, with the state of its source, and that of a notice that
//!   is sent, with the end of its place in the list. After a crash the log has the whole step
//!   or nothing of it.
//! - The graph decides first. A step that has to wait for the store has changed nothing, and its
//!   session stays open. From the moment at which the graph has the step, nothing cuts its
//!   write, and no abort or failure takes it back.
//! - A step reads every step before it, also one that the store does not have: the state from
//!   memory, and the indexes because the next session of a component begins only when the log
//!   has applied the last one. Other components do not wait for that.
//! - A component that begins again, or leaves, is erased in the write of that moment.
//! - A load is one transaction (B2, B3). Its steps are no writes and wait for no write: they work
//!   in one session of the indexes, and what they changed in the state and the notices is in
//!   memory. The end of the load is one write with all of it, with the position in the log of
//!   each sender that the data has (B4). So a load that is given up leaves nothing in the log,
//!   and after a crash before its end the component loads again (A16). The cost: until its end
//!   the runner has what the load wrote twice in memory, and that one write is as large as
//!   the load.
//! - The store has a write when `GraphLog::stored_through` says so, not when `GraphLog::write`
//!   returns. Until then the graph counts it as not stored.
//! - While the store syncs, the next writes are applied, and the next sync is for all of them. So
//!   the steps of a busy graph share their syncs, and a step that comes alone has one of its own.
//! - The graph is at most [`LogOptions::steps_behind`] steps ahead of the store (L2). With 0
//!   nothing else happens until a step is stored. The push of a source, the end of a step and
//!   of a load, a drain and a change of the size of a buffer wait by themselves. A call of the
//!   controller is refused with [`RunnerError::WaitsForTheStore`], and [`Runner::with_room`]
//!   makes it again. No wait is a failure, and [`Runner::line`] says who waits.
//! - Who waits for that gets its turn in the order in which it came, and a component waits once: a
//!   source that pushes a hundred records side by side, or one after the other without a pause,
//!   keeps none of its readers from the store. Who does not come to his turn is passed over after a
//!   moment, so code that blocks its thread holds up its own component only.
//! - **What comes in** (L3): the push of a source returns when the store has it, also a push of
//!   nothing with a value. A refusal comes at once. When the graph has the push, only the store
//!   says how it ends, also when the component has stopped or left since: `Ok`, or
//!   `PushError::Store` when the store failed. A push that is dropped while it waits can be in
//!   the graph.
//! - **What goes out** (L3): a reaction gets a record or a notice only when the store has it, and
//!   a drain waits for that too. A continuous model gets it at once. So the runner must know
//!   which component is a reaction, and [`ComponentPlan::role`] says it.
//! - A reaction gets its place when the store has every step of its senders (A15). One that
//!   starts empty or loads from its inputs waits before it begins, and one that loads from a
//!   bootstrap provider only at the end, with its data. As long as nothing else holds it back, its senders put nothing new on the line, so
//!   it begins after the writes that were there, also behind a source that never pauses.
//! - A push, a step or a smaller buffer that would drop a record that the store does not have
//!   waits for the store (L6). It is no wait for a reader (S3).
//! - A call that was taken is done to its end before anything else happens, also when it needs
//!   more than one write. Only a reaction that waits for its place can begin in between.
//!   [`Runner::renamed`] and [`Runner::names_provider`] never wait: they change the plan that
//!   such a call still has to bring. [`Runner::prepares`] waits only for the rest of such a call.
//! - When the store fails, the graph ends: every call gets [`RunnerError::StoreFailed`], every
//!   object comes back with [`EndedBy::StoreFailed`], and no component fails for it.
//!   [`Runner::store_has_failed`] waits for that.
//!
//! The state, the indexes and the archive of a component come from the log. So a plan that names
//! a store for them is refused ([`RunnerError::HasItsOwnStore`]).
//!
//! ## A new process goes on
//!
//! [`Runner::logged`] says what the graph has then. This is what follows for the controller:
//!
//! - The definition is not in the log (LG5). Whoever keeps it gives it whole, with each switch
//!   as the user set it last. What it lacks is erased.
//! - Nothing in the flow says that the data of a component was to be erased, so whoever keeps the
//!   definition keeps a record with the data ([`Runner::built`]) and compares it with the definition
//!   before an object gets the data ([`Runner::record_of`]). An erase that the log does not have yet
//!   is then made by the next process.
//! - A component gets its first object with [`Runner::built`], with `true` when its data is that of
//!   the definition of now. With `false` it begins again, and so do its readers.
//! - A reader that has its place in the log keeps it and misses nothing. One that has none
//!   waits until each of its senders has an object (G10).
//! - A push that the log did not have was not answered (L3). Its source has the state of before,
//!   makes the push again, and the record gets the id that it had (A16).
//! - A load that was cut begins again. A notice that became due meanwhile is sent at once (C10).
//! - A component that was in error is in error: its first start fails for it, and the next start
//!   of a person ends it (LG6, G9).
//! - The Graph Time begins at the later of the clock and the time that the log has (C8). The
//!   log has, with every write, the latest Graph Time that the runner had told when the line
//!   took the write. So also with a clock that was set back, the new process tells no time
//!   before that one. A time that was told after the last write is lost with the process:
//!   nothing that is stored has it. The new process can also begin a little later than the old
//!   one told: each stop and each drain moves the count of the flow by one, and with a clock
//!   that stands still that count can be ahead.
//!
//! ## A component without a plan
//!
//! `big-orders` is in the definition, and its plugin is not installed when the process begins.
//! The controller has no [`ComponentPlan`] for it, and names it in
//! [`WholeGraph::without_a_plan`]. When the log has it, it is in the graph as a **place holder**:
//! for the flow, for the store and for every other component, a component of the plan that is at
//! rest and has no object. So its data stays (LG2), `email` reads what is still in its buffer,
//! and `orders` pushes on: `big-orders` keeps its place, and loses it at a full buffer as any
//! reader at rest (S3). Only a removal erases it ([`Runner::leaves`], [`Runner::remove`]).
//!
//! The runner knows only what the log has of its ports. So the records that `email` gets
//! meanwhile have no schema, and `big-orders` can get no object. When its plugin is there:
//!
//! 1. [`Runner::gets_its_plan`] with the [`ComponentPlan`], or [`Runner::add`] when the log had
//!    nothing of it ([`RunnerError::UnknownComponent`]). Then the result is the same as if the
//!    graph had begun with that plan.
//! 2. [`Runner::connect`] for each input of [`Runner::inputs_not_connected`] that can be made.
//! 3. Build it, [`Runner::built`] with `true`, and start it.
//!
//! # What happens to the data
//!
//! [`Options::watcher`] is asked about each component, and its answer hears of each push, record,
//! step, load and lost place there, with counts and times ([`Moment`]). It is for metrics and
//! traces. A moment costs no allocation and no lookup of a name. No call depends on it, and
//! without it the runner collects nothing. What goes up and down is no moment: a host reads it
//! when it wants to, with [`Runner::gauges_of`].
//!
//! For traces, [`ComponentWatcher::follows`] is asked when a push, a step or a load begins. Its
//! answer stays with that work until it has ended, and the code of the component runs inside of
//! it ([`Follower`]). What it gives to a record comes back with the next step ([`Trace`]): one
//! order leads from the push of `orders` through `big-orders` to `email`.
//!
//! # Starting data, and the time of the join
//!
//! Neither needs a call. [`ComponentPlan`] says how a component starts and how
//! long its join waits, and [`Runner::runs`] is enough for both:
//!
//! - A reader starts as soon as it is Running and each of its senders can give
//!   its state (B2, A7). The runner calls `present_state` on the object of the
//!   sender, or `provide` on the object of the bootstrap provider, while it has
//!   that object, beside `run` and the steps. So a hook of the sender ends such a
//!   call, and the reader then loads again when the sender is back (A8). The stream of
//!   a provider is a part of the work of the provider: a drain finishes the streams that
//!   have begun and answers no other ask, and an abort cuts them, so the load fails.
//! - A component that starts empty or from a bootstrap provider takes its place on its inputs
//!   only when each of its senders has an object (G10). Until then it is Running and reads
//!   nothing, also from a sender that runs, and
//!   [`ComponentFlow::senders_without_an_object`] names whom it waits for. The
//!   [`Runner::built`] of the last of them ends the wait. A load is not done again for it.
//! - A bootstrap provider is added and started as any component, with no
//!   connection (A10). [`Runner::add`] needs it before the component that names
//!   it, and [`Runner::remove`] keeps it as long as one does.
//! - A load that fails is an [`Event::Failed`] of the reader, with
//!   [`Failure::StartingData`]. The next start loads everything again.
//! - The records of a load have the state of their steps kept, and what the steps
//!   send is dropped. A reader gets it as the present state, when the load is
//!   done.
//! - Starting data with a position in the log of its source (`Present::as_of`)
//!   makes the reader pass over each record of that sender up to there. A record
//!   that a full buffer drops while the reader loads puts the reader in error at
//!   that push (S3), also when the starting data would have had its change.
//! - Until a source begins again, all pushes of one OUT port have a position, or none
//!   has. Its first push or its first starting data with a position decides. Another
//!   push is refused with `PushError::WrongPosition`, and so is one with a position
//!   before the last one.
//!
//! ## What a tick is
//!
//! The flow core counts in ticks how long a record has been in its buffer, and how long
//! each component has worked (C5). One tick is for the whole graph, and is one
//! millisecond of the Graph Time, so a window has as many ticks as it has
//! milliseconds. Whoever looks at the flow first gives it the ticks since the last
//! look, and the task of a component whose join waits looks again when its window
//! ends, or after a second when that is earlier: the clock outside can run ahead. There is no task for the clock, and no timer while no
//! join waits.
//!
//! While a sender lags, a record waits at most one window from its arrival. So behind a
//! quiet sender each record comes one window after it arrived, however many there are.
//! The window counts from when the component works again, if that is later. Time
//! passes for a record also while its reader is in a step. The flow takes no tick when
//! every record is as old as the window of its readers and every component has worked for
//! its window, because it would change nothing.
//!
//! # A buffer that is large enough
//!
//! A sender never waits for a reader (S3). When its next record would push a reader off,
//! it gives up its turn once, so that a reader that is ready can take a record. This
//! is a help and no promise: a healthy reader can still lose its place at a buffer
//! that is too small, above all in a line of buffers of one record. A buffer should hold
//! at least what its sender can send while its slowest reader does one step, and twice
//! that when the records come in bursts. When the slowest reader has a window
//! ([`ComponentPlan::reorder_window`]), a record can stay there for that long, so the
//! buffer should hold what the sender can send in that time too. A change that a component sends in one step
//! is one record, however many rows it has.
//!
//! # The Graph Time
//!
//! It counts with the clock of the runtime, and it follows the clock of the system
//! forward, never back (C8). [`Options::graph_time`] alone gives a time that only the
//! runtime moves. With [`Options::clock`] it follows that clock forward and nothing else
//! moves it, so it stands still while that clock does.
//!
//! The epochs in the ids of the records begin at the Graph Time, in milliseconds, at which
//! the runner was made (C9): the first object of a component has twice that number as its
//! epoch, and each new object has two more. The loads of starting data have the odd numbers.
//! A memory graph keeps nothing of the process before, and so no record has the id of a
//! record of that process. The flow itself counts its epochs from 1, and so does one on
//! which an observer takes the actions again.
//!
//! The task of a component that waits for a time (a notice, the window of a join) looks at
//! the clock again after a second at the latest. [`Runner::idle`] does not wait for that:
//! it wakes each component whose time has come.
//!
//! # The graph's side after the work
//!
//! What a component got for one start (`Outputs`, a `Port`, a state) is refused when
//! that work has ended, whoever kept it. The side of [`Runner::graph_side`] is good for
//! as long as the component is there: an object that is staged and the one that works
//! each have one, and the runner is not told which is whose. The side of
//! [`Prepared::graph_side`] gives only the index before the exchange, and is as good as the
//! other from then on.
//!
//! # Notices
//!
//! They need no call (C10). [`Runner::add`] sees a port for notices in
//! [`ComponentPlan::ports`](ComponentPlan) and gives the component one more sender
//! in the flow, which only the runner knows. An observer sees it under the name
//! `<component> (notices)`. It has the state, the object and the switch of its
//! component: what begins, begins with the sender, and what ends, ends with the
//! component, so the component never waits for it (S1).
//!
//! - The list of the notices is beside the state of the component. It is kept and
//!   lost with it. In a logged graph the write of a step has what the step changed in the
//!   list, and the write that sends a notice takes it off the list. A [`StateStore`] of a
//!   memory graph does not have the list.
//! - A notice is sent when it is due, the switch is on, the component works and
//!   there is room for it. The task of the component waits for that time.
//! - Its record says that it is a notice (`Record::is_notice`), and its port is the one
//!   that the component named.
//! - Its Source Time is the time at which it was due. So an order that happened
//!   earlier and comes after it is late (C5).
//! - A join that puts records back in order ([`ComponentPlan::reorder_window`])
//!   waits for the sender of the notices as for any sender, so nearly every record comes
//!   one window after it arrived. With a window of zero nothing waits.
//!
//! # The time of a change
//!
//! In a record that a reader gets, every change has a time (C8): its own, else the
//! Graph Time of the push of a source, else the Source Time of the record that caused
//! the step, else 0 for starting data. It is filled in when the push is taken. The
//! Source Time of a push is the time of its first change, and a push through two OUT
//! ports is one step with one Source Time.
//!
//! # The index store
//!
//! [`ComponentPlan::index`] has the indexes of a component of a memory graph and their session
//! (C6, C7). The controller gives each component a session of its own. In a logged graph both
//! come from the log. A component
//! gets the store only when its ports ask for it (`Need::IndexStore`), and a store that
//! it does not ask for is not touched.
//!
//! - Each step, also one with starting data, is one session. It begins before the
//!   step, and it is rolled back when the step fails, panics or is dropped. In a logged graph
//!   all the steps of a load are one session together.
//! - A step in which a change of an index failed is a failed step, whatever the component
//!   answers: the session can have a half of that change. A read that fails is the
//!   component's to handle.
//! - In a logged graph the write of the step has the session, and only the log commits it. The
//!   next two points are about a memory graph.
//! - The commit and the taking of the other writes are one piece that nothing cuts.
//!   What the controller or the user asks meanwhile, such as a stop with
//!   `StopMode::Abort`, is accepted at once and done after it. So does a failure
//!   beside the commit: the step counts, and then the component has failed.
//! - The state store takes its writes after the commit. When it panics in a write or a
//!   clear, with or without an index store, nobody knows what it has, and only an object
//!   that begins again can run ([`RunnerError::Torn`]).
//! - [`Event::WorkEnded`] comes only when the store has answered everything, a `begin`
//!   too, and no session is open. So a store that never answers holds an abort for ever.
//!   [`Runner::flow_of`] says which component waits for its store
//!   ([`ComponentFlow::waits_for_store`]) and what is put off until then
//!   ([`ComponentFlow::put_off`]). In a logged graph nothing is put off.
//! - The runner empties the index of a memory graph when the component begins again, before
//!   its next record or load. It does not when the component leaves the graph: what
//!   `Data::Erase` means for the store is the controller's work.
//! - `present_state` is answered from the state only, as it was when the reader took
//!   its place (B4). There is no snapshot of an index: what a component gives, it
//!   keeps in its state.
//!
//! # The form of a record
//!
//! A record that does not match the schema of its OUT port is refused at the push
//! (C3), with `PushError::DoesNotFit`. The runner reads the schemas in
//! [`ComponentPlan::ports`](ComponentPlan). A reader sees the schema of the OUT port at
//! each record, also of starting data (`Record::schema`).
//! A present state is checked against its port too. When it does not fit, the load of
//! the reader fails with that cause, and the sender goes on, as after an error of
//! `present_state`. The data of a bootstrap provider is not checked.
//!
//! # The transforms of a port
//!
//! [`ComponentPlan::transforms`] names them, and [`TRANSFORMS`] is the list of the kinds.
//! [`refusal_of_transform`] and [`refusal_of_rows`] say what a port cannot have, for whoever
//! checks a definition.
//!
//! - At an OUT port (C3) they run in the push, before the check against the schema. A
//!   transform that fails refuses the push, so the author gets the error at once. A present
//!   state goes through them too.
//! - At an IN port (C4) they run in the step, after the join and before the component. A
//!   transform that fails fails the step, with the port and the transform in the cause.
//!   Starting data of an input goes through them (B2), and that of a bootstrap provider does
//!   not (B3). After them the record has no schema but the label of its rows.
//! - A record stays one record: each of its changes gives none, one or several. A record
//!   with nothing left goes onto no buffer, and is done without a call of the reader.
//! - Only `unwind` remembers something, and only at an IN port: the last form of what it
//!   unwinds, in the state of the reader. A name of a map of the state that begins with a
//!   zero byte is for the graph, and a component can neither read nor write it.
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
#![warn(missing_docs, unreachable_pub)]

mod beginning;
mod error;
mod event;
mod index;
mod line;
mod object;
mod observed;
mod plan;
mod rate;
mod runner;
mod session;
mod shared;
mod side;
mod state;
mod stored_form;
mod transforms;
mod turns;
mod watch;
mod work;
mod world;

pub use beginning::{WholeGraph, WithoutAPlan};
pub use drasi_contracts::sync::Poisoned;
pub use drasi_graph_flow::{
    Change as ChangeInPlace, Command, ComponentDefinition, ComponentId as Place, Connection, Doing,
    Due, FlowError, Graph, GraphError, Lifecycle, Logging, Object, PortId, Report, Switch,
};
pub use error::RunnerError;
pub use event::{EndedBy, Event, Failure, LostInput, RunEnd, SettingsAnswer};
pub use index::LaterIndex;
pub use line::{LineNow, LogOptions};
pub use object::{
    BuiltObject, Exchanged, GivesBack, NotBuilt, NotStarted, ObjectNumber, Prepared, Returned,
};
pub use observed::{Began, BeganPlace, Observed};
pub use plan::{ComponentPlan, IndexStore, Input, Start, DEFAULT_BUFFER};
pub use runner::{
    BufferGauges, ComponentFlow, ComponentGauges, ComponentPorts, GraphClock, InPortNow, Options,
    OutPortNow, PutOffCall, ReaderGauge, Runner, StartedBy, StoreCall, TaskScope,
};
pub use state::{MemoryState, StateRead, StateStore, StateWrites};
pub use transforms::{refusal_of_rows, refusal_of_transform, PortSide, TRANSFORMS};
pub use watch::{
    Begins, ChangeCounts, ComponentWatcher, Ended, Follower, GraphMoment, LoadOutcome, Moment,
    ReaderOf, Refusal, StepOutcome, Trace, Watched, Watcher,
};
