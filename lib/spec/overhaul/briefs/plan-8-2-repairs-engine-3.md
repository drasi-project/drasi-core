# Plan 8.2, repairs in the engine, step 3: a change meets an operation

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wk/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb2`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `e3`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer makes a component at rest become Failed directly. Its files:
  `lib/src/graph/component/lifecycle/model.rs`, and under `lib/src/graph/engine/controller/` `completion.rs`,
  `switch.rs` and `observations.rs`. Change nothing there. If a task forces a line in `switch.rs`, keep
  `is_of_the_new_object` and the signatures as they are, and name the line in the report.
- One engineer works in `lib/src/management/`, `lib/src/lib_core/api.rs` and `lib/src/status.rs` (the keeping
  of the configuration). Change nothing there, except the one test that task 7 names.
- A later step changes `lib/src/graph/engine/controller/data_flow.rs` and `data_flow/logged.rs`. Change
  nothing there.
- If you add a test file under `lib/tests/management/`, add only your `mod` line to `main.rs`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.


## What this step is
The example: `orders` -> `big-orders` -> `email`, with the store `disk`.

**Today.** A change can meet something that goes on: a hook that runs, an exchange of an object, a reader that
loses its place. Then the engine gives the change up (2, 18), starts from a wrong state (20), answers a stop
with an internal error (22), ends an all-or-nothing change too early (c5), or lets a reader run on without its
sender (15).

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

No action of a model has exactly the "in between" of 2, 18, 20 and 22. For these the rules in words count
("Decided for you", 1). 15 (`settle`) and c5 (`noticeDue`) have an exact action.

**This step makes** these cases end as the model does: the findings 2, 15, 18, 20 and 22, the points c5 and
c6, the old check for `External`, and one time limit for a shutdown. **The next step**, by another engineer
after you: a reader that keeps its object each time its sender leaves and comes back (findings 16 and 21, in
`controller/data_flow.rs`, which is not yours). Leave those two findings and their tests as they are.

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
"Contended: none" means: none of the files of the other engineers (the head of this brief names them).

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
   `has_followed` is enough as it is. If it needs a change, leave this task out and say so in the report:
   `ctl/data_flow.rs` is another engineer's.
6. **The check for `External` in `open` goes**, the variant stays. `ctl/open_change.rs`. Contended: none.
7. **One time limit for a shutdown (c4).** The instance hands its deadline down; the end of the run and the
   dispose of the graph count in it. `Graph::dispose` without an instance keeps a limit of its own. Files:
   `lib/src/lib_core.rs`, `lib/src/graph/instance.rs`, `lib/src/graph/engine.rs`. Contended: none.

8. **The log says what happened (c6).** After a put-back the graph starts a reader that is in error in the
   flow. That start is the graph's own (`StartedBy::Graph`), so by G9 it does not end the error: only a start
   request does. By reading, the code is right there and the reader fails again, as `follow` of
   `unit_flow.qnt` has it; only the line of the component log says "ends the error" (`ctl/component_log.rs`,
   `start`). Show with a test what happens, and make the log line true. If the code does end the error
   there, say so in the report and change nothing. Contended: none.

With each repair, its `#[ignore]` goes and its case goes back into the runs (`runs/findings.rs`,
`runs/run.rs`): for 2, the wait in `without_the_findings`, and `is_given_up`; for 15, `is_left_out`; for 18
and 20, their arms of `ends_with`, and for 20 also `never_goes_on`; for 22, `is_lost_in_an_exchange`. The arm
of 21 in `ends_with` stays.

The checks of the kit that the last step made weaker (`runs/checks.rs`) stay as they are in this step. Make no
check of the kit weaker. If a repair lets one be strict again, make it strict and say so in the report.

**The logged graph.** The tasks have nothing of their own for it. A host is still refused a logged graph.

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


By main, on what the draft left open (in `choices.md` of the main tree, not in your copy):
9. **A kept removal, as its readers see it: the code stays.** The reader of a sender whose removal is kept is
   Blocked, and its cause names the clean-up. In the model the sender is still in the graph. That
   difference goes to the owner. Change nothing there.
10. **A new component under the name of a kept removal** waits, as it does. Change nothing there.
11. **A start with an old generation gets the same repair as a stop** (task 4): a request names the
    component, and P9 makes no difference between the two.
12. **The wait of task 1 ends when the operation ends.** Its limit is never shorter than the limit of the
    operation that it waits for. When it is met all the same, the change is given up with the error in
    `status`, as today. The driver tries nothing again in this step (`lib/src/management/` is not yours).

## Not in this step
- Findings 16 and 21, their three ignored tests, and the two checks of the kit for 16: the next step.
- Register line 106 (a component at rest becomes Failed): another engineer has it, with its files.
- The unexplained failure of 20 (c2): no cause is known; keep the output if it comes again.
- An absent resource in the runs (d): the kit has no such graph. The logged graph there (e): after stage 7.
- The variant `External`: decided for later. A change of a model, a property or a rule. `graph-runner/`.

## Tests
Ignored today, must pass. In `runs/findings.rs`:
- `t3_a_removal_during_a_change_is_carried_out` (2): T3, `requestRemove`.
- `p5_a_reader_that_keeps_its_old_object_is_blocked` (15): P5, `settle`.
- `g9_a_place_lost_during_a_live_change_is_told` (18): G9, `needsNew`.
- `p12_a_start_with_a_live_setting_that_waits_comes_to_a_rest` (20): P12.
- `p9_a_stop_during_an_exchange_is_carried_out` (22): P9, `requestStop`.

In `lib/tests/management/whole_change_while_data_flows.rs`:
- `u5_uf5_a_place_lost_in_the_switch_puts_the_change_back` (c5): unit rule 55, UF5, `noticeDue`.

New (names are proposals):
- `t3_a_removal_waits_for_a_start_that_goes_on`: `start` of `orders` is held, `orders` is removed, `start` is
  released; `orders` is gone and `settled` gives no error (`requestRemove`).
- `p5_a_reader_built_beside_starts_when_its_sender_is_back`: after 15, `orders` is back; `big-orders` runs.
- `p9_a_stop_of_the_instance_during_an_exchange_is_carried_out`: every component is Stopped (P9).
- `t3_a_removal_after_a_stop_that_panicked_in_a_switch`: the third sighting; no wait until a limit (P12).
- `shutdown_outcome_cleans_a_resource_once_multi_thread` (in `lib/src/management/runtime/tests/close/`)
  accepts two texts today; after task 7 it asserts one. That file is in the folder of another engineer:
  change only that test.
- `g9_a_start_by_the_graph_after_a_put_back_ends_no_error` (c6): the reader is Failed again, and no line of
  the log says that its error ended (G9, `follow`).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label e3-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/e3/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --all-targets -- -D warnings` (and once for `-p drasi-lib` with `--features otel-context`), `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The tests of the findings that lost `#[ignore]`, and your new tests, 20 times in a row (`--stress-count 20`,
  with a filter that names them). The random runs once: `cargo nextest run --locked -p drasi-test-graph
  --test random_runs --no-fail-fast`. A new failure that a seed shows is a finding: make its smallest test
  in `findings.rs` with `ignore`, leave its case out, and name it in the report.
  `python3 lib/spec/conformance.py` once at the end (give its summary line).

## Report (final message, at most 30 lines)

First: what a host reads today and after your step for a stop that meets an exchange, in two lines. Then what you built for each of the eight tasks, in one line each, and each task that you left out with its reason. Each finding whose test passes now, and each that does not. Each file of another engineer that you changed, with the lines. Each check of the kit that you changed. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 180 minutes.
