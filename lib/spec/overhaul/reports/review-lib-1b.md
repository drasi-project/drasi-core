# Review of the controller on the new runner (slices 1a and 1b)

By reading only: no build and no test was run. So "SURE" means that I followed each step of the path in the code, and not that I saw it happen.

Line numbers are those of the frozen copy `.overhaul/review/lib-1b/`. `C/` is `lib/src/graph/engine/controller/`. "The list" is the controller's list in `graph-runner/src/lib.rs`, lines 26 to 146. "Slice 2" and "slice 3" mean that `plan.md` (lines 710 and 711) names the work for that slice in general words; I say so where it is the case.

## The findings

| No. | Kind | The finding in one line | Place | Rule or list item |
|---|---|---|---|---|
| 1 | wrong | A failure during the drain of a stop is erased: `stop()` answers success, state Stopped, nothing to fix | `C/drain.rs:243-245, 385-387`, `C/stop.rs:282-283`, `lib/src/graph/component/lifecycle.rs:706-712` | list "Stop all with a drain"; P3, P13 |
| 2 | breaks a rule | After every failure of the work the hook `stop` is told `Drain` | `C/launch.rs:1090-1094`, `C/data_flow.rs:144-146` | list "A failure"; G4, G9 |
| 3 | wrong | A reader that has run and gets another input keeps its old sender | `C/data_flow.rs:253-256, 304-313`, `C/reconcile/preview.rs:1065-1107` | list, line 111 (K2) |
| 4 | wrong | A producer that is removed and added again gets a new id, and its reader stays Blocked | `C/data_flow.rs:253-274, 309`, `lib/src/builder.rs:703` | P5 |
| 5 | wrong | After a drain that reached its time limit, Running is published while the runner still drains | `C/drain.rs:132-150, 260-262`, `C/data_flow.rs:485-497` | list, lines 73-74; P13 |
| 6 | wrong | An object found damaged in `recover` is published as Stopped, with nothing to fix | `C/launch.rs:1085-1087`, `lifecycle.rs:693-702`, `C/completion.rs:124` | list "A damaged object"; P13 |
| 7 | small | `recover` writes a failure to the log only | `C/data_flow.rs:568-571` | P13 |
| 8 | small | The mode of the hook and the end of the work are decided at two different times | `C/data_flow.rs:490-496`, `C/launch.rs:1065` | G4 |
| 9 | hard to use | `rests` before every `runs` turns off the runner's guard for a forgotten hook `stop` | `C/data_flow.rs:474-480` | list, line 137 (`NotAtRest`) |
| 10 | hard to use | A contract component without a link falls back to the older path without an error | `C/launch.rs:686, 1009, 1083, 1104, 1159` | - |
| 11 | hard to use | `disposed` says Ok for an object that the runner still has | `C/data_flow.rs:589` | list "A removal" |
| 12 | hard to use | `follow` clears the reason why a component is not in the runner | `C/data_flow.rs:277-281, 292` | list "Add" |
| 13 | hard to use | Who asks for a start is guessed from the count of retries | `C/launch.rs:276-280` | G9 |
| 14 | weak test | Eight tests that can pass although the thing they name is broken | `lib/tests/management/new_data_path.rs` | see section d |
| 15 | leftover | Code that can no longer run, and temporary code that names no slice | `C/drain.rs`, `C/launch.rs`, `component_type.rs:30-32` | see section e |

## a. The calls of the runner against the list

### 2. After every failure of the work the hook `stop` is told `Drain`. SURE

This is wider than the known open item, which names a failed start and an aborted recovery. Slice 2 names it ("`Abort` after every failure").

1. A step of `email` returns an error. The runner sends `Event::Failed`, then `Event::WorkEnded` with `EndedBy::Failure`.
2. `deliver` throws `ended_by` away (`C/data_flow.rs:144-146`, the `..`).
3. `link.work` returns the error. `fail_operation` queues the stop (`C/completion.rs:610-613`), and `advance_stop` launches it.
4. `C/launch.rs:1090` picks `Abort` only when the slot is damaged. An ordinary failure does not damage it (`C/instance.rs:346-352`). The hook gets `StopMode::Drain`.

