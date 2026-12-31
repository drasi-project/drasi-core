# Stage 6, the replay, part 1: runs of the unit model through the public API

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wg/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Quint 0.35.0 is on the PATH. You may run `quint run` and `quint typecheck` (the simulator: one run at a time,
each with a limit of samples). Never start the model checker (`quint verify`, TLC, `check.py`).
Your name for messages and labels is `s6-replay`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer repairs failures in the engine and in `lib/src/management/`, one makes a logged graph begin
  on its data (`lib/src/graph/engine/controller/data_flow*`), one changes the window of the join
  (`graph-flow/`, `graph-runner/`). YOU CHANGE NO FILE OF `lib/src/`, `graph-flow/`, `graph-runner/`,
  `components/` or `lib/tests/support/`: your step is new files and one `mod` line in
  `lib/tests/management/main.rs`. If a task cannot be done without another change, tell `main` first.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.


## What this step is
"Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "The model" is `lib/spec/drasilib_unit.qnt`; an
action, a field or a property without a file name is in it. "At rest" means that `busy` of the model is false:
the graph has no step of its own to take now.

The example: the source `orders`, the continuous model `big-orders` and the reaction `email`, with the store
`disk`. The model has two components and no connection, so a replay uses `orders` (component 0) and `email`
(component 1). A run of the model says, for example: the host changes `email`, the new object of `email`
cannot be built, `email` goes on with its old settings, the host asks for a retry, the new object is built.

- **Today** `drasilib_unit.rs`, `unit_change.rs`, `open_change.rs`, `supplied.rs` and
  `supplied_all_or_nothing.rs` of `lib/tests/management/` check the rules one by one. A person chose each
  story. Only the models of the data flow have tests that take their stories from the model.
- **The design.** U1 to U8: what a host asks for (`apply`, `start`, `stop` and the others of the table below),
  and the graph's own steps `build`, `stage`, `ask`, `beginApply`, `update`, `switch`, `startComponent`,
  `discard`, `remove`, `endChange`.
- **This step (14c, part 1)** makes the script, the first run files and the driver. It compares the model and
  a real `DrasiLib` each time both are at rest. Instances: `best_effort`, `memory`, `all_or_nothing`.
- **The next steps**:
  - Part 2: something comes in the middle of a change (a time limit, a withdrawal, a failure or a stop while
    a change is prepared or applied), with the gates of the scripts; the instances `wait`, `store` and
    `snapshots`, without an object of the program.
  - Part 3, after 14a: runs in which the program supplies the object of `email`.

You do part 1 only. Your tree is the main tree after merge 78. The second step of the engine repairs of
plan 8.2 is NOT in it: it is in work, and the rows of "Left out" that name it stay rows.

## What is there
**The form to follow.** `graph-flow/tests/runs/make_runs.py`:
- It copies the models to a temporary folder and adds two variables to the copy: `given` (the constants) and
  `seen` (what the model answers to its own questions). The model itself is not changed.
- It calls `quint run <copy> --main <instance> --init .. --step .. --mbt --n-traces S --max-samples S
  --max-steps M --seed <hex> --out-itf ..`. Each state then has `mbt::actionTaken` and `mbt::nondetPicks`.
- It writes one JSON file for each instance, `{graph, seed, given, runs}`. A step is `{do, picks, set, seen}`,
  and `set` has only the fields that changed. The ITF files themselves are about ten times too large.
- It drops equal runs, and keeps the few that show the most different kinds of steps. Some instances get an
  added step (`stepLate`, `stepInADrain`) that is "a part of the model's steps", for what is seldom reached.

`graph-flow/tests/flow/`: `model_run.rs` replays a file and compares after each step. A failure names the
graph, the seed, the run, the step, the action and each field that differs. `replay.rs` has one test for each
file, reads another folder when `DRASI_FLOW_RUNS` names one, and checks that the committed runs take every
action. `actions.rs` compares its list of actions with the text of the model. The tests need no Quint.

**The test side of `lib/`.** `tests/support/scripted_instance.rs` (`builder`, `settle`, `state`, `in_time`),
`tests/support/kept_store.rs` (`KeptStore`: a persistent store in memory), `tests/support/mod.rs`
(`wait_status`; its `HostAccess` is not public API). `tests/management/main.rs` has one `mod` line for each
module. `drasi-scripted-components` is a dev-dependency of `lib/`, and `drasi-test-graph` is not.
`email` without an input is built (`tests/reconciliation/reconciliation.rs`); that it then runs, try first.

