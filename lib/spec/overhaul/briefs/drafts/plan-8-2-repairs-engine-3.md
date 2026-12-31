# Plan 8.2, repairs in the engine, step 3: a change meets an operation

## What this step is
The example: `orders` -> `big-orders` -> `email`, with the store `disk`.

**Today.** A change can meet something that goes on: a hook that runs, an exchange of an object, a reader that
loses its place. Then the engine gives the change up (2, 18), starts from a wrong state (20), answers a stop
with an internal error (22), ends an all-or-nothing change too early (c5), or lets a reader run on without its
sender (15). A reader gets a new object when its sender is back twice (16, 21).

**The design.** A step of the model is whole, so there is no "in between" there:
- T3, P9: a removal is valid in every state (`requestRemove`, `retire`). A stop names a component, not its
  object (`requestStop`). The actions are in `component_state.qnt` and `unit_change.qnt`.
- P5: a reader whose producer leaves is stopped and is Blocked: `lostInput`, `settle`.
- Rule 50 of the unit: an old object runs on when the new one cannot be built. P5 is stronger: `settle` looks
  only at the senders, and not at the staged object.
- UF4, UF5, G9: settings go to an object that works or rests (`updateDue`, `onSameObject`). One that is Failed
  gets a new object (`needsNew`).
- Unit rule 55, UF5: a failure of a changed component puts an open change back before any other step
  (`failsTheChange`, `noticeDue`, `urgent`).
- K2, choice 37: a reader whose sender comes back is the same object.

No action of a model has exactly the "in between" of 2, 16, 18, 20, 21 and 22. For these the rules in words
count ("Decided for you", 1). 15 (`settle`) and c5 (`noticeDue`) have an exact action.

**This step makes** these cases end as the model does. **The next step** is the logged graph in the random
runs (plan.md 8.2 (e)), after stage 7. {main: what else is in work, and in which files}

**The cut that I propose: two parts.**
- **Part 1, tasks 1 to 7: needs none of the contended files, so it can start at once.** By my estimate 150 to
  300 lines in 8 to 10 files of `lib/src`, plus tests. The trial patches I, K and M are 10 to 25 lines each.
- **Part 2, tasks 8 and 9: needs `controller/data_flow.rs`.** By my estimate 20 to 60 lines there, plus tests
  and two checks of the kit. Before or after the small step for the logged graph, not beside it.

## What is there
`ctl/` is `lib/src/graph/engine/controller/`, `rec/` is `ctl/reconcile/`, `runs/` is
`components/test-graph/tests/random_runs/`. All of this is read in the tree of merge 81; nothing was run.

- **Finding 2, a removal during a change.**
  - `Command::ReconcileComponents` (`ctl/event_loop.rs`) makes a preview and calls `settle_exchanges`
    (`rec/waits.rs`) until nothing goes on. For all touched components that one waits only for an exchange
    (`holds_starts`). For a running hook, `conflicts` and `failure_stop` it looks at `preview.update` only.
  - So for the removal of an `orders` that starts, `execute_reserved` (`rec/execute.rs`) gives
    `OperationInProgress` (`conflicts`, `failure_stop`) or `StaleGeneration` (`epochs`). So can
    `pause_reconciliation` (an operation that is not `Process`) and `commit_desired` (`rec/commit.rs`).
    A resource of the plan that has a task gives `OperationInProgress` too.
  - `Driver::realize` (`lib/src/management/runtime/driver.rs`) writes that into `status.error`, for good.
- **Findings 18 and 20, a reader that fails while it gets a live setting.**
  - `execute_reserved` waits in `prepare_owned` after its checks. Meanwhile `big-orders` can lose its place,
    and its `stop` begins. `commit_desired` needs the lease of an updated component that does not work:
    `take()` gives `OperationInProgress`, and the change is given up (phase `Binding`).
  - After the commit the code is right: `update_component` (`rec/realize.rs`) waits for the `stop` and gives a
    Failed component a new object (`switch_to`).
  - 20: the report on the causes (`.overhaul/reports/d82-causes.md`) puts its rare failures down to 18. One
    failure, "the graph does not settle", 1 in 60 runs, is not explained (plan.md 8.2 (c2)).