What a host sees: the component is Failed, as it should be. The author of the component sees a drain after a failure, and can do work that belongs to an orderly end, such as sending a last batch.

The model says the same as the list: `stopMode` in `component_state.qnt:425` is Abort when a failure is on record.

Smallest fix: keep `ended_by` in `Mail` and on the lease, and take the mode from it. `EndedBy` says already which hook comes next and with which mode (`graph-runner/src/event.rs:68-77`). This settles finding 8 too.

### 3. A reader that has run and gets another input keeps its old sender. SURE

Slice 3 names `connect` at the commit. Until then the change is accepted, and not refused, so I report it.

Example: `email` reads `big-orders` and has run. The definition changes to `inputs: [orders]`.

1. The input is not part of the settings of a contract component, so `definition_changed` is false (`C/reconcile/preview.rs:852`). `binds_inputs` is false for it (the default, `specification.rs:1099`), so lines 1065-1107 do not replace it either. `email` is paused, and its object stays.
2. `follow` asks the runner to disconnect `big-orders`. The runner refuses, because the object of the reader has run. `follow` keeps the old connection (`C/data_flow.rs:253-256`).
3. `runner.connect` for `orders` is refused: the IN port has a sender. It goes to `unconnected`.
4. `realize` records `ConnectionRefused` (`C/reconcile/realize.rs:427-437`), and `email` is Blocked.

What a host sees: `apply` is accepted, then `email` is Blocked, and the cause is that its port has a sender. The definition shows one sender that fits, so the words help nobody. `email` stays so until its object is gone.

The same with the input only taken away (`inputs: []`): step 2 is the same, no connection is refused, and `resume` starts the work again (`C/reconcile/waits.rs:381-412`). `email` then goes on getting the records of `big-orders`. For this half: SUSPICION, because I did not read whether the definition refuses a reaction without an input. A test with `inputs: []` settles it.

Smallest fix: in the preview, put a contract component in `replace` and `pause` when an edge into it comes, or goes while its producer stays. That is the row of the list: stop, `dispose`, `object_gone`, `connect`, build, start. Do not turn on `binds_inputs` for this: `update_planning.rs:1027-1037` then refuses the change without the `replace` directive.

### 4. A producer that comes back gets a new id, and its reader stays Blocked. SURE

1. `big-orders` is removed. `email` is stopped and Blocked, and keeps its object. That is right (P5, G5).
2. `runner.remove(big-orders)` is refused, because `email` reads it. The member and the connection stay. That is right too.
3. `big-orders` is added again under the same name. Ids are random unless the host asks for predictable ones (`lib/src/builder.rs:703`), so it is another component for the runner. With predictable ids the same happens when its settings changed, because the id contains their fingerprint (`definition/compile/predictable.rs:57-74`).
4. `runner.connect(email <- the new big-orders)` is refused: the IN port has a sender, the one that left.
5. `email` stays Blocked. P5 says: "It starts again when the producer is in the graph again."

With predictable ids and the same settings, the id is the same, the old place is used again, and it works.

What a host sees: the producer runs, the reader is Blocked, and the cause speaks of a sender that is not in the definition.

Smallest fix: the one of finding 3. The new edge puts `email` in `replace`, its object goes, and `follow` can then disconnect the old sender and remove it.

### Read and found right

