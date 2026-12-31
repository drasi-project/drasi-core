# Plan 8.2, repairs, part 2: the engine. First step: "to run" is one fact

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vo/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=5 NEXTEST_TEST_THREADS=5` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 5 processors, also for
repeated runs: never run more than 5 test programs at once.
Your name for messages and labels is `e1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer works in `lib/src/management/runtime/open_change.rs` and its tests (the driver applies an
  open change). In `lib/src/management/runtime/driver.rs` change only `Driver::realize` and what it calls.
  That engineer also changes the trait `CreationCheck` and its call in `ctl/build.rs` and `ctl/staged.rs`
  (one argument more), and takes away the `allow` lines of `ctl/graph_control.rs`: leave those lines.
- One engineer works on the request path (`lib/src/management/request.rs`, `lib/src/lib_core/api.rs`,
  `lib/src/management/runtime/prepare.rs`, `lib/src/graph/engine/node.rs`). Change there only what the
  compiler forces.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

"The page" is `.overhaul/reports/d82-causes.md`; its patches are `.overhaul/scratch/d82/patches/A` to `O`.
`ctl/` is `lib/src/graph/engine/controller/`, `rec/` is `ctl/reconcile/`. A model action without a file name
is in `lib/spec/component_state.qnt`. The lists of "What is there" were made on the tree BEFORE stage 6,
step 8 (the graph's half of an all-or-nothing change). That step changed the files with a `*` and added
`ctl/open_change.rs` and `ctl/later_side.rs`. So search each of the five holders by its name again before
you start, and take the lists as a start, not as the whole.
The page names each finding by its number; `.overhaul/reports/r82-findings.md` has how each was found.

## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`.
**Today** the user stops `email` while a change is carried out, and the graph starts it again (finding 1). The
random runs (`components/test-graph/tests/random_runs/`) found 20 faults, most of them in the engine.
**The design**: rules P5, P8, P9, P12, P13, T1, T3, W3, G9, UF5 of `lib/spec/rules/computation-graph.md`, and:
- `toRun`, one field for each component. `requestAdd` sets it from `AUTO_START`. The start requests set it
  (`requestStart`, `...Again`, `...Damaged`, `...Blocked`, `...Unbuilt`), the stop requests clear it
  (`requestStop`, `...Failed`, `...Damaged`, `...Blocked`, `...Unbuilt`). `settle`, `fails` leave it.
- `canAutoStart` and `canRetryStart` need `toRun`. What is active is to run (`activeHasItsInputs`).
- `requestCleanupAgain` keeps the failure, `toRun` and `retire`. `stopReturnsOf` gives Failed when a failure
  is on record. `settle` leaves a Failed component Failed. `requestRemove` is valid in every state.
- `unit_change.qnt`: `switchedNode` keeps `toRun` over an exchange; `updateDue`, `needsNew`: which update.
**This step makes** "to run" one fact (findings 1, 7, 9, 11, 12, 14, 17). **The next step**, by another
engineer after you, in the same files: failures that stay until their own way out (3, 4, 5, 10), changes that
wait for an operation (2, 15, 18), a stopped reader that keeps its object (16), and no error of a change for a
clean-up that failed. Leave those as they are, also where you see the fault.

## What is there
**The holders of "to run".** No place holds what the user asked last. Five hold a part:
- H1 `Graph::deferred_activation` (`lib/src/graph/engine.rs`, made in `engine/builder.rs`): a user's stop AND
  the graph put a component in it, so nobody can tell the two apart (1, 14, 17).
- H2 `Operations::pending_auto_start` (`ctl/operations.rs`): the queue of starts (`PendingActivation`).
- H3 `Switch::to_run` (`ctl/switch.rs`): whether the new object starts after the exchange.
- H4 `ObservedComponent::lifecycle_requested` (`lib/src/graph/component/lifecycle.rs`, public): set by a start
  and by a stop. The page does not name it.
- H5 `lifecycle_policies[id].auto_start` of the snapshot: read together with H1 as "is to run".
**Every place that reads (r) or writes (w) them**, with its decision. * =
- `ctl/handle_requests.rs`: `HandleRequest::begin` w H1 (a stop puts in, a start takes out);
  `Operations::is_to_run` r H1 H2 H5 (is a stop of a waiting component valid, P9).
- `ctl/start.rs`: `begin_selected_start` w H4, r H1 H5 (which members a start selects); `decide_start_members`
  r H1 H5, w H2 (start now, wait, or NotRequested).
- `ctl/additions.rs`: `advance_additions`, with `eligible`, r H1 H2, w H2 (may a queued start begin; 11).
- `ctl/stop.rs` `begin_stop_reply` w H2 H4, `ctl/drain.rs`* `begin_drain` w H2 (takes the start away).
- `ctl/completion.rs`*: `withdraw_start`, `fail_operation` w H2 (it is taken back); the end of a Start w H4.
- `ctl/operations.rs`*: `forget` w H2 (it is gone); `publish_next_steps` r H2 (`due_starts`, for `settled`).
- `ctl/switch.rs`*: `switch_to`, `starts_after_switch`, `retry_new_object`, `begins_to_stop` w H3 (the new
  object is to start); `switch_stays_at_rest` w H3 (a person's stop in the exchange); `is_to_run_after_switch`
  r H3 (is a stop valid); `is_settled` r H2; `stops_without_exchange`, `goes_on_after_its_sender` r H3, w H2
  (start again after a wait); `complete_exchange` r H3, w H2 H4 (start it or leave it Stopped; 12).
- `ctl/event_loop.rs`*: `ReconcileComponents`, the loop over `activation`, r H4, w H1 H2 (start what ran at
  the plan; 1, 14, 17); `Reconcile`, `Start`, `AutoStart` (tests only) w H1 H2, r H4 (the same for a direct
  request); `CompletedUpdates` r H1 (does the update count as complete); the end condition of the loop r H2.
- `rec/execute.rs`* `execute`: after the commit w H1 (`defer_activation`: create, replace, restart);
  `waiting_starts` r H2, w H1 H2 (keeps a start, for `plan.replace` only; 11); users of a new resource and
  later starts r H1 H5, w H2 H4 (who starts after the change).
- `rec/commit.rs`* `commit_desired` r H1 H5, w H1 H4 (does a new object start; a removal takes out).
  `rec/realize.rs`* `update_component` r H1 H5 (does the new object of a Failed one start).
- `ctl/observations.rs` w H4 (first value). `engine/registry.rs`* `publish` r H1 (gives it to the driver).
- `lib/src/graph/runtime.rs`*: `start_graph_components` r H5 (what a start of the instance starts); `stop_all`
  w H1 (all, by `StopMembers`); `stop_component` r `due_starts` (is a stop of a waiting one valid).
-
- Outside the engine: `Driver::realize` (`lib/src/management/runtime/driver.rs`) computes `activation` from
  H1, H4, H5 and `running`, and always sets `defer_activation`; `graph_converged` (`runtime/definitions.rs`)
  and `components/host-sdk/tests/common/management.rs` read H4.
**The patches on the tree before step 8** (dry run on a copy, in their order; nothing was built). They are
one way that worked on an older tree. Read A, B, C, G and J; do not apply them blindly.
- A, C, G, J: the place was as the patch expects.
- B: one part fails, in `complete_exchange` (`is_to_move`, `has_its_place` are new).
**The kit** (`random_runs/`) keeps the runs away from the faults in `findings.rs`: `without_the_findings` (1,
2, 7, 9), `is_left_out` (3, 5, 8, 11, 14, 15), `ends_with` (4, 5, 12, 17, 18, 20), `is_given_up` (2),
`never_goes_on` (20), `takes_no_live_setting` (6), `the_retries_end` (10). Also in `run.rs`, the text "is
already held by component" (2), and in `checks.rs`, "Finding 7 again".

## Tasks
Each task takes `#[ignore]` off its tests and their cases out of the places of the kit named above.
1. **"To run" is one fact (1, 7, 9, 11, 12, 14, 17).** True after it:
   - One field for each component says whether it is to run, and nothing else does. H1 and H3 are gone. H2 may
     stay as the queue of starts that are due, but it never decides whether a component is to run.
   - Only what the models name changes the field. A wait, a failure, an exchange or new settings do not.
   - Each place listed above that decides a start reads the field then, not at the plan (`canAutoStart`). So a
     stop during a change wins (1, 14, 17), and a reader with both senders back starts (11).
   - After an exchange the new object starts if the component is to run, also when it was Failed (12:
     `switchedNode`). When it lost its place and keeps its data, the error stays (UF5).
   - A stop of a component that waits leaves it Blocked with its cause (7: `requestStopBlocked`, W3).
   - A stop of a damaged component is carried out: not to run, a new object is built, and it stays Stopped (9:
     `requestStopDamaged`). For an object of the program see "Decided for you".
   - A component whose creation failed for good is still to run. A word of a request starts it
     (`requestCreateAgain`).
2. **The start and the stop of the instance** (`drasilib_unit.qnt`, `start`, `stop`,
   `aStartStartsWhatIsToRun`). A start of the instance sets the field from the definition (`autoStart`) for
   each component, also for one that a request stopped before. A stop of the instance stops every component
   and leaves the field. So "the instance runs" is a fact of its own, and no stop of the instance is recorded
   as a stop request for each component (`stop_all` does that today).
3. **Where the field comes from, and where it goes.** An addition sets it from the definition (`requestAdd`),
   also for a component that waits for its change (`awaitsChange`); a request can change it while the
   component waits or has no object (`requestStartUnbuilt`, `requestStopUnbuilt`, `requestStartBlocked`,
   `requestStopBlocked`). It does not survive a removal. A change that changes `autoStart` of a component
   that stays sets the field to the new value at once, as the code does today.
4. **A retry keeps the field** (`drasilib_unit.qnt`, `requestRetry`). A retry of a Failed component ends the
   failure. The component then starts only if it is to run: one that the user had stopped stays Stopped.
   Today `Runtime::start_again` starts it, and the kit expects that (`wants_after_a_retry`): both follow the
   model after this step.
5. **The engine publishes the field once**, under the name of the model, in place of
   `ObservedComponent::lifecycle_requested` (H4). The driver reads that (`Driver::realize`,
   `graph_converged`). If nothing outside the engine reads it after your change, it is not public.
6. **Findings 6 and 8 pass already.** Their tests lose `#[ignore]`, and their cases come back into the runs
   (`takes_no_live_setting`, `is_left_out`). If one fails, say so and leave it.
7. **The words follow.** Correct what is no longer true in `lib/AGENTS.md` and in the head of `findings.rs`.

## Decided for you
- "'To run' as one fact for each component, as in the model, in place of the four places that hold a part of
  it today", by one engineer, after step 8 (plan.md, 8.2 (b)).
- 19 is no fault. 13 and the first two sightings: `.overhaul/briefs/plan-8-2-repairs-runner.md`. The test of a
  finding is right when a rule or a model says what it asserts; the page names it (choices.md, plan 8.2).
- A start or a stop for a component that waits "answers at once and only records whether the component is to
  run. A second stop of a Blocked component is refused". The code tries again only what can pass (choices.md,
  44).
- A reader whose sender comes back "starts again as the same object" (choices.md, 37). "A word of a request is
  a request to build again, as a retry is" (choices.md).

- The picks of `main` on the open points of the draft are in `choices.md` ("The repairs in the engine (plan
  8.2)"). The tasks above have them; where a task and that bullet differ, tell `main`.
- A damaged object that a program supplied: a stop is accepted, it is not to run, and it stays Failed, because
  nobody can build another one. No request can bring such an object today, so this step has no test for it.

## Not in this step
- Findings 2, 3, 4, 5, 10, 15, 16, 18, 20 and the third sighting of the page: the next step.
- `graph-runner/`, 13, 19, the first two sightings; a change of a model or a rule.
- The failure of the test of 20 that nobody explained (plan.md 8.2 (c2)). If you see it, keep the output.
- Absent resources in the runs, the logged graph (plan.md 8.2 (d), (e)), new words of the API.

## Tests
In `random_runs/findings.rs`; each exists. "Passes": it passed on the page without a repair.
- Task 1: `p9_a_stop_during_a_change_is_carried_out` (1): the stop wins (`requestStop`).
- `w3_a_reader_without_its_sender_is_blocked_after_a_stop` (7): it stays Blocked (`requestStopBlocked`).
- `p9_a_stop_of_a_damaged_component_is_carried_out` (9): Stopped, with a new object (`requestStopDamaged`).
- `p5_a_reader_starts_again_when_both_senders_are_back` (11): it starts again (`canAutoStart`).
- `uf5_a_place_lost_in_a_switch_is_told` (12): not Stopped without a cause (UF5, `switchedNode`).
- `p9_a_change_does_not_start_what_the_user_stopped` (14): it stays Stopped (`canAutoStart`).
- `p9_a_second_build_does_not_start_what_the_user_stopped` (17): the same after a build that failed once.
- `t1_a_live_setting_of_a_failed_component_is_accepted` (6, passes): only `#[ignore]` and the cases go (T1).
- `p12_a_live_setting_of_a_blocked_reader_comes_to_a_rest` (8, passes): the same (P12).
New, in `lib/tests/management/` (a file of your own, with one `mod` line in `main.rs`):
- `u1_a_start_of_the_instance_starts_what_a_request_stopped`: stop `email`, stop and start the instance, and
  `email` runs (`aStartStartsWhatIsToRun`).
- `u1_a_stop_of_the_instance_keeps_what_is_to_run`: after the stop every component is Stopped, and no list
  says that a user stopped one.
- `p9_a_retry_does_not_start_what_the_user_stopped`: Failed, not to run, a retry: Stopped (`requestRetry`).
- `p9_a_request_for_a_component_that_waits_is_kept`: a stop of a Blocked `email`, its sender comes back, and
  `email` stays Blocked or Stopped as the model says, and does not run (`requestStopBlocked`, `canAutoStart`).
In `lib/tests/management/drasilib_unit.rs`: `b6_begin_again_reaches_the_data_after_a_failed_creation`. By the
model the one fact ends its cause: H1 still holds `big-orders` from the change whose creation failed. (By
reading, not by a run.) After the word the graph builds and starts the object, so the retry that the test
sends after it is not needed: take those two lines out of the test, and take its `#[ignore]` away.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label e1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/e1/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --tests` and only the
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

## Report (final message, at most 30 lines)

The one field: its name, where it lives, and each place that writes it, in one line each. What became of each of the five holders. What you built for each task, in one line each. Each finding whose test passes now, and each that does not. What the second step must know about your names. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 150 minutes.