- **Finding 15, a reader built beside whose sender leaves.** At its end, `preview_with_updates`
  (`rec/preview.rs`) takes each member of `beside` out of `restart`. So `big-orders` is not stopped when
  `orders` leaves in the same change. When its new object cannot be built, the old one runs on alone.
- **Finding 22, a stop that meets an exchange.**
  - `HandleRequest::validate` (`ctl/handle_requests.rs`) and `member_indices` (`ctl/dependencies.rs`) give
    `StaleGeneration` when the object is another one than at the request.
  - `complete_exchange` (`ctl/switch.rs`) moves only the requests that are in the queue already
    (`is_of_the_new_object`). One that is still in the channel, or is sent later with an old handle, is lost.
  - `Runtime::stop_component` and `Runtime::start_again` (`lib/src/graph/runtime.rs`) have the same check, and
    `Runtime::stop_all` reads the generations from a publication. So a stop of the instance can be lost too.
  - A component that is added again gets another ID (`lib/src/graph/runtime/tests.rs`), so the ID names it.
- **Point c5, a place lost in the switch.** `Operations::is_applied` (`ctl/open_change.rs`) is true when the
  start of the new object has returned. The runner tells the lost place only when the work begins (`runs`,
  `graph-runner/src/world.rs`), and the graph fails `big-orders` when that work has ended. In between, the
  driver ends the change (`ends_the_change`). `FlowView::has_followed` (`ctl/data_flow.rs`) exists already: it
  is false while a Running component does not work yet, or while the end of its work is not read.
- **Findings 16 and 21, a sender that comes back twice.**
  - `Places::follow` (`ctl/data_flow.rs`) forgets an input when `runner.disconnect` succeeds. The runner
    refuses that only for a reader that holds a place. After the first return, a stopped or Failed reader
    holds none, and neither does a running one that has not begun to read (its switch is off: 21).
  - So at the second leave the input goes. Then `has_input` and `comes_back` do not find it, and the preview
    sees another set of connections (`other_set`). The reader begins again with a new object (against K2).
  - 16: that object ends the failure of a Failed reader. 21: it cannot be built, the old one reads nothing.
- **The third sighting is repaired already.** `has_begun_or_is_ready` (`ctl/switch.rs`) leaves out a switch
  whose `stop` failed. The tests `p12_a_new_object_waits_for_a_stop_that_failed` and
  `p5_a_sender_leaves_a_reader_whose_stop_failed` (`lib/tests/management/until_its_way_out.rs`) are close to
  it. None has the exact case of the report: a `stop` that panics in a switch, and then the removal.
- **`External`.** `open` (`ctl/open_change.rs`) still looks for a component without a specification and fails
  the change. In `lib/src` outside tests, two places make the variant: the reader of stored records
  (`lib/src/management/change.rs`, a record with a `binding`) and `lib/src/graph/engine/topology.rs`.
- **The shutdown.** `DrasiLib::shutdown_inner` (`lib/src/lib_core.rs`) makes one `OperationDeadline`. Under
  it, `Entry::shutdown` (`lib/src/graph/instance.rs`) calls `Graph::dispose`, which makes its own, and
  `Graph::execute` makes a third for "run cleanup" (both `lib/src/graph/engine.rs`). Still open.

## Tasks
Part 1. "Contended: none": none of the files that main named.

1. **A change waits for each operation that it meets (2).** A removal, a replacement or a restart of a
   component that starts, stops or fails waits for the end of that hook, and is then carried out. So does a
   change whose resource has a task. A build that goes on is still cut by a removal. A `stop` that failed for
   good is not waited for. Files: `rec/waits.rs`, perhaps `rec/execute.rs`, `ctl/event_loop.rs`. Contended:
   none. Hint: patch I in `.overhaul/scratch/d82/patches/`; it does not cover the resource.
2. **A component that fails just before the commit does not end the change (18, 20).** The commit waits until
   its `stop` has returned; then it is Failed and gets a new object. The graph settles. An error at that place
   comes after hooks `stop` have run, so it must go into the report, with the paused members resumed, and not
   out of the function. Files: `rec/waits.rs`, `rec/execute.rs`. Contended: none. Hint: patch M.
3. **A reader built beside whose sender leaves is stopped with a drain and is Blocked (15).** Its new object
   is built or not, as before. When `orders` is back, `big-orders` starts. File: `rec/preview.rs`. Contended:
   none, by reading. Hint: patch K.