- **Add**: `add` before `connect` before `graph_side` before `built(false)`, on both ways into the graph (`C/deploy.rs:27`, `C/reconcile/commit.rs:616`).
- **Start**: hook `start`, then `runs`. When `runs` is refused, the object is back in the slot and the failure leads to the hook `stop`.
- **Stop all**: the order is that of the data (`C/drain.rs:408-414`). All members drain first, and the hooks `stop` and the calls of `rests` follow (`C/drain.rs:490-495`). The list has them for each component before the next one. I found no loss from this.
- **Replace and remove**: a component that a change removes, replaces or restarts drains; the others pause (`C/reconcile/execute.rs:236-243`).
- **Removal**: `leaves` for an erase after a removal, else `object_gone`, and both before `remove`.
- **Close**: after every object is disposed (`lib/src/graph/engine.rs:585-589`).

## b. Cancelling and racing

### 1. A failure during the drain of a stop is erased. SURE

Example: the host calls `stop()`. `email` still has orders in its buffer, and one of them fails.

1. `stop()` leads to `begin_drain` (`C/handle_requests.rs:326-329`). `email` is Quiescing, and the runner drains.
2. The step fails. `link.work` returns the error. `fail_operation` records the failure, publishes Stopping and queues the component's own stop.
3. `advance_drains` checks for a failure only for a member in `group.waiting` (`C/drain.rs:244`). Nothing fills `waiting` any more, so the check never sees one. The member is dropped from `pending` like one that is finished (385-387).
4. `begin_stop` follows. It removes `propagated_stop` and `failure_stop` (`C/stop.rs:282-283`), so the stop counts as one of a person.
5. The hook `stop` succeeds. `record_stopped(Stopped)` clears a failure of the processing (`lifecycle.rs:706-712`). If the component's own stop ran first, `acknowledge_stop` clears it (`C/stop.rs:333`).
6. The outcome is `Stopped` for every member (`C/completion.rs:464`), and the report is `Completed`.

What a host sees: `stop()` answers Ok, every component is Stopped, and `needs_fixing` is empty. An order that was accepted was not handled. `stop_component` goes the same way.

The list says "When no `Event::Failed` came, each record was done", so the controller must pass on that one did come.

About the state: in the model a stop request for a component that is already Failed does clear the failure (`requestStopFailed`). Here the request came first and the failure after it. For that order the model goes Quiescing, Stopping, Failed.

Smallest fix: in `advance_drains`, look for a recorded failure of each selected member that is no longer processing, and carry it into the stop group, so that its outcome is `StopFailed` and the failure stays on record. The hook then gets `Abort` (finding 2).

### 5. Running is published while the runner still drains. SURE

Known in part: the brief names the wait and the error of `shutdown()`. This is what `stop()` leaves behind.

1. A step of `email` does not end. The drain reaches `cleanup_timeout`: `fail_drain`, then `resume_quiescing` (`C/drain.rs:260-262, 132-150`).
2. `resume_quiescing` sets `quiesce` to false and publishes Running.
3. The runner cannot take back a `stops`. And `link.work` looks at `quiesce` only once (`asked`, `C/data_flow.rs:485-497`), so it does not hear the change, and not a later request either.

What a host sees: `stop()` returns an error and `email` is Running. It takes nothing new. A second `stop()` waits for the limit again, because no `stops` with Abort is ever sent. Only the shutdown gets the object back.

If the step ends later, the graph starts the work again by itself (`C/completion.rs:353-366`), and nothing is lost.

The model has Quiescing to Running for a withdrawn request. The state is allowed; it is just not true here.

Smallest fix: at the time limit do what the list says for a drain: `stops` with `StopMode::Abort`, the hook `stop`, and the state from that. For this `link.work` must be able to hear a second request, with its mode.

### 6. An object found damaged in `recover` is published as Stopped. SURE by the code, and rare

It needs an operation that was cancelled while the runner had the object, and a panic of the step at that time.

1. The Stop calls `recover`, which returns the panic. `C/launch.rs:1085-1087` puts it in the slot (`quarantine`), and the Stop goes on and succeeds.
2. `C/completion.rs:124` checks the slot for damage, but not after a clean-up.
3. `record_stopped` looks at `node.failure` (`lifecycle.rs:694-702`). Nobody set it, so the state is Stopped.

