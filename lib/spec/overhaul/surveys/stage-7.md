# Survey for stage 7: the logged graph, against the code of today

By `s7`, 30 December 2026. Read-only. The tree is `trees/base-m25/drasi-core`. Nothing was built and no test was run.

Short names in this file: `core flow` is the crate `graph-flow/`. `runner` is the crate `graph-runner/`.
`ctl/` is `lib/src/graph/engine/controller/`. `page` is `lib/spec/overhaul/call-sites.md`.
`rules` is `lib/spec/rules/computation-graph.md`. "Removal 27" is step 27 of `old-path-removal.md`.
"6.2" to "6.14" are the steps 2 to 14 of `surveys/stage-6.md`, and not the points 6.1 to 6.6 of the plan.
Where a line gives a form for the code, it is a proposal of this survey. It says so.

## 1. In short

1. The core flow does every action of the two models, with a store. It does them for a graph that never changes, inside one process, with a store that answers at once, and for the flow only.
2. Its write has the positions, the buffers and the numbers. It has no state of a component, no index, no notices and no position in a source's own log. L1 wants all of a step in one write.
3. The runner makes a memory graph, in `World::new`, and adds the components one by one. The core flow has no adding in a logged graph. So the runner cannot simply change its type.
4. A step of a query is in three places today: the index commits first, then the state is written, then the flow takes the step. A crash between two of them leaves a half. L4 forbids that.
5. The two disk stores keep one database, or one group of keys, for each component. One write for a whole step, with the log of the graph, needs one store for the graph.
6. The gate `rule_tests.py --check --groups L,LG` counts names. The core flow already has tests with the names `l1_` to `l4_`, `l6_` and `lg1_` to `lg6_`. Only `l5_` has none. So the check says almost nothing about stage 7. The tests of step 19 are the real gate.

## 2. The rules, one by one

### 2.1 One choice for the whole graph, and no object (M1, L5)

**The rule.** A memory graph stores none of the data that flows. A logged graph stores all of it. It is one choice for the whole graph. A logged graph refuses a component that the host hands over as an object.

**Today.**
- Core flow: the choice is a type. `Flow<P, Memory>` and `Flow<P, Logged<P, S>>` have the same actions (`log.rs`, trait `Log`).
- Runner: memory only. `World` holds `GraphFlow<Stored>` (`world.rs`), and that is the memory form.
- DrasiLib: nothing. The definition has no key `graph` (`GraphDefinition` in `components/contracts/src/definition.rs`), and the builder has no `with_graph`.
- The four old keys `publication`, `delivery`, `recovery` and `admission` are refused with the text "take it out". It names no key `graph`, because none is read yet (`definition/removed.rs`, `WHOLE_GRAPH`).
- L5: nothing. `Entry::object` does not exist yet. 6.11 builds it.

**The gap.**
- Build: the key `graph` with `kind`, `stateStore`, `stepsBehind`; `Graph::logged(..)`, `Graph::memory()` and `with_graph` on the builder; the refusal of an object; the refusal of `stateStore` on a component and in `defaults`.
- Change: the text `WHOLE_GRAPH` names `graph`. `ComponentTypeFactory::unmet_needs` (`component_type.rs`) answers today that the graph "cannot keep that in store … yet". In a logged graph the store of the log meets `Need::StateStore`. `Need::Archive` waits when that store has no archive.
- Open: a running graph whose definition changes from memory to logged. See 5.7.

**The call site.** Sections 3.3, 4.1 and 4.2 of the page. It can be built as written. Missing on the page:
- What `stepsBehind` is when it is left out. The YAML of section 2.2 leaves it out.
- The name and the text of the error for an object in a logged graph. Section 3.1 says "refuses it" only.
- What happens when `stateStore` of `graph` names a store in memory. The kit needs a scripted one (2.2), so a volatile store cannot simply be refused.

**Tests.** (lib, public API)
- `m1_a_memory_graph_writes_none_of_its_data_to_a_store`: a scripted store hears no write of a record. No model action; it is the parameter of `lcg.qnt`.
- `m1_every_component_of_a_logged_graph_is_in_the_store_of_the_log`: `big-orders` with an index and `audit` with state name no store, and both have their data after `restart()`.
- `m1_l1_a_state_store_of_a_component_is_refused_in_a_logged_graph`: on the component and in `defaults`.
- `l5_a_logged_graph_refuses_an_object`: at `apply` and at the builder. The rules page says that no model checks it.
- `m1_a_function_of_the_program_works_in_a_logged_graph`: `on_change` is not an object (page, 3.1). It is given again after a restart.

### 2.2 The one line of writes, and how far behind (L1, L2, A14)

**The rule.** Each step goes to the store whole: state, positions, and what it sent. Steps reach the store in the order in which they happened. The store may be `stepsBehind` steps behind the whole graph. At zero each step is stored as it happens. Commands, starts, complete restarts and changes of a buffer go on the same line. What is read and not processed, a wait and a failure do not.

**Today, core flow.** All of this is there.
- `Logged` keeps the line (`log.rs`). `Logged::logged` puts one `Write` on it for each action that is stored. `Flow::store` gives the next one to the store.
- With `ahead` above zero, `may_happen` refuses an action with `Reason::LineIsFull` when the line is full. The caller calls `store` and asks again.
- With `ahead` zero, `logged` gives the write to the store inside the action.
- What it asks of the caller: a type with `Store::write` and `Store::read` (`stored.rs`). Both are plain functions, not futures. When `write` returns, "the store has it". When it fails, the flow refuses everything until `crash`.
- `Write` has `graph_time`, `components`, `buffers` and `readings`. Components are numbers of a place in the graph, not a `ComponentId` of DrasiLib.