4. **A stop names the component (22).** A stop of `orders`, or of the instance, that meets the exchange stops
   the new object, and no host reads `StaleGeneration` for it. A handle of a removed component still gets that
   error. Files: `ctl/handle_requests.rs`, `ctl/dependencies.rs`, `lib/src/graph/runtime.rs`. Contended: none,
   as long as `is_of_the_new_object` stays (its caller is in `ctl/switch.rs`).
5. **An open change ends only when the graph has followed the flow (c5).** A place lost in the switch by a
   component that keeps its data is a failure of the change: it is put back. After the graph has said
   "applied", a failure is the component's own, as today. File: `ctl/open_change.rs`. Contended: none, if
   `has_followed` is enough as it is.
6. **The check for `External` in `open` goes**, the variant stays. `ctl/open_change.rs`. Contended: none.
7. **One time limit for a shutdown (c4).** The instance hands its deadline down; the end of the run and the
   dispose of the graph count in it. `Graph::dispose` without an instance keeps a limit of its own. Files:
   `lib/src/lib_core.rs`, `lib/src/graph/instance.rs`, `lib/src/graph/engine.rs`. Contended: none.

Part 2:
8. **A reader keeps its object each time its sender leaves and comes back (16, 21)**: stopped, Failed, or
   running with its switch off. A Failed one keeps its failure. The flow remembers the input while the sender
   is away, and forgets it when the reader leaves, gets another object, or does not name the input any more.
   Contended: **`controller/data_flow.rs`**; `data_flow/logged.rs` by reading not. Hint: patch F, made against
   an older `follow`; it does not show the last case ("does not name it any more").
9. **The two checks of the kit for 16 are strict again** (table below). `runs/checks.rs`. Contended: none.

With each repair, its `#[ignore]` goes and its case goes back into the runs (`runs/findings.rs`,
`runs/run.rs`): for 2, the wait in `without_the_findings`, and `is_given_up`; for 15, `is_left_out`; for 18,
20 and 21, their arms of `ends_with`, and for 20 also `never_goes_on`; for 22, `is_lost_in_an_exchange`.

The checks that `e2` made weaker (`runs/checks.rs`):

| Check | Now | After this step |
| --- | --- | --- |
| `the_graph_has_its_components` | a removal with `CleanUpFailed` may stay | stays: decided |
| `every_state_has_its_cause` | Blocked may name the clean-up of a leaving sender | stays; open point 2 |
| `a_slow_reader_stays_failed` | not followed after its sender is added (`is_back`) | **strict: task 9** |
| the same | not followed after a live setting that ends in Blocked | stays: right (`needsNew`) |
| `a_reader_without_its_sender_is_blocked` | skipped when its sender is added (`is_back`) | **strict** |
| the same | the component with a window may stop with `Abort` | stays: the drain meets its limit |

**The logged graph.** Tasks 1 to 7 have nothing of their own for it. For task 8, `Places::follow` is the same
code for both kinds, and `sender_is_back` erases the reader there (LG3), so I expect the same fault. A host is
still refused a logged graph; tests of the engine are in `ctl/tests/logged.rs`.

## Decided for you
From choices.md, "The second step of the repairs in the engine (plan 8.2)":
1. (4) "The findings that have no exact action in a model follow the rules in words: a step of the model is
   whole, so what the code does in between must end where a sequence of model steps ends."
2. (5) "The older check for `External` in the graph's `open` goes, in the later step; the variant itself stays
   until the stored records that still make it are cleaned up."
3. (6) One time limit for a shutdown is in this step, and every phase of the shutdown counts in it, also the
   clean-up of a run.
4. (3) A change whose removal is kept counts as applied.

From other entries of choices.md:
5. "A removal does not call a clean-up again that failed for good."
6. "The end of an applied change is the store's": once the graph has said "applied", it ends the change,
   whatever failed since.
7. Stage 6, step 12b, (2): a reader that loses its place in its own switch puts the change back, and is Failed
   with its old object too.
8. Stage 6, step 6c: an old object whose sender leaves in the same change is held until the switch. Its
   example gives the reader another input; task 3 is the case without one.

## Not in this step
- Register line 106 (a component at rest becomes Failed): another engineer has it, with its files.
- The reader in error after a put-back (c6): open point 4. The unexplained failure of 20 (c2): no cause is
  known; keep the output if it comes again.