**The scripts** (`components/scripted/src/`). `Script::fail_next(hook, error)` and `nth` say how a call ends.
`hold(hook)` gives a gate; `Build` and `Loses` cannot be held. `loses(Ok(Loss::None))` and
`loses(Ok(Loss::Object))` say what an update needs. Every call is recorded with its object, its settings and
whether it succeeded. All roles have `run`, and `fail_next(Hook::Run, ..)` ends a `run` that goes on.
### The fields of `State`, and what gives them
| Field | Public read | What the replay checks |
|---|---|---|
| `life` | `status().running`; `DrasiError::ShutDown` | all |
| `config` | `configuration()`, `component_entry(name)`, `export_definition` | all |
| `revision` | `status().accepted_revision` | all |
| `journal` | `configuration_changes(0)` (`request_id`, `mode`, `reverses`) | all; the seed has no request |
| `snapshots` | `snapshots()`, `export_snapshot(name)` | names and content (part 2) |
| `nodes.state` | `component(name)`: `state`, or `NotFound` | all |
| `nodes.active`, `staged` | none | the recorded calls: the settings of each object not disposed |
| `nodes.supplied` | `ComponentInfo::supplied` | part 3 |
| `nodes.toRun` | none | only by what a later start, retry or switch does |
| `nodes.failure` | `ComponentInfo::failure` (phase), `needs_fixing` | the kind of failure |
| `nodes.update`, `agreed` | `configuration().pending_updates`; none for `agreed` | nothing at rest |
| `nodes.stale` | `Problem::UpdateNotBuilt` in `needs_fixing` | all |
| `nodes.leaving` | in the graph and not in the configuration | all |
| `change` | `status().applied_revision` (none while open); `settled(revision)` | open or not; the end |
| `keeping`, `keptUntil` | `status().persistence`; the number only after 14a | `Kept` or `Memory` |
| `store` | none; `KeptStore::stored()` is the test's own | part 2 |
| `disk`, `lost` | none | that only a component that leaves gets `dispose` with `Data::Erase` |
| `last` | the answer of the call | `outcome`, see below |

Nothing gives `part` and the four counters: the driver holds them. `broken` is a monitor and always empty.
`needsFixing`, `graphStatus` and `failedComponents` are what a host reads. The script puts them in `seen`. The
test compares them with `needs_fixing()`, `status().change` and the names in `DrasiError::PartialStart`.
### The actions, and what makes them
`last.kind` is "operation" for four different requests, so the driver takes the name from `mbt::actionTaken`.