What a host sees: Stopped, nothing to fix. The next start answers `StartFailed` (`C/start.rs:199-203`), with the panic of an earlier time.

Smallest fix: after a Stop that succeeded, when the slot is damaged and no failure is on record, record the damage. `C/completion.rs:70-100` has that code for a cancelled operation.

### 7. `recover` writes a failure to the log only. SURE, small

`C/data_flow.rs:568-571`. The failure came at the same moment as the cancel, so it was in the mailbox, and only the log has it. A host never sees it. Return it with the damage, and record it as in finding 6.

### 8. Two decisions at two times. SUSPICION, small

`link.work` reads `pauses` when the request comes. `C/launch.rs:1065` reads the same flag again after the work has ended. When a stop follows a pause request in between, `pause_for_drain` changes the flag (`C/drain.rs:80-82`). The work was then ended by a pause, without a drain (G4), and the hook `pause` is left out. To settle it: hold a step, ask for a pause, then for a stop, and look at the records and the hooks. With `ended_by` (finding 2) there is one decision.

### Read and found right

- The mailbox loses no wake, and it belongs to the component and not to the operation. A cancelled operation loses no object: `recover` finds it.
- No lock is held over an `.await` in `data_flow.rs`.
- An event for a component that has left cannot carry an object, because `remove` is refused while there is one.
- No object is disposed twice: `lease.disposed` guards it, and `object_gone` has the number of the object.
- `stop()` and `shutdown()` have a deadline on each wait, and I found no wait without one. A second `stop()` or `shutdown()` waits for the lock of the first one, within its own deadline (`lib/src/lib_core.rs:836-843, 963-970`).

## c. What a host is told

Findings 1, 3, 4, 5, 6 and 7 are of this section too.

- P4 and P13: a failure stops no other component by default. `propagate_failure` and `fence_producer_on_failure` are false (`lifecycle.rs:1086-1087`), and only an entry that sets them changes this. Slice 2 takes them away.
- A refusal at `build()` has its place and usable words for the settings, a need, a reference, starting data, a mix of the two forms, two senders for one port, and a cycle. I found nothing wrong here.

## d. The tests in `new_data_path.rs`

### 14. Weak tests. SURE for what each one checks

| Line | Test | What it does not see | What to add |
|---|---|---|---|
| 557 | p13, a failed step | the mode of the hook `stop`, so finding 2 passes | `With::Stop(StopMode::Abort)` for `email` |
| 600 | s5, tried again | that a second start happened | `Hook::Start` twice |
| 617 | p3, a panic in a step | both answers are thrown away (`let _ =`); no count of `Stop` and `Dispose` | the answers, and one of each hook |
| 647 | p14, a shutdown without a stop | it pushes an order and does not check that `email` got it | `ids(email) == ["1"]` |
| 667 | p14, a step that hangs | only that there is some error | the component in the error (with slice 2) |
| 691 | p10, leave and come | "while the orders flow", but the only push is after the change, so `email.records().is_empty()` cannot fail | push before, during and after the change |
| 341 | p10, a removal | only that the hook was told `Erase` | that a component added again begins empty |
| 506 | g4, a stop delivers | it can pass without a drain, when the 50 orders are done before the stop. SUSPICION | hold the first step of `email` until `stop()` is called |

### Paths that no test in this file reaches

- A failure during the drain of a stop (finding 1).
- A reader whose input changes (finding 3); a producer that is removed and comes back, with a reader (finding 4).
- A `stop()` that reaches its limit, and the next `stop()` (finding 5).
- An operation that is cancelled while the runner has the object, with and without a panic (findings 6 and 7).
- A reader that lost its place, the refusal of the graph's start, and the person's start (G9).
- `run` that returns an error; `runs` that is refused.
- A pause and a resume of a contract component with records in its buffer (`plan.md` names this one).
- A second `stop()` or `shutdown()` beside the first one.
- A hook `stop` or `dispose` that fails or does not end.
- A failure of `big-orders` while `email` finishes what it had (S1).