- An absent resource in the runs (d): the kit has no such graph. The logged graph there (e): after stage 7.
- The variant `External`: decided for later. A change of a model, a property or a rule. `graph-runner/`.

## Tests
Ignored today, must pass. In `runs/findings.rs`:
- `t3_a_removal_during_a_change_is_carried_out` (2): T3, `requestRemove`.
- `p5_a_reader_that_keeps_its_old_object_is_blocked` (15): P5, `settle`.
- `g9_a_place_lost_during_a_live_change_is_told` (18): G9, `needsNew`.
- `p12_a_start_with_a_live_setting_that_waits_comes_to_a_rest` (20): P12.
- `p9_a_stop_during_an_exchange_is_carried_out` (22): P9, `requestStop`.
- Part 2: `p5_a_stopped_reader_keeps_its_object_each_time` and
  `p5_a_failed_reader_keeps_its_failure_each_time` (16): P5, K2, G9;
  `g7_a_reader_with_its_old_object_reads_a_sender_that_is_back` (21): G7.

In `lib/tests/management/whole_change_while_data_flows.rs`:
- `u5_uf5_a_place_lost_in_the_switch_puts_the_change_back` (c5): unit rule 55, UF5, `noticeDue`.

New (names are proposals):
- `t3_a_removal_waits_for_a_start_that_goes_on`: `start` of `orders` is held, `orders` is removed, `start` is
  released; `orders` is gone and `settled` gives no error (`requestRemove`).
- `p5_a_reader_built_beside_starts_when_its_sender_is_back`: after 15, `orders` is back; `big-orders` runs.
- `p9_a_stop_of_the_instance_during_an_exchange_is_carried_out`: every component is Stopped (P9).
- `t3_a_removal_after_a_stop_that_panicked_in_a_switch`: the third sighting; no wait until a limit (P12).
- `p5_k2_a_reader_that_names_its_sender_no_more_forgets_it`: `orders` leaves twice, then `big-orders` gets
  another input; it reads that one, and the flow keeps nothing of `orders` (part 2).
- `shutdown_outcome_cleans_a_resource_once_multi_thread` (in `lib/src/management/runtime/tests/close/`)
  accepts two texts today; after task 7 it asserts one.

## Open points for main
1. **The cut.** (a) Part 1 now, part 2 later, as proposed. (b) One step, after the small step for the logged
   graph. plan.md names one third step; it does not know the contended files.
2. **A kept removal, seen by its readers.** The `stop` of `orders` failed for good and its removal is kept.
   The code takes `orders` as gone (`leaves` in `rec/preview.rs`): `big-orders` is Blocked. In the model it is
   still in the graph (`isPresent` asks for "not NotInGraph"), so its reader is not stopped. choices.md says
   only that a kept removal does not hold the rest of its change. (a) The code stays, a point for the owner's
   list of model corrections. (b) The reader runs on until `orders` has left; the check is strict then.
3. **A new component under the name of a kept removal** waits (`Next::Waits`, `gives_its_name_again`), and
   `e2` reports that an `add_` request is refused. I found no source that decides it. (a) As it is.
   (b) Both are refused.
4. **After a put-back the graph starts a reader in error (c6).** plan.md says that this start ends the error,
   against G9. The code differs: the start is `StartedBy::Graph`, which does not end the error in the runner,
   and `big-orders` fails again. `unit_flow.qnt` (`follow`) has the same: the failure on record goes with the
   exchange, the error stays. Only the line in the component log says "ends the error"
   (`ctl/component_log.rs`, `start`). (a) Only that line is corrected (not contended). (b) No start,
   against the model.
5. **A start with an old generation.** 22 speaks of a stop, but `Start` and `StartMembers` have the same
   check. P9 makes no difference. (a) The same repair for both. (b) Only the stop.
6. **A wait that meets its limit.** Task 1 waits with a limit, as `settle_exchanges` does today. After it the
   change is given up and nobody tries again. T3 says "never refused", and no source has a limit here. (a) The
   driver tries again (`lib/src/management/`, contended). (b) An error in `status`, as today.
7. **Two owners of one file.** Task 5 is safe only while `has_followed` needs no change. If it does, c5 goes
   to part 2, because it is in `controller/data_flow.rs`.
8. **Sources and code disagree** on c6 (point 4) and on the third sighting: open in the old draft, repaired.