| Action | Call | What the run must say |
|---|---|---|
| `apply` | `apply(whole definition)` with the mode and `.request_id(..)` | its seven picks |
| `requestStart`, `requestStop` | `start_component`, `stop_component` | `c` |
| `requestRetry`, `requestRemoveAgain` | `retry_component` | `c` |
| `start`, `stop`, `shutdown` | the same names | nothing |
| `newInstance` | shut down or drop, build again (the builder's definition, or the store) | nothing |
| the three of a snapshot | `save_snapshot`, `delete_snapshot`, `apply_snapshot` | name; `mode`, `boundary` |
| `withdraw`, `timeLimit` | `withdraw(revision)`; the paused clock as in `unit_change.rs` | part 2 |
| `fails` | none: `fail_next(Hook::Run, ..)` | `c` |
| `build`, `stage`, `update` failing | none: `fail_next` of `Initialize` or `SettingsChanged` | `c`, `ok` |
| `startComponent`, `remove` failing | none: `fail_next` of `Start` or `Dispose` | `c`, `ok` |
| `ask` with `ok` false | cannot be made (see "Left out") | |
| `beginApply`, `switch`, `discard`, `endChange` | none, and no hook tells them exactly | |
| `partLeaves`, `partArrives` | part 2: no instance of part 1 has them | |

`fault` is an input to a port that is not there, and `conflict` is a wrong `expected_revision`, as in
`drasilib_unit.rs`. The outcomes: `RefusedFault` is `Refused`; `RefusedRevision` is `RevisionConflict`;
`RefusedInProgress` is `ChangeInProgress`; `RefusedRequest` is `RequestRefused`; `Unchanged` is
`ApplyOutcome::unchanged()`; `Repeated` is the earlier receipt; `PutBack` is `ChangeEnd::PutBack`.
### The instances
Two components, two versions, `AUTO_START` for both. `store_finish` is a smaller `store` and needs no replay.

| `drasilib_unit_..` | Store | What the host does | Bounds: changes, operations, faults, instances |
|---|---|---|---|
| `best_effort` | memory | apply, refusals, operate, start and stop | 2, 1, 2, 1 |
| `memory` | memory | apply, start and stop, shutdown, new instance | 2, 0, 1, 2 |
| `all_or_nothing` | memory | apply in both modes, limit | 2, 0, 2, 1 |
| `wait` | memory | the same, withdraw, the part of `email` | 2, 0, 1, 1 |
| `store` | persistent | both modes, provide, shutdown, new instance | 3, 0, 1, 2 |
| `snapshots` | persistent | apply, snapshots, provide, new instance | 3, 2, 0, 2 |

### The header of the model, "Where DrasiLib differs today", against the code of this tree
| Sentence | Today |
|---|---|
| Every change is best effort | not true: `all_or_nothing`, `withdraw`, `unit_change.rs` |
| A node holds one object | not true: `u3_an_update_that_needs_a_new_object_replaces_the_object` |
| A persistent instance refuses a supplied object | true until 14a (`may_keep_no_longer`, `lib_core/api.rs`) |
| A later definition is refused | not true: `u4_a_later_definition_replaces_a_plan_that_is_not_complete` |
| A snapshot is not exported | not true: `export_snapshot` in `lib_core/api.rs` |

## Tasks
1. **The script** `lib/tests/management/unit_runs/make_runs.py` writes `best_effort.json`, `memory.json` and
   `all_or_nothing.json` beside it, in the form of `graph-flow`. It has its own copy of what it needs. The
   same seed gives the same files. When Quint fails, no file changes. It can write another folder for a long
   campaign. Its head says how to make the runs again after a change of the model.
2. **Runs that come to rest.** The script adds a step to its copy of the model. While `busy` is true only the
   graph's own steps (`build` to `endChange`, without `fails`) are taken; at rest every step of the model can
   be. Each is a step of the model, so each run is a run of the model. The model's file does not change.
3. **The first runs**: 1,000 samples of at most 40 steps for each instance, and about 12 runs kept. A kind of
   step is the action, `ok`, the outcome, and the state and failure of the component before it. Every kind in
   the sample is in a kept run: change the numbers for that, and report the size and the time of the tests.
4. **The driver** `lib/tests/management/unit_replay.rs` uses the public API, the scripted components and
   `tests/support` without `HostAccess`. The driver follows the run: it takes a step of the host, reads the
   run ahead to the next state at rest, arms the scripts with each `ok` false on the way, makes the call,
   waits, and compares. The first stretch, before any call, is the build of the instance.
5. **No retry that the model does not have.** The definition has `instance: { retryLimit: 0 }`, and the errors
   of a build, a start, a `run` and a `dispose` are ones that can pass. Then the graph tries nothing again by
   itself, and `start` still tries a failed creation again, as `start` of the model does.
6. **The waits.** After a change: `settled(revision)`. After any other call: its return, then `settled` of the
   accepted revision. After a failure of `run`: first wait for the state Failed, because `settled` does not
   wait for a `run` (`choices.md`, "Finding 19"). Every wait has a limit and says what it waited for.
7. **The comparison** has every row of the table of fields that says "all" and that these instances reach. A
   difference names the file, the seed, the run, the step, the action, its picks, and both values.
8. **Nothing is left out in silence.** One table in the driver has each reason why a run is not replayed to
   its end, with the step that it waits for. A run is compared up to there. The test prints
   the count for each reason, and fails when a row meets no run or a run stops for another reason.
9. **A difference is reported, and not repaired.** It is a defect of the code, a defect of the mapping, or a
   behaviour that the model leaves out (plan, 5.4). The run stays in the file. A defect of the code gets an
   ignored test with the reason; the other runs go on.
### Left out in part 1 (the rows of the table of task 8)
- A failure after a put-back in the same stretch. The model takes one step at a time, and DrasiLib works on
  both components at once, so "the second start of `email`" can be another call in the code. Part 2.
- `timeLimit` is in no run of part 1, so it is no row: with no absent part no change is open at rest.
- `ask` with `ok` false: the code never takes it, for good (`choices.md`, "The question to a running object").
- A failed removal and `requestRemoveAgain`, until the second step of the engine repairs is there: today's
  wait for such a change is one of the points that it changes. It is not in your tree.
- A start request while the instance does not run, for the same reason (`Started::InstanceNotRunning`).
- `requestStart` after a failed creation: the unit model creates again (Done); rule P9 and
  `noStartOrStopAfterFailedCreation` of `component_state.qnt` refuse it, and so does the code. Two models
  differ, and that is the owner's to settle. A run is compared up to such a step.
- `requestStop` of a component that is stopped and not to run, and `requestStart` of a running one: Done in
  the unit model, `RequestRefused` in the code (`choices.md`, "A start or a stop for one component is
  refused"). The same.
- `start` of the instance while a component is Failed: the model leaves it Failed, and the code
  (`start_graph_components`, `lib/src/graph/runtime.rs`) takes the start as the end of the error. The second
  step of the engine repairs works there. A run is compared up to such a step.

"Stopped or Blocked to Failed" (register line 106) leaves nothing out: at rest the state is Failed either way.
### Files
New: `lib/tests/management/unit_replay.rs`, `lib/tests/management/unit_runs/` (the script and its files).
Existing: `lib/tests/management/main.rs`, one `mod` line. In part 2 also `lib/tests/support/kept_store.rs`: it
cannot list or delete a snapshot (the brief of 14a adds both). `lib/AGENTS.md` and `lib/spec/AGENTS.md` could
say that the runs are made again after a change of the model: main adds that line. Nothing else changes.

## Decided for you
- The evidence: "A host's changes are replayed against `drasilib_unit.qnt` through the public API with the
  kit" (plan, 5.3 D). New files only (plan, stage 6, item 14, "14c").
- "Never close a difference by changing the model to say what the code does" (plan, 5.4).
- Two components without a connection: "this model has no connections" (the model, at its component states).
- A new test module, and no new test program (`lib/AGENTS.md`, "Integration tests are a few area programs").
- `Recreate` is a loss of the object and not of the data: a switch keeps the data (`disk` stays in `switch`).
- A running object is asked before acceptance; a "no" refuses the request (`choices.md`, stage 6, step 9).
- A start request while the instance does not run is accepted, and nothing runs (`choices.md`, "A component
  runs only while the instance runs").
- By main, on what the draft left open. A request ID that the run uses again: the driver sends the body of
  the first request again, because the model does not have the content of a definition and the code answers
  another body with `RequestConflict`. After an answer Unchanged the driver takes a new ID, because the code
  keeps a receipt for it and the model keeps nothing. Both are in the driver as one commented table of
  "where the code tells more than the model", and in your report. The script lives beside the test, with its
  own copy of the helpers that it needs: `graph-flow/` must not change now. Of `disk` the replay checks what
  `dispose` was told, and no more. The names of the steps are the plan's: 14b the owner records, 14c this
  replay, 14d the headers.

## Not in this step
- Parts 2 and 3; data in the graph (that is `unit_flow.qnt`); `Blocked`; secrets, owners, words of a request.
- A change of a model, its header (14d) or a rules page, or of `lib/src/`, `graph-flow/` or `graph-runner/`.

## Tests
- `u1_u4_runs_of_best_effort`: runs with refusals, requests, failures, starts and stops end each stretch as
  the model says (`onlyAChangeGetsARevision`, `refusalsAndOperationsStoreNothing`; rules 11, 17, 50).
- `u1_runs_of_memory`: a new instance without a store starts from the builder's definition, and a shut-down
  one has no object (`newInstanceStartsFromItsConfiguration`, `shutDownHasNoObject`).
- `u5_u6_runs_of_all_or_nothing`: a change is applied whole or put back as a revision of its own, and a
  put-back erases nothing (`putBackErasesNoData`; rules 20 to 22, 54, 55).
- `u1_u8_the_driver_knows_every_action`: its list of actions is the list in `action step` of the model.
- `u1_u6_the_runs_take_every_action_that_they_can`: each such action is in a kept run or named as left out.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` (the script COPIES the model to
  a temporary folder, as `graph-flow/tests/runs/make_runs.py` does). Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-replay-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-replay/`. While you work use `cargo check --locked -p drasi-lib --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 10 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/runs_of|the_driver|the_runs/)' --stress-count 10`.

## Report (final message, at most 30 lines)

First: how many runs and steps each file has, how many steps were compared, and the count for each reason of the table of task 8. Then EACH DIFFERENCE between the model and the code that a run showed, one line each: the file, the run, the step, the action, what the model says, what the code does, and whether you judge it a defect of the code, of the mapping, or something the model leaves out. Then the size of the run files and the time of the tests. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 180 minutes.