**Today, runner.** Nothing of the line. And the parts of one step are apart:
- `end_step` in `work.rs` commits the session of the index store first. `commit_begins` and `commit_ended` (`world/commit.rs`) hold other actions back meanwhile.
- After that the state is written (`StateStore::write` in `state.rs`, which "cannot fail") and the flow takes the step (`finish` in `world.rs`).
- `push` writes the state and then calls `create` of the flow. It answers at once.
- A refusal of the flow is mostly a fault of the runner (`RunnerError::Flow`). No call handles "wait for the store". I found no use of `waits_for_the_store` in the runner.
- `Shared` (`shared.rs`) is one lock around the `World`, and it is never held across an await. A store that writes inside a flow action would do disk work under that lock.

**The gap.**
- Build, core flow: the write leaves the line as a value, the caller stores it outside the lock, and then tells the flow that it is stored, or that it failed. At `ahead` zero the model has one action (the graph and the store move together, and the line stays empty), so in the code that action has two halves, the call and the answer, and the flow refuses every action between them. (Corrected by the primary on 2026-12-30: the first text said that this is the model's separate action `store`, which is true only for `ahead` above zero.)
- Build, core flow: a part of the write that belongs to the caller. The flow does not look into it. The runner puts in it the state, the notices and the position in the source's log.
- Build, runner: one task that takes the writes in order and stores them. Each call that puts something on the line can answer "wait": `push`, `finish`, `begins`, `finish_load`, `report`, `command`, `resize`, the restart, the end of a drain. The caller waits and asks again. No part of a refused step may be left in the state.
- Change, runner: the flow decides the step first, and gives its write. Then the index, the state and that write commit together. Today the order is the reverse.
- Change, runner: the reads of a component see its own steps that are not stored yet. See 3.3.
- `Observed` (`observed.rs`) needs events for a write, "accepted" and a crash, so that a recorded run can be replayed on `graph_flow_logged.qnt`.

**The call site.** `stepsBehind` in 4.1 and 4.2; `with_graph(Graph::logged("disk").steps_behind(100))` in 3.3. It can be built. The page does not show what `status()` says while the store is behind or has failed.

**Tests.**
- `l1_a_step_is_stored_with_its_state_its_index_and_its_records`: one write of `disk` for one step of `big-orders`. `store`; property `theLineOfWritesHoldsEveryStepInOrder`.
- `l1_the_steps_of_two_components_reach_the_store_in_order`: `orders` and `customers` push in turn. The same property.
- `l2_the_graph_is_never_more_steps_ahead_than_it_may_be`: hold `disk`. After `stepsBehind` steps the next one waits, and goes on when `disk` does. Property `diskIsNeverMoreThanAheadStepsBehind`.
- `l2_at_zero_each_step_is_stored_as_it_happens`: hold one write; no second step happens. Witness `noStepWaitsForDisk`.
- `a14_a_command_and_a_change_of_size_go_through_the_line`: actions `command`, `resize`.
- `l1_a_step_that_waits_for_the_store_changes_no_state`: `status` and a snapshot do not show it before it has happened. Properties `diskIsNeverMoreThanAheadStepsBehind`, `theLineOfWritesHoldsEveryStepInOrder`.

### 2.3 The two edges (L3, A15)

**The rule.** The push of a source is answered "accepted" only when the store has it. A reaction is given a record only when the store has it. A reaction takes its position, and the state of a sender, only when the store has every step of that sender.

**Today.**
- Core flow: it has this. `accept` counts what a source was told, `Log::has` guards the take of a reaction, `Log::has_all_of` guards its beginning. The caller names the reactions in `Logging.reactions`. A reaction that is left out gets unstored records, and nothing refuses that (plan, 3.5).
- Runner: `World::push` answers when the record is in the buffer. `GraphSide::push` (`side.rs`) is a future already, so an author's code does not change.
- Runner: `next` and `begins` do not ask what the store has.
- DrasiLib: `plan` in `component_stores.rs` does not say which component is a reaction. I did not find another place that does.

**The gap.**
- Build: the push waits for its own write. The task of the store wakes it. When the future is dropped, the record stays in the graph, and nobody was told.
- Build: `PushError::Store` when the write fails. Section 5 of the page has the name.
- Build: the plan of a component says that it is an edge. The role decides it.
- Build: a reaction that waits is woken by the store and not by its sender.
- `has_read`, the call of page section 1.6 that lets `OrderTable` move on in its database, comes only after the answer of `push`. Then the outside never forgets a change that `disk` does not have.
- `accept` counts for each source, not for each change. Two pushes of one source at the same time need the number of each push. That is work of the runner.

**The call site.** Section 1.1 (the sentence about `push`) and 1.6. It can be built as written. No page text says what a host sees while a source waits for the store.

**Tests.**
- `l3_a_push_returns_when_the_store_has_the_record`: hold `disk`; the push does not return; `big-orders` can have the record already. Action `accept`; property `aChangeIsAcceptedOnlyWhenDiskHasIt`.
- `l3_a_reaction_gets_a_record_only_when_the_store_has_it`: hold `disk`; `email` gets nothing. Property `aReactionIsGivenOnlyWhatDiskHas`; witness `noReactionWaitsForDisk`.
- `a15_a_reaction_waits_for_the_store_before_it_loads`: the starting data of `email` waits. The same property, with action `begin`.
- `l3_a_push_whose_answer_is_cut_leaves_a_whole_step`: drop the future; the record is delivered once.
- `l3_a_push_fails_when_the_store_fails`: `fail_write(1)`. No action of the model has a store that fails. See 5.6.

### 2.4 A push that would drop an unstored record (L6)

**The rule.** A push or a reduce that would drop a record that the store does not have waits for the store. A sender still never waits for a reader.

**Today.** The core flow has it (`push_waits` in `flow.rs`, and the same check for a reduce). A record that every reader has processed leaves the buffer as before. The runner treats that refusal as a fault.

**The gap.** Only the waiting in the runner, for `push`, for a step that sends to several ports, and for `resize`. A step must ask before it writes anything.
A buffer that grows before a push (S9) is refused in a logged graph with states (`GraphFlow::logged`, by `grows_before_push`). The runner always gives `false` for it (`plan.rs`), so nothing is lost today.

**The call site.** None is needed: the author sees a slower `push` or a slower step. An activity such as "waits for its store" in `status()` has no text on the page.

**Tests.**
- `l6_a_push_that_would_drop_an_unstored_record_waits_for_the_store`: hold `disk`, buffer 2, `audit` slow. The third push waits. `audit` loses its place only after `disk` goes on. Property `aReaderLosesItsPlaceOnlyForWhatDiskHas`; witness `noPushWaitsForDisk`.
- `l6_s8_a_smaller_buffer_waits_for_the_store`: action `resize`; witness `noReduceWaitsForDisk`.
- `l6_a_slow_reader_does_not_hold_the_sender_when_the_store_is_up_to_date`: the same graph with `disk` free.

### 2.5 A crash, and a new process (L4, A16, LG4, LG5)

**The rule.** After a crash the graph is as the store has it: an earlier moment of the whole graph, never a half. No component has an object. Each node is Pending, is built again, and starts if it is to run. No new epoch begins. A record that is made again has the id of the lost one. The outside pushes again what the store does not have. A load that was not finished begins again. The definition, which components run, and each switch are kept by the configuration store at once.

**Today.**
- Core flow, one process: `GraphFlow::crash(in_graph)` reads the store and makes the world again (`world.rs`: `from_stored`, `awake`). The caller gives the components that the definition has. It then builds each object and reports each state.
- Core flow, a new process: it cannot. `Logged::first` refuses a store that is not empty, with `FlowError::StoreIsNotEmpty`.
- Runner: a new runner has no component with data. `Runner::built` refuses to keep data that it does not have. The crate text of `lib.rs` says that this "comes with the logged graph".
- DrasiLib: the definition comes back from the configuration store. A component keeps its id when its name, its kind and its isolation group are the same (`definition/compile.rs`, where ids are given). The switch does not come back: the doc of `set_flow` (`lib_core/api.rs`) says that "a new instance on the same store has every switch on". A13 and LG5 say the opposite for the switch.

**The gap.**
- Build, core flow: a beginning from a store with data. It maps the stored components, ports and connections to the graph of the definition. Three values have no rule: see 5.4, 5.5 and 5.8.
- Build, core flow: what to do when the stored graph and the definition differ. A component that the definition has and the store lacks: it begins (LG4). One that the store has and the definition lacks: it is erased through the line (LG3, LG5; the test `lg3_lg5_a_crash_does_not_forget_a_removal…` shows it in one process).
- Build, runner: the stored form of a record, and of all that a node knows and the flow does not: the notices, the end of each port's log and its positions, `has_up_to`, the error that a load owes, an index that is still to be cleared.
- Build, runner: a component comes with its data, and `built` goes on from it.
- Build, DrasiLib: read the store before the first build. Put each stored switch back before a component runs.
- Change: the clock. `Clock` in `shared.rs` starts from the clock of the system or of the host. It must never be earlier than the stored Graph Time: the core flow does not turn that back (`awake` in `world.rs`).
- Change: `management/pruning.rs`. At each start it erases, in the background, the data of owners that the configuration no longer has. In a logged graph that is an erasure of the graph and goes on the line. It must not run beside the line on the same store.

**The call site.** `graph.restart().await?` and `crash_at_write(3)` of 2.2. Section 3.2: a shutdown keeps the data. It can be built, with the changes to the kit in 2.9. The page has no text for a host whose definition was changed while the process was down.

**Tests.** The crash tests are in 2.9. Also:
- `l4_after_a_crash_the_graph_goes_on_from_what_the_store_had`: action `crash`; witnesses `noCrashTakesAStepBack`, `noWorkIsDoneAfterACrash`.
- `a16_a_change_that_was_not_accepted_is_pushed_again_and_gets_its_old_id`: property `noAcceptedChangeIsTakenBack`.
- `a16_a_load_that_the_crash_cut_begins_again`: property `aLoadThatWasCutIsNotComplete`.
- `lg4_after_a_crash_each_component_is_built_and_started_again`: property `everyWaitHasACauseThatTheGraphNames`; witness `noComponentBeginsAgainAfterACrash`.
- `lg4_a_component_whose_beginning_is_not_stored_begins_with_the_same_epoch`.
- `lg5_a_crash_takes_back_no_part_of_the_definition`: `apply` returned, then a crash. The new definition is there. Action `request`.
- `lg5_a13_each_switch_is_as_the_user_left_it_after_a_crash`: action `command`; property `aComponentThatTheUserStoppedIsOff`.

### 2.6 The states and the line; a new object; a removal; an error (LG1, LG2, LG3, LG6)

**The rule.** The flow follows each state through the line. While it has not followed, only the store takes a step. A new object goes on from the positions, the buffers and the numbers that the graph has, and no reader loses its place. Only a removal erases, through the line; a component that is added again begins again with a new epoch. The error of a reader that lost its place is part of its data: a new object and a crash do not end it, a removal and a start request do.

**Today.**
- Core flow: it has all four for components that are in the graph from the beginning. `follow` can wait, and then the component is in `behind()`. While `behind()` is not empty, `require_followed` refuses all other actions. An exchange of an object in one step is refused (`ReportFault::ExchangedInALoggedGraph`).
- Core flow: `add_component`, `remove_component`, `add_connection` and `remove_connection` are in the memory form only (`graph_flow.rs`).
- Core flow: `World::moved` remembers the epoch of a removed place, so that no id comes twice. It is in memory only. A new process would forget it.
- Runner: `report` does not wait. A new object that keeps the data goes on (`built`). One that does not keep it empties the state: that is G6, a rule of the memory graph.
- Runner: `World` adds a hidden source for the notices of each component that has some (`world/notices.rs`). In a logged graph it is a component of the log too.
- DrasiLib: `DataFlow::follow` (`ctl/data_flow.rs`) changes the runner's graph after each change of the desired graph. It cannot refuse and it does not wait. `Mailbox.kept` remembers in memory whose data waits for the next object. `Wired::disposed` closes the store of the component and erases it when the component leaves.
- `Wired::built`: when the data is damaged (`RunnerError::Torn`) the component begins again.

**The gap.**
- Build, core flow: the four changes of the graph on the line.
- Build, core flow: the epochs of removed components in the store, for as long as an id could come again.
- Change, runner: every report and every change of the graph can wait. The controller waits outside the lock.
- Change, `ctl/data_flow.rs`: `follow` becomes something that can wait. A component is reported as added again only after the flow has taken its removal. The plan says that the core flow does not refuse that mistake.
- Remove, for a logged graph: the erasure of one component's own store. The removal is one write for the log, the state and the indexes.
- Decide from the rules: a damaged object. LG2 and page section 3.2 say that in a logged graph a new object goes on. The runner begins again today when the state is torn. When the whole step is one transaction, the state cannot be torn, and that case goes.

**The call site.** Page 3.2: `start_component` after a damaging failure, `.replace`, `.begin_again`, a removal. 6.13 builds the two words. They can be built as written. The switch to a staged object is 5.1.

**Tests.**
- `lg1_while_the_store_is_behind_a_state_no_data_moves`: actions `follow`, `diskStep`; witness `noFollowingWaitsForDisk`.
- `lg1_g4_a_stop_returns_after_the_drain_is_stored`: property `stopReturnsOnlyAfterTheDrain`; witness `noDrainWhileDiskIsBehind`.
- `lg2_a_new_object_goes_on_from_what_the_graph_kept`: `big-orders` panics, the user starts it, and the ids of its records continue. Properties `aNewObjectGoesOn`, `aComponentWithoutAnObjectHasReadNothing`.
- `lg2_a_new_object_of_a_sender_moves_no_reader`: witness `noNewObjectGoesOn`.
- `lg3_only_a_removal_erases`: stop, shut down, restart: the data is there. Remove and add again: a new epoch. Property `aComponentThatLeftTheGraphHoldsNoPlace`; witness `noCompleteRestartWithoutAnErasure`.
- `lg3_c9_no_id_comes_twice_after_a_removal_and_a_restart`: remove `orders`, restart the process, add it again.
- `lg6_a_start_request_ends_the_error_through_the_line`: property `onlyARequestOfTheUserEndsAnError`.
- `lg6_after_a_crash_the_reader_in_error_is_failed_again`: property `aComponentThatFailedForItsErrorIsNamed`; witness `noComponentFailsForItsErrorAfterACrash`.

### 2.7 The id of a record and its epoch across a restart of the process (C9)

**The rule.** The id is a chain of component, port, epoch and number, back to the source change. The models have the last three only. A crash begins no epoch, and a record that is made again has its old id (A16).

**Today.** The runner makes the chain (`RecordId` in `Stored`, `world.rs`). The core flow keeps the epoch and the numbers, and they are in its `Write`. In a memory graph a new process begins again. The payload `Stored` has no stored form that I found.

**The gap.** A stored form for the id, for the changes of a record and for the position in the source's log. It needs a version number, because a later release reads it. The id of the component in the chain must be the lasting `ComponentId`, not the place number of the core flow.

**The call site.** Page section 5: the id of a record of starting data is reader, IN port, load number and count. The load number must also go on after a restart, or an id comes twice.

**Tests.** `c9_a16_a_record_has_the_same_id_after_a_crash`; `c9_two_different_records_never_have_one_id`: both are part of the crash tests, on what `email` was given. `c9_a_load_after_a_restart_has_a_new_load_number`: only when the load begins again after its records were given; see 2.8.

### 2.8 The starting data and the complete restart

**The rule.** A load that is not finished is not kept (A16). A complete restart throws the state away, begins a new epoch and goes on the line (B6, A14). A reaction loads only from senders whose steps are all stored (A15).

**Today.**
- Core flow: `begin`, `finish_load` and `restart` go on the line. `open_streams` does not. After a crash a component in `Loading` begins again (`awake`).
- Runner: each record of starting data is a step that writes state (`finish_starting_data`). The flow hears nothing until `finish_load`. `clear` in `work.rs` empties the index in a session of its own, after the restart.

**The gap.**
- The state that a load writes must not look like the state of a component that is Ready. Two forms follow the rules. (a) The load writes as it goes, and a component that is Loading at a crash is emptied when it begins again. (b) Nothing of the load is stored before `finish_load`. Form (a) has no size limit in memory. It is safe because the write of `begin` says Loading, so what is stored of the state counts for nothing. I propose (a).
- The emptying belongs to the write of the restart. For a large index that is slow. A marker in that write, and the erasure after it, is enough: the component is not Ready until its load is finished.
- A load is many writes. Whether they count for `stepsBehind` is not in the model: there a load is two steps.
- A reaction gives the starting data to the outside while it loads. After a crash in the load it gives it again. The rules allow that: the load begins again.

**The call site.** Page 4.3, unchanged by the logged graph. `.begin_again` in 3.2.

**Tests.** `a16_b6_a_crash_during_the_erasure_leaves_nothing_of_the_old_state`; `b6_a14_a_complete_restart_goes_through_the_line`: action `restart`, witness `noComponentRestartsCompletely`; `a16_a_large_load_that_was_cut_leaves_no_row_twice`: an index of `big-orders`, crash in the middle of the load.

### 2.9 The crash tests of 7.4

**Today.** The core flow has them for itself: `l4_a16_a_crash_at_every_write_leaves_what_the_store_had` (`tests/flow/logged.rs`) and `lg4_a_crash_at_every_write_leaves_a_graph_that_comes_up_and_delivers` (`logged_states.rs`). The kit has nothing: `components/scripted` has no store, and `TestGraph` has no `logged()` and no `restart()`. `Setup::build` uses itself up, so a second instance cannot be made from it today.

**How one script is run.**
1. Run the script once with no crash. Count the writes of `disk`: N. Keep what `email` got (id and content), and the end state.
2. For each n from 1 to N: a new graph with a new store. `crash_at_write(n)`. Run the script. At the write n the store takes nothing more and the instance ends with no shutdown. Then `restart()`.
3. Do each n twice: the write n is not in the store, and the write n is in the store but its answer is lost. A real store can do both.
4. The scripted outside pushes again each change that was not answered "accepted". A change whose answer was lost can come twice. See 5.5.
5. Do all of it with `stepsBehind` 0 and with 2 or 3.

**What is compared after the restart, before new data.**
- The store has a moment of the run: the first writes, each whole, and nothing after them (`theLineOfWritesHoldsEveryStepInOrder`).
- For each component: state, index, positions, epoch and numbers belong to that same moment. A reaction whose rows can be counted against its position shows a half at once.
- No epoch is higher than at that moment, unless a load begins again.
- Each accepted change is there (`noAcceptedChangeIsTakenBack`).

**What is compared at the end.**
- The end state of each component is the end state of the run with no crash.
- `email` got every record. One id has one content. A record can come twice with the same id: its step was not stored. It never comes twice when the step was stored.
- `everyWaitHasACauseThatTheGraphNames` and `theGraphGetsItsData`: the graph comes to rest with every component Running.

**The call site.** Page 2.2 has `.logged()`, `restart()`, `fail_write(2)`, `crash_at_write(3)` and the kind `test.state-store/scripted`. "The second write from now" makes the script easy to repeat. Missing: a way to count the writes; a way to hold a write (steps 9 and 11 need it, and the script of a component has such words); a word for "stored, but the answer is lost". The owner's rule is to show the call site first, so these three words go on the page before step 17.

**Tests.** `l4_a16_a_crash_at_every_write_of_a_run`; `l4_a_crash_at_every_write_of_a_load`; `lg3_l4_a_crash_at_every_write_of_a_removal`; `lg1_l4_a_crash_at_every_write_of_a_stop_with_a_drain`; `lg6_l4_a_crash_at_every_write_while_a_reader_is_in_error`; `l4_a_crash_while_the_graph_comes_back`. All follow action `crash`. The example graphs of the models give the scripts: `_start`, `_drain_stop`, `_behind`, `_replace`, `_failure`, `_chain`.

### 2.10 The other differences in the headers of the two models

- `lcg.qnt`: "no code follows this design". The core flow does since stage 3, for one process. The header is behind the code. A change of it needs the owner's yes.
- `lcg.qnt`, L1 and L2: `ComponentRecovery::transactional` (`lib/src/graph/recovery.rs`) saves one component by itself. The pipes `Qos` and `Retained` keep their own changes (`lib/src/graph/pipe/`). Both are still in the tree. Removal 25 and 27 take them out.
- `lcg.qnt`, L3 to L6: "not compared". Now compared: 2.3 to 2.5.
- `lcg.qnt` leaves out L5, and what the store is made of.
- `graph_flow_logged.qnt` leaves out: a crash during a shutdown, a crash while a component gives back its resource, the time while the process is down, and a buffer that changes its size.
- `README.md`: no model joins a change of a host with a logged graph while data flows.

## 3. The store

### 3.1 What the line of writes needs, in words

- **One write.** All of one step or of one other action, or nothing of it: the state that the component changed; its changes to its indexes and its archive; its delayed work (C10) and its result counters; its notices; its position at each input; its phase, switch, epoch, numbers and error; the position in the source's own log; each record that it sent, with its id; the records that left a buffer; the Graph Time.
- **Order.** The store has the first n writes, for some n. Never write 5 without write 4.
- **"The store has it."** The store has answered for that write and for each write before it, and no crash that the graph promises to survive takes it back. The answer can be for several writes at once.
- **What may be behind.** The store, by `stepsBehind` writes. The answers "accepted" and the reactions are behind with it. Nothing else.
- **Reading.** A component reads its own state and index with its own last step in it, whether that is stored or not. A step in progress reads its own changes.
- **At a restart.** Read the whole flow: components, positions, buffers with their records, epochs of removed components, Graph Time. The state and the indexes stay where they are and are read when they are needed.
- **Erasing.** All of one component, tied to one write.
- **Failure.** It says "stored", "not stored" or "I do not know". The third is real: a connection to Garnet that breaks. No model has it (README).
- **One owner.** Two processes on one log is damage. The store refuses the second.

### 3.2 Which store can give it today

| Store | It has | It lacks |
|---|---|---|
| `MemoryStore` of the core flow (`stored.rs`) | one whole write; a failure at a chosen write | everything that is not the flow; a hold; an end of the process |
| Memory indexes and `MemoryState` (`state.rs`, `component_stores.rs`) | undo of a step; a cheap snapshot | a life longer than the instance; one step with the log |
| RocksDB (`components/state-stores/rocksdb/src/provider.rs`, `session_state.rs`) | a real transaction; reads of its own changes; all indexes and an archive; a write-ahead log in order | one database for the graph: `create_indexes` opens one for each component; a place for the state and the log; an answer to "stored up to where" |
| Garnet (`components/state-stores/garnet/src/provider.rs`, `session_state.rs`) | a buffer of writes that reads see, sent as one `MULTI`/`EXEC` | keys of all components in one hash slot: the tag is for each component, so a cluster refuses a transaction over two; a place for the state and the log; a promise for a restart, unless the configuration says it |

RocksDB has `syncWrites`, and it is off by default. With it off, a commit survives the end of the process and not the loss of power. Rule L3 does not say which is meant (5.3).
The trait `StateStore` (`core/src/graph/indexes.rs`) gives an `IndexBundle` for one component. It has no write for a graph.

### 3.3 One transaction or two

**The rules say one.** L1: the step goes "whole: its state, its positions and what it sent". Page choice 30: "A step is stored whole in one store." With two, a crash between them leaves a half, and L4 forbids it. The core flow alone cannot see that half.

**The code could do it so (a proposal).**
- One store for each logged graph. Each component has its own part of the keys. The log has a part too.
- The step of a component opens a session on that store, as today. At the end the runner asks the flow for the step, puts the flow's write and the state into the same session, and commits.
- **The order is the hard part.** Two components work at the same time. The order of the commits must be the order of the steps in the flow. So the flow gives each step its number under the lock, and the commits go in that order.
- **The step is in the flow before it is stored.** If the commit fails, the graph is ahead of the store and cannot go back alone. The core flow already says so: after `StoreFailed` nothing goes on until `crash`.
- **With `stepsBehind` above zero** a component reads steps that are not stored. RocksDB: commit in order without a sync, which readers see at once, and count a write as stored after a sync of the write-ahead log. Then "behind" is about the loss of power. Garnet: the buffer that the session has already, kept until the server has answered. The first form is the simpler one. It gives real speed only if a write counts as stored after the sync (5.3).
- At `stepsBehind` 0 each step of the whole graph waits for the store. The benchmark of the gate shows the price. Several writes in one answer of the store are allowed only when `stepsBehind` is above zero.

### 3.4 The older durability: what not to keep, and what to learn

**Not to keep.**
- A choice for each component or each connection: `ComponentRecovery`, `RecoveryRequirement`, `RecoveryScope` (`graph/recovery.rs`). It breaks M1.
- A component that saves its own progress: `committed_progress`, `replay_progress`, `producer_progress.rs`, `source_progress.rs`. The graph has the positions.
- A copy of the changes for each connection, and an answer "admitted" from a pipe (`pipe/qos/`, `pipe/retained_store.rs`). A port has one buffer.
- `SharedStorageGroup` (`pipe/shared_storage.rs`): one producer and its journals. The one store is for the graph, not for one producer.
- A replay to a chosen subscriber (`replay_until`). The rules have L3 in its place.

**To learn from.**
- `TransactionGroup` in `core/src/graph/transaction_group.rs`: several owners in one session, a name space for each, and one interrupted transaction that closes the whole group. That is the rule for a failed write here too. It allows one processor only, so it is an example and not a part to reuse.
- The buffer of the Garnet session, and the task that ends a commit when its caller was cut (`commit_ended` in the runner, `spawn_blocking` in RocksDB).
- `inventory` and `erase_owner` of `StateStore`: how a store lists and erases what one owner has.
- The recovery tests of the pipes show real cases of a cut write. Read them before removal 27 deletes them.

## 4. Steps

A step is for one engineer, two to four hours. Sizes are estimates from the size of the files. "OW" means that a word of the owner is needed first. Files in one round are apart, except where a note says so.

| Step | What it does | Files it writes | Lines, tests | Before it | Beside it |
|---|---|---|---|---|---|
| 1 | The write leaves the core flow as a value and is confirmed or failed later; a part of the write for the caller; `ahead` 0 as a wait | `graph-flow/src/{log, stored, flow}.rs`, the calls in `graph_flow.rs`; `graph-flow/tests/flow/{logged, logged_run}.rs` | 400, 8 | 6.2 (note a) | 2 |
| 2 | The interface of the store of a logged graph (section 3.1), with a memory store and one set of tests that every store must pass | `core/src/graph/graph_log.rs` (new), `core/src/graph.rs`; a test module that the stores share | 500, 12 | | 1, 14 |
| 3 | Core flow: add, remove, connect and disconnect on the line; epochs of removed components are stored; the mistake "added again too early" is refused | `graph-flow/src/{graph_flow, world, graph, stored}.rs`; `tests/flow/logged_states.rs` | 600, 10 | 1, 6.2 | 5, 6, 8, 14, 17 |
| 4 | Core flow: begin from a store with data; a definition that differs from the store | `graph-flow/src/{log, world, graph_flow}.rs`; `tests/flow/logged_begins.rs` (new) | 400, 8 | 3; OW 5.4, 5.5, 5.8 | 7, 9 |
| 5 | The stored form of a record, its id and the caller's part of a write, with a version | `graph-runner/src/stored_form.rs` (new) | 350, 8 | 1 | 3, 6, 8 |
| 6 | RocksDB: one database for a logged graph; the log and the state; the end of a commit; "stored up to" | `components/state-stores/rocksdb/src/graph_log.rs` (new), `provider.rs` | 700, 8 | 2; OW 5.3 | 3, 5, 8, 14 |
| 7 | RocksDB: the indexes and the archive of all components in that database and in one session with the log | `components/state-stores/rocksdb/src/{session_state, provider}.rs` and the index files | 600, 8 | 6 | 4, 9 |
| 8 | Garnet: one tag for the graph, the log, the state, "I do not know" | `components/state-stores/garnet/src/*` | 700, 8 | 2; OW 5.3 | all but 2 |
| 9 | Runner: the flow with a log; the task of the store; every call can wait and be asked again | `graph-runner/src/{world, shared, runner, error}.rs`, `line.rs` (new); `tests/runner/logged.rs` (new) | 800, 8 | 3, 5 | 4, 6, 7, 8, 14, 17 |
| 10 | Runner: state, index, notices and flow in one write, in order; the reads see it | `graph-runner/src/{work, session, state}.rs`, `world/{commit, notices}.rs`, `world.rs` | 800, 8 | 9, 7 (note b) | 8, 14, 17 |
| 11 | Runner: the push waits; a reaction is an edge; a buffer waits | `graph-runner/src/{side, plan}.rs`, `world.rs` | 400, 8 | 10 | 8, 14, 17 |
| 12 | Runner: the load, the erasure and the complete restart | `graph-runner/src/world/load.rs` and folder, `work.rs`, `world.rs` | 450, 6 | 11 | 8, 14, 17 |
| 13 | Runner: begin from the store; a component comes with its data; the clock; events for write, accepted and crash | `graph-runner/src/{runner, world, shared, observed, lib}.rs` | 600, 10 | 4, 12 | 8, 14, 15 (note c) |
| 14 | The key `graph`, `with_graph`, the refusals of `stateStore` and of an object, the texts of the old keys, the schema | `components/contracts/src/definition.rs`, `definition/{entries, removed, schema}.rs`; `lib/src/definition/compile.rs` and folder, `export.rs`; the builder; `tests/management/graph_kind.rs` (new) | 600, 10 | removal 28; 6.10, 6.11 | 1 to 13 |
| 15 | DrasiLib: one store for the graph; no store of its own for a component; needs met by it | `lib/src/graph/{component_stores, component_type}.rs`, `ctl/data_flow.rs` | 600, 6 | 11, 14; removal 27, 29, 30; 6.5, 6.6, 6.8 | 13, 17 |
| 16 | DrasiLib: every follow can wait; a start with data; the switches; a removal; orphans on the line; the state of the store in `status()` | `ctl/{data_flow, start, stop, retire, shutdown}.rs`, `lib/src/management/pruning.rs`, `status.rs`, `lib_core/api.rs` | 800, 10 | 13, 15; 6.9, 6.13; OW 5.1, 5.2, 5.6 | 17 |
| 17 | Kit: the scripted store, with fail, crash, hold and a count | `components/scripted/src/{state_store.rs (new), script, lib}.rs` | 400, 6 | 2; the three words on the page (2.9) | 3 to 16 |
| 18 | Kit: `.logged()` and `restart()`; the recipe of a graph is kept, so it can be built twice | `components/test-graph/src/{setup, graph, lib}.rs` | 550, 5 | 16, 17 | |
| 19 | The rule tests of section 2 and the crash tests | `lib/tests/logged/*` (new); repairs where they fail | 1,200, 40 | 18 | 20a |
| 20 | 20a: take out what is left of the older durability. 20b: replay, benchmarks, headers, gate | 20a: `lib/src/graph.rs`, `lib/src/graph/recovery*`, if they are still there. 20b: `graph-flow/tests/runs`, the benchmarks, `lib/spec/*.qnt` headers (owner's yes) | 300, the replay | 20a: removal 25, 27. 20b: 19 | 20a: 19 |

**Notes.**
- (a) 6.2 and steps 1, 3 and 4 write `graph_flow.rs`. If 6.2 is not in, step 1 can begin with `log.rs`, `stored.rs` and `flow.rs`, and the calls in `graph_flow.rs` come last.
- (b) Step 10 needs a store that commits an index with the log. The memory store of step 2 is enough to begin. Step 7 is needed to end it.
- (c) Steps 9 to 13 are one line, because each writes `graph-runner/src/world.rs`. One engineer at a time. The same is true for `ctl/data_flow.rs` in 15 and 16.
- Step 14 can be ready early. It must not be merged before step 16. A host that writes `kind: logged` and gets a memory graph would lose data.
- Step 19 is more than one engineer's step. It can be cut into three files with no overlap: the edges and the line; the states and the removal; the crash runs.
- The plan has the RocksDB and Garnet stores "against the line of writes" at 10.4. So steps 6, 7 and 8 can wait for stage 10, and no step of the longest chain needs them: step 10 then ends with the memory store. I propose 6 and 7 in stage 7. The benchmarks of the gate need a real disk, and a real store shows early if the interface of step 2 is wrong. Step 8 can wait.
- The redb configuration store is out of the build until stage 10 (`Cargo.toml`, `exclude`). `MemoryConfigStore` (`management/memory.rs`) is private to the crate and each instance has its own. So `restart()` in step 18 needs a configuration store that lives longer than the instance. The kit gives one through the public trait `ConfigurationStore`, about 200 lines more. A real new process with a stored definition cannot be tested before stage 10.
- "Slice 5c" (the state of a component on disk in a memory graph, `component_stores.rs`) is no step here. It uses the same places in the stores. Do it after step 7, or step 7 is made twice.

**Which step is first.** Step 1. Every later step uses the form of the write: the store, the stored form, the runner. It changes one crate that the removal does not touch. Step 2 can begin on the same day.

**The longest chain** has 11 steps: 1, 3, 9, 10, 11, 12, 13, 16, 18, 19, 20b.

**Against the removal and stage 6.**

| Steps | Must be before | Can run beside | Wait for it, or work is thrown away |
|---|---|---|---|
| 1, 3, 4 | 6.2 (same file) | every removal step; 6.3 to 6.14 | nothing |
| 2, 5, 6, 7, 8, 17 | nothing | every removal step; all of stage 6 | 27 for 7 and 8: the outbox and the journals of the pipes go from the bundle, and need no copy in the new database |
| 9 to 13 | 6.2 | removal 23 to 30; 6.3 to 6.14, unless 6.12 repairs the runner | nothing |
| 14 | removal 28; 6.10 (same files); 6.11 (the object that L5 refuses) | removal 23 to 27 | 28 |
| 15, 16 | removal 27, 29, 30; 6.5, 6.6, 6.8; for 16 also 6.9 and 6.13 | 6.12, with care for `data_flow.rs`; 6.14 except `pruning.rs` | all of them: the same functions of `ctl/` |
| 18, 19 | nothing more | 6.14 | nothing |
| 20a | removal 25 and 27 do most of it | | |

So steps 1 to 13 and 17 can begin while the removal and stage 6 go on. Only 14 to 16 wait for them.

## 5. What the models do not decide

**5.1 The switch to a staged object in a logged graph.** A change replaces `big-orders`. UF2 and G6: the component keeps its data, or begins again, as it answered. LG2: a new object of a component that stayed goes on, with no exception. No model joins the two (`README.md`; rules, section 12). The core flow refuses an exchange in one step. What follows: when the answer is "keeps its data", LG2 and G6 agree, and it goes on. When the answer is "loses its data", the words of LG2 and G6 differ. The first sentence of G6 says that a component that has lost its data begins again, and a complete restart is on the line already (A14, B6). Whether that is the answer here: no answer in the models. The put-back after a loss is open in the same way.

**5.2 Whether a call of the user returns only after `disk` has the request.** There are two kinds. For the definition, for "is to run" and for the switch, LG5 says that the configuration store keeps them at once. So `apply`, `start_component` and `stop_component` return as they do in a memory graph. For the switch, A14 also puts the command on the line. Then a crash can take the command back from the flow and not from the configuration store, and the flow is told again. Whether `set_flow` returns before the line has the command: no answer in the models. Today `set_flow` stores nothing at all, and question 3 of the page (is the switch still off after a restart?) is with the owner. A13 says yes.

**5.3 What "the store has it" survives.** The model's crash is the end of the process. Whether an accepted change must survive a loss of power: no answer in the models. It decides whether RocksDB must sync, and what `stepsBehind` is worth (3.3).

**5.4 The Graph Time of a new process.** The stored writes have a Graph Time. The core flow never turns it back (`awake`), so there the new time is at least the stored one. The rules page names the Graph Time (C8) and says nothing of a restart. How far it jumps, when the process was down for a night, and whether the window of a join is over then: no answer in the models. The header of `graph_flow_logged.qnt` leaves the time out.

**5.5 What a source was told, in a new process.** The core flow keeps `accepted` in memory. A new process knows what the store has, not what was answered. A push that is stored and whose answer was lost looks like a new one when the source pushes it again. A source with a position in its own log can compare (page 1.6, `as_of` and the state in the same step). For any other source: no answer in the models. Question 5 of the page, about a change that comes twice, is near it.

**5.6 A store that fails.** The core flow refuses everything until `crash`. The model has no such failure, and the README says that a write that is neither confirmed nor refused is not covered. What the host sees, whether the graph ends or tries again, and whether each component is Failed: no answer in the models. The page has only `PushError::Store`.

**5.7 A running graph that changes from memory to logged, or back.** Question 2 of the page, not answered. The page recommends that every component begins again. A change of `stateStore` or of `stepsBehind` in `graph` has no text anywhere.

**5.8 The count of builds of a component (`born`).** The core flow has it to know that an object is a new one. In a new process every object is new, so the count could begin again. The plan says that the owner decides it. No answer in the models.

**5.9 The identity of a component's data across processes.** The rules say "a component that stayed in the graph" (LG2) and "added again" (LG3). They do not say what makes it the same one in another process. The code has an answer for the definition: the same name, kind and group keep the `ComponentId`, and the configuration store keeps it. What follows from LG5: the data belongs to that `ComponentId`. Not answered: an instance with no lasting configuration store. There the compiler can give a new random id at each start (`definition/compile.rs`), and then `disk` has data that no component owns. LG3 would erase it. A host that writes `kind: logged` in a file and keeps no configuration would lose its data at each start. Ids that are derived from names exist in the compiler (`Allocation::Predictable`). Also open: a rename; settings, ports or inputs that changed while the process was down.

**5.10 Two stores and a crash between them.** The configuration store and the store of the log are two. LG5 makes this right for the definition: it is ahead of the log, and the flow follows it after the crash. A removal and an adding again, both before the crash and with the same name, look like no change at all if the id is the same. In DrasiLib a new component gets a new id, unless the user writes one or the ids are predictable. For those cases: no answer in the models.

**5.11 A reaction that did its work and whose step was not stored.** It gets the record again, with the same id (A16). The rules allow it. The README says that what the outside of a reaction gets again is not covered. The author can use the id. No more follows from the models.

**5.12 A component in the middle that tells an outside system.** Part 3 of `decisions.md`, line A3, counts it as an edge. That line was Claude's and not the owner's, and the rules page does not have it. No answer in the models. The code of step 11 takes the role and so gives only a reaction the wait.

**5.13 Delayed work and notices.** The models have neither (rules, section 12, C10). What follows from L1 and C6: they are part of the step, so they are in its write. Their own ports are ports, so their records are in the log.

**5.14 A crash during a shutdown or an erasure.** The header of `graph_flow_logged.qnt` leaves the shutdown out. For an erasure that is one write, or a marker and later work (2.8), L4 gives the answer. For the shutdown the rules give one also: only a removal erases, and the next process begins as after a crash. No model checked it.

**5.15 A store that is changed or taken out.** The user edits or removes `disk` while the logged graph uses it. The code refuses a change of a store that is in use (choices). A removal of the store of the log is a change of the whole graph. No answer in the models.

**5.16 Isolation groups.** Question 4 of the page, with the owner. If they stay, each group has its own log, says the page. Two logs are two moments after a crash. L4 is about one graph.

**5.17 A load and `stepsBehind`.** In the model a load is a beginning and an end. In the code it is many writes. Whether each counts as a step of L2: no answer in the models. Each count is safe for the rules. It changes only the speed.

## 6. What I could not confirm

- The engineer's report on the runner's part for a logged graph, "seven items" (plan, 3.5). It is not in what I may read. The gaps of the runner here are from my own reading.
- That a second open of a RocksDB path fails in all cases, and how Garnet behaves with two processes on one log. I did not look for a guard in either.
- That commits of a `TransactionDB` that are made in one order without a sync are recovered as a first part of that order. I take it from what the write-ahead log is for. Step 6 must test it.
- That one database with many components is fast enough. No number was measured.
- The names of all callers of the flow's refusals in the runner. I read the main paths: `push`, `next`, `finish`, `begins`, the load, `report`, `command`, `resize`, `tick_to`.
- How much of the recovery and pipe code is still used in a build. I searched the names in `lib/src` and `components/*/src`, and did not build. `components/host-sdk` still names `ComponentRecovery` and `SharedStorageGroup`. The root `Cargo.toml` has it in its `exclude` list, so it is not in the build now.
- The bodies of the pipe and recovery folders, apart from `graph/recovery.rs` and `pipe/shared_storage.rs`. Section 3.4 is about their contracts.
- The result of `rule_tests.py`. I read the script and the test names, and did not run it.
- The sizes of the steps. They are estimates.
- Anything about changes made after merge 25. The state of removal 23 to 30 is as that tree shows it: `graph/pipe`, `graph/recovery`, `graph/output` and the registry are still there.