## e. Leftovers and duplicates

### 15. SURE that this code cannot run

- `C/drain.rs:264-354`: `feedback` is always `None` (line 41-43).
- `C/drain.rs:416-484`: `drains` is always empty, so all after line 431 is dead. With it go `complete_drain`, `DrainCompletion`, `drain_futures`, `waiting`, and the check at 243-259. **Do not delete that check without a new one: it is the one that finding 1 needs.**
- `C/launch.rs:197` and `807`: `journals` is always empty. `773`: `progress_fence` is always `None`.
- `C/drain.rs:102-107`: the comment speaks of sends that block on a reader. A sender of the new path never waits (S3).

Most of these places have the mark "STILL GRAPH", and `lib/src/lib.rs:17` gives step 5.0c for them. That is a step and not one of the ten slices. Temporary code that names no slice: `lib/src/graph/component_type.rs:30-32` ("for a time only") and `definition/compile/inputs.rs:567-586` (the two forms, and the isolation groups). The check for starting data (466-491) does name slice 4.

Duplicates: nothing found that matters.

## f. Easy to get wrong later

### 9. `rests` before every `runs`. SURE

`C/data_flow.rs:476`. The call is there for a drain that was withdrawn. It is made for every start, so the runner can never answer `NotAtRest`, which is its guard for a controller that forgot the hook `stop`. Call `rests` only when the last work ended by `EndedBy::Stop` and no hook followed.

### 10. A silent way back to the older path. SURE that it is possible in the code; I found no path today

`if let (Some(link), Some(held))` with an `else`, or with nothing. When a contract component has no link, line 1009 goes to `run_node`, and lines 686, 1083, 1104 and 1159 leave out `built`, `recover`, `rests` and `disposed`. An object could then stay with the runner, and nobody would know. Give both in one value, made once: `None` for the older form, both for the contract, and an error for one without the other.

### 11. `disposed` accepts `WithTheRunner`. SURE; I found no path today

`C/data_flow.rs:588-589` has one arm for "the runner never knew it" and for "the runner still has it". The second one is a mistake of the controller. Return an error for it.

### 12. `follow` clears a real reason. SURE by the code; I found no way to reach it today

When `runner.add` is refused, the member is kept with its ports and the reason (`C/data_flow.rs:292-301`). At the next change the ports are equal, so the reason is cleared (277-281), and `add` is not called again. The next build then says that the graph has no such component. Today the needs that `add` refuses are refused at `build()`. With slice 5 (`RunnerError::Lacks`) this becomes real. Keep in the member whether the runner has it, and call `add` again when not.

### 13. Who asks for a start. SUSPICION; I found no path that does harm

`again` is "it was paused, or the count of retries is above 0" (`C/launch.rs:280`). A start that the graph makes for another reason, with a count of 0, goes as `StartedBy::Person`, and only that may end the error of G9. Today a waiting start is not made for a component with a failure on record (`C/additions.rs:261`), and that protects it. Slice 2 names it ("who asks for a start"). Put it in the start group, and take it from there.

## What I did not read

- In `graph-runner/src/`: `world.rs` before line 420, `world/load.rs`, `world/commit.rs`, `world/notices.rs`. So I did not check the runner itself, and take its documentation as true.
- In `C/`: `wiring.rs`, `graph_control.rs`, `operations.rs`, `reconcile/prepare.rs`; of `preview.rs` the lines before 440 and after 1400; of `shutdown.rs` I read all, and of `event_loop.rs`, `compatibility.rs`, `observations.rs` and `instance.rs` parts.
- `lib-AGENTS.md`, and the crate of the scripted components beyond its list of calls. So I did not check that a script records what a test needs.
- `component_state.qnt` after line 1170 (the checks of the model).
- The management code beyond the parts that plan a change of inputs.
